//! Pinfeather LAN v2. Only the caller can authorize application data after
//! comparing the complete pairing code on both devices and exchanging approval.
use snow::resolvers::{CryptoResolver, DefaultResolver};
use snow::{Builder, TransportState};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(super) const MAX_MESSAGE_BYTES: usize = 32 * 1024 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const MESSAGE_TIMEOUT: Duration = Duration::from_secs(30);
const TAG: usize = 16;
const CHUNK: usize = u16::MAX as usize - TAG;

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

fn noise_error(_: snow::Error) -> io::Error {
    invalid()
}

pub(super) fn generate_private_key() -> io::Result<[u8; 32]> {
    let mut key = [0; 32];
    DefaultResolver
        .resolve_rng()
        .ok_or_else(invalid)?
        .try_fill_bytes(&mut key)
        .map_err(noise_error)?;
    Ok(key)
}

// Snow's default X25519 resolver returns the raw shared secret even for
// low-order points. Probe with a public scalar before accepting either peer key.
fn check_public_key(key: &[u8; 32]) -> io::Result<()> {
    let mut probe = DefaultResolver
        .resolve_dh(&snow::params::DHChoice::Curve25519)
        .ok_or_else(invalid)?;
    probe.set(&[9; 32]);
    let mut result = [0; 32];
    probe.dh(key, &mut result).map_err(noise_error)?;
    if result == [0; 32] {
        return Err(invalid());
    }
    Ok(())
}

// One budget for the entire operation, including partial I/O and all chunks.
// Nonblocking sockets let us cancel stalled writes without retrying a send
// after a Windows socket timeout with an unknown number of bytes transferred.
pub(super) type WriteGate = dyn Fn(&mut dyn FnMut() -> io::Result<usize>) -> io::Result<usize> + Send;

struct Deadline<'a> {
    end: Instant,
    stopped: &'a AtomicBool,
}

impl<'a> Deadline<'a> {
    fn new(stopped: &'a AtomicBool, timeout: Duration) -> Self {
        Self { end: Instant::now() + timeout, stopped }
    }

    fn check(&self) -> io::Result<()> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(ErrorKind::Interrupted.into());
        }
        if Instant::now() >= self.end {
            return Err(ErrorKind::TimedOut.into());
        }
        Ok(())
    }

    fn retry(&self, mut operation: impl FnMut() -> io::Result<usize>) -> io::Result<usize> {
        loop {
            self.check()?;
            match operation() {
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                result => return result,
            }
        }
    }

    fn read(&self, mut socket: &TcpStream, mut bytes: &mut [u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            let n = self.retry(|| socket.read(bytes))?;
            if n == 0 {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            bytes = &mut bytes[n..];
        }
        Ok(())
    }

    fn write(&self, socket: &TcpStream, bytes: &[u8]) -> io::Result<()> {
        self.write_checked(socket, bytes, &|write| write())
    }

    fn write_checked(&self, mut socket: &TcpStream, mut bytes: &[u8], gate: &WriteGate) -> io::Result<()> {
        while !bytes.is_empty() {
            // No lock around encryption, backpressure waits or the next chunk.
            let n = self.retry(|| gate(&mut || {
                self.check()?;
                socket.write(bytes)
            }))?;
            if n == 0 {
                return Err(ErrorKind::WriteZero.into());
            }
            bytes = &bytes[n..];
        }
        Ok(())
    }
}

pub(super) struct Channel {
    socket: TcpStream,
    session: Option<TransportState>,
    peer: [u8; 32],
    code: [u8; 16],
}

impl Channel {
    pub(super) fn handshake(
        socket: TcpStream,
        initiator: bool,
        private_key: &[u8; 32],
        expected_peer: Option<&[u8; 32]>,
        stopped: &AtomicBool,
    ) -> io::Result<Self> {
        let deadline = Deadline::new(stopped, HANDSHAKE_TIMEOUT);
        deadline.check()?;
        socket.set_nonblocking(true)?;
        socket.set_nodelay(true)?;
        let prologue: &[u8] = match expected_peer {
            None => b"Pinfeather/LAN/2/pair",
            Some(_) => b"Pinfeather/LAN/2/reconnect",
        };
        let params = "Noise_XX_25519_ChaChaPoly_SHA256".parse().map_err(noise_error)?;
        let builder = Builder::new(params)
            .local_private_key(private_key)
            .and_then(|builder| builder.prologue(prologue))
            .map_err(noise_error)?;
        let mut state = if initiator {
            builder.build_initiator()
        } else {
            builder.build_responder()
        }.map_err(noise_error)?;

        // XX with empty payloads has fixed wire lengths (e, e+s, s).
        // Check the responder's static key before releasing the third flight.
        let mut buffer = [0; 96];
        let mut peer = None;
        for (index, length) in [32, 96, 64].into_iter().enumerate() {
            if state.is_my_turn() {
                let n = state.write_message(&[], &mut buffer).map_err(noise_error)?;
                if n != length {
                    return Err(invalid());
                }
                deadline.write(&socket, &buffer[..n])?;
            } else {
                deadline.read(&socket, &mut buffer[..length])?;
                if index < 2 {
                    check_public_key(buffer.first_chunk().ok_or_else(invalid)?)?;
                }
                state.read_message(&buffer[..length], &mut []).map_err(noise_error)?;
                if let Some(remote) = state.get_remote_static() {
                    let key: [u8; 32] = remote.try_into().map_err(|_| invalid())?;
                    check_public_key(&key)?;
                    if expected_peer.is_some_and(|expected| expected != &key) {
                        return Err(ErrorKind::PermissionDenied.into());
                    }
                    peer = Some(key);
                }
            }
        }
        let peer = peer.ok_or_else(invalid)?;
        let code = *state.get_handshake_hash().first_chunk().ok_or_else(invalid)?;
        let mut session = state.into_transport_mode().map_err(noise_error)?;
        // Prove the responder also accepted flight 3. This empty authenticated
        // record does not convey human approval.
        let mut ready = [0; TAG];
        if initiator {
            deadline.read(&socket, &mut ready)?;
            session.read_message(&ready, &mut []).map_err(noise_error)?;
        } else {
            session.write_message(&[], &mut ready).map_err(noise_error)?;
            deadline.write(&socket, &ready)?;
        }
        deadline.check()?;
        Ok(Self { socket, session: Some(session), peer, code })
    }

    pub(super) fn peer_key(&self) -> [u8; 32] {
        self.peer
    }

    pub(super) fn verification_code(&self) -> String {
        self.code.chunks_exact(2)
            .map(|group| format!("{:02X}{:02X}", group[0], group[1]))
            .collect::<Vec<_>>().join("-")
    }

    // A partial record, bad tag, timeout or cancellation permanently closes
    // the stream. Never resume with ambiguous framing or nonce positions.
    fn transfer<T>(
        &mut self,
        stopped: &AtomicBool,
        until: Instant,
        operation: impl FnOnce(&mut TransportState, &TcpStream, &Deadline) -> io::Result<T>,
    ) -> io::Result<T> {
        let session = self.session.as_mut().ok_or(ErrorKind::NotConnected)?;
        let deadline = Deadline { end: until.min(Instant::now() + MESSAGE_TIMEOUT), stopped };
        let result = operation(session, &self.socket, &deadline)
            .and_then(|value| deadline.check().map(|_| value));
        if result.is_err() {
            self.session = None;
            let _ = self.socket.shutdown(Shutdown::Both);
        }
        result
    }

    // The encrypted u32 length determines every subsequent record size.
    // Snow's ordered transport nonces bind the header and chunks to this stream.
    pub(super) fn send(&mut self, bytes: &[u8], stopped: &AtomicBool) -> io::Result<()> {
        self.send_before(bytes, stopped, Instant::now() + MESSAGE_TIMEOUT)
    }

    pub(super) fn send_before(
        &mut self,
        bytes: &[u8],
        stopped: &AtomicBool,
        until: Instant,
    ) -> io::Result<()> {
        self.send_checked(bytes, stopped, until, &|write| write())
    }

    pub(super) fn send_data(
        &mut self, bytes: &[u8], stopped: &AtomicBool, gate: &WriteGate,
    ) -> io::Result<()> {
        self.send_checked(bytes, stopped, Instant::now() + MESSAGE_TIMEOUT, gate)
    }

    fn send_checked(
        &mut self, bytes: &[u8], stopped: &AtomicBool, until: Instant, gate: &WriteGate,
    ) -> io::Result<()> {
        self.transfer(stopped, until, |session, socket, deadline| {
            if bytes.len() > MAX_MESSAGE_BYTES {
                return Err(ErrorKind::InvalidInput.into());
            }
            let length = (bytes.len() as u32).to_be_bytes();
            let mut wire = vec![0; bytes.len().clamp(4, CHUNK) + TAG];
            for part in std::iter::once(length.as_slice()).chain(bytes.chunks(CHUNK)) {
                deadline.check()?;
                let n = session.write_message(part, &mut wire).map_err(noise_error)?;
                deadline.write_checked(socket, &wire[..n], gate)?;
            }
            Ok(())
        })
    }

    pub(super) fn recv(&mut self, stopped: &AtomicBool) -> io::Result<Vec<u8>> {
        self.recv_before(stopped, Instant::now() + MESSAGE_TIMEOUT, MAX_MESSAGE_BYTES)
    }

    pub(super) fn recv_before(
        &mut self,
        stopped: &AtomicBool,
        until: Instant,
        limit: usize,
    ) -> io::Result<Vec<u8>> {
        self.transfer(stopped, until, |session, socket, deadline| {
            let mut header = [0; 4 + TAG];
            deadline.read(socket, &mut header)?;
            let mut length = [0; 4];
            session.read_message(&header, &mut length).map_err(noise_error)?;
            let size = u32::from_be_bytes(length) as usize;
            if size > limit.min(MAX_MESSAGE_BYTES) {
                return Err(invalid());
            }
            let mut bytes = vec![0; size];
            let mut wire = vec![0; size.min(CHUNK) + TAG];
            for part in bytes.chunks_mut(CHUNK) {
                let record = &mut wire[..part.len() + TAG];
                deadline.read(socket, record)?;
                session.read_message(record, part).map_err(noise_error)?;
            }
            Ok(bytes)
        })
    }
}

#[cfg(test)]
mod tests;
