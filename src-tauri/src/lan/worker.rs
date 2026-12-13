use super::*;
use link::Endpoint;
use std::net::TcpStream;

struct Session {
    core: Arc<Core>,
    stop: Arc<AtomicBool>,
    profile: Profile,
    storage_failed: AtomicBool,
}

impl Session {
    fn live(&self) -> io::Result<MutexGuard<'_, State>> {
        let state = self.core.state();
        if self.stop.load(Ordering::Acquire)
            || matches!(state.view.phase, "stopping" | "stopped" | "error")
        {
            return Err(ErrorKind::Interrupted.into());
        }
        Ok(state)
    }

    fn mail<T>(&self, call: impl FnOnce(&dyn Mailbox, &str) -> io::Result<T>) -> io::Result<T> {
        if self.live()?.active.as_deref() != Some(&self.profile.pair) {
            return Err(ErrorKind::Interrupted.into());
        }
        let result = call(self.core.mailbox.as_ref(), &self.profile.pair);
        self.storage_failed.store(result.is_err(), Ordering::Release);
        result
    }

    fn stream(&self) -> io::Result<TcpStream> {
        let listen = self.profile.role == Role::Listen;
        let paired = self.profile.mode == Mode::Active;
        network::open(self.profile.address, listen, self.core.test, paired, &self.stop, || {
            if let Ok(mut state) = self.live() {
                state.view.phase = "listening";
            }
        })
    }
}

impl Endpoint for Session {
    fn check_code(&self, _peer: [u8; 32], code: &str) -> io::Result<bool> {
        let mut state = self.live()?;
        if state.view.code.as_deref() != Some(code) {
            state.set("verifying", None);
            state.view.code = Some(code.to_owned());
            state.expires = Some(Instant::now() + link::PAIR_TIMEOUT);
        }
        Ok(state.view.local_confirmed)
    }

    fn peer_confirmed(&self, confirmed: bool) -> io::Result<()> {
        self.live()?.view.peer_confirmed = confirmed;
        Ok(())
    }

    fn bind(&self, peer: [u8; 32]) -> io::Result<()> {
        {
            let mut state = self.live()?;
            if !state.view.local_confirmed || !state.view.peer_confirmed {
                return Err(ErrorKind::PermissionDenied.into());
            }
            state.view.phase = "binding";
            state.view.code = None;
            state.expires = None;
        }
        let mut pending = self.profile.clone();
        pending.peer = peer;
        self.core.save(Some(pending))?;
        self.live()?.view.paired = true;
        Ok(())
    }

    fn connected(&self) -> io::Result<()> {
        if self.profile.mode == Mode::Pending {
            let mut profile = self.core.device().ok_or(ErrorKind::NotConnected)?;
            drop(self.live()?);
            self.core.storage(self.core.mailbox.activate(&profile.pair, true))?;
            profile.mode = Mode::Active;
            if let Err(error) = self.core.save(Some(profile)) {
                let _ = self.core.mailbox.activate(&self.profile.pair, false);
                return Err(error);
            }
        }
        let mut state = self.live()?;
        state.active = Some(self.profile.pair.clone());
        state.set("connected", None);
        Ok(())
    }

    fn next(&self) -> io::Result<Option<Envelope>> {
        self.mail(|mailbox, pair| mailbox.next(pair))
    }

    fn accept(&self, msg: Envelope) -> io::Result<()> {
        self.mail(|mailbox, pair| mailbox.accept(pair, msg))
    }

    fn ack(&self, seq: u64) -> io::Result<()> {
        self.mail(|mailbox, pair| mailbox.ack(pair, seq))
    }
}

pub(super) fn run(
    core: Arc<Core>, stop: Arc<AtomicBool>, role: Role,
    address: SocketAddrV4, saved: Option<Profile>,
) {
    let profile = match saved {
        Some(device) => device,
        None => {
            let Ok(private) = transport::generate_private_key() else {
                core.fail("identity");
                return;
            };
            Profile {
                role, address, pair: uuid::Uuid::new_v4().simple().to_string(),
                private, peer: [0; 32], mode: Mode::Pending,
            }
        }
    };
    let mut session = Session { core, stop, profile, storage_failed: AtomicBool::new(false) };
    let mut delay = Duration::from_secs(1);
    while !session.stop.load(Ordering::Acquire) {
        let (opened, failure) = match session.stream() {
            Ok(socket) => {
                let pin = (session.profile.mode == Mode::Active).then_some(&session.profile.peer);
                let result = link::run(socket, role == Role::Connect, &session.profile.private,
                    pin, &session.stop, &session);
                (true, result.err().map(|err| err.kind()))
            }
            Err(error) => (false, Some(error.kind())),
        };
        let mut state = match session.live() {
            Ok(state) => state,
            Err(_) => return,
        };
        let category = match failure {
            _ if session.storage_failed.swap(false, Ordering::AcqRel) => "storage",
            Some(ErrorKind::TimedOut) => "timeout",
            Some(ErrorKind::AddrNotAvailable) => "address",
            _ if !opened && role == Role::Listen => "listen",
            _ if !opened => "connect",
            Some(ErrorKind::PermissionDenied) => "identity",
            Some(ErrorKind::InvalidData | ErrorKind::InvalidInput) => "protocol",
            _ => "disconnected",
        };
        if state.active.is_none() {
            let error = if state.view.paired { "binding" } else { category };
            state.set("error", Some(error));
            return;
        }
        if state.view.phase == "connected" {
            delay = Duration::from_secs(1);
        }
        state.set("reconnecting", Some(category));
        drop(state);
        // A newly bound connection now uses the same pinned path as startup.
        if session.profile.mode == Mode::Pending {
            let Some(profile) = session.core.device() else {
                session.core.fail("config");
                return;
            };
            session.profile = profile;
        }
        thread::park_timeout(delay);
        delay = (delay * 2).min(Duration::from_secs(16));
    }
}
