//! E05 admission and bounded queues. Storage/IPC assembly belongs to E06.
use std::collections::VecDeque;
use crate::{clipboard::{protocol::{WorkerMessage,ValidatedSnapshot},capture::CaptureResult},contracts::{MAX_QUEUE_ITEMS,MAX_QUEUE_BYTES}};

pub const MAX_NOTIFICATIONS: usize=256;

/// One capture owner observes every close attempt; closing never admits work again.
#[derive(Default)]
pub struct CloseControl {
    closing:std::sync::atomic::AtomicBool,
    attempt:std::sync::Mutex<(u64,Option<std::time::Instant>)>,
    changed:std::sync::Condvar,
}
impl CloseControl {
    pub fn publish(&self,deadline:std::time::Instant)->u64 {
        let mut attempt=self.attempt.lock().unwrap_or_else(|e|e.into_inner());
        self.closing.store(true,std::sync::atomic::Ordering::Release);
        attempt.0+=1;attempt.1=Some(deadline);self.changed.notify_all();attempt.0
    }
    pub fn closing(&self)->bool{self.closing.load(std::sync::atomic::Ordering::Acquire)}
    pub fn current(&self)->(u64,Option<std::time::Instant>){*self.attempt.lock().unwrap_or_else(|e|e.into_inner())}
    pub fn deadline(&self,normal:std::time::Instant)->std::time::Instant{self.current().1.unwrap_or(normal)}
    pub fn next(&self,previous:u64)->(u64,std::time::Instant){
        let mut attempt=self.attempt.lock().unwrap_or_else(|e|e.into_inner());
        while attempt.0==previous{attempt=self.changed.wait(attempt).unwrap_or_else(|e|e.into_inner());}
        (attempt.0,attempt.1.expect("published close deadline"))
    }
}

use crate::contracts::{windows_path_equal, ContractError, ContractResult, ErrorCode,
    MAX_HISTORY_ITEMS, MAX_HISTORY_PAYLOAD_BYTES};
#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub enum Admission {UserPaused,Active,Overloaded,Failed,Stopped}
#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub enum Notice {NotificationOverrun,SnapshotQueueFull,HistoryCapacity,UnknownOwner,ExcludedOwner,ZeroSequence,InvalidSnapshot,WorkerFailed,ListenerStopped,Capture(crate::clipboard::capture::CaptureReason)}
#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub(crate) enum ApplicationSkip {UnknownOwner,ExcludedOwner}
#[derive(Debug,Default)]
pub struct Counters {pub observed:u64,pub captured:u64,pub persisted:u64,pub ignored:u64,pub superseded:u64,pub failed:u64,pub overloaded:u64,pub cancelled:u64}
#[derive(Debug,Clone)]
pub struct CaptureTicket {
    pub message: WorkerMessage,
    pub sequence: u32,
    pub observed_at_ms: u64,
    // begin_current may update sequence when an observation was superseded.
    pub(crate) observed_sequence: u32,
    pub(crate) notification: u64,
}
pub struct QueuedSnapshot {
    pub ticket: CaptureTicket,
    pub snapshot: ValidatedSnapshot,
    pub captured_at_ms: i64,
    pub(crate) favorite_on_retry: bool,
}
pub struct CaptureState {
    pub admission:Admission,pub counters:Counters,pub epoch:i64,pub notice:Option<Notice>,
    pub user_enabled:bool,pub history:crate::contracts::HistoryUsage,pub storage_inflight:(usize,u64),
    incoming_history_bytes: Option<u64>,
    pub(crate) retention_enabled:bool,
    pub(crate) double_copy_enabled:bool,
    pub(crate) previous_copy:Option<crate::host::daily::Candidate>,
    pub storage_ready:bool,pub storage_failed:bool,pub storage_retry:bool,pub listener_ready:bool,pub worker_service:String,
    pub stopping:bool,pub revision:u64,pub history_revision:u64,pub origins:crate::clipboard::origin::OriginRegistry,pub internal_ignored:u64,pub restart_worker:bool,
    pub settings_saving:bool,pub settings_blocked:bool,pub settings_error:Option<String>,
    pub(crate) settings_known: bool,
    pub(crate) settings_hotkey: Option<crate::contracts::HotkeyBinding>,
    pub(crate) active_hotkey: Option<crate::contracts::HotkeyBinding>,
    pub(crate) hotkey_error: Option<String>,
    pub(crate) hotkey_stopping: bool,
    pub(crate) automatic_cleaning_saving: bool,
    pub(crate) startup_capture_writes: crate::startup_capture::StartupCaptureWrites,
    // Notifications are numbered before capture. A new grant can never include
    // an in-flight observation from a previous device, pause, or startup.
    pub(crate) device_epoch: u64,
    pub(crate) prepared_device: Option<String>,
    pub(crate) active_device: Option<(String, u64)>,
    draining_device: Option<(String, u64)>,
    latest_manual_capture: u64,
    last_application_skip:Option<ApplicationSkip>,
    instance:String,next:u64,pending:VecDeque<CaptureTicket>,last:Option<(u32,String)>,
    in_flight:Option<String>,pub(crate) queue:VecDeque<QueuedSnapshot>,pub(crate) bytes:u64,pub(crate) exclusions:Vec<String>,acquired:Option<(u32,String)>,
}
impl CaptureState {
    pub fn new(instance:&str)->Self{
        assert!(!instance.is_empty()&&instance.len()<=40&&instance.bytes().all(|b|b.is_ascii_graphic()));
        Self{admission:Admission::UserPaused,counters:Counters::default(),epoch:0,notice:None,user_enabled:false,history:crate::contracts::HistoryUsage{items:0,payload_bytes:0,favorites:0},storage_inflight:(0,0),incoming_history_bytes:None,retention_enabled:false,double_copy_enabled:false,previous_copy:None,storage_ready:false,storage_failed:false,storage_retry:false,listener_ready:false,worker_service:"not_started".into(),stopping:false,revision:0,history_revision:0,origins:crate::clipboard::origin::OriginRegistry::new(uuid::Uuid::parse_str(instance).unwrap_or_else(|_|uuid::Uuid::new_v4()).into_bytes(),0),internal_ignored:0,restart_worker:false,settings_saving:false,settings_blocked:false,settings_error:None,settings_known:false,settings_hotkey:None,active_hotkey:None,hotkey_error:None,hotkey_stopping:false,automatic_cleaning_saving:false,startup_capture_writes:Default::default(),device_epoch:0,prepared_device:None,active_device:None,draining_device:None,latest_manual_capture:0,last_application_skip:None,instance:instance.into(),next:0,pending:VecDeque::new(),last:None,in_flight:None,queue:VecDeque::new(),bytes:0,exclusions:vec![],acquired:None}
    }
    pub(crate) fn accept_manual_capture(&mut self, sequence: u64) -> bool {
        if sequence <= self.latest_manual_capture { return false; }
        self.latest_manual_capture = sequence;
        true
    }

    pub(crate) fn capture_capacity_notice(&self) -> Option<Notice> {
        let (items, bytes) = self.queue_usage();
        if !self.retention_enabled
            && (self.history.items + items as i64 >= crate::contracts::MAX_HISTORY_ITEMS as i64
                || self.history.payload_bytes + bytes as i64
                    >= crate::contracts::MAX_HISTORY_PAYLOAD_BYTES as i64)
        {
            Some(Notice::HistoryCapacity)
        } else if items >= MAX_QUEUE_ITEMS as usize || bytes >= MAX_QUEUE_BYTES {
            Some(Notice::SnapshotQueueFull)
        } else { None }
    }

    pub(crate) fn reopen_after_recovery(&mut self) {
        if let Some(notice) = self.capture_capacity_notice() {
            self.admission = Admission::Overloaded;
            self.notice = Some(notice);
            self.startup_capture_writes.pending_start = false;
        } else {
            self.admission = Admission::Active;
        }
    }
    pub fn set_enabled(&mut self,enabled:bool){
        if self.admission==Admission::Stopped{return;}
        self.user_enabled=enabled;
        if enabled && self.admission==Admission::Overloaded {
            if self.queue.len() < MAX_QUEUE_ITEMS as usize && self.bytes < MAX_QUEUE_BYTES {
                self.admission=Admission::Active;
                self.notice=None;
            }
            return;
        }
        if (enabled && self.admission==Admission::Active)||(!enabled&&self.admission==Admission::UserPaused){return;}
        self.invalidate_policy();
        self.admission=if enabled{Admission::Active}else{Admission::UserPaused};
    }
    fn invalidate_policy(&mut self){
        self.epoch=self.epoch.checked_add(1).filter(|e|*e<=crate::contracts::JS_SAFE_INTEGER_MAX).expect("policy epoch exhausted");
        self.counters.cancelled+=self.pending.len() as u64+self.queue.len() as u64;
        self.pending.clear();self.queue.clear();self.bytes=0;self.last=None;self.acquired=None;self.notice=None;self.previous_copy=None;
    }
    pub fn set_exclusions(&mut self,paths:Vec<String>){self.invalidate_policy();self.exclusions=paths;}
    pub fn observe(&mut self,sequence:u32,at:u64)->Option<String>{
        if self.admission!=Admission::Active{return None;}
        self.revision+=1;
        self.counters.observed+=1;
        if let Some((seq,id))=&self.last {if sequence!=0 && *seq==sequence{return Some(id.clone());}}
        // Consume a position even on an unidentifiable or lost notification.
        // Clearing only the last committed candidate would miss queued copies.
        self.next=self.next.checked_add(1).expect("capture identity exhausted");
        self.acquired=None;
        if sequence==0 {self.counters.failed+=1;self.last=None;self.notice=Some(Notice::ZeroSequence);return None;}
        if self.pending.len()>=MAX_NOTIFICATIONS {self.counters.overloaded+=1;self.admission=Admission::Overloaded;self.notice=Some(Notice::NotificationOverrun);return None;}
        let id=format!("{}-{}",self.instance,self.next);
        self.pending.push_back(CaptureTicket{message:WorkerMessage{version:1,capture_id:id.clone(),policy_epoch:self.epoch},sequence,observed_at_ms:at,observed_sequence:sequence,notification:self.next});
        self.last=Some((sequence,id.clone()));Some(id)
    }
    pub(crate) fn resume_device(&mut self, pair: String) {
        self.active_device = Some((pair, self.next));
    }
    pub(crate) fn transfer_destination(&self, ticket: &CaptureTicket) -> Option<&str> {
        self.active_device.as_ref().or(self.draining_device.as_ref())
            .filter(|(_, start)| ticket.notification > *start)
            .map(|(pair, _)| pair.as_str())
    }
    pub(crate) fn transfer_source_allowed(&self, source: Option<&str>) -> bool {
        self.exclusions.is_empty() || source.and_then(|p| crate::contracts::normalize_windows_exe_path(p).ok())
            .is_some_and(|path| !self.exclusions.iter().any(|excluded| windows_path_equal(&path, excluded)))
    }
    pub fn notification_count(&self)->usize{self.pending.len()}
    pub fn queue_usage(&self)->(usize,u64){(self.queue.len()+self.storage_inflight.0,self.bytes+self.storage_inflight.1)}
    // Include already admitted local captures, including a write that has left
    // the queue. The caller supplies the candidate additions to that total.
    fn history_fits(&self, items: u64, bytes: u64) -> bool {
        let (queued_items, queued_bytes) = self.queue_usage();
        (self.history.items as u64).saturating_add(queued_items as u64).saturating_add(items) <= MAX_HISTORY_ITEMS
            && (self.history.payload_bytes as u64).saturating_add(queued_bytes).saturating_add(bytes)
                <= MAX_HISTORY_PAYLOAD_BYTES
    }

    pub(crate) fn reserve_incoming_history(&mut self, bytes: u64) -> ContractResult<()> {
        if self.incoming_history_bytes.is_some() {
            return Err(ContractError::new(ErrorCode::Busy, "incoming history is already being stored"));
        }
        if self.retention_enabled && self.queue_usage().0 != 0 {
            // A newer import could fill the quota before an accepted local
            // snapshot can commit. Let local storage drain before retrying.
            return Err(ContractError::new(ErrorCode::Busy, "local captures are waiting to be stored"));
        }
        if !self.retention_enabled && !self.history_fits(1, bytes) {
            return Err(ContractError::new(ErrorCode::CapacityExceeded, "history capacity reserved for local captures"));
        }
        self.incoming_history_bytes = Some(bytes);
        Ok(())
    }

    pub(crate) fn release_incoming_history(&mut self) {
        self.incoming_history_bytes = None;
    }
    pub(crate) fn last_application_skip(&self)->Option<ApplicationSkip>{self.last_application_skip}
    pub(crate) fn owner_allowed(&mut self,source:Option<&str>)->bool{
        let owner_path=source.and_then(|p|crate::contracts::normalize_windows_exe_path(p).ok());
        if !self.exclusions.is_empty()&&owner_path.as_ref().is_none_or(|path|self.exclusions.iter().any(|excluded|windows_path_equal(path,excluded))){
            let reason=if owner_path.is_none(){ApplicationSkip::UnknownOwner}else{ApplicationSkip::ExcludedOwner};
            // Application feedback outlives transient notices and policy invalidation.
            self.last_application_skip=Some(reason);
            self.notice=Some(match reason{ApplicationSkip::UnknownOwner=>Notice::UnknownOwner,ApplicationSkip::ExcludedOwner=>Notice::ExcludedOwner});false
        }else{true}
    }
    pub fn begin_current(&mut self,sequence:u32)->Option<CaptureTicket>{
        if self.admission!=Admission::Active || self.in_flight.is_some(){return None;}
        if sequence==0 {self.counters.failed+=self.pending.len() as u64;self.pending.clear();self.last=None;self.notice=Some(Notice::ZeroSequence);return None;}
        let mut candidate=None;
        let mut covered=None;
        while let Some(ticket)=self.pending.pop_front(){
            if ticket.sequence==sequence {if candidate.replace(ticket).is_some(){self.counters.superseded+=1;}}else{self.counters.superseded+=1;covered=Some(ticket);}
        }
        if let Some((seq,id))=&self.acquired {
            if *seq==sequence {self.last=Some((*seq,id.clone()));return None;}
        }
        // If the latest state has no delivered notification yet, retain the
        // request identity while recording its covered observation separately.
        let mut ticket=candidate.or(covered)?;ticket.sequence=sequence;
        self.last=Some((sequence,ticket.message.capture_id.clone()));
        self.in_flight=Some(ticket.message.capture_id.clone());Some(ticket)
    }
    pub fn complete(&mut self,ticket:CaptureTicket,response:ValidatedSnapshot){
        if self.in_flight.as_ref()!=Some(&ticket.message.capture_id){self.counters.failed+=1;return;}
        self.in_flight=None;
        if self.stopping || ticket.message.policy_epoch!=self.epoch || matches!(self.admission,Admission::UserPaused|Admission::Stopped){self.counters.cancelled+=1;return;}
        if response.message()!=ticket.message {self.counters.failed+=1;self.admission=Admission::Failed;self.notice=Some(Notice::InvalidSnapshot);return;}
        let owner=response.response.owner.hwnd.as_ref().and_then(|s|s.parse::<usize>().ok());
        if self.origins.classify(response.internal_origin.as_deref(),owner,response.response.sequence_after)==crate::clipboard::origin::Classification::Internal {self.counters.ignored+=1;self.internal_ignored+=1;return;}
        if response.response.result!=CaptureResult::Failed && self.last.as_ref().is_none_or(|(seq,_)|*seq==response.response.sequence_after) {
            self.acquired=Some((response.response.sequence_after,ticket.message.capture_id.clone()));
        }
        match response.response.result {
            CaptureResult::Ignored=>{self.counters.ignored+=1;self.notice=response.response.reason.map(Notice::Capture);return;}
            CaptureResult::Failed=>{self.counters.failed+=1;self.notice=response.response.reason.map(Notice::Capture);return;}
            CaptureResult::Captured=>self.counters.captured+=1,
        }
        if ticket.sequence!=response.response.sequence_after {self.counters.superseded+=1;}
        if !self.owner_allowed(response.response.owner.process.as_deref()) {
            self.counters.ignored+=1;
            return;
        }
        if response.contains_grant {
            self.counters.ignored += 1;
            return;
        }
        let bytes=response.payloads.iter().map(|p|p.data.len() as u64).sum::<u64>();
        let (reserved,reserved_bytes)=self.queue_usage();
        if !self.retention_enabled {
            if !self.history_fits(1, bytes) {
                self.counters.overloaded += 1;
                self.admission = Admission::Overloaded;
                self.notice = Some(Notice::HistoryCapacity);
                return;
            }
            if self.incoming_history_bytes.is_some_and(|incoming| !self.history_fits(2, incoming.saturating_add(bytes))) {
                // A provisional claim may still roll back. Count this refusal
                // without closing capture on later clipboard notifications.
                self.counters.overloaded += 1;
                return;
            }
        }
        if reserved>=MAX_QUEUE_ITEMS as usize || reserved_bytes.saturating_add(bytes)>MAX_QUEUE_BYTES {
            self.counters.overloaded+=1;self.admission=Admission::Overloaded;self.notice=Some(Notice::SnapshotQueueFull);return;
        }
        let seq=response.response.sequence_after;
        // Notifications of the version just acquired refer to this same capture.
        self.pending.retain(|t|t.sequence!=seq);
        if let Some((last_seq,last_id))=&mut self.last {if *last_seq==seq {*last_id=ticket.message.capture_id.clone();}}
        let captured_at_ms=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis().min(crate::contracts::JS_SAFE_INTEGER_MAX as u128) as i64;
        self.bytes+=bytes;self.queue.push_back(QueuedSnapshot{ticket,snapshot:response,captured_at_ms,favorite_on_retry:false});
    }
    pub fn pop_queued(&mut self)->Option<QueuedSnapshot>{let item=self.queue.pop_front()?;self.bytes-=item.snapshot.payloads.iter().map(|p|p.data.len() as u64).sum::<u64>();Some(item)}
    pub fn capture_failed(&mut self,ticket:&CaptureTicket,terminal:bool){
        if self.in_flight.as_ref()!=Some(&ticket.message.capture_id){return;}
        self.in_flight=None;
        if self.stopping || ticket.message.policy_epoch!=self.epoch || matches!(self.admission,Admission::UserPaused|Admission::Stopped){self.counters.cancelled+=1;}
        else{self.counters.failed+=1;self.notice=Some(Notice::WorkerFailed);}
        if terminal&&!self.stopping{self.admission=Admission::Failed;self.notice=Some(Notice::WorkerFailed);}
    }
    pub fn stop(&mut self){self.set_enabled(false);self.admission=Admission::Stopped;}
    pub fn stop_observing(&mut self) {
        // Closing turns off all socket work. Preserve just the original
        // destination for accepted snapshots until their local commits drain.
        // Paused/revoked pairs were already removed from active_device.
        if !self.stopping { self.draining_device = self.active_device.take(); }
        self.stopping = true;
        self.admission = Admission::Stopped;
        self.counters.cancelled += self.pending.len() as u64;
        self.pending.clear();
    }
}

/// Owns the listener and supervisor. E06 calls poll_capture on its background
/// runtime thread and consumes pop_queued; the message thread never waits on IO.
pub struct CapturePipeline {
    state:std::sync::Arc<std::sync::Mutex<CaptureState>>,
    listener:crate::clipboard::listener::ClipboardListener,
    worker:crate::clipboard::worker::WorkerSupervisor,
    closing:std::sync::Arc<CloseControl>,
    close_attempted:bool,
    #[cfg(feature="test-fixtures")]
    test_product:Option<std::path::PathBuf>,
}
impl CapturePipeline {
    #[cfg(all(test,feature="test-fixtures"))]
    pub(crate) fn m2_synthetic(state:std::sync::Arc<std::sync::Mutex<CaptureState>>,listener:crate::clipboard::listener::ClipboardListener,mut worker:crate::clipboard::worker::WorkerSupervisor,closing:std::sync::Arc<CloseControl>)->Self{
        worker.set_close_control(closing.clone());Self{state,listener,worker,closing,close_attempted:false,test_product:None}
    }
    pub fn start_paused()->crate::contracts::ContractResult<Self>{
        let state=std::sync::Arc::new(std::sync::Mutex::new(CaptureState::new(&uuid::Uuid::new_v4().simple().to_string())));
        Self::start_shared(state,std::sync::Arc::new(||{}))
    }
    pub fn start_shared(state:std::sync::Arc<std::sync::Mutex<CaptureState>>,wake:std::sync::Arc<dyn Fn()+Send+Sync>)->crate::contracts::ContractResult<Self>{
        Self::start_controlled(state,wake,std::sync::Arc::new(CloseControl::default()))
    }
    pub fn start_controlled(state:std::sync::Arc<std::sync::Mutex<CaptureState>>,wake:std::sync::Arc<dyn Fn()+Send+Sync>,closing:std::sync::Arc<CloseControl>)->crate::contracts::ContractResult<Self>{
        let observed=state.clone();
        let listener=crate::clipboard::listener::ClipboardListener::start(std::sync::Arc::new(move|seq,at|{observed.lock().unwrap_or_else(|e|e.into_inner()).observe(seq,at);wake();}))?;
        {let mut s=state.lock().unwrap_or_else(|e|e.into_inner());s.origins.set_owner(listener.owner_hwnd());s.listener_ready=true;}
        let mut worker=crate::clipboard::worker::WorkerSupervisor::for_product();worker.set_close_control(closing.clone());
        Ok(Self{state,listener,worker,closing,close_attempted:false,#[cfg(feature="test-fixtures")]test_product:None})
    }
    pub fn state(&self)->&std::sync::Arc<std::sync::Mutex<CaptureState>>{&self.state}
    pub fn worker_service(&self)->&'static str{if self.worker.state()==crate::clipboard::worker::WorkerState::FailedPaused{"failed"}else if self.worker.current_identity().is_some(){"ready"}else{"not_started"}}
    pub fn listener_healthy(&self)->bool{self.listener.healthy()}
    #[cfg(feature="test-fixtures")]
    pub fn use_test_product(&mut self,exe:std::path::PathBuf){self.worker.close();self.worker=crate::clipboard::worker::WorkerSupervisor::for_test_product(exe.clone());self.worker.set_close_control(self.closing.clone());self.test_product=Some(exe);}
    pub fn reset_worker(&mut self)->crate::contracts::ContractResult<()>{
        if self.closing.closing(){return Err(crate::contracts::ContractError::new(crate::contracts::ErrorCode::Busy,"capture closing"));}
        self.worker.close();
        if self.worker.last_reap().is_some_and(|r|r.cleanup_failed){return Err(crate::contracts::ContractError::new(crate::contracts::ErrorCode::CleanupFailed,"worker resources are still in use"));}
        if self.closing.closing(){return Err(crate::contracts::ContractError::new(crate::contracts::ErrorCode::Busy,"capture closing"));}
        self.worker=crate::clipboard::worker::WorkerSupervisor::for_product();
        #[cfg(feature="test-fixtures")]if let Some(exe)=&self.test_product{self.worker=crate::clipboard::worker::WorkerSupervisor::for_test_product(exe.clone());}
        self.worker.set_close_control(self.closing.clone());
        if self.worker.state()==crate::clipboard::worker::WorkerState::FailedPaused{return Err(crate::contracts::ContractError::new(crate::contracts::ErrorCode::CleanupFailed,"worker resources are still in use"));}Ok(())
    }
    pub(crate) fn template_snapshot(
        &mut self,
        request: &WorkerMessage,
        sequence: u32,
        owner: &crate::clipboard::capture::Owner,
        deadline: std::time::Instant,
    ) -> crate::contracts::ContractResult<crate::clipboard::protocol::ValidatedSnapshot> {
        let result = self
            .worker
            .capture_template(request, sequence, owner, deadline);
        if self.worker.state() == crate::clipboard::worker::WorkerState::FailedPaused {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.worker_service = "failed".into();
            state.notice = Some(Notice::WorkerFailed);
            if state.user_enabled {
                state.admission = Admission::Failed;
            }
        }
        result
    }
    pub fn poll_capture(&mut self)->crate::contracts::ContractResult<bool>{
        if self.closing.closing(){return Ok(false);}
        if !self.listener.healthy(){let mut state=self.state.lock().unwrap_or_else(|e|e.into_inner());state.admission=Admission::Failed;state.notice=Some(Notice::ListenerStopped);return Err(crate::contracts::ContractError::new(crate::contracts::ErrorCode::CleanupFailed,"clipboard listener stopped"));}
        self.poll_worker(|| unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() })
    }
    pub(crate) fn poll_worker(&mut self, sequence: impl FnOnce() -> u32) -> crate::contracts::ContractResult<bool> {
        let ticket={
            let mut state=self.state.lock().unwrap_or_else(|e|e.into_inner());
            if state.admission!=Admission::Active || state.notification_count()==0 {return Ok(false);}
            state.begin_current(sequence())
        };
        let Some(ticket)=ticket else{return Ok(false);};
        // Release the state lock while the worker renders/reads; notifications
        // continue to accumulate independently up to their own fixed bound.
        let result = self.worker.capture_snapshot(&ticket.message);
        let failed = self.worker.state() == crate::clipboard::worker::WorkerState::FailedPaused;
        let mut state = self.state.lock().unwrap_or_else(|e|e.into_inner());
        if failed { state.worker_service = "failed".into(); }
        match result {
            Ok(snapshot) => {
                state.complete(ticket, snapshot);
                if failed {
                    state.admission = Admission::Failed;
                    state.notice = Some(Notice::WorkerFailed);
                }
                Ok(true)
            }
            Err(error) => {
                state.capture_failed(&ticket, failed);
                Err(error)
            }
        }
    }
    pub fn close(&mut self)->crate::contracts::ContractResult<()> {
        self.close_until(std::time::Instant::now()+std::time::Duration::from_secs(2))
    }
    pub fn cancel_worker_until(&mut self,deadline:std::time::Instant)->crate::contracts::ContractResult<()>{self.worker.close_until(deadline)}
    pub fn cleanup_pending(&self)->bool{self.listener.cleanup_pending()||self.worker.current_identity().is_some()}
    #[cfg(all(test,feature="test-fixtures"))]
    pub(crate) fn m2_listener_pending(&self)->bool{self.listener.m2_untouched()}
    pub fn close_until(&mut self,deadline:std::time::Instant)->crate::contracts::ContractResult<()> {
        self.close_attempted=true;
        self.state.lock().unwrap_or_else(|e|e.into_inner()).stop_observing();
        let worker=self.worker.close_until(deadline);let listener=self.listener.close_until(deadline);
        match (worker,listener){(Err(a),Err(b))=>Err(crate::contracts::ContractError::new(if a.code==crate::contracts::ErrorCode::CleanupFailed||b.code==crate::contracts::ErrorCode::CleanupFailed{crate::contracts::ErrorCode::CleanupFailed}else{crate::contracts::ErrorCode::Timeout},&format!("{}; {}",a.message,b.message))),(Err(e),_)|(_,Err(e))=>Err(e),_=>Ok(())}
    }
}
impl Drop for CapturePipeline {fn drop(&mut self){if !self.close_attempted{let _=self.close();}}}

#[cfg(all(test,feature="test-fixtures"))]
mod m2_tests {
    use super::*;use std::{sync::{Arc,Mutex,mpsc},time::{Instant,Duration}};
    #[test]
    fn m2_production_pipeline_propagates_one_deadline_to_both_retained_owners(){
        let(release,gate)=mpsc::channel();let listener=crate::clipboard::listener::ClipboardListener::m2_synthetic(std::thread::spawn(move||{gate.recv_timeout(Duration::from_secs(5)).unwrap();}));
        let worker=crate::clipboard::worker::WorkerSupervisor::m2_synthetic(&[258,0]);let identity=worker.current_identity();let control=Arc::new(CloseControl::default());
        let mut pipeline=CapturePipeline::m2_synthetic(Arc::new(Mutex::new(CaptureState::new("m2-synthetic"))),listener,worker,control.clone());let expired=Instant::now();control.publish(expired);
        assert_eq!(pipeline.close_until(expired).unwrap_err().code,crate::contracts::ErrorCode::Timeout);assert_eq!(pipeline.listener.m2_deadline(),Some(expired));assert_eq!(pipeline.worker.m2_deadline(),Some(expired));assert_eq!(pipeline.worker.current_identity(),identity);assert!(pipeline.cleanup_pending());assert!(pipeline.reset_worker().is_err());
        release.send(()).unwrap();let retry=Instant::now()+Duration::from_secs(1);control.publish(retry);pipeline.close_until(retry).unwrap();assert_eq!(pipeline.listener.m2_deadline(),Some(retry));assert_eq!(pipeline.worker.m2_deadline(),Some(retry));assert!(!pipeline.cleanup_pending());
    }
}
