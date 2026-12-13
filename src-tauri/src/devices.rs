//! Boundary between the LAN worker and the sole SQLite owner. Never call a
//! socket operation on the storage thread or hold a service lock across IPC.
use super::{finish_thread, materials, unavailable, HostRuntime, Query, SharedRuntime};
use crate::contracts::{ContractError, ContractResult, ErrorCode, JS_SAFE_INTEGER_MAX};
use crate::lan::{self, Action, Envelope, ImportOutcome, Mailbox, PendingSend, Service};
use crate::store::{transfer::{collection_fingerprint, is_collection, BlockedCollection, Queue, Received}, Store};
use std::{
    io,
    path::PathBuf,
    sync::{mpsc::{self, SyncSender}, Arc, Mutex, OnceLock},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Default)]
pub(super) struct Devices {
    service: Arc<OnceLock<Service>>,
    starter: Mutex<Option<JoinHandle<()>>>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    connection: lan::Status,
    local_addresses: Vec<String>,
    queue: Option<Queue>,
}

pub(super) enum Work {
    Paired,
    Bind(String),
    Activate(String, u64),
    Revoke(String),
    Stats(String),
    Inspect(String),
    Discard { pair: String, seq: u64, fingerprint: String },
    Next(String),
    Import(String, Envelope),
    Ack(String, u64),
    Send { pair: String, revision: String, collection: String },
}

pub(super) enum Reply {
    Ok,
    Pair(Option<String>),
    Stats(Queue),
    Inspected(Option<BlockedCollection>),
    EmptyLibraryOverflow,
    Outgoing(Option<PendingSend>),
}

struct Local {
    shared: Arc<SharedRuntime>,
    sender: SyncSender<Query>,
    material_gate: Arc<Mutex<Option<String>>>,
}

fn busy() -> ContractError {
    ContractError::new(ErrorCode::Busy, "device service busy")
}

fn changed() -> ContractError {
    ContractError::new(ErrorCode::TargetChanged, "device state changed")
}

fn status_error(error: io::Error) -> ContractError {
    match error.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => busy(),
        io::ErrorKind::PermissionDenied => changed(),
        io::ErrorKind::NotConnected => ContractError::new(ErrorCode::PermissionUnknown, "no active device"),
        io::ErrorKind::InvalidInput => ContractError::invalid_input("invalid device action"),
        io::ErrorKind::TimedOut => ContractError::new(ErrorCode::Timeout, "device transition timed out"),
        _ => unavailable(),
    }
}

fn storage_error(_: ContractError) -> io::Error {
    // No DB error text, path or material content may reach the wire.
    io::Error::other("local device storage unavailable")
}

fn submit(shared: &SharedRuntime, sender: &SyncSender<Query>, work: Work) -> ContractResult<Reply> {
    if shared.closing.closing() { return Err(busy()); }
    let deadline = Instant::now() + Duration::from_secs(5);
    let (tx, rx) = mpsc::sync_channel(1);
    sender.try_send(Query::Device(work, deadline, tx)).map_err(|_| busy())?;
    shared.wake.notify_all();
    rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| ContractError::new(ErrorCode::Timeout, "device storage receipt unavailable"))?
}

impl Local {
    fn submit(&self, work: Work) -> io::Result<Reply> {
        submit(&self.shared, &self.sender, work).map_err(storage_error)
    }

    fn block(&self) -> u64 {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active_device = None;
        state.prepared_device = None;
        state.device_epoch = state.device_epoch.wrapping_add(1);
        state.device_epoch
    }
}

impl Mailbox for Local {
    fn paired(&self) -> io::Result<Option<String>> {
        match self.submit(Work::Paired)? {
            Reply::Pair(pair) => Ok(pair),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    fn bind(&self, pair: &str) -> io::Result<()> {
        self.block();
        self.submit(Work::Bind(pair.to_owned())).map(|_| ())
    }

    fn suspend(&self) { self.block(); }

    fn activate(&self, pair: &str, active: bool) -> io::Result<()> {
        let epoch = self.block();
        if !active { return Ok(()); }
        let result = self.submit(Work::Activate(pair.to_owned(), epoch));
        if result.is_err() { self.block(); }
        result.map(|_| ())
    }

    fn publish(&self, pair: &str) -> io::Result<()> {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if self.shared.closing.closing() || state.prepared_device.as_deref() != Some(pair) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        state.prepared_device = None;
        state.resume_device(pair.to_owned());
        Ok(())
    }

    fn revoke(&self, pair: &str) -> io::Result<()> {
        self.block();
        self.submit(Work::Revoke(pair.to_owned())).map(|_| ())
    }

    fn next(&self, pair: &str) -> io::Result<Option<PendingSend>> {
        match self.submit(Work::Next(pair.to_owned()))? {
            Reply::Outgoing(message) => {
                #[cfg(all(test, feature = "test-fixtures"))]
                if message.is_some() {
                    let before_write = self.shared.before_device_write.lock().unwrap().take();
                    if let Some(hook) = before_write { hook(); }
                }
                Ok(message)
            }
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    fn accept(&self, pair: &str, msg: Envelope) -> io::Result<ImportOutcome> {
        let collection = is_collection(&msg.body);
        let guard = if collection {
            Some(self.material_gate.try_lock().map_err(|_| io::ErrorKind::WouldBlock)?)
        } else { None };
        let result = submit(&self.shared, &self.sender, Work::Import(pair.to_owned(), msg));
        // Imported collections have fresh identifiers, never replace a granted
        // collection. Treat a lost commit receipt conservatively as a change.
        let uncertain = matches!(&result, Err(e) if e.code == ErrorCode::Timeout);
        if collection && uncertain {
            self.shared.dynamic.clear();
            self.shared.sharing.revoke();
        }
        drop(guard);
        if collection && uncertain {
            if let Some(emit) = self.shared.transfer_events.get() { emit(None); }
        }
        match result.map_err(storage_error)? {
            Reply::EmptyLibraryOverflow => Ok(ImportOutcome::EmptyLibraryOverflow),
            Reply::Ok => Ok(ImportOutcome::Committed),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    fn ack(&self, pair: &str, seq: u64) -> io::Result<()> {
        self.submit(Work::Ack(pair.to_owned(), seq)).map(|_| ())
    }
}

pub(super) fn on_storage(shared: &SharedRuntime, store: &mut Option<Store>, work: Work,
    deadline: Instant) -> ContractResult<Reply> {
    let db = materials::storage(shared, store, deadline)?;
    let active = |pair: &str| -> ContractResult<()> {
        let state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if shared.closing.closing() || state.active_device.as_ref().is_none_or(|(id, _)| id != pair) {
            return Err(changed());
        }
        Ok(())
    };
    match work {
        Work::Paired => return db.device_pair().map(Reply::Pair),
        Work::Bind(pair) => db.bind_device(&pair)?,
        Work::Revoke(pair) => {
            db.revoke_device(&pair)?;
            shared.rejected_collection.lock().unwrap_or_else(|e| e.into_inner()).take();
        }
        Work::Activate(pair, epoch) => {
            if db.device_pair()?.as_deref() != Some(&pair) { return Err(changed()); }
            let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.device_epoch != epoch || shared.closing.closing() || Instant::now() >= deadline {
                return Err(changed());
            }
            state.prepared_device = Some(pair);
        }
        Work::Stats(pair) => return db.device_queue(&pair).map(Reply::Stats),
        Work::Inspect(pair) => {
            let rejected = shared.rejected_collection.lock().unwrap_or_else(|e| e.into_inner()).clone();
            return db.blocked_collection(&pair, rejected.as_deref()).map(Reply::Inspected);
        }
        Work::Discard { pair, seq, fingerprint } => {
            let mut rejected = shared.rejected_collection.lock().unwrap_or_else(|e| e.into_inner());
            db.discard_blocked_collection(&pair, seq, &fingerprint, rejected.as_deref(), || {
                if shared.closing.closing() || Instant::now() >= deadline { return Err(busy()); }
                Ok(())
            })?;
            rejected.take();
        }
        Work::Next(pair) => {
            active(&pair)?;
            // The settings writer publishes under this gate. Never turn an
            // unreadable or changing policy into a permissive empty list or
            // into a permanent rejection that would remove the queue head.
            let Ok(_policy) = shared.gate.try_lock() else { return Ok(Reply::Outgoing(None)); };
            let (policy, device) = {
                let state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                if !state.settings_known || state.settings_blocked || state.settings_saving {
                    return Ok(Reply::Outgoing(None));
                }
                (state.epoch, state.device_epoch)
            };
            let next = db.next_transfer(&pair, |source| {
                shared.state.lock().unwrap_or_else(|e| e.into_inner()).transfer_source_allowed(source)
            })?;
            active(&pair)?;
            let Some(envelope) = next else { return Ok(Reply::Outgoing(None)) };
            // Only the host can supply this proof. Bind it to exactly the bytes
            // sent on the authenticated stream. A normal refusal removes it.
            let collection_limit = if is_collection(&envelope.body) {
                let fingerprint = collection_fingerprint(&pair, envelope.seq, &envelope.body)?;
                let last = shared.rejected_collection.clone();
                Some(Box::new(move |over: bool| {
                    *last.lock().unwrap_or_else(|e| e.into_inner()) = over.then_some(fingerprint);
                }) as Box<dyn FnOnce(bool) + Send>)
            } else { None };
            let runtime = shared.state.clone();
            let closing = shared.closing.clone();
            return Ok(Reply::Outgoing(Some(PendingSend {
                envelope,
                collection_limit,
                // Selecting the head isn't permission to write it later. Serialize
                // each nonblocking write with policy publication and suspension.
                // Abort this stream on a stale permit; no ACK or head removal.
                write: Box::new(move |attempt| {
                    let state = runtime.lock().unwrap_or_else(|e| e.into_inner());
                    if closing.closing() || state.stopping || !state.settings_known
                        || state.settings_blocked || state.settings_saving
                        || state.epoch != policy || state.device_epoch != device
                        || state.active_device.as_ref().is_none_or(|(id, _)| id != &pair)
                    {
                        return Err(io::ErrorKind::ConnectionAborted.into());
                    }
                    attempt()
                }),
            })));
        }
        Work::Ack(pair, seq) => {
            active(&pair)?;
            db.acknowledge(&pair, seq)?;
        }
        Work::Send { pair, revision, collection } => {
            active(&pair)?;
            db.send_collection(&pair, &revision, &collection)?;
        }
        Work::Import(pair, msg) => {
            active(&pair)?;
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
                .as_millis().min(JS_SAFE_INTEGER_MAX as u128) as i64;
            struct Reservation<'a> {
                shared: &'a SharedRuntime,
                held: bool,
            }
            impl Drop for Reservation<'_> {
                fn drop(&mut self) {
                    if self.held {
                        self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).release_incoming_history();
                    }
                }
            }
            let mut reservation = Reservation { shared, held: false };
            match db.receive_transfer_with_history_admission(&pair, msg, now, |bytes| {
                let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                if shared.closing.closing() || state.active_device.as_ref().is_none_or(|(id, _)| id != &pair) {
                    return Err(changed());
                }
                if Instant::now() >= deadline {
                    return Err(ContractError::new(ErrorCode::Timeout, "incoming history admission expired"));
                }
                state.reserve_incoming_history(bytes)?;
                reservation.held = true;
                drop(state);
                #[cfg(all(test, feature = "test-fixtures"))]
                tests::admission::history_admitted(shared);
                Ok(())
            })? {
                Received::Duplicate => {}
                Received::EmptyLibraryOverflow => return Ok(Reply::EmptyLibraryOverflow),
                Received::Collection(receipt) => {
                    // A timeout at the caller may revoke grants conservatively,
                    // but only a committed, non-duplicate import is an arrival.
                    shared.dynamic.clear();
                    shared.sharing.revoke();
                    if let Some(emit) = shared.transfer_events.get() { emit(Some(&receipt)); }
                }
                Received::History(ack) => {
                    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.history = ack.usage;
                    // Publish durable usage and retire the temporary charge as
                    // one transition so capture can see neither a gap nor both.
                    state.release_incoming_history();
                    reservation.held = false;
                    state.history_revision += 1;
                    let revision = state.history_revision;
                    drop(state);
                    shared.history_changed(revision, ack.pruned_ids);
                    shared.notify_status();
                }
            }
        }
    }
    Ok(Reply::Ok)
}

impl HostRuntime {
    fn mailbox(&self) -> Arc<Local> {
        Arc::new(Local {
            shared: self.shared.clone(), sender: self.queries.clone(),
            material_gate: self.material_gate.clone(),
        })
    }

    pub(crate) fn start_devices(&self) {
        self.start_devices_with(Service::open);
    }

    fn start_devices_with(&self, open: fn(PathBuf, Arc<dyn Mailbox>) -> Service) {
        let mut slot = self.devices.starter.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() || self.shared.closing.closing() { return; }
        let local = self.mailbox();
        let directory = PathBuf::from(&self.data_dir);
        let output = self.devices.service.clone();
        *slot = thread::Builder::new().name("pinfeather-device-start".into()).spawn(move || {
            let mut state = local.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            while !state.storage_ready && !state.storage_failed && !local.shared.closing.closing() {
                state = local.shared.wake.wait_timeout(state, Duration::from_millis(100))
                    .unwrap_or_else(|e| e.into_inner()).0;
            }
            if !state.storage_ready || state.storage_failed || local.shared.closing.closing() { return; }
            drop(state);
            let service = open(directory, local.clone());
            if local.shared.closing.closing() { service.begin_close(); }
            let _ = output.set(service);
        }).ok();
    }

    fn service(&self) -> ContractResult<&Service> {
        if self.shared.closing.closing() { return Err(busy()); }
        self.devices.service.get().ok_or_else(unavailable)
    }

    pub(crate) fn device_status(&self) -> ContractResult<Snapshot> {
        let service = self.service()?;
        let mut connection = service.status();
        let mut queue = if connection.paired {
            match submit(&self.shared, &self.queries, Work::Paired) {
                Ok(Reply::Pair(Some(pair))) => match submit(&self.shared, &self.queries, Work::Stats(pair)) {
                    Ok(Reply::Stats(stats)) => Some(stats),
                    _ => None,
                },
                _ => None,
            }
        } else { None };
        let latest = service.status();
        if latest.ticket != connection.ticket { queue = None; }
        connection = latest;
        if connection.paired && connection.error.is_none() {
            let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if !state.settings_known || state.settings_blocked { connection.error = Some("settings"); }
        }
        Ok(Snapshot { connection, local_addresses: addresses::local(), queue })
    }

    pub(crate) fn control_device(&self, ticket: &str, action: Action) -> ContractResult<Snapshot> {
        self.service()?.apply_checked(ticket, action).map_err(status_error)?;
        self.device_status()
    }

    pub(crate) fn inspect_device_queue(&self, ticket: &str) -> ContractResult<Option<BlockedCollection>> {
        self.service()?.with_queue(ticket, |pair| {
            match submit(&self.shared, &self.queries, Work::Inspect(pair.to_owned()))? {
                Reply::Inspected(result) => Ok(result),
                _ => Err(unavailable()),
            }
        }).map_err(status_error)?
    }

    pub(crate) fn discard_device_copy(&self, ticket: &str, seq: u64, fingerprint: String) -> ContractResult<()> {
        self.service()?.with_queue(ticket, |pair| {
            submit(&self.shared, &self.queries, Work::Discard { pair: pair.to_owned(), seq, fingerprint })
                .map(|_| ())
        }).map_err(status_error)?
    }

    pub(crate) fn send_to_device(&self, ticket: &str, revision: String, collection: String) -> ContractResult<()> {
        self.service()?.with_active(ticket, |pair| {
            submit(&self.shared, &self.queries, Work::Send { pair: pair.to_owned(), revision, collection })
                .map(|_| ())
        }).map_err(status_error)?
    }
}

impl Devices {
    pub(super) fn begin_close(&self) {
        if let Some(service) = self.service.get() { service.begin_close(); }
    }

    pub(super) fn shutdown(&self, deadline: Instant, shared: &SharedRuntime) -> ContractResult<()> {
        finish_thread(&self.starter, deadline, &shared.cleanup_failed)?;
        if let Some(service) = self.service.get() {
            service.shutdown(deadline).map_err(status_error)?;
        }
        Ok(())
    }
}

#[path = "devices/addresses.rs"]
mod addresses;

#[cfg(all(test, feature = "test-fixtures"))]
#[path = "devices/tests.rs"]
mod tests;
