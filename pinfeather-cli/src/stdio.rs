//! The SDK concurrently dispatches requests and queues completed responses.
//! Limit admission before handlers materialize snapshots, through the final flush.
use rmcp::{
    RoleServer,
    model::{ClientJsonRpcMessage, ClientNotification, RequestId, ServerJsonRpcMessage},
    transport::{Transport, async_rw::AsyncRwTransport},
};
use std::{
    collections::VecDeque,
    future::pending,
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncWrite, Stdin, Stdout},
    sync::oneshot,
    time::{Instant, Sleep, sleep},
};

// Only parsed requests can queue. A snapshot is built for the active request only.
const MAX_QUEUED: usize = 8;

enum Phase {
    Idle,
    Running(RequestId),
    Flushing(oneshot::Receiver<()>),
}

pub struct Stdio {
    inner: AsyncRwTransport<RoleServer, Stdin, Output>,
    phase: Phase,
    queue: VecDeque<ClientJsonRpcMessage>,
    deadline: Option<oneshot::Sender<Instant>>,
    incomplete: Arc<AtomicBool>,
}

impl Stdio {
    pub fn new(incomplete: Arc<AtomicBool>, deadline: oneshot::Sender<Instant>) -> Self {
        let (input, stdout) = rmcp::transport::stdio();
        let output = Output {
            stdout,
            deadline: None,
            incomplete: incomplete.clone(),
        };
        Self {
            inner: AsyncRwTransport::new(input, output).with_max_line_length(64 * 1024),
            phase: Phase::Idle,
            queue: VecDeque::new(),
            deadline: Some(deadline),
            incomplete,
        }
    }
}

impl Transport<RoleServer> for Stdio {
    type Error = io::Error;

    async fn receive(&mut self) -> Option<ClientJsonRpcMessage> {
        if let Phase::Flushing(done) = &mut self.phase {
            // A failed write abandons the stream. Never append after a partial frame.
            done.await.ok()?;
            self.phase = Phase::Idle;
        }
        loop {
            // Keep reading control notifications while the handler runs. rmcp drops
            // receive() on each select! turn, so both the queue and EOF live on self.
            let message = if matches!(self.phase, Phase::Idle) && !self.queue.is_empty() {
                self.queue.pop_front()?
            } else if self.deadline.is_none() {
                // Do not expose EOF to the SDK until the final response is flushed.
                if matches!(self.phase, Phase::Idle) {
                    return None;
                }
                return pending().await;
            } else if let Some(message) = self.inner.receive().await {
                message
            } else {
                // One budget for all remaining work, including the host's 5 s timeout.
                if let Some(sender) = self.deadline.take() {
                    let _ = sender.send(Instant::now() + Duration::from_secs(6));
                }
                continue;
            };
            match &message {
                ClientJsonRpcMessage::Request(req) => {
                    if let Phase::Running(id) = &self.phase {
                        let duplicate = id == &req.id || self.queue.iter().any(|message| {
                            matches!(message, ClientJsonRpcMessage::Request(next) if next.id == req.id)
                        });
                        if self.queue.len() == MAX_QUEUED || duplicate {
                            // Overload or ambiguous IDs: abort rather than hiding a
                            // cancellation behind the backlog or allocating more work.
                            self.incomplete.store(true, Ordering::Relaxed);
                            if let Some(sender) = self.deadline.take() {
                                let _ = sender.send(Instant::now());
                            }
                            return pending().await;
                        }
                        self.queue.push_back(message);
                        continue;
                    }
                    self.phase = Phase::Running(req.id.clone());
                }
                ClientJsonRpcMessage::Notification(note) => {
                    if let ClientNotification::CancelledNotification(cancel) = &note.notification
                        && let Some(cancelled) = &cancel.params.request_id
                    {
                        // The SDK drops a cancelled handler's response. A queued
                        // request has not reached the SDK yet, so remove it here.
                        if matches!(&self.phase, Phase::Running(id) if id == cancelled) {
                            self.phase = Phase::Idle;
                        } else {
                            self.queue.retain(|message| {
                                !matches!(message, ClientJsonRpcMessage::Request(req) if &req.id == cancelled)
                            });
                        }
                    }
                }
                _ => {}
            }
            return Some(message);
        }
    }

    fn send(
        &mut self,
        message: ServerJsonRpcMessage,
    ) -> impl Future<Output = io::Result<()>> + Send + 'static {
        let (ack, done) = oneshot::channel();
        // This read-only service initiates no outbound requests or notifications.
        self.phase = Phase::Flushing(done);
        let send = self.inner.send(message);
        async move {
            send.await?;
            let _ = ack.send(());
            Ok(())
        }
    }

    async fn close(&mut self) -> io::Result<()> {
        let result = self.inner.close().await;
        if !matches!(self.phase, Phase::Idle) || !self.queue.is_empty() || result.is_err() {
            self.incomplete.store(true, Ordering::Relaxed);
        }
        result
    }
}

// Bound the whole frame, including protocol errors written internally by the SDK
// from receive(). A slow trickle must not reset the timer on each partial write.
struct Output {
    stdout: Stdout,
    deadline: Option<Pin<Box<Sleep>>>,
    incomplete: Arc<AtomicBool>,
}

impl Output {
    fn check(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        let timer = self.deadline.get_or_insert_with(|| {
            // rmcp treats a failed send as transport closure. Keep the CLI exit
            // status distinct from clean EOF, including an aborted final flush.
            self.incomplete.store(true, Ordering::Relaxed);
            Box::pin(sleep(Duration::from_secs(5)))
        });
        if timer.as_mut().poll(cx).is_ready() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}

impl AsyncWrite for Output {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.check(cx)?;
        Pin::new(&mut self.stdout).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check(cx)?;
        let result = Pin::new(&mut self.stdout).poll_flush(cx);
        if matches!(result, Poll::Ready(Ok(()))) {
            self.deadline = None;
            self.incomplete.store(false, Ordering::Relaxed);
        }
        result
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_flush(cx)
    }
}
