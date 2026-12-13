use super::*;
use link::Endpoint;
use std::cell::Cell;
use std::net::TcpStream;

struct Session {
    core: Arc<Core>,
    stop: Arc<AtomicBool>,
    profile: Profile,
    storage_failed: Cell<bool>,
    connected_at: Cell<Option<Instant>>,
    advanced: Cell<bool>,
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
        self.storage_failed.set(result.is_err());
        result
    }

    fn stream(&self) -> io::Result<TcpStream> {
        let listen = self.profile.role == Role::Listen;
        let paired = self.profile.peer != [0; 32];
        network::open(self.profile.address, listen, self.core.test, paired, &self.stop, || {
            if let Ok(mut state) = self.live() {
                if !paired || state.active.is_some() {
                    state.view.phase = "listening";
                }
            }
        })
    }

    // Lost confirmation records can replay both steps on a pinned connection.
    // Never downgrade an already active device or promote a revoked device.
    fn promote(&self, to: Mode) -> io::Result<()> {
        drop(self.live()?);
        let mut vault = self.core.vault.lock().unwrap();
        // Serialize the stop check with the write. A late worker cannot
        // overwrite a pause persisted by the controller after a join timeout.
        if self.stop.load(Ordering::Acquire) {
            return Err(ErrorKind::Interrupted.into());
        }
        let mut profile = vault.device.clone().ok_or(ErrorKind::NotConnected)?;
        match (profile.mode, to) {
            (Mode::Pending, Mode::Ready) | (Mode::Ready, Mode::Active) => {
                profile.mode = to;
                let saved = vault.save(Some(profile));
                drop(vault);
                saved.inspect_err(|_| self.core.fail("config"))
            }
            (Mode::Ready, Mode::Ready) | (Mode::Active, _) => Ok(()),
            _ => Err(ErrorKind::PermissionDenied.into()),
        }
    }
}

impl Endpoint for Session {
    fn check_code(&self, _peer: [u8; 32], code: &str) -> io::Result<bool> {
        let mut state = self.live()?;
        if state.view.code.as_deref() != Some(code) {
            state.view.ticket = ticket();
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
            state.view.ticket = ticket();
            state.view.code = None;
            state.expires = None;
        }
        let mut pending = self.profile.clone();
        pending.peer = peer;
        let saved = self.core.vault.lock().unwrap().save(Some(pending));
        if let Err(error) = saved {
            let empty = {
                let mut vault = self.core.vault.lock().unwrap();
                vault.reconcile(self.core.test).is_ok() && !vault.corrupt && vault.device.is_none()
            };
            if empty && matches!(self.core.mailbox.paired(), Ok(None)) {
                self.core.fail("binding");
            } else {
                self.core.fail("config");
            }
            return Err(error);
        }
        drop(self.live()?);
        self.core.storage(self.core.mailbox.bind(&self.profile.pair))?;
        let mut state = self.live()?;
        state.view.paired = true;
        state.view.ticket = ticket();
        Ok(())
    }

    fn activate(&self) -> io::Result<()> {
        if self.live()?.active.is_none() {
            let result = self.core.mailbox.activate(&self.profile.pair, true);
            self.storage_failed.set(result.is_err());
            result?;
            self.promote(Mode::Ready)?;
        }
        Ok(())
    }

    fn persist(&self) -> io::Result<()> {
        if self.live()?.active.is_none() {
            self.promote(Mode::Active)?;
        }
        Ok(())
    }

    fn publish(&self) -> io::Result<()> {
        if self.live()?.active.is_none() {
            let result = self.core.mailbox.publish(&self.profile.pair);
            self.storage_failed.set(result.is_err());
            result?;
        }
        Ok(())
    }

    fn connected(&self) -> io::Result<()> {
        let mut state = self.live()?;
        if state.active.is_none() {
            state.view.ticket = ticket();
        }
        state.active = Some(self.profile.pair.clone());
        state.set("connected", None);
        self.connected_at.set(Some(Instant::now()));
        Ok(())
    }

    fn progress(&self, blocked: bool, advanced: bool) -> io::Result<()> {
        self.live()?.view.error = blocked.then_some("storage");
        if advanced {
            self.advanced.set(true);
        }
        Ok(())
    }

    fn next(&self) -> io::Result<Option<PendingSend>> {
        self.mail(|mailbox, pair| mailbox.next(pair))
    }

    fn accept(&self, msg: Envelope) -> io::Result<ImportOutcome> {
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
    let mut session = Session {
        core, stop, profile, storage_failed: Cell::new(false),
        connected_at: Cell::new(None), advanced: Cell::new(false),
    };
    let mut delay = Duration::from_secs(1);
    while !session.stop.load(Ordering::Acquire) {
        let (opened, failure) = match session.stream() {
            Ok(socket) => {
                let pin = (session.profile.peer != [0; 32]).then_some(&session.profile.peer);
                let result = link::run(socket, role == Role::Connect, &session.profile.private,
                    pin, &session.stop, &session);
                (true, result.err().map(|err| err.kind()))
            }
            Err(error) => (false, Some(error.kind())),
        };
        if session.core.state().active.is_none() {
            session.core.mailbox.suspend();
        }
        let mut state = match session.live() {
            Ok(state) => state,
            Err(_) => return,
        };
        let category = match failure {
            _ if session.storage_failed.take() => "storage",
            Some(ErrorKind::TimedOut) => "timeout",
            Some(ErrorKind::AddrNotAvailable) => "address",
            _ if !opened && role == Role::Listen => "listen",
            _ if !opened => "connect",
            Some(ErrorKind::PermissionDenied) => "identity",
            Some(ErrorKind::InvalidData | ErrorKind::InvalidInput) => "protocol",
            _ => "disconnected",
        };
        if !state.view.paired {
            state.set("error", Some(category));
            return;
        }
        if state.active.is_none() {
            state.set("binding", Some(if category == "storage" { category } else { "binding" }));
        } else {
            state.set("reconnecting", Some(category));
        }
        drop(state);
        let stable = session.connected_at.take()
            .is_some_and(|start| start.elapsed() >= Duration::from_secs(30));
        if session.advanced.take() || stable {
            delay = Duration::from_secs(1);
        }
        // A newly bound connection now uses the same pinned path as startup.
        if session.profile.peer == [0; 32] {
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
