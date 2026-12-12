//! The SDK concurrently dispatches requests and queues completed responses.
//! Limit admission before handlers materialize snapshots, through the final flush.
use rmcp::{
    RoleServer,
    model::{ClientJsonRpcMessage, ClientNotification, RequestId, ServerJsonRpcMessage},
    transport::{Transport, async_rw::AsyncRwTransport},
};
use std::{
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
    time::{Sleep, sleep},
};

enum Phase {
    Idle,
    Running(RequestId),
    Flushing(oneshot::Receiver<()>),
}

pub struct Stdio {
    inner: AsyncRwTransport<RoleServer, Stdin, Output>,
    phase: Phase,
    next: Option<ClientJsonRpcMessage>,
}

impl Stdio {
    pub fn new(incomplete: Arc<AtomicBool>) -> Self {
        let (input, stdout) = rmcp::transport::stdio();
        let output = Output {
            stdout,
            deadline: None,
            incomplete,
        };
        Self {
            inner: AsyncRwTransport::new(input, output).with_max_line_length(64 * 1024),
            phase: Phase::Idle,
            next: None,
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
        let message = match self.next.take() {
            Some(message) => message,
            None => self.inner.receive().await?,
        };
        match &message {
            ClientJsonRpcMessage::Request(req) => {
                if matches!(self.phase, Phase::Running(_)) {
                    // rmcp polls receive in select! and drops it before calling send.
                    // Retain at most one request across those cancelled polls.
                    self.next = Some(message);
                    return pending().await;
                }
                self.phase = Phase::Running(req.id.clone());
            }
            ClientJsonRpcMessage::Notification(note) => {
                // rmcp drops the response of a cancelled handler; there will be no send.
                if let ClientNotification::CancelledNotification(cancel) = &note.notification
                    && let Phase::Running(id) = &self.phase
                    && cancel.params.request_id.as_ref() == Some(id)
                {
                    self.phase = Phase::Idle;
                }
            }
            _ => {}
        }
        Some(message)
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
        self.inner.close().await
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
