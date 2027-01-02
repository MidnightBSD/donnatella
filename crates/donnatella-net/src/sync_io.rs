//! Adapter that lets a blocking `Read + Write` stream satisfy the
//! `tokio::io::AsyncRead/AsyncWrite` traits used by the `h2` crate.
//!
//! All socket IO happens on one dedicated thread (reads with a short read
//! timeout as the "poll" interval; writes/flushes are sent to that thread
//! over a channel). `poll_read`/`poll_write` return `Pending` with the waker
//! registered when no data is ready — blocking inside a poll would deadlock
//! the request/response ping-pong.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::pin::Pin;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

enum Op {
    Write(Vec<u8>, Sender<io::Result<usize>>),
    Flush(Sender<io::Result<()>>),
    Shutdown,
}

/// Streams we can put into nonblocking mode and shut down (needed by the IO
/// thread). Implemented for TCP and rustls-over-TCP streams.
pub trait NonBlock: Read + Write {
    fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()>;
    fn shutdown(&self) -> io::Result<()>;
}

impl NonBlock for std::net::TcpStream {
    fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        std::net::TcpStream::set_nonblocking(self, nonblocking)
    }
    fn shutdown(&self) -> io::Result<()> {
        std::net::TcpStream::shutdown(self, std::net::Shutdown::Both)
    }
}

impl NonBlock for rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream> {
    fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        self.sock.set_nonblocking(nonblocking)
    }
    fn shutdown(&self) -> io::Result<()> {
        self.sock.shutdown(std::net::Shutdown::Both)
    }
}

impl NonBlock for rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream> {
    fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        self.sock.set_nonblocking(nonblocking)
    }
    fn shutdown(&self) -> io::Result<()> {
        self.sock.shutdown(std::net::Shutdown::Both)
    }
}

/// Move the first `n` queued bytes into `buf`.
fn take_pending(pending: &mut VecDeque<u8>, buf: &mut tokio::io::ReadBuf<'_>, n: usize) {
    let (front, back) = pending.as_slices();
    let head = n.min(front.len());
    buf.put_slice(&front[..head]);
    buf.put_slice(&back[..n - head]);
    pending.drain(..n);
}

pub struct BlockingIo<S> {
    _marker: std::marker::PhantomData<S>,
    ops: Sender<Op>,
    read_rx: Receiver<io::Result<Vec<u8>>>,
    read_waker: Arc<Mutex<Option<Waker>>>,
    write_slot: Arc<Mutex<Option<(Receiver<io::Result<usize>>, Waker)>>>,
    flush_slot: Arc<Mutex<Option<(Receiver<io::Result<()>>, Waker)>>>,
    pending: VecDeque<u8>,
}

impl<S: NonBlock + Send + 'static> BlockingIo<S> {
    /// Wrap `stream`; spawns the background IO thread.
    pub fn new(stream: S) -> BlockingIo<S> {
        Self::with_dispatch(stream, Default::default())
    }

    pub(crate) fn with_dispatch(stream: S, dispatch: crate::client::hsts::Dispatch) -> BlockingIo<S> {
        let (op_tx, op_rx) = channel::<Op>();
        let (read_tx, read_rx) = channel::<io::Result<Vec<u8>>>();
        let read_waker: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
        let write_slot: Arc<Mutex<Option<(Receiver<io::Result<usize>>, Waker)>>> =
            Arc::new(Mutex::new(None));
        let flush_slot: Arc<Mutex<Option<(Receiver<io::Result<()>>, Waker)>>> =
            Arc::new(Mutex::new(None));

        let rw = read_waker.clone();
        let ws = write_slot.clone();
        let fs = flush_slot.clone();
        std::thread::spawn(move || {
            let mut stream = stream;
            let _ = stream.set_nonblocking(true);
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                // service pending write/flush ops first
                loop {
                    match op_rx.try_recv() {
                        Ok(Op::Write(data, resp)) => {
                            // The h2 sender only queues frames. Serialize each
                            // plaintext write with HSTS changes at the socket.
                            let r = dispatch.check().and_then(|_permit| {
                                stream.write_all(&data)?;
                                stream.flush()?;
                                Ok(data.len())
                            });
                            let _ = resp.send(r);
                            // wake without clearing: the client still needs the rx
                            if let Some((_, w)) = ws.lock().unwrap().as_ref() {
                                w.wake_by_ref();
                            }
                        }
                        Ok(Op::Flush(resp)) => {
                            let r = stream.flush();
                            let _ = resp.send(r);
                            if let Some((_, w)) = fs.lock().unwrap().as_ref() {
                                w.wake_by_ref();
                            }
                        }
                        Ok(Op::Shutdown) => {
                            let _ = stream.shutdown();
                            return;
                        }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => return,
                    }
                }
                match stream.read(&mut buf) {
                    Ok(0) => {
                        let _ = read_tx.send(Ok(Vec::new())); // EOF
                        if let Some(w) = rw.lock().unwrap().take() {
                            w.wake();
                        }
                        return;
                    }
                    Ok(n) => {
                        if read_tx.send(Ok(buf[..n].to_vec())).is_err() {
                            return;
                        }
                        if let Some(w) = rw.lock().unwrap().take() {
                            w.wake();
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        // nonblocking poll: service ops, brief sleep, retry
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) => {
                        let _ = read_tx.send(Err(e));
                        if let Some(w) = rw.lock().unwrap().take() {
                            w.wake();
                        }
                        return;
                    }
                }
            }
        });

        BlockingIo {
            _marker: std::marker::PhantomData,
            ops: op_tx,
            read_rx,
            read_waker,
            write_slot,
            flush_slot,
            pending: VecDeque::new(),
        }
    }
}

impl<S> Unpin for BlockingIo<S> {}

impl<S: NonBlock + Send + 'static> tokio::io::AsyncRead for BlockingIo<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if !self.pending.is_empty() {
            let n = self.pending.len().min(buf.remaining());
            take_pending(&mut self.pending, buf, n);
            return Poll::Ready(Ok(()));
        }
        match self.read_rx.try_recv() {
            Ok(Ok(data)) => {
                if data.is_empty() {
                    return Poll::Ready(Ok(())); // EOF
                }
                self.pending.extend(data);
                let n = self.pending.len().min(buf.remaining());
                take_pending(&mut self.pending, buf, n);
                Poll::Ready(Ok(()))
            }
            Ok(Err(e)) => Poll::Ready(Err(e)),
            Err(TryRecvError::Empty) => {
                *self.read_waker.lock().unwrap() = Some(cx.waker().clone());
                // Re-check after registering the waker: the IO thread may have
                // delivered data between the first try_recv and the store, in
                // which case its wake was lost — without this re-check we could
                // hang with data already queued.
                match self.read_rx.try_recv() {
                    Ok(Ok(data)) => {
                        if data.is_empty() {
                            return Poll::Ready(Ok(())); // EOF
                        }
                        self.pending.extend(data);
                        let n = self.pending.len().min(buf.remaining());
                        take_pending(&mut self.pending, buf, n);
                        Poll::Ready(Ok(()))
                    }
                    Ok(Err(e)) => Poll::Ready(Err(e)),
                    Err(TryRecvError::Empty) => Poll::Pending,
                    Err(TryRecvError::Disconnected) => Poll::Ready(Ok(())),
                }
            }
            Err(TryRecvError::Disconnected) => Poll::Ready(Ok(())),
        }
    }
}

impl<S: NonBlock + Send + 'static> tokio::io::AsyncWrite for BlockingIo<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        // only one outstanding write op
        let mut slot = self.write_slot.lock().unwrap();
        if slot.is_none() {
            let (tx, rx) = channel();
            if self.ops.send(Op::Write(buf.to_vec(), tx)).is_err() {
                return Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, "io thread gone")));
            }
            *slot = Some((rx, cx.waker().clone()));
            return Poll::Pending;
        }
        let (rx, waker) = slot.as_mut().unwrap();
        *waker = cx.waker().clone();
        match rx.try_recv() {
            Ok(res) => {
                *slot = None;
                Poll::Ready(res)
            }
            Err(TryRecvError::Empty) => {
                // Re-check after refreshing the waker to close the lost-wake
                // race with the IO thread (see poll_read).
                match rx.try_recv() {
                    Ok(res) => {
                        *slot = None;
                        Poll::Ready(res)
                    }
                    Err(TryRecvError::Empty) => Poll::Pending,
                    Err(TryRecvError::Disconnected) => {
                        *slot = None;
                        Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, "io thread gone")))
                    }
                }
            }
            Err(TryRecvError::Disconnected) => {
                *slot = None;
                Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, "io thread gone")))
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut slot = self.flush_slot.lock().unwrap();
        if slot.is_none() {
            let (tx, rx) = channel();
            if self.ops.send(Op::Flush(tx)).is_err() {
                return Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, "io thread gone")));
            }
            *slot = Some((rx, cx.waker().clone()));
            return Poll::Pending;
        }
        let (rx, waker) = slot.as_mut().unwrap();
        *waker = cx.waker().clone();
        match rx.try_recv() {
            Ok(res) => {
                *slot = None;
                Poll::Ready(res)
            }
            Err(TryRecvError::Empty) => match rx.try_recv() {
                Ok(res) => {
                    *slot = None;
                    Poll::Ready(res)
                }
                Err(TryRecvError::Empty) => Poll::Pending,
                Err(TryRecvError::Disconnected) => {
                    *slot = None;
                    Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, "io thread gone")))
                }
            },
            Err(TryRecvError::Disconnected) => {
                *slot = None;
                Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, "io thread gone")))
            }
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let _ = self.ops.send(Op::Shutdown);
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWrite;

    struct PausedSocket {
        resume: Receiver<()>,
        bytes: Arc<Mutex<Vec<u8>>>,
    }

    impl NonBlock for PausedSocket {
        fn set_nonblocking(&self, _: bool) -> io::Result<()> {
            self.resume.recv_timeout(Duration::from_secs(10)).unwrap();
            Ok(())
        }

        fn shutdown(&self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Read for PausedSocket {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::WouldBlock.into())
        }
    }

    impl Write for PausedSocket {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.bytes.lock().unwrap().write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn queued_cleartext_frames_recheck_hsts_on_the_io_thread() {
        let (resume, wait) = channel();
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let store = Arc::new(donnatella_storage::Store::in_memory().unwrap());
        let client = crate::Client { transport_store: Some(store.clone()), ..Default::default() };
        let url = crate::Url::parse("http://example.org/").unwrap();
        let socket = PausedSocket { resume: wait, bytes: bytes.clone() };
        let mut io = BlockingIo::with_dispatch(socket, client.dispatch(&url));
        let waker = futures::task::noop_waker();
        let mut cx = Context::from_waker(&waker);
        assert!(Pin::new(&mut io).poll_write(&mut cx, b"frame").is_pending());
        store.set_hsts("example.org", 60, true).unwrap();
        resume.send(()).unwrap();
        let result = futures::executor::block_on(std::future::poll_fn(|cx| {
            Pin::new(&mut io).poll_write(cx, b"frame")
        }));
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert!(bytes.lock().unwrap().is_empty());
    }
}
