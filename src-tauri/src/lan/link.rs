use super::transport::{Channel, MAX_MESSAGE_BYTES};
use std::io::{self, ErrorKind};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(crate) struct Envelope {
    pub seq: u64,
    pub body: Vec<u8>,
}

pub(super) trait Endpoint {
    fn check_code(&self, peer: [u8; 32], code: &str) -> io::Result<bool>;
    fn peer_confirmed(&self, _confirmed: bool) -> io::Result<()> { Ok(()) }
    fn bind(&self, peer: [u8; 32]) -> io::Result<()>;
    fn connected(&self) -> io::Result<()>;
    fn next(&self) -> io::Result<Option<Envelope>>;
    fn accept(&self, msg: Envelope) -> io::Result<()>;
    fn ack(&self, seq: u64) -> io::Result<()>;
}

const WAITING: u8 = 1;
const CONFIRMED: u8 = 2;
const BOUND: u8 = 3;
const IDLE: u8 = 4;
const DATA: u8 = 5;
const ACK: u8 = 6;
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

// Both devices exchange a decision for this handshake, then a separate
// persistence result. A failed bind has no success record or fallback path.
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
    endpoint.bind(peer)?;
    if status(channel, BOUND, stopped, until)? != BOUND {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(())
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
) -> io::Result<bool> {
    active(stopped)?;
    let Some(Envelope { seq, mut body }) = endpoint.next()? else {
        channel.send(&[IDLE], stopped)?;
        return Ok(false);
    };
    active(stopped)?;
    if body.len() > MAX_BODY_BYTES {
        return Err(ErrorKind::InvalidInput.into());
    }
    let prefix = header(DATA, seq)?;
    body.reserve_exact(HEADER);
    body.splice(..0, prefix);
    channel.send(&body, stopped)?;
    drop(body);

    // Leave the queue head intact on disconnect, failed ingestion or bogus ACK.
    let response = channel.recv_before(stopped, Instant::now() + Duration::from_secs(30), HEADER)?;
    if response != header(ACK, seq)? {
        return Err(ErrorKind::InvalidData.into());
    }
    active(stopped)?;
    endpoint.ack(seq)?;
    Ok(true)
}

fn receive_one(
    channel: &mut Channel,
    stopped: &AtomicBool,
    endpoint: &impl Endpoint,
) -> io::Result<bool> {
    let mut body = channel.recv(stopped)?;
    if body == [IDLE] {
        return Ok(false);
    }
    let [DATA, bytes @ ..] = body.as_slice() else {
        return Err(ErrorKind::InvalidData.into());
    };
    let seq = u64::from_be_bytes(*bytes.first_chunk().ok_or(ErrorKind::InvalidData)?);
    let reply = header(ACK, seq)?;
    body.drain(..HEADER);
    active(stopped)?;
    endpoint.accept(Envelope { seq, body })?;
    channel.send(&reply, stopped)?;
    Ok(true)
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
    active(stopped)?;
    endpoint.connected()?;

    // Alternate directions even under load. A turn without data needs no ACK.
    loop {
        let mut busy = false;
        for sending in [initiator, !initiator] {
            active(stopped)?;
            busy |= if sending {
                send_one(&mut channel, stopped, endpoint)?
            } else {
                receive_one(&mut channel, stopped, endpoint)?
            };
        }
        if !busy {
            wait_until(Instant::now() + IDLE_INTERVAL, stopped)?;
        }
    }
}

#[cfg(test)]
mod tests;
