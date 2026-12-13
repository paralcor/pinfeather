use super::transport::{Channel, MAX_MESSAGE_BYTES};
use std::io::{self, ErrorKind};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(crate) struct Envelope {
    pub seq: u64,
    pub body: Vec<u8>,
}

// Local authorization travels with one selected head. It never crosses the wire.
pub(crate) struct PendingSend {
    pub(crate) envelope: Envelope,
    pub(crate) write: Box<super::transport::WriteGate>,
}

#[cfg(test)]
impl From<Envelope> for PendingSend {
    fn from(envelope: Envelope) -> Self {
        Self { envelope, write: Box::new(|attempt| attempt()) }
    }
}

pub(super) trait Endpoint {
    fn check_code(&self, peer: [u8; 32], code: &str) -> io::Result<bool>;
    fn peer_confirmed(&self, _confirmed: bool) -> io::Result<()> { Ok(()) }
    fn bind(&self, peer: [u8; 32]) -> io::Result<()>;
    fn activate(&self) -> io::Result<()>;
    fn persist(&self) -> io::Result<()>;
    fn publish(&self) -> io::Result<()>;
    fn connected(&self) -> io::Result<()>;
    fn progress(&self, blocked: bool, advanced: bool) -> io::Result<()>;
    fn next(&self) -> io::Result<Option<PendingSend>>;
    fn accept(&self, msg: Envelope) -> io::Result<()>;
    fn ack(&self, seq: u64) -> io::Result<()>;
}

const WAITING: u8 = 1;
const CONFIRMED: u8 = 2;
const BOUND: u8 = 3;
const IDLE: u8 = 4;
const DATA: u8 = 5;
const ACK: u8 = 6;
const READY: u8 = 7;
const COMMITTED: u8 = 8;
const REJECTED: u8 = 9;
const OPEN: u8 = 10;
const DEFERRED: u8 = 11;
const HEADER: usize = 9; // Record type and big-endian u64 sequence.
pub(crate) const MAX_BODY_BYTES: usize = MAX_MESSAGE_BYTES - HEADER;
pub(super) const PAIR_TIMEOUT: Duration = Duration::from_secs(120);
const IDLE_INTERVAL: Duration = Duration::from_millis(500);

fn active(stopped: &AtomicBool) -> io::Result<()> {
    if stopped.load(Ordering::Acquire) {
        return Err(ErrorKind::Interrupted.into());
    }
    Ok(())
}

fn wait_until(until: Instant, stopped: &AtomicBool) -> io::Result<()> {
    loop {
        active(stopped)?;
        let remaining = until.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        std::thread::sleep(remaining.min(Duration::from_millis(25)));
    }
}

fn status(
    channel: &mut Channel,
    local: u8,
    stopped: &AtomicBool,
    until: Instant,
) -> io::Result<u8> {
    channel.send_before(&[local], stopped, until)?;
    match channel.recv_before(stopped, until, 1)?.as_slice() {
        [remote] => Ok(*remote),
        _ => Err(ErrorKind::InvalidData.into()),
    }
}

// The pinned identity and queue reservation are created only after both
// users confirm this handshake. Completion is replayable on a pinned link.
fn pair(
    channel: &mut Channel,
    stopped: &AtomicBool,
    endpoint: &impl Endpoint,
    until: Instant,
) -> io::Result<()> {
    let peer = channel.peer_key();
    let code = channel.verification_code();
    loop {
        active(stopped)?;
        if Instant::now() >= until {
            return Err(ErrorKind::TimedOut.into());
        }
        let confirmed = endpoint.check_code(peer, &code)?;
        let local = if confirmed { CONFIRMED } else { WAITING };
        let remote = status(channel, local, stopped, until)?;
        active(stopped)?;
        endpoint.peer_confirmed(remote == CONFIRMED)?;
        match remote {
            CONFIRMED if confirmed => break,
            WAITING | CONFIRMED => wait_until(until.min(Instant::now() + IDLE_INTERVAL), stopped)?,
            _ => return Err(ErrorKind::InvalidData.into()),
        }
    }
    active(stopped)?;
    endpoint.bind(peer)
}

fn complete(
    channel: &mut Channel,
    stopped: &AtomicBool,
    endpoint: &impl Endpoint,
    until: Instant,
) -> io::Result<()> {
    // BOUND reserves the queue and pin. READY is durable preparation,
    // COMMITTED acknowledges the other's readiness. Neither grants admission.
    for phase in [BOUND, READY, COMMITTED, OPEN] {
        active(stopped)?;
        if phase == READY {
            endpoint.activate()?;
        }
        if status(channel, phase, stopped, until)? != phase {
            return Err(ErrorKind::InvalidData.into());
        }
    }
    // First-time activation requires a valid peer OPEN on this channel.
    // Only then is it safe for a restart to admit while the peer is offline.
    active(stopped)?;
    endpoint.persist()?;
    active(stopped)?;
    endpoint.publish()?;
    active(stopped)?;
    endpoint.connected()
}

#[derive(PartialEq, Eq)]
enum Turn {
    Idle,
    Advanced,
    Rejected,
}

fn header(kind: u8, seq: u64) -> io::Result<[u8; HEADER]> {
    if !(1..=i64::MAX as u64).contains(&seq) {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut bytes = [kind; HEADER];
    bytes[1..].copy_from_slice(&seq.to_be_bytes());
    Ok(bytes)
}

fn send_one(
    channel: &mut Channel,
    stopped: &AtomicBool,
    endpoint: &impl Endpoint,
) -> io::Result<Turn> {
    active(stopped)?;
    let pending = match endpoint.next() {
        Ok(Some(message)) => message,
        Ok(None) => {
            channel.send(&[IDLE], stopped)?;
            return Ok(Turn::Idle);
        }
        // The local queue failed before any DATA bytes were sent. Keep its
        // head and yield this turn, without masking cancellation or wire errors.
        Err(error) if matches!(error.kind(), ErrorKind::Other | ErrorKind::InvalidData
            | ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::StorageFull) => {
            active(stopped)?;
            channel.send(&[DEFERRED], stopped)?;
            return Ok(Turn::Rejected);
        }
        Err(error) => return Err(error),
    };
    active(stopped)?;
    let Envelope { seq, mut body } = pending.envelope;
    if body.len() > MAX_BODY_BYTES {
        return Err(ErrorKind::InvalidInput.into());
    }
    let prefix = header(DATA, seq)?;
    body.reserve_exact(HEADER);
    body.splice(..0, prefix);
    channel.send_data(&body, stopped, &pending.write)?;
    drop(body);

    // Leave the queue head intact on disconnect, failed ingestion or bogus ACK.
    let response = channel.recv_before(stopped, Instant::now() + Duration::from_secs(30), HEADER)?;
    if response == header(REJECTED, seq)? {
        return Ok(Turn::Rejected);
    }
    if response != header(ACK, seq)? {
        return Err(ErrorKind::InvalidData.into());
    }
    active(stopped)?;
    endpoint.ack(seq)?;
    Ok(Turn::Advanced)
}

fn receive_one(
    channel: &mut Channel,
    stopped: &AtomicBool,
    endpoint: &impl Endpoint,
) -> io::Result<Turn> {
    let mut body = channel.recv(stopped)?;
    if body == [IDLE] {
        return Ok(Turn::Idle);
    }
    if body == [DEFERRED] {
        return Ok(Turn::Rejected);
    }
    let [DATA, bytes @ ..] = body.as_slice() else {
        return Err(ErrorKind::InvalidData.into());
    };
    let seq = u64::from_be_bytes(*bytes.first_chunk().ok_or(ErrorKind::InvalidData)?);
    let reply = header(ACK, seq)?;
    body.drain(..HEADER);
    active(stopped)?;
    if endpoint.accept(Envelope { seq, body }).is_err() {
        active(stopped)?;
        channel.send(&header(REJECTED, seq)?, stopped)?;
        return Ok(Turn::Rejected);
    }
    channel.send(&reply, stopped)?;
    Ok(Turn::Advanced)
}

/// One TCP connection. Reconnection and the lifetime of endpoint storage
/// belong to the owner. The receiver must commit idempotently before returning.
pub(super) fn run(
    socket: TcpStream,
    initiator: bool,
    private_key: &[u8; 32],
    expected_peer: Option<&[u8; 32]>,
    stopped: &AtomicBool,
    endpoint: &impl Endpoint,
) -> io::Result<()> {
    let mut channel = Channel::handshake(socket, initiator, private_key, expected_peer, stopped)?;
    if expected_peer.is_none() {
        pair(&mut channel, stopped, endpoint, Instant::now() + PAIR_TIMEOUT)?;
    }
    complete(&mut channel, stopped, endpoint, Instant::now() + Duration::from_secs(30))?;

    // A refused head stays in place. Back off just this direction while the
    // opposite direction continues at its own rate, including under load.
    let mut retry = None;
    let mut delay = Duration::from_secs(1);
    let mut inbound_blocked = false;
    loop {
        let mut busy = false;
        for sending in [initiator, !initiator] {
            active(stopped)?;
            let turn = if sending && retry.is_some_and(|due| Instant::now() < due) {
                channel.send(&[DEFERRED], stopped)?;
                continue;
            } else if sending {
                send_one(&mut channel, stopped, endpoint)?
            } else {
                receive_one(&mut channel, stopped, endpoint)?
            };
            if sending {
                if turn == Turn::Rejected {
                    retry = Some(Instant::now() + delay);
                    delay = (delay * 2).min(Duration::from_secs(16));
                } else {
                    retry = None;
                    delay = Duration::from_secs(1);
                }
            } else {
                inbound_blocked = turn == Turn::Rejected;
            }
            active(stopped)?;
            endpoint.progress(inbound_blocked || retry.is_some(), turn == Turn::Advanced)?;
            busy |= turn == Turn::Advanced;
        }
        if !busy {
            wait_until(Instant::now() + IDLE_INTERVAL, stopped)?;
        }
    }
}

#[cfg(test)]
mod tests;
