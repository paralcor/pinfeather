//! Only synthetic handles and memory SQLite. The unit under test is the host queue.
#[path = "delivery_tests.rs"]
mod delivery_tests;
use super::*;
use crate::clipboard::{capture::*,origin::Classification,protocol::WorkerMessage};
use base64::{Engine,engine::general_purpose::STANDARD};
use std::{collections::BTreeMap,sync::atomic::{AtomicUsize,AtomicU32}};

#[derive(Default)]
struct Written { calls:usize,created:usize,next:usize,owned:BTreeMap<usize,Vec<u8>>,transferred:Vec<(String,Vec<u8>)>,freed:usize,closed:usize,dropped:usize,emptied:usize }
struct Control { fail:AtomicUsize,block:AtomicUsize,sequence:AtomicU32,entered:mpsc::SyncSender<()>,release:Mutex<mpsc::Receiver<()>>,written:Mutex<Written>,owner_alive:Arc<AtomicBool>,owner_violation:AtomicBool,target_valid:AtomicBool,stamp_fail:AtomicBool,write_close_advance:AtomicBool,external_on_close:AtomicUsize,clipboard_owner:AtomicUsize,confirm_close_advance:AtomicBool,receipt_open_barrier:AtomicBool,attest_fail:AtomicBool }
impl crate::auto_paste::TargetValidity for Control {
    fn valid(&self)->bool{self.target_valid.load(Ordering::Acquire)}
    fn desktop_ime_epoch(&self) -> Option<u32> { Some(1) }
}
struct MockWriter {control:Arc<Control>,step:usize}
impl MockWriter {
    fn check(&mut self)->ContractResult<()> {
        if !self.control.owner_alive.load(Ordering::Acquire){self.control.owner_violation.store(true,Ordering::Release);}
        self.step+=1;self.control.written.lock().unwrap().calls+=1;
        if self.control.block.load(Ordering::Acquire)==self.step {
            self.control.entered.send(()).unwrap();
            self.control.release.lock().unwrap().recv_timeout(Duration::from_secs(8)).expect("release synthetic write barrier");
        }
        if !self.control.owner_alive.load(Ordering::Acquire){self.control.owner_violation.store(true,Ordering::Release);}
        if self.control.fail.load(Ordering::Acquire)==self.step {Err(ContractError::new(ErrorCode::InjectionFailed,"synthetic write failure"))}else{Ok(())}
    }
}
impl WriteApi for MockWriter {
    fn open(&mut self,owner:usize)->ContractResult<()>{
        assert_eq!(owner,99);
        if self.step==0&&self.control.written.lock().unwrap().created>1&&self.control.receipt_open_barrier.swap(false,Ordering::AcqRel){
            self.control.entered.send(()).unwrap();self.control.release.lock().unwrap().recv_timeout(Duration::from_secs(8)).unwrap();
        }
        if self.control.block.load(Ordering::Acquire)==13{self.control.entered.send(()).unwrap();self.control.release.lock().unwrap().recv_timeout(Duration::from_secs(8)).unwrap();}
        self.check()
    }
    fn empty(&mut self)->ContractResult<()>{self.control.written.lock().unwrap().emptied+=1;self.check()}
    fn allocate(&mut self,bytes:&[u8])->ContractResult<usize>{self.check()?;let mut w=self.control.written.lock().unwrap();w.next+=1;let id=w.next;w.owned.insert(id,bytes.to_vec());Ok(id)}
    fn set(&mut self,name:&str,handle:usize)->ContractResult<()>{self.check()?;let mut w=self.control.written.lock().unwrap();let bytes=w.owned.remove(&handle).expect("transfer an owned handle once");w.transferred.push((name.into(),bytes));Ok(())}
    fn free(&mut self,handle:usize){let mut w=self.control.written.lock().unwrap();assert!(w.owned.remove(&handle).is_some());w.freed+=1;}
    fn close(&mut self)->ContractResult<()>{
        let close={let mut w=self.control.written.lock().unwrap();w.closed+=1;w.closed};self.check()?;
        if close==1{
            if self.control.write_close_advance.swap(false,Ordering::AcqRel){self.control.sequence.fetch_add(3,Ordering::AcqRel);}
            match self.control.external_on_close.load(Ordering::Acquire){
                1=>{self.control.clipboard_owner.store(98,Ordering::Release);self.control.sequence.fetch_add(1,Ordering::AcqRel);},
                2=>{self.control.written.lock().unwrap().transferred.iter_mut().rev().find(|(n,_)|n==INTERNAL).unwrap().1[0]^=1;self.control.sequence.fetch_add(1,Ordering::AcqRel);},
                3|4|5=>{let mut w=self.control.written.lock().unwrap();let data=&mut w.transferred.iter_mut().rev().find(|(n,_)|n=="CF_UNICODETEXT").unwrap().1;let offset=if self.control.external_on_close.load(Ordering::Acquire)==5{data.len()-1}else{0};data[offset]^=1;if self.control.external_on_close.load(Ordering::Acquire)==3{self.control.sequence.fetch_add(1,Ordering::AcqRel);}},
                _=>{}
            }
        }
        if close==2&&self.control.confirm_close_advance.load(Ordering::Acquire){self.control.sequence.fetch_add(1,Ordering::AcqRel);}
        Ok(())
    }
    fn sequence(&mut self)->u32{self.control.sequence.load(Ordering::Acquire)}
    fn current_owner(&mut self)->usize{self.control.clipboard_owner.load(Ordering::Acquire)}
    fn attest_write(&mut self,pending:&crate::clipboard::origin::PendingWrite,sequence:u32,text:&[u8])->ContractResult<crate::auto_paste::Receipt>{
        if self.control.attest_fail.load(Ordering::Acquire){return Err(crate::clipboard::windows::receipt_unavailable());}
        let expected=crate::auto_paste::Receipt{operation:pending.operation,owner:pending.owner,sequence,marker:pending.marker};
        let c=self.control.clone();
        crate::clipboard::windows::confirm_open_write(&expected,
            ||(c.clipboard_owner.load(Ordering::Acquire),c.sequence.load(Ordering::Acquire)),
            ||{let w=c.written.lock().unwrap();let bytes=&w.transferred.iter().rev().find(|(name,_)|name==INTERNAL).unwrap().1;Ok(bytes.as_slice().try_into().unwrap())},
            ||{let w=c.written.lock().unwrap();let actual=&w.transferred.iter().rev().find(|(name,_)|name=="CF_UNICODETEXT").unwrap().1;crate::clipboard::windows::compare_written_bytes(text,actual.len(),|offset,out|{out.copy_from_slice(&actual[offset..offset+out.len()]);true})})
    }
    fn check_receipt(&mut self,expected:&crate::auto_paste::Receipt)->crate::auto_paste::ReceiptCheck{
        use crate::auto_paste::ReceiptCheck;
        match self.stamp(){Ok(actual) if actual==*expected=>ReceiptCheck::Match,Ok(_)=>ReceiptCheck::Changed,Err(_)=>ReceiptCheck::Unknown}
    }
    fn stamp(&mut self)->ContractResult<crate::auto_paste::Receipt>{
        if self.control.stamp_fail.load(Ordering::Acquire){return Err(crate::clipboard::windows::receipt_unavailable());}
        let w=self.control.written.lock().unwrap();
        let marker=w.transferred.iter().rev().find(|(name,_)|name==INTERNAL).map(|(_,data)|data.as_slice()).ok_or_else(||ContractError::new(ErrorCode::ClipboardChanged,"synthetic marker absent"))?;
        let marker:[u8;28]=marker.try_into().unwrap();Ok(crate::auto_paste::Receipt{operation:u64::from_le_bytes(marker[20..28].try_into().unwrap()),owner:self.control.clipboard_owner.load(Ordering::Acquire),sequence:self.control.sequence.load(Ordering::Acquire),marker})
    }
}
impl Drop for MockWriter {
    fn drop(&mut self){
        if self.control.block.load(Ordering::Acquire)==12{self.control.entered.send(()).unwrap();self.control.release.lock().unwrap().recv_timeout(Duration::from_secs(8)).unwrap();}
        if !self.control.owner_alive.load(Ordering::Acquire){self.control.owner_violation.store(true,Ordering::Release);}
        self.control.written.lock().unwrap().dropped+=1;
    }
}
struct Fixture {runtime:Arc<HostRuntime>,control:Arc<Control>,entered:mpsc::Receiver<()>,release:mpsc::SyncSender<()>,committed:mpsc::Receiver<()>}
impl Drop for Fixture {fn drop(&mut self){let _=self.release.try_send(());let _=self.runtime.shutdown(Duration::from_secs(2));}}
#[test]
fn material_copy_uses_validated_history_and_origin_writer() {
    use crate::store::library::{LibraryRequest,Collection};
    use super::materials::{Action,Delivery};
    let f=fixture(vec![text("原文📌")]);
    let mut library=f.runtime.materials(LibraryRequest::Load).unwrap();
    let id=uuid::Uuid::new_v4().to_string();
    library.collections.push(Collection{id:id.clone(),name:"示例".into(),items:vec![]});
    let saved=f.runtime.materials(LibraryRequest::Save{library}).unwrap();
    let appended=f.runtime.materials(LibraryRequest::Append{revision:saved.revision,collection_id:id.clone(),clip_ids:vec!["1".into()]}).unwrap();
    let req=Delivery{op:Action::Copy,revision:appended.revision,collection_id:id,template_id:None,params:Default::default(),share_generation:None};
    assert_eq!(f.runtime.deliver(req).unwrap().text,"原文📌");
    let result=f.control.written.lock().unwrap();
    assert_eq!(result.emptied,1);
    let data=&result.transferred.iter().find(|(name,_)|name=="CF_UNICODETEXT").unwrap().1;
    assert_eq!(data,&"原文📌".encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<_>>());
    assert!(result.transferred.len()>=2);
}

#[test]
fn grants_in_any_text_format_never_reach_history() {
    let token = "0123456789ab4def8123456789abcdef.0123456789ab4defa123456789abcdef";
    let html = || WireFormat{name:"HTML Format".into(),data:STANDARD.encode(format!("<i>{token}</i>"))};
    let rich=|body:String|WireFormat{name:"HTML Format".into(),data:STANDARD.encode(body)};
    for formats in [vec![html()],vec![text("unrelated"),html()],vec![text(token)],
        vec![rich(token.replace('.', "&#46;"))],vec![rich(token.replace('.', "&#x2E;"))],
        vec![rich(token.replace('.', "</span><span>.</span><b>"))],
        vec![rich(format!(r#"<a title="{}">link</a>"#,token.replace('.', "&period;")))],
        vec![rich(token.replace('4', "&#52;"))],
        vec![rich(token.replace('.', "<span hidden>x</span>&#46;"))],
        vec![rich(token.replacen("ab", "a<span style='display: none'><span>x</span></span>b", 1))],
        vec![rich(token.replace('.', "<style>strong{color:red}</style>&period;"))]] {
        let rt=HostRuntime::for_test_memory(Arc::new(|_,_|{})).unwrap();
        rt.set_enabled(true).unwrap();
        rt.inject_response(1,response(formats)).unwrap();
        let status=rt.status();
        assert_eq!(status.counters.ignored,"1");
        assert_eq!((status.history.items,status.queue.items),(0,0));
        rt.shutdown(Duration::from_secs(2)).unwrap();
    }
}

fn fixture(formats:Vec<WireFormat>)->Fixture {
    copy_fixture(formats, None)
}
fn copy_fixture(formats: Vec<WireFormat>, directory: Option<&Path>) -> Fixture {
    let(tx,rx)=mpsc::sync_channel(8);
    let events: Events = Arc::new(move|name,_|{if name=="history_changed"{let _=tx.try_send(());}});
    let runtime = Arc::new(match directory {
        Some(dir) => HostRuntime::for_test_file(dir.join("history.sqlite3"), events),
        None => HostRuntime::for_test_memory(events),
    }.unwrap());
    let(entered_tx,entered)=mpsc::sync_channel(1);let(release,release_rx)=mpsc::sync_channel(1);
    let control=Arc::new(Control{fail:AtomicUsize::new(0),block:AtomicUsize::new(0),sequence:AtomicU32::new(50),entered:entered_tx,release:Mutex::new(release_rx),written:Mutex::new(Written::default()),owner_alive:Arc::new(AtomicBool::new(true)),owner_violation:AtomicBool::new(false),target_valid:AtomicBool::new(true),stamp_fail:AtomicBool::new(false),write_close_advance:AtomicBool::new(false),external_on_close:AtomicUsize::new(0),clipboard_owner:AtomicUsize::new(99),confirm_close_advance:AtomicBool::new(false),receipt_open_barrier:AtomicBool::new(false),attest_fail:AtomicBool::new(false)});
    let c=control.clone();*runtime.shared.test_writer.lock().unwrap()=Some(Arc::new(move||{c.written.lock().unwrap().created+=1;Ok(Box::new(MockWriter{control:c.clone(),step:0}))}));
    runtime.shared.state.lock().unwrap().origins.set_owner(99);
    runtime.shared.publish_copy_owner(99);
    runtime.set_enabled(true).unwrap();runtime.inject_response(1,response(formats)).unwrap();rx.recv_timeout(Duration::from_secs(2)).unwrap();runtime.set_enabled(false).unwrap();
    Fixture{runtime,control,entered,release,committed:rx}
}
fn text(text:&str)->WireFormat{WireFormat{name:"CF_UNICODETEXT".into(),data:STANDARD.encode(text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<_>>())}}
fn response(formats:Vec<WireFormat>)->CaptureResponse {
    let mut r=CaptureResponse::empty(&WorkerMessage{version:1,capture_id:"synthetic".into(),policy_epoch:0});
    r.result=CaptureResult::Captured;r.reason=None;r.attempts=1;r.sequence_before=1;r.sequence_locked=1;r.sequence_after=1;r.formats=formats;r
}
struct AutoPorts {runtime:Arc<HostRuntime>,control:Arc<Control>,sends:AtomicUsize,source:crate::auto_paste::ImeSource}
fn auto_observation()->crate::auto_paste::Observation{use crate::auto_paste::*;Observation{target:Target{window:1,focus:2,pid:3,tid:4,created:5,control:vec![1]},normal:true,same_desktop:true,editable_edge:true,ime:Ime::Idle,watch_valid:true}}
impl crate::auto_paste::Ports for AutoPorts {
    fn ime_source(&self)->crate::auto_paste::ImeSource{self.source.clone()}
    fn sequence(&self)->Option<u32>{Some(self.control.sequence.load(Ordering::Acquire))}
    fn writer(&self)->Option<Box<dyn crate::auto_paste::PasteWrite>>{self.runtime.auto_paste_writer(self.control.clone())}
    fn observe(&self,_:&crate::auto_paste::Target,_:&crate::auto_paste::Cancellation)->Option<crate::auto_paste::Observation>{Some(auto_observation())}
    fn hide(&self,_:&str,_:&crate::auto_paste::Cancellation)->bool{true}
    fn restore(&self,_:&crate::auto_paste::Target,_:&crate::auto_paste::Cancellation)->bool{true}
    fn released(&self,_:&crate::auto_paste::Cancellation)->bool{true}
    fn ready_to_send(&self,_:&crate::auto_paste::Target,_:&crate::auto_paste::Cancellation)->bool{true}
    fn send(&self)->u32{self.sends.fetch_add(1,Ordering::AcqRel);4}
}
fn auto_ports(f:&Fixture)->Arc<AutoPorts>{Arc::new(AutoPorts{runtime:f.runtime.clone(),control:f.control.clone(),sends:AtomicUsize::new(0),source:crate::auto_paste::ImeSource::test_ready(auto_observation().target)})}
fn auto_coordinator()->Arc<crate::auto_paste::Coordinator>{let c=Arc::new(crate::auto_paste::Coordinator::new(true));c.bind("a",Some(auto_observation()));c}
mod editor_paste {
    use super::*;
    use crate::{
        auto_paste::{editor::{EditorCommit, EditorReply, EditorTarget}, Cancellation, EditorResult, InputFact, ClipboardFact, Request},
        auto_paste_host::Host,
        manual_panel::{PanelSessions, PanelSnapshot, PanelWindow},
    };

    struct TestWindow;
    impl PanelWindow for TestWindow {
        fn hide(&self) -> Result<(), String> { Ok(()) }
        fn show(&self) -> Result<(), String> { Ok(()) }
        fn focus(&self) -> Result<(), String> { Ok(()) }
        fn publish(&self, _: &PanelSnapshot) -> Result<(), String> { Ok(()) }
    }

    #[test]
    fn followup_quick_collection_checks_the_body_and_reports_what_was_saved() {
        use crate::store::library::{Collection, LibraryRequest};
        let png = crate::png_clip::sample_png(3, 2);
        for (body, with_png) in [("", true), (" \t\r\n　", true), ("正文", true), ("  ", false)] {
            let mut formats = vec![text(body)];
            if with_png { formats.push(png_wire(&png)); }
            let data = fixture(formats);
            let rt = &data.runtime;
            let mut library = rt.materials(LibraryRequest::Load).unwrap();
            let id = uuid::Uuid::new_v4().to_string();
            library.collections.push(Collection { id: id.clone(), name: "示例".into(), items: vec![] });
            let before = rt.materials(LibraryRequest::Save { library }).unwrap();
            let panel = PanelSessions::new(true);
            let session = panel.open(&TestWindow).unwrap().session_id.unwrap();
            panel.ready(&session, &TestWindow).unwrap();
            if with_png {
                let explicit = rt.materials(LibraryRequest::AppendMixed {
                    revision: before.revision.clone(), collection_id: id.clone(),
                    clip_ids: vec!["1".into()], png_ids: vec![],
                });
                if body.trim().is_empty() {
                    assert_eq!(explicit.unwrap_err().code, ErrorCode::InvalidInput);
                    assert_eq!(rt.materials(LibraryRequest::Load).unwrap(), before);
                } else {
                    let explicit = explicit.expect("explicit text choice must work without any PNG selections");
                    assert!(explicit.collections[0].items[0].png.is_none());
                    assert_eq!(explicit.collections[0].items[0].text, body);
                }
            }
            let before = rt.materials(LibraryRequest::Load).unwrap();
            rt.choose_collection(&before.revision, Some(id)).unwrap();
            let result = rt.append_to_current(&panel, &session, "1".into());
            let after = rt.materials(LibraryRequest::Load).unwrap();
            if !with_png {
                let error = result.unwrap_err();
                assert_eq!(error.code, ErrorCode::InvalidInput);
                assert!(error.message.contains("neither nonblank Unicode text nor a valid PNG"));
                assert_eq!(after, before);
                continue;
            }
            let kind = if body.trim().is_empty() { "png" } else { "text" };
            assert_eq!(serde_json::json!(result.unwrap()), serde_json::json!(["示例", kind]));
            assert_eq!(after.collections[0].items.len(), before.collections[0].items.len() + 1);
            let saved = after.collections[0].items.last().unwrap();
            assert_eq!(saved.png.is_some(), body.trim().is_empty());
            assert_eq!(saved.text, if body.trim().is_empty() { "" } else { body });
            assert_eq!(data.control.written.lock().unwrap().emptied, 0);
        }
    }

    #[test]
    fn quick_collection_requires_a_current_selection_and_live_panel() {
        use crate::store::library::{Collection, LibraryRequest};
        let data = fixture(vec![text("保留历史原文")]);
        let rt = &data.runtime;
        let mut library = rt.materials(LibraryRequest::Load).unwrap();
        let uuid = uuid::Uuid::new_v4().to_string();
        library.collections.push(Collection { id: uuid.clone(), name: "项目".into(), items: vec![] });
        let before = rt.materials(LibraryRequest::Save { library }).unwrap();
        let panel = PanelSessions::new(true);
        let session = panel.open(&TestWindow).unwrap().session_id.unwrap();
        panel.ready(&session, &TestWindow).unwrap();
        assert_eq!(rt.append_to_current(&panel, &session, "1".into()).unwrap(), None);
        assert!(rt.choose_collection("0", Some(uuid.clone())).is_err());
        rt.choose_collection(&before.revision, Some(uuid.clone())).unwrap();
        assert!(rt.append_to_current(&panel, "expired", "1".into()).is_err());
        assert_eq!(rt.materials(LibraryRequest::Load).unwrap(), before);
        assert_eq!(rt.append_to_current(&panel, &session, "1".into()).unwrap(),
            Some(("项目".into(), materials::AppendedMaterial::Text)));
        let mut saved = rt.materials(LibraryRequest::Load).unwrap();
        assert_eq!(saved.collections[0].items.len(), 1);
        assert_eq!(saved.collections[0].items[0].text, "保留历史原文");
        saved.collections.clear();
        rt.materials(LibraryRequest::Save { library: saved }).unwrap();
        assert_eq!(rt.append_to_current(&panel, &session, "1".into()).unwrap(), None);
        assert_eq!(data.control.written.lock().unwrap().emptied, 0);
    }

    struct Editor {
        commits: Mutex<Vec<(String, String, String)>>,
        reply: Option<EditorResult>,
        wrong_reply: bool,
    }
    impl Editor {
        fn new(reply: Option<EditorResult>) -> Self {
            Self { commits: Mutex::new(Vec::new()), reply, wrong_reply: false }
        }
    }
    impl EditorTarget for Editor {
        fn restore(&self, cancel: &Cancellation) -> bool { cancel.valid() }
        fn commit(&self, request: EditorCommit<'_>) -> Option<EditorReply> {
            assert!(request.cancellation.valid());
            self.commits.lock().unwrap().push((request.operation_id.into(), request.session.into(), request.text.into()));
            Some(EditorReply {
                operation_id: if self.wrong_reply { "other".into() } else { request.operation_id.into() },
                result: self.reply?,
            })
        }
    }

    fn open(panel: &PanelSessions, host: &Host, target: Arc<dyn EditorTarget>) -> Request {
        let session_id = panel.open(&TestWindow).unwrap().session_id.unwrap();
        host.bind_editor_fixture(&session_id, target);
        panel.ready(&session_id, &TestWindow).unwrap();
        Request { session_id, request_id: "editor-1".into(), clip_id: "1".into() }
    }

    struct DesktopFixturePorts {
        io: Arc<AutoPorts>,
        panel: Arc<PanelSessions>,
        boundary: Box<dyn Fn(&str) + Send + Sync>,
        held_trigger: bool,
    }
    impl crate::auto_paste::Ports for DesktopFixturePorts {
        fn sequence(&self) -> Option<u32> { self.io.sequence() }
        fn writer(&self) -> Option<Box<dyn crate::auto_paste::PasteWrite>> { self.io.runtime.acquire_paste_writer(None) }
        fn observe(&self, _: &crate::auto_paste::Target, _: &Cancellation) -> Option<crate::auto_paste::Observation> {
            Some(desktop_observation())
        }
        fn hide(&self, session: &str, cancel: &Cancellation) -> bool {
            self.hide_copied(session, cancel)
        }
        fn hide_copied(&self, session: &str, _: &Cancellation) -> bool {
            self.panel.hide(session, &TestWindow, false).is_ok()
        }
        fn restore(&self, _: &crate::auto_paste::Target, _: &Cancellation) -> bool {
            (self.boundary)("after_hide"); true
        }
        fn released(&self, cancel: &Cancellation) -> bool {
            use crate::platform::auto_paste::{relevant_keys_released, wait_release};
            let start = std::time::Instant::now();
            let elapsed = std::cell::Cell::new(0);
            let released = || relevant_keys_released(u32::from(b'K'), |key| self.held_trigger && key == i32::from(b'K'));
            wait_release(cancel, || start + Duration::from_millis(elapsed.get()), released, || elapsed.set(elapsed.get()+1))
        }
        fn ready_to_send(&self, _: &crate::auto_paste::Target, _: &Cancellation) -> bool {
            (self.boundary)("before_dispatch"); true
        }
        fn send(&self) -> u32 { self.io.send() }
    }
    fn desktop_observation() -> crate::auto_paste::Observation {
        crate::auto_paste::Observation { editable_edge: false, ime: crate::auto_paste::Ime::Idle, ..auto_observation() }
    }

    #[test]
    fn followup_hotkey_target_changed_click_allows_only_a_fresh_enter_copy() {
        struct ChangedIme;
        impl crate::auto_paste::TargetValidity for ChangedIme {
            fn valid(&self) -> bool { true }
            fn desktop_ime_epoch(&self) -> Option<u32> { Some(2) }
        }
        let data = fixture(vec![text("copy after target change")]);
        let host = Host::new(true);
        let panel = Arc::new(PanelSessions::new(true));
        let session = panel.open(&TestWindow).unwrap().session_id.unwrap();
        assert!(host.coordinator.bind_desktop(&session, &desktop_observation()));
        panel.ready(&session, &TestWindow).unwrap();
        let io = auto_ports(&data);
        let request = |id: &str, list: bool| host.desktop_action_with(&panel, &Request {
            session_id: session.clone(), request_id: id.into(), clip_id: "1".into(),
        }, list, |_| (DesktopFixturePorts {
            io: io.clone(), panel: panel.clone(), held_trigger: false,
            boundary: Box::new(|_| panic!("spent target cannot restore or dispatch")),
        }, (!list).then(|| Arc::new(ChangedIme) as Arc<dyn crate::auto_paste::TargetValidity>)));

        let click = request("click", false).unwrap();
        assert_eq!(click.reason.as_deref(), Some("target_changed"));
        assert_eq!(click.clipboard, ClipboardFact::NotWritten);
        assert_eq!(click.input, InputFact::NotSent);
        assert!(!click.eligible);
        assert_eq!(panel.snapshot().phase, "ready");
        assert_eq!(request("click", true).unwrap().operation_id, click.operation_id);
        assert!(request("another-click", false).is_err());
        assert_eq!(data.control.written.lock().unwrap().calls, 0);
        assert_eq!(io.sends.load(Ordering::Acquire), 0);

        let copied = request("enter", true).unwrap();
        assert_ne!(click.operation_id, copied.operation_id);
        assert_eq!(copied.reason.as_deref(), Some("copied"));
        assert_eq!(copied.clipboard, ClipboardFact::Written);
        assert_eq!(copied.input, InputFact::NotSent);
        assert_eq!(panel.snapshot().phase, "hidden");
        assert_eq!(request("enter", true).unwrap().operation_id, copied.operation_id);
        assert!(request("click", true).is_err());
        assert!(request("click", false).is_err());
        assert_eq!(data.control.written.lock().unwrap().emptied, 1);
        assert_eq!(io.sends.load(Ordering::Acquire), 0);
    }

    #[test]
    fn panel_revision_busy_then_new_enter_can_only_copy() {
        let data = fixture(vec![text("copy after busy")]);
        let host = Host::new(true);
        let panel = Arc::new(PanelSessions::new(true));
        let session = panel.open(&TestWindow).unwrap().session_id.unwrap();
        assert!(host.coordinator.bind_desktop(&session, &desktop_observation()));
        panel.ready(&session, &TestWindow).unwrap();
        let io = auto_ports(&data);
        let request = |id: &str, list| host.desktop_action_with(&panel, &Request {
            session_id: session.clone(), request_id: id.into(), clip_id: "1".into(),
        }, list, |_| (DesktopFixturePorts {
            io: io.clone(), panel: panel.clone(), boundary: Box::new(|_| {}), held_trigger: false,
        }, Some(data.control.clone() as Arc<dyn crate::auto_paste::TargetValidity>)));
        let lease = data.runtime.acquire_paste_writer(None).unwrap();
        let busy = request("first", true).unwrap();
        assert_eq!(busy.reason.as_deref(), Some("busy"));
        drop(lease);
        assert_eq!(request("first", true).unwrap().operation_id, busy.operation_id);
        assert!(request("other", false).is_err());
        assert!(request("second", true).unwrap().reason.as_deref() == Some("copied"));
        assert!(request("first", true).is_err());
        assert_eq!(panel.snapshot().phase, "hidden");
        assert_eq!(io.sends.load(Ordering::Acquire), 0);
        assert_eq!(data.control.written.lock().unwrap().emptied, 1);
    }

    #[test]
    fn panel_revision_editor_buttons_refuse_unsupported_text_before_hiding() {
        for value in ["a\nb".to_string(), "🪶".repeat(257)] {
            let data = fixture(vec![text(&value)]);
            let host = Host::new(true);
            let panel = PanelSessions::new(true);
            let target = Arc::new(Editor::new(Some(EditorResult::Committed)));
            let request = open(&panel, &host, target.clone());
            let hidden = AtomicBool::new(false);
            let result = host.request_native_editor_fixture::<AutoPorts>(&panel, &data.runtime, &request, |_| {
                hidden.store(true, Ordering::Release);
                true
            }).unwrap();
            assert_eq!(result.editor_result, Some(EditorResult::Refused));
            assert!(!hidden.load(Ordering::Acquire));
            assert!(target.commits.lock().unwrap().is_empty());
            assert_eq!(data.control.written.lock().unwrap().calls, 0);
        }
    }

    #[test]
    fn panel_revision_editor_preflight_failure_allows_a_fresh_list_copy_only() {
        for list in [false, true] {
            let data = fixture(vec![text("first\nsecond")]);
            let host = Host::new(true);
            let panel = Arc::new(PanelSessions::new(true));
            let target = Arc::new(Editor::new(Some(EditorResult::Committed)));
            let mut request = open(&panel, &host, target.clone());
            let ports = DesktopFixturePorts {
                io: auto_ports(&data), panel: panel.clone(), boundary: Box::new(|_| panic!()), held_trigger: false,
            };
            if list {
                let lease = data.runtime.acquire_paste_writer(None).unwrap();
                let result = host.request_editor_list_fixture(&panel, &data.runtime, &request, &ports).unwrap();
                assert_eq!(result.reason.as_deref(), Some("busy"));
                drop(lease);
            } else {
                let result = host.request_native_editor_fixture::<AutoPorts>(&panel, &data.runtime, &request, |_| true).unwrap();
                assert_eq!(result.editor_result, Some(EditorResult::Refused));
            }
            assert_eq!(panel.snapshot().phase, "ready");
            request.request_id = "next-enter".into();
            assert!(!host.coordinator.editor_request(&request));
            let result = host.desktop_action_with(&panel, &request, true, |_| (ports, None)).unwrap();
            assert_eq!(result.reason.as_deref(), Some("copied"));
            assert_eq!(result.editor_result, None);
            assert!(target.commits.lock().unwrap().is_empty());
            assert_eq!(data.control.written.lock().unwrap().emptied, 1);
        }
    }

    #[test]
    fn panel_revision_editor_enter_copies_only_definitely_unsupported_text() {
        for value in ["one\ntwo".to_string(), "🪶".repeat(257)] {
            let data = fixture(vec![text(&value)]);
            let host = Host::new(true);
            let panel = Arc::new(PanelSessions::new(true));
            let target = Arc::new(Editor::new(Some(EditorResult::Committed)));
            let request = open(&panel, &host, target.clone());
            let ports = DesktopFixturePorts {
                io: auto_ports(&data), panel: panel.clone(), boundary: Box::new(|_| panic!()), held_trigger: false,
            };
            let result = host.request_editor_list_fixture(&panel, &data.runtime, &request, &ports).unwrap();
            assert_eq!(result.reason.as_deref(), Some("copied"));
            assert_eq!(result.input, InputFact::NotSent);
            assert!(target.commits.lock().unwrap().is_empty());
            assert_eq!(panel.snapshot().phase, "hidden");
            assert_eq!(last_written_text(&data), STANDARD.decode(text(&value).data).unwrap());
        }
    }

    #[test]
    fn panel_revision_cleaning_failure_is_specific_without_body_or_dispatch() {
        let invalid = br#"{"schema_version":2,"enabled":true,"rules":[]}"#;
        let empty = br#"{"schema_version":1,"enabled":true,"rules":[
            {"enabled":true,"source":"","kind":"any","contains":"","action":"html_to_text"}
        ]}"#;
        for config in [&invalid[..], &empty[..]] {
            for editor in [false, true] {
                let data = automatic_cleaning_fixture(config, "<script>synthetic_secret</script>");
                let host = Host::new(true);
                let panel = Arc::new(PanelSessions::new(true));
                let target = Arc::new(Editor::new(Some(EditorResult::Committed)));
                let io = auto_ports(&data);
                let ports = DesktopFixturePorts {
                    io: io.clone(), panel: panel.clone(), boundary: Box::new(|_| {}), held_trigger: false,
                };
                let result = if editor {
                    let request = open(&panel, &host, target.clone());
                    host.request_editor_list_fixture(&panel, &data.runtime, &request, &ports).unwrap()
                } else {
                    let session = panel.open(&TestWindow).unwrap().session_id.unwrap();
                    assert!(host.coordinator.bind_desktop(&session, &desktop_observation()));
                    panel.ready(&session, &TestWindow).unwrap();
                    let request = Request { session_id: session, request_id: "paste".into(), clip_id: "1".into() };
                    host.desktop_action_with(&panel, &request, true, |_| (ports,
                        Some(data.control.clone() as Arc<dyn crate::auto_paste::TargetValidity>))).unwrap()
                };
                assert_eq!(result.reason.as_deref(), Some("cleaning_failed"));
                assert_eq!(result.editor_result, None);
                assert!(!serde_json::to_string(&result).unwrap().contains("synthetic_secret"));
                assert_eq!((result.clipboard, result.input), (ClipboardFact::NotWritten, InputFact::NotSent));
                assert_eq!(io.sends.load(Ordering::Acquire), 0);
                assert!(target.commits.lock().unwrap().is_empty());
                assert_eq!(data.control.written.lock().unwrap().calls, 0);
            }
        }
    }

    #[test]
    fn review_disabled_list_enter_returns_busy_without_side_effects() {
        let host = Host::new(false);
        let panel = Arc::new(PanelSessions::new(true));
        let session = panel.open(&TestWindow).unwrap().session_id.unwrap();
        host.coordinator.bind(&session, None);
        panel.ready(&session, &TestWindow).unwrap();
        let request = Request { session_id: session, request_id: "enter".into(), clip_id: "1".into() };
        let data = fixture(vec![text("clip")]);
        let io = auto_ports(&data);
        let result = host.desktop_action_with(&panel, &request, true, |_| (DesktopFixturePorts {
            io: io.clone(), panel: panel.clone(), boundary: Box::new(|_| {}), held_trigger: false,
        }, None));
        assert_eq!(result.unwrap_err(), ContractError::new(ErrorCode::Busy, "desktop paste disabled"));
        assert!(host.coordinator.snapshot().operation_id.is_none());
        assert_eq!(panel.snapshot().phase, "ready");
        assert_eq!(io.sends.load(Ordering::Acquire), 0);
        assert_eq!(data.control.written.lock().unwrap().calls, 0);
    }

    #[test]
    fn automatic_cleaning_applies_to_desktop_gestures_and_copy_only_fallback() {
        let config = br#"{"schema_version":1,"enabled":true,"rules":[
            {"enabled":true,"source":"","kind":"any","contains":"","action":"trim"}
        ]}"#;
        for (list, copy_only) in [(false, false), (true, false), (true, true)] {
            let data = automatic_cleaning_fixture(config, "  原文  ");
            let panel = Arc::new(PanelSessions::new(true));
            let host = Host::new(true);
            let session = panel.open(&TestWindow).unwrap().session_id.unwrap();
            if copy_only {
                host.coordinator.bind(&session, None);
            } else {
                assert!(host.coordinator.bind_desktop(&session, &desktop_observation()));
            }
            panel.ready(&session, &TestWindow).unwrap();
            let request = Request { session_id: session, request_id: "reuse".into(), clip_id: "1".into() };
            let ports = DesktopFixturePorts {
                io: auto_ports(&data), panel: panel.clone(), boundary: Box::new(|_| {}), held_trigger: false,
            };
            let result = host.desktop_action_with(&panel, &request, list, |_| {
                (ports, (!copy_only).then(|| data.control.clone() as Arc<dyn crate::auto_paste::TargetValidity>))
            }).unwrap();
            assert_eq!(result.input, if copy_only { InputFact::NotSent } else { InputFact::Complete });
            assert_eq!(last_written_text(&data), STANDARD.decode(text("原文").data).unwrap());
            data.runtime.write_stored_text(1).unwrap();
            assert_eq!(last_written_text(&data), STANDARD.decode(text("  原文  ").data).unwrap());
        }
    }

    #[test]
    fn desktop_panel_enter_and_button_share_admission_writer_receipt_and_dispatch() {
        let contract: serde_json::Value = serde_json::from_str(include_str!("../../tests/fixtures/contracts/list_enter_v1.json")).unwrap();
        for case in ["button", "list", "copy_only", "invalid_at_admission", "invalid_after_hide",
            "invalid_after_write", "external_before_write", "external_after_write", "seal", "replace", "unknown_write", "copy_missing", "copy_unknown", "held_trigger", "writer_invalidation"] {
            let full = "完整正文😀".repeat(3000);
            let data = fixture(vec![text(&full)]);
            let io = auto_ports(&data);
            let panel = Arc::new(PanelSessions::new(true));
            let host = Arc::new(Host::new(true));
            let session = panel.open(&TestWindow).unwrap().session_id.unwrap();
            let copy_only = matches!(case, "copy_only" | "copy_missing" | "copy_unknown");
            if copy_only { host.coordinator.bind(&session, None); }
            else { assert!(host.coordinator.bind_desktop(&session, &desktop_observation())); }
            panel.ready(&session, &TestWindow).unwrap();
            let request = Request { session_id: session.clone(), request_id: "action".into(), clip_id:if case == "copy_missing" {"99"} else {"1"}.into() };
            if case == "invalid_at_admission" { data.control.target_valid.store(false, Ordering::Release); }
            if matches!(case,"unknown_write" | "copy_unknown") { data.control.attest_fail.store(true, Ordering::Release); }
            let boundary = {
                let host = host.clone();
                let panel = panel.clone();
                let session = session.clone();
                let control = data.control.clone();
                move |stage: &str| {
                    let concurrent = Request { session_id: session.clone(), request_id:"other".into(), clip_id:"1".into() };
                    assert!(host.desktop_action_with::<DesktopFixturePorts>(&panel, &concurrent, false,
                        |_| panic!("second gesture acquired ports")).is_err());
                    match (case, stage) {
                        ("invalid_after_hide","after_hide") | ("invalid_after_write","before_dispatch") =>
                            control.target_valid.store(false, Ordering::Release),
                        ("external_before_write","after_hide") | ("external_after_write","before_dispatch") =>
                            { control.sequence.fetch_add(1, Ordering::AcqRel); }
                        ("seal","after_hide") => host.seal(),
                        ("replace","after_hide") => {
                            host.cancel();
                            let next = panel.open(&TestWindow).unwrap().session_id.unwrap();
                            host.coordinator.bind(&next, None);
                        }
                        _ => {}
                    }
                }
            };
            let ports = DesktopFixturePorts { io:io.clone(), panel:panel.clone(), boundary:Box::new(boundary), held_trigger:case=="held_trigger" };
            let run = || host.desktop_action_with(&panel, &request, case != "button",
                |_| (ports, (!copy_only).then(|| data.control.clone() as Arc<dyn crate::auto_paste::TargetValidity>))).unwrap();
            let result = if case == "writer_invalidation" {
                data.control.block.store(13,Ordering::Release);
                std::thread::scope(|scope| {
                    let task=scope.spawn(run);
                    data.entered.recv_timeout(Duration::from_secs(2)).unwrap();
                    data.control.target_valid.store(false,Ordering::Release);
                    data.control.block.store(0,Ordering::Release);
                    data.release.send(()).unwrap();
                    task.join().unwrap()
                })
            } else { run() };
            let expected_write = !matches!(case, "held_trigger" | "copy_missing" | "external_before_write" | "replace" | "seal");
            let sent = matches!(case,"list" | "button");
            let copy = matches!(case,"writer_invalidation" | "copy_only" | "invalid_at_admission" | "invalid_after_hide");
            assert_eq!(io.sends.load(Ordering::Acquire), usize::from(sent), "{case}");
            assert_eq!(result.reason.as_deref()==Some("copied"), copy, "{case}");
            assert_eq!(result.clipboard, match case {
                "unknown_write" | "copy_unknown" => ClipboardFact::Unknown,
                "copy_missing" | "held_trigger" => ClipboardFact::NotWritten,
                "external_before_write" | "external_after_write" => ClipboardFact::Changed,
                "replace" | "seal" => ClipboardFact::NotWritten,
                _ => ClipboardFact::Written,
            }, "{case}");
            let written = data.control.written.lock().unwrap();
            assert_eq!(written.emptied, usize::from(expected_write), "{case}");
            if expected_write {
                let payloads:Vec<_> = written.transferred.iter().filter(|(name,_)| name=="CF_UNICODETEXT").collect();
                assert_eq!(payloads.len(),1);
                assert_eq!(payloads[0].1, full.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<_>>());
            }
            drop(written);
            assert_eq!(host.coordinator.latest_receipt_or_snapshot().operation_id, result.operation_id);
            if case != "replace" {
                let replay = host.desktop_action_with::<DesktopFixturePorts>(&panel, &request, true, |_| panic!("duplicate acquired ports")).unwrap();
                assert_eq!(replay.operation_id, result.operation_id);
            }
            let example = match case {
                "list" | "button" => Some("sent"),
                "writer_invalidation" | "invalid_after_hide" | "invalid_at_admission" | "copy_only" => Some("copied"),
                "external_before_write" | "external_after_write" => Some("external_change"),
                "unknown_write" | "copy_unknown" => Some("unknown_write"), "copy_missing" => Some("not_written"), _ => None,
            };
            if let Some(example) = example {
                let mut expected = contract["terminal"][example].clone();
                let actual = serde_json::to_value(&result).unwrap();
                for field in ["revision","session_id","request_id","clip_id","operation_id"] { expected[field] = actual[field].clone(); }
                assert_eq!(actual, expected, "{case}");
            }
            if copy { assert_eq!(panel.snapshot().phase, "hidden"); }
            if matches!(case, "copy_missing" | "copy_unknown") { assert_eq!(panel.snapshot().phase, "ready"); }
        }
    }

    #[test]
    #[ignore = "requires the isolated headless JupyterLab browser harness"]
    fn editor_paste_offline_panel_to_jupyterlab() {
        let expected = match std::env::var("PINFEATHER_OFFLINE_BROWSER_CASE").as_deref() {
            Ok("insertion") => EditorResult::Committed,
            Ok("selection-aba") => EditorResult::Refused,
            _ => panic!("explicit offline browser case required"),
        };
        let full = "前缀\n🪶".repeat(7000) + "结尾";
        let data = fixture(vec![text(&full)]);
        let host = Host::new(true);
        let panel = PanelSessions::new(true);
        let window = TestWindow;
        let session_id = panel.open(&window).unwrap().session_id.unwrap();
        crate::auto_paste::editor::broker::windows::handoff::tests::with_offline_browser_editor(&session_id, |target| {
            host.bind_editor_fixture(&session_id, target);
            panel.ready(&session_id, &window).unwrap();
            let request = Request { session_id: session_id.clone(), request_id: "editor-1".into(), clip_id: "1".into() };
            let repeat = Request { session_id: session_id.clone(), request_id: "repeat".into(), clip_id: "1".into() };
            let result = host.request_editor_fixture::<AutoPorts>(&panel, &data.runtime, &request, |_| {
                let duplicate = host.request_editor_fixture::<AutoPorts>(&panel, &data.runtime, &repeat, |_| {
                    panic!("a duplicate must not hide the panel")
                }).unwrap();
                assert_eq!(duplicate.phase, "running");
                panel.hide(&session_id, &window, false).is_ok()
            }).unwrap();
            assert_eq!(result.editor_result, Some(expected));
            assert_eq!(result.input, InputFact::NotSent);
            assert_eq!(result.clipboard, ClipboardFact::NotWritten);
            let duplicate = host.request_editor_fixture::<AutoPorts>(&panel, &data.runtime, &repeat, |_| {
                panic!("a completed operation must not hide the panel again")
            }).unwrap();
            assert_eq!(duplicate.operation_id, result.operation_id);
        });
        assert_eq!(data.control.written.lock().unwrap().created, 0);
    }

    #[test]
    fn editor_paste_reads_full_history_and_commits_once_without_native_write() {
        let full = "前缀\n🪶".repeat(crate::contracts::MAX_TEXT_FRAME_BYTES / 3) + "结尾";
        let data = fixture(vec![text(&full)]);
        let host = Host::new(true);
        let panel = PanelSessions::new(true);
        let target = Arc::new(Editor::new(Some(EditorResult::Committed)));
        let mut request = open(&panel, &host, target.clone());
        assert!(host.coordinator.snapshot().eligible);

        let result = host.request_editor_fixture::<AutoPorts>(&panel, &data.runtime, &request, |_| {
            let repeated = Request {
                session_id: request.session_id.clone(), request_id: "in-flight".into(), clip_id: "1".into(),
            };
            let running = host.request_editor_fixture::<AutoPorts>(&panel, &data.runtime, &repeated, |_| {
                panic!("an in-flight request must not hide or dispatch again")
            }).unwrap();
            assert_eq!(running.phase, "running");
            assert_eq!(running.request_id.as_deref(), Some("editor-1"));
            panel.hide(&request.session_id, &TestWindow, false).is_ok()
        }).unwrap();
        assert_eq!(result.editor_result, Some(EditorResult::Committed));
        assert_eq!(result.input, InputFact::NotSent);
        assert_eq!(result.clipboard, ClipboardFact::NotWritten);
        assert_eq!(serde_json::to_value(&result).unwrap()["editor_result"], "committed");
        request.request_id = "different-click".into();
        let duplicate = host.request_editor_fixture::<AutoPorts>(&panel, &data.runtime, &request, |_| panic!("duplicate hide")).unwrap();
        assert_eq!(duplicate.operation_id, result.operation_id);
        assert_eq!(
            *target.commits.lock().unwrap(),
            [(result.operation_id.unwrap(), request.session_id, full)],
        );
        assert_eq!(data.control.written.lock().unwrap().created, 0);
    }

    #[test]
    fn editor_paste_refuses_stale_panel_missing_text_and_cancelled_return_before_commit() {
        let data = fixture(vec![text("synthetic text")]);
        let host = Host::new(true);
        let panel = PanelSessions::new(true);
        let target = Arc::new(Editor::new(Some(EditorResult::Committed)));
        let stale = open(&panel, &host, target.clone());
        let mut request = open(&panel, &host, target.clone());
        assert!(host.request_editor_fixture::<AutoPorts>(&panel, &data.runtime, &stale, |_| panic!("stale hide")).is_err());
        request.clip_id = "2".into();
        let mut hidden = false;
        let result = host.request_editor_fixture::<AutoPorts>(&panel, &data.runtime, &request, |_| {
            hidden = true;
            false
        }).unwrap();
        assert!(!hidden);
        assert_eq!(result.editor_result, Some(EditorResult::Refused));

        let request = open(&panel, &host, target.clone());
        let result = host.request_editor_fixture::<AutoPorts>(&panel, &data.runtime, &request, |_| {
            host.cancel_session(&request.session_id);
            true
        }).unwrap();
        assert_eq!(result.editor_result, Some(EditorResult::Refused));
        assert!(target.commits.lock().unwrap().is_empty());
    }

    #[test]
    fn editor_paste_unconfirmed_result_quarantines_new_editor_attempts() {
        for wrong_reply in [false, true] {
            let data = fixture(vec![text("synthetic text")]);
            let host = Host::new(true);
            let panel = PanelSessions::new(true);
            let mut editor = Editor::new(wrong_reply.then_some(EditorResult::Committed));
            editor.wrong_reply = wrong_reply;
            let target = Arc::new(editor);
            let request = open(&panel, &host, target.clone());
            let result = host.request_editor_fixture::<AutoPorts>(&panel, &data.runtime, &request, |_| true).unwrap();
            assert_eq!(result.editor_result, Some(EditorResult::Unknown));
            let next = open(&panel, &host, target.clone());
            assert!(!host.coordinator.snapshot().eligible);
            let result = host.request_editor_fixture::<AutoPorts>(&panel, &data.runtime, &next, |_| panic!("uncertain target hid panel")).unwrap();
            assert_eq!(result.editor_result, Some(EditorResult::Unknown));
            assert_eq!(target.commits.lock().unwrap().len(), 1);
            assert_eq!(data.control.written.lock().unwrap().created, 0);
        }
    }

    fn assert_native_refusal(result: &crate::auto_paste::Snapshot, request: &Request) {
        let operation = result.operation_id.as_ref().expect("request-local operation ID");
        assert_eq!(operation.len(), 32);
        assert!(operation.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(serde_json::to_value(result).unwrap(), serde_json::json!({
            "revision": result.revision, "enabled": result.enabled, "eligible": false,
            "session_id": request.session_id, "request_id": request.request_id, "clip_id": request.clip_id,
            "operation_id": operation, "phase": "terminal", "clipboard": "not_written",
            "input": "not_sent", "reason": null, "editor_result": "refused",
        }));
    }

    #[test]
    fn native_editor_unadmitted_requests_get_their_own_zero_write_receipt() {
        let data = fixture(vec![text("synthetic text")]);
        let host = Host::new(true);
        let panel = PanelSessions::new(true);
        let target = Arc::new(Editor::new(Some(EditorResult::Committed)));
        let stale = open(&panel, &host, target.clone());
        let request = open(&panel, &host, target.clone());
        let call = |request: &Request| host.request_native_editor_fixture::<AutoPorts>(&panel, &data.runtime,
            request, |_| panic!("unadmitted request must not hide the panel")).unwrap();
        let before = serde_json::to_value(host.coordinator.snapshot()).unwrap();
        assert_native_refusal(&call(&stale), &stale);
        assert_eq!(serde_json::to_value(host.coordinator.snapshot()).unwrap(), before);

        let repeat = Request { session_id: request.session_id.clone(), request_id: "other-click".into(), clip_id: "2".into() };
        let result = host.request_native_editor_fixture::<AutoPorts>(&panel, &data.runtime, &request, |_| {
            let running = host.coordinator.snapshot();
            let refused = call(&repeat);
            assert_native_refusal(&refused, &repeat);
            assert_ne!(refused.operation_id, running.operation_id);
            assert_eq!(serde_json::to_value(call(&request)).unwrap(), serde_json::to_value(running).unwrap());
            true
        }).unwrap();
        assert_eq!(result.editor_result, Some(EditorResult::Committed));
        let refused = call(&repeat);
        assert_native_refusal(&refused, &repeat);
        assert_ne!(refused.operation_id, result.operation_id);
        assert_eq!(serde_json::to_value(call(&request)).unwrap(), serde_json::to_value(&result).unwrap());

        let revoked = open(&panel, &host, target.clone());
        host.coordinator.cancel();
        let before = serde_json::to_value(host.coordinator.snapshot()).unwrap();
        assert_native_refusal(&call(&revoked), &revoked);
        assert_eq!(serde_json::to_value(host.coordinator.snapshot()).unwrap(), before);

        host.seal();
        let stopped = serde_json::to_value(host.coordinator.snapshot()).unwrap();
        assert_native_refusal(&call(&stale), &stale);
        assert_eq!(serde_json::to_value(host.coordinator.snapshot()).unwrap(), stopped);
        assert_eq!(target.commits.lock().unwrap().len(), 1);
    }

    #[test]
    fn round2_duplicate_during_slot_claim_reuses_the_editor_operation() {
        let data = fixture(vec![text("synthetic text")]);
        let host = Host::new(true);
        let panel = PanelSessions::new(true);
        let target = Arc::new(Editor::new(Some(EditorResult::Committed)));
        let request = open(&panel, &host, target.clone());
        let (claimed, reached) = mpsc::sync_channel(1);
        let (resume, resumed) = mpsc::sync_channel(1);
        *host.after_slot_claim.lock().unwrap() = Some(Box::new(move || {
            claimed.send(()).unwrap();
            resumed.recv_timeout(Duration::from_secs(2)).unwrap();
        }));
        let (duplicate, other, result) = std::thread::scope(|scope| {
            let worker = scope.spawn(|| host.request_native_editor_fixture::<AutoPorts>(
                &panel, &data.runtime, &request, |_| true).unwrap());
            reached.recv_timeout(Duration::from_secs(2)).unwrap();
            let duplicate = host.request_native_editor_fixture::<AutoPorts>(
                &panel, &data.runtime, &request, |_| panic!("duplicate reached hide")).unwrap();
            let different = Request { session_id: request.session_id.clone(), request_id: request.request_id.clone(), clip_id: "2".into() };
            let other = host.request_native_editor_fixture::<AutoPorts>(
                &panel, &data.runtime, &different, |_| panic!("busy different request reached hide")).unwrap();
            resume.send(()).unwrap();
            (duplicate, other, worker.join().unwrap())
        });
        assert_eq!(duplicate.phase, "running");
        assert_eq!(duplicate.editor_result, None);
        assert_eq!(duplicate.session_id, result.session_id);
        assert_eq!(duplicate.request_id, result.request_id);
        assert_eq!(duplicate.clip_id, result.clip_id);
        assert_eq!(duplicate.operation_id, result.operation_id);
        assert_eq!(other.editor_result, Some(EditorResult::Refused));
        assert_ne!(other.operation_id, result.operation_id);
        assert_eq!(result.editor_result, Some(EditorResult::Committed));
        assert_eq!(target.commits.lock().unwrap().len(), 1);
    }

    #[test]
    fn round2_copy_panel_preserves_the_latest_unknown_editor_receipt() {
        let data = fixture(vec![text("synthetic text")]);
        let host = Host::new(true);
        let panel = PanelSessions::new(true);
        let request = open(&panel, &host, Arc::new(Editor::new(None)));
        let unknown = host.request_native_editor_fixture::<AutoPorts>(
            &panel, &data.runtime, &request, |_| true).unwrap();
        assert_eq!(unknown.editor_result, Some(EditorResult::Unknown));
        host.cancel();
        let copy = panel.open(&TestWindow).unwrap();
        let copy_session = copy.session_id.unwrap();
        drop(panel.bind_waiting(&copy_session, || host.coordinator.bind_deferred(&copy_session, None)).unwrap());
        assert_eq!(panel.ready(&copy_session, &TestWindow).unwrap().phase, "ready");

        let local = tauri::Url::parse("http://tauri.localhost/").unwrap();
        let query = |label| crate::commands::auto_paste_state_for_window(label, &local, &host.coordinator).unwrap();
        let current = query("quick-panel");
        assert_eq!(current.phase, "bound");
        assert_eq!(current.session_id.as_deref(), Some(copy_session.as_str()));
        assert!(!current.eligible);
        assert_eq!(current.editor_result, None);
        let latest = query("main");
        assert!(!latest.eligible);
        assert_eq!(latest.revision, current.revision);
        assert!(latest.revision.parse::<u64>().unwrap() > unknown.revision.parse::<u64>().unwrap());
        let mut expected = unknown;
        expected.revision = current.revision;
        assert_eq!(serde_json::to_value(latest).unwrap(), serde_json::to_value(expected).unwrap());
        assert_outcome(data.runtime.copy_panel_text(&panel, &copy_session, super::request()).unwrap(),
            CopyOutcome::Copied, None);
    }

    #[test]
    fn review_main_query_keeps_unknown_after_completed_desktop_copy() {
        let data = fixture(vec![text("clip")]);
        let panel = Arc::new(PanelSessions::new(true));
        let host = Host::new(true);
        let editor = open(&panel, &host, Arc::new(Editor::new(None)));
        let unknown = host.request_native_editor_fixture::<AutoPorts>(&panel, &data.runtime, &editor, |_| true).unwrap();
        assert_eq!(unknown.editor_result, Some(EditorResult::Unknown));

        host.cancel();
        let session = panel.open(&TestWindow).unwrap().session_id.unwrap();
        host.coordinator.bind(&session, None);
        panel.ready(&session, &TestWindow).unwrap();
        let copy = Request { session_id: session, request_id: "copy".into(), clip_id: "1".into() };
        let copied = host.desktop_action_with(&panel, &copy, true, |_| (DesktopFixturePorts {
            io: auto_ports(&data), panel: panel.clone(), boundary: Box::new(|_| {}), held_trigger: false,
        }, None)).unwrap();
        assert_eq!(copied.reason.as_deref(), Some("copied"));
        assert_ne!(copied.operation_id, unknown.operation_id);
        let url = tauri::Url::parse("http://tauri.localhost/").unwrap();
        let query = |window| crate::commands::auto_paste_state_for_window(window, &url, &host.coordinator).unwrap();
        assert_eq!(query("quick-panel").operation_id, copied.operation_id);
        let main = query("main");
        assert_eq!(main.operation_id, copied.operation_id);
        assert_eq!(main.editor_result, None);
        assert_eq!(main.reason.as_deref(), Some("copied"));
        assert_eq!(serde_json::to_value(&main).unwrap()["unresolved_editor"], true);
        assert_eq!(host.coordinator.unknown_editor_receipt().unwrap().operation_id, unknown.operation_id);
        assert_eq!(main.revision, copied.revision);
    }

    #[test]
    fn round5_replayed_unknown_survives_a_copy_only_panel_rebind() {
        let data = fixture(vec![text("synthetic text")]);
        let host = Host::new(true);
        let panel = PanelSessions::new(true);
        let target = Arc::new(Editor::new(None));
        let request = open(&panel, &host, target.clone());
        let unknown = host.request_native_editor_fixture::<AutoPorts>(
            &panel, &data.runtime, &request, |_| true).unwrap();
        assert_eq!(unknown.editor_result, Some(EditorResult::Unknown));
        assert!(unknown.operation_id.is_some());

        host.cancel();
        let copy_session = panel.open(&TestWindow).unwrap().session_id.unwrap();
        drop(panel.bind_waiting(&copy_session, || host.coordinator.bind_deferred(&copy_session, None)).unwrap());
        let current = host.coordinator.snapshot();
        assert_eq!(current.phase, "bound");
        assert_eq!(current.session_id.as_deref(), Some(copy_session.as_str()));
        assert_ne!(current.revision, unknown.revision);

        let replay = |request: &Request| host.request_native_editor_fixture::<AutoPorts>(
            &panel, &data.runtime, request, |_| panic!("replay must not hide the copy-only panel")).unwrap();
        let replayed = replay(&request);
        assert_eq!(replayed.editor_result, Some(EditorResult::Unknown));
        assert_eq!(replayed.operation_id, unknown.operation_id);
        let mut expected = unknown;
        expected.revision = current.revision;
        assert_eq!(serde_json::to_value(replayed).unwrap(), serde_json::to_value(&expected).unwrap());

        let request_with = |session_id: &str, request_id: &str, clip_id: &str| Request {
            session_id: session_id.into(), request_id: request_id.into(), clip_id: clip_id.into(),
        };
        for different in [
            request_with(&copy_session, &request.request_id, &request.clip_id),
            request_with(&request.session_id, &"b".repeat(32), &request.clip_id),
            request_with(&request.session_id, &request.request_id, "2"),
        ] {
            let refused = replay(&different);
            assert_native_refusal(&refused, &different);
            assert_ne!(refused.operation_id, expected.operation_id);
        }
        assert_eq!(target.commits.lock().unwrap().len(), 1);
    }

    #[test]
    fn round4_copy_panel_bound_before_unknown_gets_the_same_state_by_query_and_event() {
        struct UnconfirmedEditor<F>(F);
        impl<F: Fn(&str) + Send + Sync> EditorTarget for UnconfirmedEditor<F> {
            fn restore(&self, cancel: &Cancellation) -> bool { cancel.valid() }
            fn commit(&self, request: EditorCommit<'_>) -> Option<EditorReply> {
                (self.0)(request.operation_id);
                None
            }
        }

        let data = fixture(vec![text("synthetic text")]);
        let host = Arc::new(Host::new(true));
        let panel = Arc::new(PanelSessions::new(true));
        let overlapped = Arc::new(Mutex::new(None));
        let target = {
            let (host, panel, overlapped) = (Arc::downgrade(&host), panel.clone(), overlapped.clone());
            Arc::new(UnconfirmedEditor(move |operation: &str| {
                let host = host.upgrade().unwrap();
                let running = host.coordinator.snapshot();
                assert_eq!(running.phase, "running");
                assert_eq!(running.operation_id.as_deref(), Some(operation));
                host.cancel();
                let copy_session = panel.open(&TestWindow).unwrap().session_id.unwrap();
                drop(panel.bind_waiting(&copy_session, || host.coordinator.bind_deferred(&copy_session, None)).unwrap());
                let bound = host.coordinator.snapshot();
                assert_eq!(bound.phase, "bound");
                assert_eq!(bound.session_id.as_deref(), Some(copy_session.as_str()));
                *overlapped.lock().unwrap() = Some((running.operation_id.unwrap(), bound.revision, copy_session));
            }))
        };
        let request = open(&panel, &host, target);
        let unknown = host.request_native_editor_fixture::<AutoPorts>(
            &panel, &data.runtime, &request, |_| true).unwrap();
        assert_eq!(unknown.editor_result, Some(EditorResult::Unknown));

        let (operation, bound_revision, copy_session) = overlapped.lock().unwrap().take().unwrap();
        let local = tauri::Url::parse("http://tauri.localhost/").unwrap();
        let query = |label| crate::commands::auto_paste_state_for_window(label, &local, &host.coordinator).unwrap();
        let latest = query("main");
        assert_eq!(latest.editor_result, Some(EditorResult::Unknown));
        assert!(latest.revision.parse::<u64>().unwrap() > bound_revision.parse::<u64>().unwrap());
        assert_eq!(serde_json::to_value(latest).unwrap(), serde_json::json!({
            "revision": unknown.revision, "enabled": true, "eligible": false,
            "session_id": request.session_id, "request_id": request.request_id, "clip_id": request.clip_id,
            "operation_id": operation, "phase": "terminal", "clipboard": "not_written",
            "input": "not_sent", "reason": null, "editor_result": "unknown",
        }));
        let mut event = None;
        host.publish_request_state(true, &unknown, |snapshot| event = Some(snapshot));
        let event = event.expect("the old editor completion must publish the current panel state");
        let current = query("quick-panel");
        assert_eq!(current.revision, unknown.revision);
        assert_eq!(event.revision, current.revision);
        assert_eq!(serde_json::to_value(&current).unwrap(), serde_json::to_value(event).unwrap());
        assert_eq!(current.phase, "bound");
        assert_eq!(current.session_id.as_deref(), Some(copy_session.as_str()));
        assert!(!current.eligible);
        assert_eq!(current.editor_result, None);
        assert_eq!(panel.ready(&copy_session, &TestWindow).unwrap().phase, "ready");
        assert_outcome(data.runtime.copy_panel_text(&panel, &copy_session, super::request()).unwrap(),
            CopyOutcome::Copied, None);
    }

    #[test]
    fn native_editor_unknown_survives_failed_rebind_and_unrelated_request() {
        let data = fixture(vec![text("synthetic text")]);
        let host = Host::new(true);
        let panel = PanelSessions::new(true);
        let target = Arc::new(Editor::new(None));
        let request = open(&panel, &host, target.clone());
        let unknown = host.request_native_editor_fixture::<AutoPorts>(&panel, &data.runtime, &request, |_| true).unwrap();
        assert_eq!(unknown.editor_result, Some(EditorResult::Unknown));
        let next = open(&panel, &host, target.clone());
        assert!(!host.coordinator.snapshot().eligible);
        let refused = host.request_native_editor_fixture::<AutoPorts>(&panel, &data.runtime, &next,
            |_| panic!("uncertain editor must not initiate a second paste")).unwrap();
        assert_native_refusal(&refused, &next);
        assert_ne!(refused.operation_id, unknown.operation_id);
        assert_eq!(serde_json::to_value(host.coordinator.snapshot()).unwrap(), serde_json::to_value(unknown).unwrap());
        assert_eq!(target.commits.lock().unwrap().len(), 1);
    }
}

fn arm_test_token(token:&Arc<crate::auto_paste::Cancellation>){
    let f=auto_observation();let source=crate::auto_paste::ImeSource::test_ready(f.target.clone());
    let mut gate=crate::native_ime_gate::OperationGate::new(source,f.target.clone(),uuid::Uuid::new_v4().as_u128(),token.deadline()).unwrap();
    gate.qualify(crate::native_ime_contract::Stage::PreWrite,f).unwrap();assert!(token.bind_ime(gate.permit().unwrap()));
}
#[test]
fn native_ime_real_writer_rejects_an_unarmed_operation_before_queue(){
    use crate::auto_paste::*;
    let f=fixture(vec![text("synthetic unarmed IME")]);
    let(tx,queued)=mpsc::sync_channel(1);*f.runtime.shared.auto_copy_queued.lock().unwrap()=Some(tx);
    let mut writer=f.runtime.auto_paste_writer(f.control.clone()).unwrap();
    let token=Arc::new(Cancellation::new(Instant::now()+Duration::from_secs(3)));
    assert_eq!(writer.write("1",50,token),Err(ClipboardFact::NotWritten));
    assert!(queued.try_recv().is_err(),"an unarmed token must be rejected before queue admission");
    assert!(f.control.written.lock().unwrap().transferred.is_empty());
}
#[test]
fn native_ime_worker_checks_revocation_after_open_before_empty(){
    use crate::auto_paste::*;
    let f=fixture(vec![text("synthetic IME after open")]);f.control.block.store(1,Ordering::Release);
    let p=auto_ports(&f);let pp=p.clone();let c=auto_coordinator();
    let task=std::thread::spawn(move||c.execute("a","r","1",&*pp));
    f.entered.recv_timeout(Duration::from_secs(3)).unwrap();p.source.dirty();f.release.send(()).unwrap();
    let result=task.join().unwrap();assert_eq!(result.clipboard,ClipboardFact::NotWritten);assert_eq!(result.input,InputFact::NotSent);
    let w=f.control.written.lock().unwrap();assert_eq!(w.emptied,0);assert!(w.transferred.is_empty());assert_eq!(p.sends.load(Ordering::Acquire),0);
}
#[test]
fn native_ime_worker_checks_revocation_after_queue_admission(){
    use crate::auto_paste::*;
    let f=fixture(vec![text("synthetic IME queued")]);let p=auto_ports(&f);let pp=p.clone();let c=auto_coordinator();
    let(tx,queued)=mpsc::sync_channel(1);*f.runtime.shared.auto_copy_queued.lock().unwrap()=Some(tx);
    let state=f.runtime.shared.state.lock().unwrap();
    let task=std::thread::spawn(move||c.execute("a","r","1",&*pp));
    queued.recv_timeout(Duration::from_secs(3)).unwrap();p.source.dirty();drop(state);
    let result=task.join().unwrap();assert_eq!(result.clipboard,ClipboardFact::NotWritten);assert_eq!(result.input,InputFact::NotSent);
    let w=f.control.written.lock().unwrap();assert_eq!(w.emptied,0);assert!(w.transferred.is_empty());assert_eq!(p.sends.load(Ordering::Acquire),0);
}
#[test]
fn auto_paste_runtime_receipt_is_for_completed_write_close(){
    use crate::auto_paste::*;
    let f=fixture(vec![text("synthetic completed receipt")]);f.control.write_close_advance.store(true,Ordering::Release);
    let p=auto_ports(&f);let result=auto_coordinator().execute("a","r","1",&*p);
    assert_eq!(result.clipboard,ClipboardFact::Written);assert_eq!(result.input,InputFact::Complete);
    assert_eq!(f.control.sequence.load(Ordering::Acquire),53);assert_eq!(p.sends.load(Ordering::Acquire),1);
    let w=f.control.written.lock().unwrap();let marker=w.transferred.iter().find(|(n,_)|n==INTERNAL).unwrap().1.clone();drop(w);
    assert_eq!(f.runtime.shared.state.lock().unwrap().origins.classify(Some(&marker),Some(99),53),Classification::Internal);
}
#[test]
fn auto_paste_runtime_receipt_rejects_body_tamper_with_preserved_metadata(){
    use crate::auto_paste::*;
    let f=fixture(vec![text("synthetic raw body")]);f.control.external_on_close.store(4,Ordering::Release);
    let p=auto_ports(&f);let result=auto_coordinator().execute("a","r","1",&*p);
    assert_eq!(result.clipboard,ClipboardFact::Changed);assert_eq!(result.input,InputFact::NotSent);
    assert_eq!(p.sends.load(Ordering::Acquire),0);
}
#[test]
fn auto_paste_runtime_receipt_rejects_unproved_completion_without_internal_attribution(){
    use crate::auto_paste::*;
    for change in [1,2,3,4]{
        let f=fixture(vec![text("synthetic external completion")]);f.control.write_close_advance.store(true,Ordering::Release);
        f.control.external_on_close.store(change,Ordering::Release);let p=auto_ports(&f);
        let result=auto_coordinator().execute("a","r","1",&*p);assert_eq!(result.clipboard,ClipboardFact::Changed);
        assert_eq!(result.input,InputFact::NotSent);assert_eq!(p.sends.load(Ordering::Acquire),0);
        let w=f.control.written.lock().unwrap();let marker=w.transferred.iter().rev().find(|(n,_)|n==INTERNAL).unwrap().1.clone();drop(w);
        let owner=f.control.clipboard_owner.load(Ordering::Acquire);let sequence=f.control.sequence.load(Ordering::Acquire);
        assert_eq!(f.runtime.shared.state.lock().unwrap().origins.classify(Some(&marker),Some(owner),sequence),Classification::External);
    }
}
#[test]
fn auto_paste_runtime_receipt_confirmation_close_drift_never_rebases(){
    use crate::auto_paste::*;
    let f=fixture(vec![text("synthetic confirmation close")]);f.control.confirm_close_advance.store(true,Ordering::Release);
    let p=auto_ports(&f);let result=auto_coordinator().execute("a","r","1",&*p);
    assert_eq!(result.clipboard,ClipboardFact::Changed);assert_eq!(result.input,InputFact::NotSent);assert_eq!(p.sends.load(Ordering::Acquire),0);
}
#[test]
fn auto_paste_runtime_receipt_preserves_original_bytes_after_first_nul(){
    let data=vec![65,0,0,0,90,0];let f=fixture(vec![WireFormat{name:"CF_UNICODETEXT".into(),data:STANDARD.encode(&data)}]);
    f.control.write_close_advance.store(true,Ordering::Release);let p=auto_ports(&f);
    assert_eq!(auto_coordinator().execute("a","r","1",&*p).input,crate::auto_paste::InputFact::Complete);
    let w=f.control.written.lock().unwrap();assert_eq!(w.transferred.iter().find(|(n,_)|n=="CF_UNICODETEXT").unwrap().1,data);
}
#[test]
fn auto_paste_runtime_receipt_rejects_tamper_after_first_nul(){
    let data=vec![65,0,0,0,90,0];let f=fixture(vec![WireFormat{name:"CF_UNICODETEXT".into(),data:STANDARD.encode(data)}]);
    f.control.external_on_close.store(5,Ordering::Release);let p=auto_ports(&f);
    let result=auto_coordinator().execute("a","r","1",&*p);
    assert_eq!(result.clipboard,crate::auto_paste::ClipboardFact::Changed);assert_eq!(p.sends.load(Ordering::Acquire),0);
}
#[test]
fn auto_paste_runtime_completion_failures_remain_unknown_without_internal_attribution(){
    for stage in [12,13,0]{
        let f=fixture(vec![text("synthetic completion fault")]);f.control.fail.store(stage,Ordering::Release);
        if stage==0{f.control.attest_fail.store(true,Ordering::Release);}
        let p=auto_ports(&f);let result=auto_coordinator().execute("a","r","1",&*p);
        assert_eq!(result.clipboard,crate::auto_paste::ClipboardFact::Unknown);assert_eq!(p.sends.load(Ordering::Acquire),0);
        let w=f.control.written.lock().unwrap();let marker=w.transferred.iter().find(|(n,_)|n==INTERNAL).unwrap().1.clone();drop(w);
        assert_eq!(f.runtime.shared.state.lock().unwrap().origins.classify(Some(&marker),Some(99),50),Classification::External);
        assert!(!f.runtime.shared.copy_busy.load(Ordering::Acquire));
    }
}
#[test]
fn auto_paste_runtime_cancel_after_write_finishes_attribution_without_sending(){
    let f=fixture(vec![text("synthetic cancelled completed write")]);f.control.block.store(11,Ordering::Release);
    let p=auto_ports(&f);let c=auto_coordinator();let cc=c.clone();let pp=p.clone();
    let task=std::thread::spawn(move||cc.execute("a","r","1",&*pp));f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
    c.cancel();f.release.send(()).unwrap();let result=task.join().unwrap();
    assert_eq!(result.input,crate::auto_paste::InputFact::NotSent);assert_eq!(p.sends.load(Ordering::Acquire),0);assert!(!c.snapshot().eligible);
    let w=f.control.written.lock().unwrap();let marker=w.transferred.iter().find(|(n,_)|n==INTERNAL).unwrap().1.clone();drop(w);
    assert_eq!(f.runtime.shared.state.lock().unwrap().origins.classify(Some(&marker),Some(99),50),Classification::Internal);
}
#[test]
fn auto_paste_runtime_reads_full_stored_text_and_keeps_origin_receipt(){
    use crate::auto_paste::*;
    let full="完整合成正文😀".repeat(4000);let f=fixture(vec![text(&full)]);let p=auto_ports(&f);let c=auto_coordinator();
    let result=c.execute("a","paste-1","1",&*p);assert_eq!(result.clipboard,ClipboardFact::Written);assert_eq!(result.input,InputFact::Complete);
    let w=f.control.written.lock().unwrap();let output=w.transferred.iter().find(|(n,_)|n=="CF_UNICODETEXT").unwrap().1.clone();let marker=w.transferred.iter().find(|(n,_)|n==INTERNAL).unwrap().1.clone();drop(w);
    assert_eq!(output,full.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<_>>());
    assert_eq!(f.runtime.shared.state.lock().unwrap().origins.classify(Some(&marker),Some(99),50),Classification::Internal);
    c.execute("a","paste-duplicate","1",&*p);assert_eq!(p.sends.load(Ordering::Acquire),1);assert_eq!(f.control.written.lock().unwrap().transferred.iter().filter(|(n,_)|n=="CF_UNICODETEXT").count(),1);
}
#[test]
fn auto_paste_runtime_external_change_under_open_lock_is_not_overwritten(){
    use crate::auto_paste::*;
    let f=fixture(vec![text("synthetic external change")]);f.control.block.store(13,Ordering::Release);let p=auto_ports(&f);let c=auto_coordinator();
    let cc=c.clone();let pp=p.clone();let task=std::thread::spawn(move||cc.execute("a","r","1",&*pp));f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
    f.control.sequence.store(51,Ordering::Release);f.release.send(()).unwrap();let result=task.join().unwrap();
    assert_eq!(result.clipboard,ClipboardFact::Changed);assert_eq!(result.input,InputFact::NotSent);assert_eq!(f.control.sequence.load(Ordering::Acquire),51);assert!(f.control.written.lock().unwrap().transferred.is_empty());assert_eq!(f.control.written.lock().unwrap().calls,2);assert_eq!(f.control.written.lock().unwrap().closed,1);
}
#[test]
fn auto_paste_runtime_external_change_after_completed_receipt_never_sends(){
    use crate::auto_paste::*;
    let f=fixture(vec![text("synthetic post-write change")]);f.control.receipt_open_barrier.store(true,Ordering::Release);let p=auto_ports(&f);let c=auto_coordinator();let cc=c.clone();let pp=p.clone();
    let task=std::thread::spawn(move||cc.execute("a","r","1",&*pp));f.entered.recv_timeout(Duration::from_secs(2)).unwrap();f.control.sequence.store(51,Ordering::Release);f.release.send(()).unwrap();let result=task.join().unwrap();
    assert_eq!(result.clipboard,ClipboardFact::Changed);assert_eq!(result.input,InputFact::NotSent);assert_eq!(p.sends.load(Ordering::Acquire),0);assert_eq!(f.control.sequence.load(Ordering::Acquire),51);
}
#[test]
fn auto_paste_runtime_timeout_keeps_copy_lease_until_writer_reaps(){
    use crate::auto_paste::*;
    let f=fixture(vec![text("synthetic writer timeout")]);f.control.block.store(9,Ordering::Release);
    let mut writer=f.runtime.auto_paste_writer(f.control.clone()).unwrap();let cancel=Arc::new(Cancellation::new(Instant::now()+Duration::from_millis(100)));arm_test_token(&cancel);
    let task=std::thread::spawn(move||{let result=writer.write("1",50,cancel);(result,writer)});
    f.entered.recv_timeout(Duration::from_secs(2)).unwrap();let(result,writer)=task.join().unwrap();assert_eq!(result.unwrap_err(),ClipboardFact::Unknown);drop(writer);
    assert!(f.runtime.shared.copy_busy.load(Ordering::Acquire));assert!(f.runtime.auto_paste_writer(f.control.clone()).is_none());
    f.release.send(()).unwrap();f.runtime.list(list()).unwrap();assert!(!f.runtime.shared.copy_busy.load(Ordering::Acquire));
    let w=f.control.written.lock().unwrap();let marker=w.transferred.iter().find(|(n,_)|n==INTERNAL).unwrap().1.clone();drop(w);
    assert_eq!(f.runtime.shared.state.lock().unwrap().origins.classify(Some(&marker),Some(99),50),Classification::Internal);
}
#[test]
fn auto_paste_runtime_cancellation_inside_open_prevents_empty(){
    let f=fixture(vec![text("synthetic cancellation")]);f.control.block.store(13,Ordering::Release);let p=auto_ports(&f);let c=auto_coordinator();let cc=c.clone();let pp=p.clone();
    let task=std::thread::spawn(move||cc.execute("a","r","1",&*pp));f.entered.recv_timeout(Duration::from_secs(2)).unwrap();c.cancel();f.release.send(()).unwrap();task.join().unwrap();
    assert!(f.control.written.lock().unwrap().transferred.is_empty());assert_eq!(p.sends.load(Ordering::Acquire),0);assert!(!f.runtime.shared.copy_busy.load(Ordering::Acquire));
}
#[test]
fn auto_paste_runtime_recorded_target_invalidation_before_queued_write_prevents_empty(){
    let f=fixture(vec![text("synthetic queued target")]);let paused=pause_commit(&f);
    let(tx,queued)=mpsc::sync_channel(1);*f.runtime.shared.auto_copy_queued.lock().unwrap()=Some(tx);
    let p=auto_ports(&f);let c=auto_coordinator();let cc=c.clone();let pp=p.clone();
    let task=std::thread::spawn(move||cc.execute("a","r","1",&*pp));queued.recv_timeout(Duration::from_secs(2)).unwrap();
    f.control.target_valid.store(false,Ordering::Release);drop(paused);
    let result=task.join().unwrap();assert_eq!(result.clipboard,crate::auto_paste::ClipboardFact::NotWritten);
    assert_eq!(result.input,crate::auto_paste::InputFact::NotSent);assert_eq!(p.sends.load(Ordering::Acquire),0);
    assert_eq!(f.control.written.lock().unwrap().calls,0);assert!(!f.runtime.shared.copy_busy.load(Ordering::Acquire));
}
#[test]
fn auto_paste_runtime_recorded_target_invalidation_inside_open_prevents_empty(){
    let f=fixture(vec![text("synthetic open target")]);f.control.block.store(13,Ordering::Release);
    let p=auto_ports(&f);let c=auto_coordinator();let cc=c.clone();let pp=p.clone();
    let task=std::thread::spawn(move||cc.execute("a","r","1",&*pp));f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
    f.control.target_valid.store(false,Ordering::Release);f.control.block.store(0,Ordering::Release);f.release.send(()).unwrap();
    let result=task.join().unwrap();assert_eq!(result.clipboard,crate::auto_paste::ClipboardFact::NotWritten);
    assert_eq!(p.sends.load(Ordering::Acquire),0);let written=f.control.written.lock().unwrap();
    assert_eq!(written.calls,2);assert!(written.transferred.is_empty());assert_eq!(written.closed,1);
}
#[test]
fn auto_paste_runtime_receipt_open_failure_is_unknown_not_changed(){
    let f=fixture(vec![text("synthetic receipt read failure")]);f.control.block.store(11,Ordering::Release);
    let p=auto_ports(&f);let c=auto_coordinator();let cc=c.clone();let pp=p.clone();
    let task=std::thread::spawn(move||cc.execute("a","r","1",&*pp));f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
    f.control.fail.store(1,Ordering::Release);f.release.send(()).unwrap();let result=task.join().unwrap();
    assert_eq!(result.clipboard,crate::auto_paste::ClipboardFact::Unknown);assert_eq!(p.sends.load(Ordering::Acquire),0);
}
#[test]
fn auto_paste_runtime_initial_receipt_read_failure_is_unknown_not_changed(){
    let f=fixture(vec![text("synthetic initial receipt failure")]);f.control.stamp_fail.store(true,Ordering::Release);
    let p=auto_ports(&f);let result=auto_coordinator().execute("a","r","1",&*p);
    assert_eq!(result.clipboard,crate::auto_paste::ClipboardFact::Unknown);assert_eq!(result.input,crate::auto_paste::InputFact::NotSent);
    assert_eq!(p.sends.load(Ordering::Acquire),0);assert!(f.control.written.lock().unwrap().transferred.iter().any(|(name,_)|name=="CF_UNICODETEXT"));
}
#[test]
fn auto_paste_runtime_receipt_close_failure_is_unknown_not_changed(){
    let f=fixture(vec![text("synthetic receipt close failure")]);f.control.block.store(11,Ordering::Release);
    let p=auto_ports(&f);let c=auto_coordinator();let cc=c.clone();let pp=p.clone();
    let task=std::thread::spawn(move||cc.execute("a","r","1",&*pp));f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
    f.control.fail.store(2,Ordering::Release);f.release.send(()).unwrap();let result=task.join().unwrap();
    assert_eq!(result.clipboard,crate::auto_paste::ClipboardFact::Unknown);assert_eq!(p.sends.load(Ordering::Acquire),0);
}
#[test]
fn auto_paste_runtime_terminal_state_releases_its_target_guard(){
    let f=fixture(vec![text("synthetic guard lease")]);let p=auto_ports(&f);let c=auto_coordinator();
    let before=Arc::strong_count(&f.control);assert_eq!(c.execute("a","r","1",&*p).input,crate::auto_paste::InputFact::Complete);
    assert_eq!(Arc::strong_count(&f.control),before);
}
#[test]
fn auto_paste_runtime_copy_lease_excludes_explicit_copy_until_late_writer_registration(){
    let f=fixture(vec![text("synthetic late writer")]);f.control.block.store(9,Ordering::Release);let p=auto_ports(&f);let c=auto_coordinator();let cc=c.clone();let pp=p.clone();
    let task=std::thread::spawn(move||cc.execute("a","r","1",&*pp));f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
    c.cancel();assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::Busy));assert!(f.runtime.auto_paste_writer(f.control.clone()).is_none());
    f.release.send(()).unwrap();task.join().unwrap();assert_eq!(p.sends.load(Ordering::Acquire),0);
    let w=f.control.written.lock().unwrap();let marker=w.transferred.iter().find(|(n,_)|n==INTERNAL).unwrap().1.clone();drop(w);
    assert_eq!(f.runtime.shared.state.lock().unwrap().origins.classify(Some(&marker),Some(99),50),Classification::Internal);assert!(!f.runtime.shared.copy_busy.load(Ordering::Acquire));
}
#[test]
fn auto_paste_runtime_shutdown_cancels_queued_writer_and_preserves_capture_policy(){
    let f=fixture(vec![text("synthetic shutdown")]);f.control.block.store(13,Ordering::Release);let p=auto_ports(&f);let c=auto_coordinator();let cc=c.clone();let pp=p.clone();
    let task=std::thread::spawn(move||cc.execute("a","r","1",&*pp));f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
    c.seal();f.runtime.begin_shutdown(Instant::now()+Duration::from_secs(2));f.release.send(()).unwrap();task.join().unwrap();f.runtime.shutdown(Duration::from_secs(2)).unwrap();
    assert!(f.control.written.lock().unwrap().transferred.is_empty());assert_eq!(p.sends.load(Ordering::Acquire),0);assert!(f.runtime.auto_paste_writer(f.control.clone()).is_none());
}
#[test]
fn auto_paste_runtime_cancel_does_not_pause_capture_or_discard_pending_save(){
    let f=fixture(vec![text("synthetic retained history")]);let paused=pause_commit(&f);let p=auto_ports(&f);let c=auto_coordinator();
    let operation=c.admit("a","r","1",Some(50)).unwrap();c.cancel();assert_eq!(c.run(operation,&*p).input,crate::auto_paste::InputFact::NotSent);
    assert!(f.runtime.status().capture.user_enabled);drop(paused);f.committed.recv_timeout(Duration::from_secs(2)).unwrap();assert_eq!(f.runtime.list(list()).unwrap().summaries.len(),2);assert!(f.runtime.status().capture.user_enabled);
}
#[test]
fn auto_paste_runtime_missing_and_nontext_payloads_never_send(){for (id,formats) in [("999",vec![text("synthetic")]),("1",vec![WireFormat{name:"HTML Format".into(),data:STANDARD.encode(b"<b>synthetic</b>\0")}])]{
    let f=fixture(formats);let p=auto_ports(&f);let c=auto_coordinator();let result=c.execute("a","r",id,&*p);assert_eq!(result.input,crate::auto_paste::InputFact::NotSent);assert!(f.control.written.lock().unwrap().transferred.is_empty());
}}

fn request()->CopyClipTextRequest{CopyClipTextRequest{request_id:"copy-1".into(),clip_id:"1".into()}}
#[test]
fn m2_pipeline_timeout_retains_borrowed_listener_and_same_capture_owner_on_retry(){
    let f=fixture(vec![text("m2 writer Drop")]);f.control.block.store(12,Ordering::Release);
    let reply=f.runtime.queue_copy(CopySource::Single(1,WriteFormat::Text),Instant::now()+Duration::from_secs(5)).unwrap();f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
    let(listener_release,listener_wait)=mpsc::channel();let listener_thread=std::thread::spawn(move||{listener_wait.recv().unwrap();});
    let listener=crate::clipboard::listener::ClipboardListener::m2_synthetic(listener_thread);
    let worker=crate::clipboard::worker::WorkerSupervisor::m2_synthetic(&[0]);let shared=f.runtime.shared.clone();
    let(attempt_tx,attempt_rx)=mpsc::sync_channel(4);*shared.test_cleanup_attempt.lock().unwrap()=Some(attempt_tx);
    let capture=std::thread::spawn(move||{let mut pipeline=CapturePipeline::m2_synthetic(shared.state.clone(),listener,worker,shared.closing.clone());shared.close_pipeline(&mut pipeline);});
    let capture_id=capture.thread().id();*f.runtime.capture.lock().unwrap()=Some(capture);
    let expired=Instant::now();assert_eq!(f.runtime.shutdown_until(expired).unwrap_err().code,ErrorCode::Timeout);
    let first=attempt_rx.recv_timeout(Duration::from_secs(2)).unwrap();assert!(first.2,"borrowed listener must never enter close or Drop on timeout");
    assert_eq!(f.runtime.capture.lock().unwrap().as_ref().unwrap().thread().id(),capture_id);
    assert!(f.runtime.storage.lock().unwrap().is_some());assert_eq!(f.runtime.shared.copy_owner.lock().unwrap().borrowers,1);
    assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::Busy));assert!(f.runtime.set_enabled(true).is_err());
    f.release.send(()).unwrap();reply.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
    assert_eq!(f.control.written.lock().unwrap().dropped,1);assert_eq!(f.runtime.shared.copy_owner.lock().unwrap().borrowers,0);
    listener_release.send(()).unwrap();f.runtime.shutdown_until(Instant::now()+Duration::from_secs(2)).unwrap();
    let second=attempt_rx.recv_timeout(Duration::from_secs(2)).unwrap();assert!(second.0>first.0);assert_eq!(first.1,second.1,"retry must reuse the pipeline stack owner");assert!(!second.2);
    assert!(!f.control.owner_violation.load(Ordering::Acquire));
}
fn copied(f:&Fixture)->CopyClipTextResult{f.runtime.copy_clip_text(request()).unwrap()}

fn automatic_cleaning_fixture(config: &[u8], body: &str) -> Fixture {
    automatic_cleaning_fixture_formats(config, vec![text(body)])
}

fn automatic_cleaning_fixture_formats(config: &[u8], formats: Vec<WireFormat>) -> Fixture {
    let root = PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").expect("isolated test root required"));
    assert!(root.is_absolute());
    let dir = root.join(format!("automatic-cleaning-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("automatic-cleaning.json"), config).unwrap();
    copy_fixture(formats, Some(&dir))
}

fn last_written_text(f: &Fixture) -> Vec<u8> {
    f.control.written.lock().unwrap().transferred.iter().rev()
        .find(|(format, _)| format == "CF_UNICODETEXT").unwrap().1.clone()
}

#[test]
fn safe_automatic_cleaning_rejects_hidden_or_reordered_text_in_all_reuse_queues() {
    use crate::auto_paste::{Cancellation, ClipboardFact, InputFact};
    let config = br#"{"schema_version":1,"enabled":true,"rules":[
        {"enabled":true,"source":"","kind":"html","contains":"","action":"html_to_text"}
    ]}"#;
    let original = "会议 安排";
    for html in [
        r#"<span>会议 安排</span><span hidden>内部备注</span>"#,
        r#"<span style="display:none">内部备注</span><span>会议 安排</span>"#,
        r#"<span style="visibility:hidden">内部备注</span><span>会议 安排</span>"#,
        r#"<link rel="stylesheet" href="/style.css"><span>会议 安排</span><span class="hidden">内部备注</span>"#,
        r#"<span>安排</span><span>会议</span>"#,
        r#"<span>会议&#x200b; 安排</span>"#,
    ] {
        let f = automatic_cleaning_fixture_formats(config, vec![
            text(original), WireFormat { name: "HTML Format".into(), data: STANDARD.encode(html) },
        ]);
        assert_outcome(copied(&f), CopyOutcome::NotWritten, Some(ErrorCode::CleaningFailed));
        let token = Arc::new(Cancellation::new(Instant::now() + Duration::from_secs(3)));
        assert_eq!(f.runtime.read_editor_paste_text("1", &token).unwrap_err().code, ErrorCode::CleaningFailed);
        let ports = auto_ports(&f);
        let result = auto_coordinator().execute("a", "r", "1", &*ports);
        assert_eq!((result.clipboard, result.input), (ClipboardFact::NotWritten, InputFact::NotSent));
        assert_eq!(ports.sends.load(Ordering::Acquire), 0);
        assert_eq!(f.control.written.lock().unwrap().created, 0);

        let raw = f.runtime.copy_clip(request(), WriteFormat::Text).unwrap();
        assert_eq!(raw.outcome, CopyOutcome::Copied);
        assert_eq!(last_written_text(&f), STANDARD.decode(text(original).data).unwrap());
    }
}

#[test]
fn safe_automatic_cleaning_copies_verified_html_layout_and_text_normally() {
    let f = automatic_cleaning_fixture_formats(
        br#"{"schema_version":1,"enabled":true,"rules":[
            {"enabled":true,"source":"","kind":"html","contains":"","action":"html_to_text"}
        ]}"#,
        vec![
            text("A & B\r\nC"),
            WireFormat { name: "HTML Format".into(), data: STANDARD.encode(b"<p>A &amp; B</p><p>C</p>") },
        ],
    );
    assert_eq!(copied(&f).outcome, CopyOutcome::Copied);
    assert_eq!(last_written_text(&f), STANDARD.decode(text("A & B\nC").data).unwrap());
}

#[test]
fn automatic_cleaning_uses_persisted_rules_only_for_normal_reuse() {
    let body = " \t正文 https://e.test/?utm_source=example&a=1 \r\n";
    let config = br#"{"schema_version":1,"enabled":true,"rules":[
        {"enabled":true,"source":"","kind":"any","contains":"utm_source","action":"strip_tracking"},
        {"enabled":true,"source":"","kind":"text","contains":"","action":"trim"}
    ]}"#;
    let f = automatic_cleaning_fixture(config, body);
    assert_eq!(copied(&f).outcome, CopyOutcome::Copied);
    assert_eq!(last_written_text(&f), STANDARD.decode(text("正文 https://e.test/?a=1").data).unwrap());
    f.runtime.write_stored_text(1).unwrap();
    assert_eq!(last_written_text(&f), STANDARD.decode(text(body).data).unwrap());
}

#[test]
fn automatic_cleaning_runs_inside_both_paste_queues_before_any_write() {
    use crate::auto_paste::{Cancellation, ClipboardFact, InputFact};
    let f = automatic_cleaning_fixture(
        br#"{"schema_version":1,"enabled":true,"rules":[
            {"enabled":true,"source":"","kind":"any","contains":"","action":"trim"}
        ]}"#,
        "  clear paste  ",
    );
    let token = Arc::new(Cancellation::new(Instant::now() + Duration::from_secs(3)));
    assert_eq!(f.runtime.read_editor_paste_text("1", &token).unwrap(), "clear paste");
    assert_eq!(f.control.written.lock().unwrap().created, 0);
    let ports = auto_ports(&f);
    let result = auto_coordinator().execute("a", "r", "1", &*ports);
    assert_eq!((result.clipboard, result.input), (ClipboardFact::Written, InputFact::Complete));
    assert_eq!(last_written_text(&f), STANDARD.decode(text("clear paste").data).unwrap());
}

#[test]
fn automatic_cleaning_empty_result_blocks_copy_and_paste() {
    use crate::auto_paste::{Cancellation, ClipboardFact, InputFact};
    let f = automatic_cleaning_fixture(
        br#"{"schema_version":1,"enabled":true,"rules":[
            {"enabled":true,"source":"","kind":"any","contains":"","action":"html_to_text"}
        ]}"#,
        "<script>hidden</script>",
    );
    assert_eq!(copied(&f).outcome, CopyOutcome::NotWritten);
    let token = Arc::new(Cancellation::new(Instant::now() + Duration::from_secs(3)));
    assert!(f.runtime.read_editor_paste_text("1", &token).is_err());
    let ports = auto_ports(&f);
    let result = auto_coordinator().execute("a", "r", "1", &*ports);
    assert_eq!((result.clipboard, result.input), (ClipboardFact::NotWritten, InputFact::NotSent));
    assert_eq!(ports.sends.load(Ordering::Acquire), 0);
    assert_eq!(f.control.written.lock().unwrap().created, 0);
}

#[test]
fn automatic_cleaning_invalid_config_never_constructs_a_writer() {
    let config = br#"{"schema_version":2,"enabled":true,"rules":[]}"#;
    let f = automatic_cleaning_fixture(config, "保留");
    assert_eq!(copied(&f).outcome, CopyOutcome::NotWritten);
    assert_eq!(f.control.written.lock().unwrap().created, 0);
    assert_eq!(std::fs::read(Path::new(&f.runtime.data_dir).join("automatic-cleaning.json")).unwrap(), config);
}
fn list()->ListClipsRequest{parse_list_clips_request(&serde_json::json!({"request_id":"list","query":""})).unwrap()}
struct ManualPanelWindow;
impl crate::manual_panel::PanelWindow for ManualPanelWindow {
    fn hide(&self)->Result<(),String>{Ok(())}fn show(&self)->Result<(),String>{Ok(())}fn focus(&self)->Result<(),String>{Ok(())}fn publish(&self,_:&crate::manual_panel::PanelSnapshot)->Result<(),String>{Ok(())}
}
#[test]
fn manual_panel_real_queue_rejects_invalid_sessions_and_shares_main_permit_through_hide(){
    let f=fixture(vec![text(&"长正文😀".repeat(20000))]);let panel=Arc::new(crate::manual_panel::PanelSessions::new(true));let window=ManualPanelWindow;
    let old=panel.open(&window).unwrap().session_id.unwrap();
    for session in [&old,"forged"]{assert_outcome(f.runtime.copy_panel_text(&panel,session,request()).unwrap(),CopyOutcome::NotWritten,Some(ErrorCode::PermissionUnknown));}
    assert_eq!(f.control.written.lock().unwrap().created,0);panel.ready(&old,&window).unwrap();
    f.control.block.store(2,Ordering::Release);let runtime=f.runtime.clone();let p=panel.clone();let id=old.clone();let copying=std::thread::spawn(move||runtime.copy_panel_text(&p,&id,request()).unwrap());
    f.entered.recv_timeout(Duration::from_secs(2)).unwrap();panel.hide(&old,&window,false).unwrap();
    let fresh=panel.open(&window).unwrap().session_id.unwrap();panel.ready(&fresh,&window).unwrap();
    assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::Busy));
    assert_outcome(f.runtime.copy_panel_text(&panel,&fresh,request()).unwrap(),CopyOutcome::NotWritten,Some(ErrorCode::Busy));
    assert_outcome(f.runtime.copy_panel_text(&panel,&old,request()).unwrap(),CopyOutcome::NotWritten,Some(ErrorCode::PermissionUnknown));
    f.release.send(()).unwrap();assert_outcome(copying.join().unwrap(),CopyOutcome::Copied,None);
    assert_eq!(panel.snapshot().session_id.as_deref(),Some(fresh.as_str()));f.control.block.store(0,Ordering::Release);
    assert_outcome(f.runtime.copy_panel_text(&panel,&fresh,request()).unwrap(),CopyOutcome::Copied,None);assert_eq!(f.control.written.lock().unwrap().created,2);
}
#[test]
fn manual_panel_timeout_does_not_release_permit_or_claim_hidden_write_cancelled(){
    let f=fixture(vec![text("synthetic panel timeout")]);let panel=Arc::new(crate::manual_panel::PanelSessions::new(true));let window=ManualPanelWindow;
    let session=panel.open(&window).unwrap().session_id.unwrap();panel.ready(&session,&window).unwrap();f.control.block.store(2,Ordering::Release);
    let runtime=f.runtime.clone();let p=panel.clone();let id=session.clone();let copying=std::thread::spawn(move||runtime.copy_panel_text(&p,&id,request()).unwrap());
    f.entered.recv_timeout(Duration::from_secs(2)).unwrap();panel.hide(&session,&window,false).unwrap();assert_outcome(copying.join().unwrap(),CopyOutcome::Unknown,Some(ErrorCode::Timeout));
    assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::Busy));assert_eq!(f.control.written.lock().unwrap().created,1);f.release.send(()).unwrap();
    // The storage query behind the accepted write is the deterministic completion barrier.
    f.runtime.list(list()).unwrap();assert!(!f.runtime.shared.copy_busy.load(Ordering::Acquire));assert_eq!(f.control.written.lock().unwrap().dropped,1);
    assert_outcome(f.runtime.copy_panel_text(&panel,&session,request()).unwrap(),CopyOutcome::NotWritten,Some(ErrorCode::PermissionUnknown));
}
fn assert_outcome(result:CopyClipTextResult,outcome:CopyOutcome,reason:Option<ErrorCode>){assert_eq!(result,CopyClipTextResult::new(&request(),outcome,reason));}

fn png_wire(data: &[u8]) -> WireFormat {
    WireFormat { name: "PNG".into(), data: STANDARD.encode(data) }
}

#[test]
fn png_copy_writes_the_original_registered_format_and_remains_internal() {
    let png = crate::png_clip::sample_png(400, 1);
    let f = fixture(vec![text("mixed entry"), png_wire(&png)]);
    let panel = crate::manual_panel::PanelSessions::new(true);
    let window = ManualPanelWindow;
    let session = panel.open(&window).unwrap().session_id.unwrap();
    assert!(f.runtime.get_png_bytes(1, Some((&panel, &session))).is_err());
    assert_outcome(f.runtime.copy_panel(&panel, &session, request(), WriteFormat::Png).unwrap(),
        CopyOutcome::NotWritten, Some(ErrorCode::PermissionUnknown));
    panel.ready(&session, &window).unwrap();
    assert_eq!(f.runtime.get_png_bytes(1, Some((&panel, &session))).unwrap(), png);
    assert_outcome(f.runtime.copy_panel(&panel, &session, request(), WriteFormat::Png).unwrap(), CopyOutcome::Copied, None);
    let written = f.control.written.lock().unwrap();
    assert_eq!(written.transferred.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(),
        vec![INTERNAL, HISTORY, CLOUD, "PNG", "CF_DIB"]);
    assert_eq!(written.transferred[3].1, png);
    let dib = &written.transferred[4].1;
    assert_eq!(dib.len(), 40 + 400 * 3);
    assert_eq!(&dib[..4], &40u32.to_le_bytes());
    assert_eq!(&dib[14..16], &24u16.to_le_bytes());
    assert_eq!(&dib[40..], [66, 44, 22].repeat(400));
    assert_eq!(written.created, 1);
    let marker = written.transferred[0].1.clone();
    drop(written);
    f.runtime.set_enabled(true).unwrap();
    let mut internal = response(vec![png_wire(&png)]);
    internal.sequence_before = 50;
    internal.sequence_locked = 50;
    internal.sequence_after = 50;
    internal.owner.hwnd = Some("99".into());
    internal.internal_origin = Some(STANDARD.encode(marker));
    f.runtime.inject_response(50, internal).unwrap();
    assert_eq!(f.runtime.status().counters.ignored, "1");
    assert_eq!(f.runtime.status().history.items, 1);
    panel.hide(&session, &window, false).unwrap();
    assert!(f.runtime.get_png_bytes(1, Some((&panel, &session))).is_err());
}

#[test]
fn png_copy_reports_prewrite_rejection_and_postwrite_uncertainty() {
    let bad = fixture(vec![png_wire(b"\x89PNG\r\n\x1a\n")]);
    assert_outcome(bad.runtime.copy_clip(request(), WriteFormat::Png).unwrap(),
        CopyOutcome::NotWritten, Some(ErrorCode::InvalidInput));
    assert_eq!(bad.control.written.lock().unwrap().calls, 0);
    let good = fixture(vec![png_wire(&crate::png_clip::sample_png(2, 1))]);
    good.control.fail.store(10, Ordering::Release);
    assert_outcome(good.runtime.copy_clip(request(), WriteFormat::Png).unwrap(),
        CopyOutcome::Unknown, Some(ErrorCode::InjectionFailed));
    let written = good.control.written.lock().unwrap();
    assert_eq!(written.created, 1);
    assert_eq!(written.closed, 1);
    assert_eq!(written.freed, 1);
    assert!(written.owned.is_empty());
}

#[test]
fn png_copy_reports_partial_write_and_releases_untransferred_dib() {
    for (step, freed) in [(11, 0), (12, 1)] {
        let png = crate::png_clip::sample_png(2, 1);
        let f = fixture(vec![png_wire(&png)]);
        f.control.fail.store(step, Ordering::Release);
        assert_outcome(
            f.runtime.copy_clip(request(), WriteFormat::Png).unwrap(),
            CopyOutcome::Unknown,
            Some(ErrorCode::InjectionFailed),
        );
        let written = f.control.written.lock().unwrap();
        assert_eq!(written.transferred.len(), 4);
        assert_eq!(written.transferred[3].1, png);
        assert_eq!(written.closed, 1);
        assert_eq!(written.freed, freed);
        assert!(written.owned.is_empty());
    }
}

#[test]
fn png_copy_rejects_bad_adler32_before_calling_the_clipboard_writer() {
    let bad = fixture(vec![png_wire(&crate::png_clip::adler_test_png(true))]);
    assert_outcome(bad.runtime.copy_clip(request(), WriteFormat::Png).unwrap(),
        CopyOutcome::NotWritten, Some(ErrorCode::InvalidInput));
    let written = bad.control.written.lock().unwrap();
    assert_eq!(written.created, 0);
    assert_eq!(written.calls, 0);
}

#[test]
fn png_copy_rejects_split_adler32_before_calling_the_clipboard_writer() {
    let bad = fixture(vec![png_wire(&crate::png_clip::split_adler_test_png(true, false))]);
    assert_outcome(bad.runtime.copy_clip(request(), WriteFormat::Png).unwrap(),
        CopyOutcome::NotWritten, Some(ErrorCode::InvalidInput));
    let written = bad.control.written.lock().unwrap();
    assert_eq!(written.created, 0);
    assert_eq!(written.calls, 0);
}

#[test]
fn png_copy_rejects_bad_fdat_crc_before_calling_the_clipboard_writer() {
    let bad = fixture(vec![png_wire(&crate::png_clip::corrupt_fdat_crc_test_png())]);
    assert_outcome(bad.runtime.copy_clip(request(), WriteFormat::Png).unwrap(),
        CopyOutcome::NotWritten, Some(ErrorCode::InvalidInput));
    let written = bad.control.written.lock().unwrap();
    assert_eq!(written.created, 0);
    assert_eq!(written.calls, 0);
}

struct PauseCommit {shared:Arc<SharedRuntime>,release:Option<mpsc::SyncSender<()>>}
impl Drop for PauseCommit {fn drop(&mut self){if let Some(tx)=self.release.take(){let _=tx.try_send(());}*self.shared.before_commit.lock().unwrap_or_else(|e|e.into_inner())=None;}}
fn pause_commit(f:&Fixture)->PauseCommit {
    let(entered_tx,entered)=mpsc::sync_channel(1);let(release,release_rx)=mpsc::sync_channel(1);let release_rx=Mutex::new(release_rx);
    *f.runtime.shared.before_commit.lock().unwrap()=Some(Arc::new(move||{entered_tx.send(()).unwrap();release_rx.lock().unwrap().recv_timeout(Duration::from_secs(8)).unwrap();}));
    let pause=PauseCommit{shared:f.runtime.shared.clone(),release:Some(release)};
    f.runtime.set_enabled(true).unwrap();f.runtime.inject_response(2,response(vec![text("next")])).unwrap();entered.recv_timeout(Duration::from_secs(2)).unwrap();pause
}

#[test]
fn explicit_copy_shared_contract_and_caller_boundaries(){
    let fixture:serde_json::Value=serde_json::from_str(include_str!("../../tests/fixtures/contracts/explicit_copy.json")).unwrap();
    for c in fixture["requests"].as_array().unwrap(){assert_eq!(parse_copy_clip_text_request(&c["value"]).is_ok(),c["valid"].as_bool().unwrap(),"{c}");}
    for c in fixture["results"].as_array().unwrap(){
        let result=parse_copy_clip_text_result(&c["value"],&request());assert_eq!(result.is_ok(),c["valid"].as_bool().unwrap(),"{c}");
        if let Ok(result)=result {assert_eq!(serde_json::to_value(result).unwrap(),c["value"]);}
    }
    for(label,url)in[("untrusted","http://tauri.localhost/"),("main","https://example.invalid/"),("main","http://tauri.localhost:7777/")]{assert!(crate::commands::validate_caller(label,&tauri::Url::parse(url).unwrap()).is_err());}
    assert!(crate::commands::validate_caller("main",&tauri::Url::parse("http://tauri.localhost/").unwrap()).is_ok());
}
#[test]
fn explicit_copy_full_unicode_multi_format_payload_and_self_filter(){
    let body="中😀a\r\n".repeat(20000);let bytes=STANDARD.decode(text(&body).data).unwrap();
    let f=fixture(vec![text(&body),WireFormat{name:"HTML Format".into(),data:STANDARD.encode(b"synthetic html")}]);
    let before=f.runtime.list(list()).unwrap();assert!(before.summaries[0].preview.len()<body.len());
    assert_outcome(copied(&f),CopyOutcome::Copied,None);
    let w=f.control.written.lock().unwrap();assert!(w.owned.is_empty());assert_eq!(w.closed,1);
    assert_eq!(w.transferred.iter().map(|(name,_)|name.as_str()).collect::<Vec<_>>(),vec![INTERNAL,HISTORY,CLOUD,"CF_UNICODETEXT"]);
    assert_eq!(w.transferred[1].1,[0;4]);assert_eq!(w.transferred[2].1,[0;4]);assert_eq!(w.transferred[3].1,bytes);
    let marker=w.transferred[0].1.clone();drop(w);
    f.runtime.set_enabled(true).unwrap();let mut r=response(vec![text(&body)]);r.sequence_before=50;r.sequence_locked=50;r.sequence_after=50;r.owner.hwnd=Some("99".into());r.internal_origin=Some(STANDARD.encode(&marker));
    f.runtime.inject_response(50,r).unwrap();assert_eq!(f.runtime.status().counters.ignored,"1");assert_eq!(f.runtime.status().history.items,1);
    let after=f.runtime.list(list()).unwrap();assert_eq!(before.summaries,after.summaries);
    assert_eq!(f.runtime.shared.state.lock().unwrap().origins.classify(Some(&marker),Some(98),50),Classification::External);
    let mut external=response(vec![text(&body)]);external.sequence_before=51;external.sequence_locked=51;external.sequence_after=51;external.owner.hwnd=Some("99".into());
    f.runtime.inject_response(51,external).unwrap();f.committed.recv_timeout(Duration::from_secs(2)).unwrap();assert_eq!(f.runtime.status().history.items,2,"equal external text without the registered marker remains collectable");
}
#[test]
fn explicit_copy_paused_registry_reclaims_capacity_and_resumes_self_filter(){
    let body="paused registry";
    let f=fixture(vec![text(body)]);
    for sequence in 50..350 {
        f.control.sequence.store(sequence,Ordering::Release);
        let result=copied(&f);
        assert_eq!(result.outcome,CopyOutcome::Copied,"copy {}: {result:?}",sequence-49);
        assert!(f.runtime.shared.state.lock().unwrap().origins.len()<=crate::clipboard::origin::MAX_OPERATIONS);
    }
    assert_eq!(f.control.written.lock().unwrap().created,300);
    assert_eq!(f.runtime.status().history.items,1);
    let marker=f.control.written.lock().unwrap().transferred.iter().rev().find(|(name,_)|name==INTERNAL).unwrap().1.clone();
    f.runtime.set_enabled(true).unwrap();
    let mut internal=response(vec![text(body)]);internal.sequence_before=349;internal.sequence_locked=349;internal.sequence_after=349;
    internal.owner.hwnd=Some("99".into());internal.internal_origin=Some(STANDARD.encode(&marker));
    f.runtime.inject_response(349,internal).unwrap();
    assert_eq!(f.runtime.status().counters.ignored,"1");assert_eq!(f.runtime.status().history.items,1);
    let mut external=response(vec![text(body)]);external.sequence_before=350;external.sequence_locked=350;external.sequence_after=350;external.owner.hwnd=Some("99".into());
    f.runtime.inject_response(350,external).unwrap();f.committed.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(f.runtime.status().history.items,2,"equal external text remains collectable after reclamation");
}

#[test]
fn explicit_copy_paused_registry_keeps_pending_and_current_operations(){
    let f=fixture(vec![text("protected origins")]);
    let(pending,current)={
        let mut state=f.runtime.shared.state.lock().unwrap();
        let(_,pending)=state.origins.begin().unwrap();let mut current=None;
        for sequence in 1..128 {let(id,marker)=state.origins.begin().unwrap();state.origins.finish(id,Some(sequence));current=Some(marker);}
        (pending,current.unwrap())
    };
    f.control.sequence.store(128,Ordering::Release);
    assert_outcome(copied(&f),CopyOutcome::Copied,None);
    let mut state=f.runtime.shared.state.lock().unwrap();assert_eq!(state.origins.len(),3);
    assert_eq!(state.origins.classify(Some(&current),Some(99),127),Classification::Internal,"the previous current operation survives reclamation");
    assert_eq!(state.origins.classify(Some(&pending),Some(99),128),Classification::Pending,"unfinished operations survive reclamation");
}

#[test]
fn explicit_copy_listening_registry_preserves_unclassified_operations(){
    let f=fixture(vec![text("active registry")]);
    for sequence in 50..178 {f.control.sequence.store(sequence,Ordering::Release);assert_outcome(copied(&f),CopyOutcome::Copied,None);}
    f.runtime.set_enabled(true).unwrap();
    assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::Busy));
    assert_eq!(f.runtime.shared.state.lock().unwrap().origins.len(),crate::clipboard::origin::MAX_OPERATIONS);
    let written=f.control.written.lock().unwrap();assert_eq!(written.calls,128*11,"capacity rejection must precede native OpenClipboard");
}

#[test]
fn explicit_copy_paused_registry_rejects_old_epoch_before_classification(){
    let f=fixture(vec![text("old epoch")]);assert_outcome(copied(&f),CopyOutcome::Copied,None);
    let marker=f.control.written.lock().unwrap().transferred[0].1.clone();
    f.runtime.set_enabled(true).unwrap();
    let ticket={let mut state=f.runtime.shared.state.lock().unwrap();state.observe(50,0);state.begin_current(50).unwrap()};
    let mut late=response(vec![text("old epoch")]);late.capture_id=ticket.message.capture_id.clone();late.policy_epoch=ticket.message.policy_epoch;
    late.sequence_before=50;late.sequence_locked=50;late.sequence_after=50;late.owner.hwnd=Some("99".into());late.internal_origin=Some(STANDARD.encode(&marker));
    let late=crate::clipboard::protocol::decode_snapshot(&serde_json::to_vec(&late).unwrap(),&ticket.message).unwrap();
    f.runtime.set_enabled(false).unwrap();
    for sequence in 51..179 {f.control.sequence.store(sequence,Ordering::Release);assert_outcome(copied(&f),CopyOutcome::Copied,None);}
    // Resume first: rejection must depend on the old epoch, rather than the pause flag.
    f.runtime.set_enabled(true).unwrap();
    let mut state=f.runtime.shared.state.lock().unwrap();let cancelled=state.counters.cancelled;let captured=state.counters.captured;
    state.complete(ticket,late);
    assert_eq!(state.counters.cancelled,cancelled+1);assert_eq!(state.counters.captured,captured);
    assert_eq!(state.internal_ignored,0,"a retired old marker must never reach classification");
    assert!(state.queue.is_empty());assert_eq!(state.history.items,1);
}

#[test]
fn explicit_copy_each_os_failure_has_conservative_outcome_and_owned_handles(){
    for fail in 1..=11 {
        let f=fixture(vec![text("合成😀")]);f.control.fail.store(fail,Ordering::Release);
        assert_outcome(copied(&f),if fail==1{CopyOutcome::NotWritten}else{CopyOutcome::Unknown},Some(ErrorCode::InjectionFailed));
        let w=f.control.written.lock().unwrap();assert!(w.owned.is_empty(),"step {fail}");assert_eq!(w.closed,usize::from(fail!=1));
        assert_eq!(w.freed,usize::from([4,6,8,10].contains(&fail)),"only a failed Set owns a handle to free");
        if fail<10{assert!(!w.transferred.iter().any(|(name,_)|name=="CF_UNICODETEXT"));}
        drop(w);assert!(!f.runtime.shared.copy_busy.load(Ordering::Acquire));
    }
}
#[test]
fn explicit_copy_missing_nontext_invalid_and_synthetic_native_disabled(){
    let f=fixture(vec![WireFormat{name:"HTML Format".into(),data:STANDARD.encode(b"synthetic")}]);
    assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::InvalidInput));
    let mut req=request();req.clip_id="2".into();assert_eq!(f.runtime.copy_clip_text(req).unwrap().reason,Some(ErrorCode::NotFound));
    let mut req=request();req.clip_id="01".into();assert!(f.runtime.copy_clip_text(req).is_err());
    assert_eq!(f.control.written.lock().unwrap().created,0);
    let runtime=HostRuntime::for_test_memory(Arc::new(|_,_|{})).unwrap();assert_eq!(runtime.write_stored_text(1).unwrap_err().code,ErrorCode::PermissionUnknown);
    runtime.shutdown(Duration::from_secs(2)).unwrap();
}
#[test]
fn explicit_copy_registration_and_factory_failure_never_open(){
    let f=fixture(vec![text("A")]);f.runtime.shared.state.lock().unwrap().origins.set_owner(0);
    assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::InjectionFailed));assert_eq!(f.control.written.lock().unwrap().calls,0);
    *f.runtime.shared.test_writer.lock().unwrap()=Some(Arc::new(||Err(ContractError::new(ErrorCode::InjectionFailed,"synthetic factory failure"))));
    assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::InjectionFailed));
}
#[test]
fn explicit_copy_pending_origin_and_concurrent_write_rejected_until_close(){
    let f=fixture(vec![text("A")]);f.control.block.store(11,Ordering::Release);
    let rx=f.runtime.queue_copy(CopySource::Single(1,WriteFormat::Text),Instant::now()+Duration::from_secs(5)).unwrap();f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
    let marker=f.control.written.lock().unwrap().transferred[0].1.clone();
    assert_eq!(f.runtime.shared.state.lock().unwrap().origins.classify(Some(&marker),Some(99),50),Classification::Pending);
    assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::Busy));assert_eq!(f.control.written.lock().unwrap().created,1);
    f.release.send(()).unwrap();assert!(rx.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());
    assert_eq!(f.runtime.shared.state.lock().unwrap().origins.classify(Some(&marker),Some(99),50),Classification::Internal);
    f.control.block.store(0,Ordering::Release);assert_outcome(copied(&f),CopyOutcome::Copied,None);
}
#[test]
fn explicit_copy_actual_three_second_timeout_keeps_running_write_admission(){
    let f=fixture(vec![text("A")]);f.control.block.store(11,Ordering::Release);
    let runtime=f.runtime.clone();let call=std::thread::spawn(move||runtime.copy_clip_text(request()).unwrap());
    f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_outcome(call.join().unwrap(),CopyOutcome::Unknown,Some(ErrorCode::Timeout));
    assert!(f.runtime.shared.copy_busy.load(Ordering::Acquire));assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::Busy));
    f.release.send(()).unwrap();f.runtime.list(list()).unwrap(); // FIFO round-trip observes actual completion, without polling.
    assert!(!f.runtime.shared.copy_busy.load(Ordering::Acquire));assert_eq!(f.control.written.lock().unwrap().created,1);
}
#[test]
fn explicit_copy_deadline_after_open_prevents_empty_and_closes_once(){
    let f=fixture(vec![text("A")]);f.control.block.store(1,Ordering::Release);
    let deadline=Instant::now()+Duration::from_secs(1);
    let rx=f.runtime.queue_copy(CopySource::Single(1,WriteFormat::Text),deadline).unwrap();
    f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
    // The receive deadline confirms expiry while Open is held by an owned barrier.
    assert!(matches!(rx.recv_timeout(deadline.saturating_duration_since(Instant::now())),Err(mpsc::RecvTimeoutError::Timeout)));
    f.release.send(()).unwrap();let failed=rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap_err();assert!(!failed.may_have_written);assert_eq!(failed.error.code,ErrorCode::Timeout);
    let w=f.control.written.lock().unwrap();assert_eq!(w.calls,2);assert_eq!(w.closed,1);assert!(w.transferred.is_empty());
}
#[test]
fn explicit_copy_expired_queued_request_never_constructs_writer(){
    let f=fixture(vec![text("A")]);
    let pause=pause_commit(&f);
    let rx=f.runtime.queue_copy(CopySource::Single(1,WriteFormat::Text),Instant::now()-Duration::from_secs(1)).unwrap();
    assert!(matches!(rx.try_recv(),Err(mpsc::TryRecvError::Empty)));assert!(f.runtime.shared.copy_busy.load(Ordering::Acquire));
    drop(pause);let failure=rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap_err();assert!(!failure.may_have_written);assert_eq!(failure.error.code,ErrorCode::Timeout);
    assert_eq!(f.control.written.lock().unwrap().created,0);
}
#[test]
fn explicit_copy_full_query_queue_releases_rejected_permit(){
    let f=fixture(vec![text("A")]);let pause=pause_commit(&f);
    let reads:Vec<_>=(0..16).map(|_|f.runtime.queue_test_query(list()).unwrap()).collect();
    assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::Busy));assert!(!f.runtime.shared.copy_busy.load(Ordering::Acquire));assert_eq!(f.control.written.lock().unwrap().created,0);
    drop(pause);for rx in reads{rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();}
    assert_outcome(copied(&f),CopyOutcome::Copied,None);
}
#[test]
fn explicit_copy_shutdown_before_queued_work_never_opens_writer(){
    let f=fixture(vec![text("A")]);let pause=pause_commit(&f);
    let rx=f.runtime.queue_copy(CopySource::Single(1,WriteFormat::Text),Instant::now()+Duration::from_secs(5)).unwrap();
    assert!(f.runtime.shutdown(Duration::ZERO).is_err());assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::Busy));
    drop(pause);f.runtime.shutdown(Duration::from_secs(2)).unwrap();
    assert!(rx.recv_timeout(Duration::from_secs(2)).is_err());assert_eq!(f.control.written.lock().unwrap().created,0);assert!(!f.runtime.shared.copy_busy.load(Ordering::Acquire));
}
#[test]
fn explicit_copy_shutdown_during_open_prevents_empty(){
    let f=fixture(vec![text("A")]);f.control.block.store(1,Ordering::Release);
    let rx=f.runtime.queue_copy(CopySource::Single(1,WriteFormat::Text),Instant::now()+Duration::from_secs(5)).unwrap();f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(f.runtime.shutdown(Duration::ZERO).is_err());f.release.send(()).unwrap();
    let failure=rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap_err();assert!(!failure.may_have_written);assert_eq!(failure.error.code,ErrorCode::Busy);
    f.runtime.shutdown(Duration::from_secs(2)).unwrap();let w=f.control.written.lock().unwrap();assert_eq!(w.calls,2);assert_eq!(w.closed,1);assert!(w.transferred.is_empty());
}
#[test]
fn explicit_copy_shutdown_keeps_writer_owned_and_rejects_future_calls(){
    let f=fixture(vec![text("A")]);f.control.block.store(11,Ordering::Release);
    let rx=f.runtime.queue_copy(CopySource::Single(1,WriteFormat::Text),Instant::now()+Duration::from_secs(5)).unwrap();f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(f.runtime.shutdown(Duration::ZERO).unwrap_err().code,ErrorCode::CleanupFailed);
    assert!(f.runtime.storage.lock().unwrap().is_some());assert!(f.runtime.shared.copy_busy.load(Ordering::Acquire));
    assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::Busy));
    f.release.send(()).unwrap();assert!(rx.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());f.runtime.shutdown(Duration::from_secs(2)).unwrap();
    assert!(f.runtime.storage.lock().unwrap().is_none());assert!(!f.runtime.shared.copy_busy.load(Ordering::Acquire));
}
#[test]
fn explicit_copy_repeated_known_failure_requires_new_call_and_preserves_internal_api(){
    let f=fixture(vec![text("A")]);f.control.fail.store(1,Ordering::Release);
    assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::InjectionFailed));assert_eq!(f.control.written.lock().unwrap().created,1);
    f.control.fail.store(0,Ordering::Release);assert_eq!(f.runtime.write_stored_text(1).unwrap(),2);assert_eq!(f.control.written.lock().unwrap().created,2);
}

// The capture thread owns the fake resource and invokes the exact production
// teardown boundary. Only native resource creation/destruction is substituted.
struct SyntheticCapture {end:mpsc::SyncSender<()>,started:mpsc::Receiver<()>,destroyed:mpsc::Receiver<()>}
impl Drop for SyntheticCapture {fn drop(&mut self){let _=self.end.try_send(());}}
fn synthetic_capture(f:&Fixture,failed:bool,cleanup_fails:bool)->SyntheticCapture {
    let shared=f.runtime.shared.clone();let alive=f.control.owner_alive.clone();let control=f.control.clone();
    let(end,end_rx)=mpsc::sync_channel(1);let(started_tx,started)=mpsc::sync_channel(1);let(destroyed_tx,destroyed)=mpsc::sync_channel(1);
    shared.state.lock().unwrap().listener_ready=true;
    let capture=std::thread::spawn(move||{
        end_rx.recv_timeout(Duration::from_secs(8)).unwrap();
        if failed{shared.listener_failed.store(true,Ordering::Release);shared.state.lock().unwrap().admission=Admission::Failed;}
        let _=started_tx.send(());
        shared.close_capture(||{
            assert_eq!(shared.copy_owner.lock().unwrap().borrowers,0);
            let written=control.written.lock().unwrap();assert_eq!(written.dropped,written.created,"writer Drop precedes owner destruction");
            let marker=written.transferred.iter().find(|(name,_)|name==INTERNAL).map(|(_,bytes)|bytes.clone());drop(written);
            let mut state=shared.state.lock().unwrap();
            assert_ne!(state.origins.classify(marker.as_deref(),Some(99),50),Classification::Pending,"origin finish precedes owner destruction");
            state.stop_observing();drop(state);
            assert!(alive.swap(false,Ordering::AcqRel),"destroy owned resource exactly once");let _=destroyed_tx.send(());
            if cleanup_fails{Err(cleanup())}else{Ok(())}
        });
    });
    assert!(f.runtime.capture.lock().unwrap().replace(capture).is_none());
    SyntheticCapture{end,started,destroyed}
}

#[test]
fn explicit_copy_listener_owner_survives_managed_cleanup_until_close_finishes(){
    let f=fixture(vec![text("owner lifetime")]);let capture=synthetic_capture(&f,false,false);
    f.control.block.store(11,Ordering::Release);
    let rx=f.runtime.queue_copy(CopySource::Single(1,WriteFormat::Text),Instant::now()+Duration::from_secs(5)).unwrap();f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
    capture.end.send(()).unwrap();capture.started.recv_timeout(Duration::from_secs(2)).unwrap();
    let destroyed_while_borrowed=capture.destroyed.recv_timeout(Duration::from_millis(100)).is_ok();
    let shutdown=f.runtime.shutdown(Duration::ZERO);
    let retained_capture=f.runtime.capture.lock().unwrap().is_some();let retained_storage=f.runtime.storage.lock().unwrap().is_some();
    f.release.send(()).unwrap();let reply=rx.recv_timeout(Duration::from_secs(2)).unwrap();
    if !destroyed_while_borrowed{capture.destroyed.recv_timeout(Duration::from_secs(2)).unwrap();}
    f.runtime.shutdown(Duration::from_secs(2)).unwrap();
    assert!(!destroyed_while_borrowed,"managed capture cleanup destroyed the owner during an active clipboard write");
    assert!(retained_capture&&retained_storage);assert!(shutdown.is_err());assert!(reply.is_ok());
    assert!(!f.control.owner_violation.load(Ordering::Acquire));
    assert!(f.runtime.capture.lock().unwrap().is_none());assert!(f.runtime.storage.lock().unwrap().is_none());
}

#[test]
fn explicit_copy_listener_owner_survives_before_open_and_writer_drop(){
    for (block,fail) in [(13,0),(12,0),(12,11)]{
        let f=fixture(vec![text("owner phases")]);let capture=synthetic_capture(&f,false,false);f.control.block.store(block,Ordering::Release);
        f.control.fail.store(fail,Ordering::Release);
        let rx=f.runtime.queue_copy(CopySource::Single(1,WriteFormat::Text),Instant::now()+Duration::from_secs(5)).unwrap();f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
        capture.end.send(()).unwrap();capture.started.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(capture.destroyed.recv_timeout(Duration::from_millis(100)).is_err());
        assert_eq!(f.runtime.shutdown(Duration::ZERO).unwrap_err().code,ErrorCode::CleanupFailed);assert!(!f.runtime.exit_ready.load(Ordering::Acquire));
        assert!(f.runtime.capture.lock().unwrap().is_some());assert!(f.runtime.storage.lock().unwrap().is_some());
        f.release.send(()).unwrap();let reply=rx.recv_timeout(Duration::from_secs(2)).unwrap();
        if block==13{let err=reply.unwrap_err();assert!(!err.may_have_written);assert_eq!(err.error.code,ErrorCode::Busy);}
        else if fail==11{let err=reply.unwrap_err();assert!(err.may_have_written);assert_eq!(err.error.code,ErrorCode::InjectionFailed);}
        else{assert!(reply.is_ok());}
        capture.destroyed.recv_timeout(Duration::from_secs(2)).unwrap();f.runtime.shutdown(Duration::from_secs(2)).unwrap();
        assert!(!f.control.owner_violation.load(Ordering::Acquire));assert!(f.runtime.capture.lock().unwrap().is_none());assert!(f.runtime.storage.lock().unwrap().is_none());
    }
}

#[test]
fn explicit_copy_listener_owner_timeout_keeps_capture_and_second_write_blocked(){
    let f=fixture(vec![text("timeout")]);let capture=synthetic_capture(&f,true,false);f.control.block.store(11,Ordering::Release);
    let runtime=f.runtime.clone();let caller=std::thread::spawn(move||runtime.copy_clip_text(request()).unwrap());
    f.entered.recv_timeout(Duration::from_secs(2)).unwrap();assert_outcome(caller.join().unwrap(),CopyOutcome::Unknown,Some(ErrorCode::Timeout));
    assert!(f.runtime.shared.copy_busy.load(Ordering::Acquire));assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::Busy));
    capture.end.send(()).unwrap();capture.started.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(capture.destroyed.recv_timeout(Duration::from_millis(100)).is_err());assert!(f.runtime.shutdown(Duration::ZERO).is_err());
    assert!(f.runtime.capture.lock().unwrap().is_some());assert!(f.runtime.storage.lock().unwrap().is_some());
    f.release.send(()).unwrap();capture.destroyed.recv_timeout(Duration::from_secs(2)).unwrap();f.runtime.shutdown(Duration::from_secs(2)).unwrap();
    assert_eq!(f.control.written.lock().unwrap().created,1);assert!(!f.control.owner_violation.load(Ordering::Acquire));
    assert!(!f.runtime.shared.copy_busy.load(Ordering::Acquire));assert!(f.runtime.capture.lock().unwrap().is_none());assert!(f.runtime.storage.lock().unwrap().is_none());
}

#[test]
fn explicit_copy_listener_owner_failure_rejects_stale_recycled_value_without_writer(){
    let f=fixture(vec![text("stale")]);let capture=synthetic_capture(&f,true,false);
    capture.end.send(()).unwrap();capture.started.recv_timeout(Duration::from_secs(2)).unwrap();capture.destroyed.recv_timeout(Duration::from_secs(2)).unwrap();
    finish_thread(&f.runtime.capture,Instant::now()+Duration::from_secs(2),&f.runtime.shared.cleanup_failed).unwrap();
    assert_eq!(f.runtime.shared.state.lock().unwrap().origins.owner(),99,"retain attribution of already captured internal snapshots");
    f.runtime.shared.state.lock().unwrap().origins.set_owner(99); // Same number is not a new lifetime.
    assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::Busy));
    assert_eq!(f.control.written.lock().unwrap().created,0);assert_eq!(f.control.written.lock().unwrap().calls,0);
    assert_eq!(f.runtime.status().services.listener,"failed");
    f.runtime.shutdown(Duration::from_secs(2)).unwrap();f.runtime.shutdown(Duration::ZERO).unwrap();
}

#[test]
fn explicit_copy_listener_owner_unpublished_or_revoked_queued_work_never_constructs_writer(){
    let f=fixture(vec![text("unpublished")]);f.runtime.shared.copy_owner.lock().unwrap().owner=None;
    assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::InjectionFailed));assert_eq!(f.control.written.lock().unwrap().created,0);
    f.runtime.shared.publish_copy_owner(99);
    let capture=synthetic_capture(&f,true,false);let pause=pause_commit(&f);
    let rx=f.runtime.queue_copy(CopySource::Single(1,WriteFormat::Text),Instant::now()+Duration::from_secs(5)).unwrap();
    capture.end.send(()).unwrap();capture.started.recv_timeout(Duration::from_secs(2)).unwrap();capture.destroyed.recv_timeout(Duration::from_secs(2)).unwrap();
    drop(pause);f.runtime.shutdown(Duration::from_secs(2)).unwrap();
    assert!(rx.recv_timeout(Duration::from_secs(2)).is_err());assert_eq!(f.control.written.lock().unwrap().created,0);assert_eq!(f.control.written.lock().unwrap().calls,0);
    assert!(!f.runtime.shared.copy_busy.load(Ordering::Acquire));
}

#[test]
fn explicit_copy_listener_owner_revocation_preserves_completed_origin_attribution(){
    let f=fixture(vec![text("attribution")]);let capture=synthetic_capture(&f,true,false);
    assert_outcome(copied(&f),CopyOutcome::Copied,None);let marker=f.control.written.lock().unwrap().transferred[0].1.clone();
    capture.end.send(()).unwrap();capture.started.recv_timeout(Duration::from_secs(2)).unwrap();capture.destroyed.recv_timeout(Duration::from_secs(2)).unwrap();
    finish_thread(&f.runtime.capture,Instant::now()+Duration::from_secs(2),&f.runtime.shared.cleanup_failed).unwrap();
    assert_eq!(f.runtime.shared.state.lock().unwrap().origins.classify(Some(&marker),Some(99),50),Classification::Internal);
    assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::Busy));assert_eq!(f.control.written.lock().unwrap().created,1);
    f.runtime.shutdown(Duration::from_secs(2)).unwrap();
}

#[test]
fn explicit_copy_listener_owner_live_while_user_paused_and_cleanup_failure_stays_failed(){
    let f=fixture(vec![text("paused")]);let capture=synthetic_capture(&f,false,true);
    assert!(!f.runtime.status().capture.user_enabled);assert_outcome(copied(&f),CopyOutcome::Copied,None);
    assert!(f.control.owner_alive.load(Ordering::Acquire));assert!(!f.control.owner_violation.load(Ordering::Acquire));
    capture.end.send(()).unwrap();capture.started.recv_timeout(Duration::from_secs(2)).unwrap();capture.destroyed.recv_timeout(Duration::from_secs(2)).unwrap();
    for budget in [Duration::from_secs(2),Duration::ZERO]{assert_eq!(f.runtime.shutdown(budget).unwrap_err().code,ErrorCode::CleanupFailed);assert!(!f.runtime.exit_ready.load(Ordering::Acquire));}
    assert_eq!(f.runtime.status().services.worker,"failed");assert!(f.runtime.capture.lock().unwrap().is_none());assert!(f.runtime.storage.lock().unwrap().is_none());
}

#[test]
fn explicit_copy_late_capture_then_paused_failed_write_retains_actual_clipboard_origin(){
    let body="owner synthetic delayed capture";
    let f=fixture(vec![text(body)]);
    for sequence in 50..177 {
        f.control.sequence.store(sequence,Ordering::Release);
        assert_outcome(copied(&f),CopyOutcome::Copied,None);
    }
    let old_marker=f.control.written.lock().unwrap().transferred.iter().rev().find(|(name,_)|name==INTERNAL).unwrap().1.clone();
    f.runtime.set_enabled(true).unwrap();
    let ticket={let mut state=f.runtime.shared.state.lock().unwrap();state.observe(176,0);state.begin_current(176).unwrap()};
    let mut late=response(vec![text(body)]);
    late.capture_id=ticket.message.capture_id.clone();late.policy_epoch=ticket.message.policy_epoch;
    late.sequence_before=176;late.sequence_locked=176;late.sequence_after=176;
    late.owner.hwnd=Some("99".into());late.internal_origin=Some(STANDARD.encode(&old_marker));
    let late=crate::clipboard::protocol::decode_snapshot(&serde_json::to_vec(&late).unwrap(),&ticket.message).unwrap();
    // Snapshot 176 is already read; its completion waits while copy 177 finishes.
    f.control.sequence.store(177,Ordering::Release);
    assert_outcome(copied(&f),CopyOutcome::Copied,None);
    let current_marker=f.control.written.lock().unwrap().transferred.iter().rev().find(|(name,_)|name==INTERNAL).unwrap().1.clone();
    f.runtime.shared.state.lock().unwrap().complete(ticket,late);
    assert_eq!(f.runtime.status().counters.ignored,"1");
    f.runtime.set_enabled(false).unwrap();
    // Open fails before EmptyClipboard; actual clipboard still contains copy 177.
    f.control.fail.store(1,Ordering::Release);
    let result=copied(&f);
    assert_eq!(result.outcome,CopyOutcome::NotWritten);
    assert!(matches!(result.reason,Some(ErrorCode::Busy)|Some(ErrorCode::InjectionFailed)));
    f.runtime.set_enabled(true).unwrap();
    let mut current=response(vec![text(body)]);
    current.sequence_before=177;current.sequence_locked=177;current.sequence_after=177;
    current.owner.hwnd=Some("99".into());current.internal_origin=Some(STANDARD.encode(&current_marker));
    f.runtime.inject_response(177,current).unwrap();
    // A FIFO query waits for any queued storage work, without sleeps.
    f.runtime.list(list()).unwrap();
    assert_eq!(f.runtime.status().history.items,1,"current internal clipboard must not be stored as external after a failed paused copy");
    assert_eq!(f.runtime.status().counters.ignored,"2");
}

#[test]
fn explicit_copy_late_external_capture_then_paused_failed_write_retains_internal_origin(){
    let f=fixture(vec![text("synthetic stored text")]);
    for sequence in 50..177 {
        f.control.sequence.store(sequence,Ordering::Release);
        assert_outcome(copied(&f),CopyOutcome::Copied,None);
    }
    f.runtime.set_enabled(true).unwrap();
    let ticket={let mut state=f.runtime.shared.state.lock().unwrap();state.observe(177,0);state.begin_current(177).unwrap()};
    let mut late=response(vec![text("synthetic external capture")]);
    late.capture_id=ticket.message.capture_id.clone();late.policy_epoch=ticket.message.policy_epoch;
    late.sequence_before=177;late.sequence_locked=177;late.sequence_after=177;
    late.owner.hwnd=Some("98".into());
    let late=crate::clipboard::protocol::decode_snapshot(&serde_json::to_vec(&late).unwrap(),&ticket.message).unwrap();
    // The external read predates the new internal write; both completion and
    // storage classify it after that write has finished.
    f.control.sequence.store(178,Ordering::Release);
    assert_outcome(copied(&f),CopyOutcome::Copied,None);
    let current_marker=f.control.written.lock().unwrap().transferred.iter().rev().find(|(name,_)|name==INTERNAL).unwrap().1.clone();
    f.runtime.shared.state.lock().unwrap().complete(ticket,late);
    f.committed.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(f.runtime.status().history.items,2,"the older external snapshot remains collectable");
    f.runtime.set_enabled(false).unwrap();
    let calls=f.control.written.lock().unwrap().calls;
    f.control.fail.store(1,Ordering::Release);
    assert_outcome(copied(&f),CopyOutcome::NotWritten,Some(ErrorCode::InjectionFailed));
    assert_eq!(f.control.written.lock().unwrap().calls,calls+1,"failed Open never reaches EmptyClipboard");
    f.runtime.set_enabled(true).unwrap();
    let mut current=response(vec![text("synthetic stored text")]);
    current.sequence_before=178;current.sequence_locked=178;current.sequence_after=178;
    current.owner.hwnd=Some("99".into());current.internal_origin=Some(STANDARD.encode(&current_marker));
    f.runtime.inject_response(178,current).unwrap();
    f.runtime.list(list()).unwrap();
    assert_eq!(f.runtime.status().history.items,2,"late external classification cannot unprotect the current internal clipboard");
    assert_eq!(f.runtime.status().counters.ignored,"1");
}

#[test]
fn merged_copy_contract_fixtures() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!("../../tests/fixtures/contracts/merged_copy.json")).unwrap();
    let request = parse_copy_merged_text_request(&fixture["request"]).unwrap();
    assert_eq!(request.clip_ids, ["2", "1"]);
    for case in fixture["requests"].as_array().unwrap() {
        assert_eq!(parse_copy_merged_text_request(&case["value"]).is_ok(), case["valid"].as_bool().unwrap(), "{case}");
    }
    for case in fixture["results"].as_array().unwrap() {
        assert_eq!(parse_copy_merged_text_result(&case["value"], &request).is_ok(), case["valid"].as_bool().unwrap(), "{case}");
    }
}

fn merged_request(ids: &[&str]) -> CopyMergedTextRequest {
    CopyMergedTextRequest { request_id: "merged".into(), clip_ids: ids.iter().map(|id| (*id).into()).collect() }
}

#[test]
fn automatic_cleaning_panel_merges_each_body_and_gives_original_copy_the_same_session_gate() {
    let config = br#"{"schema_version":1,"enabled":true,"rules":[
        {"enabled":true,"source":"","kind":"text","contains":"","action":"trim"}
    ]}"#;
    let f = automatic_cleaning_fixture(config, "  first \t ");
    f.runtime.set_enabled(true).unwrap();
    f.runtime.inject_response(2, response(vec![text("  second  ")])).unwrap();
    f.committed.recv_timeout(Duration::from_secs(2)).unwrap();

    let panel = crate::manual_panel::PanelSessions::new(true);
    let window = ManualPanelWindow;
    let session = panel.open(&window).unwrap().session_id.unwrap();
    let denied = f.runtime.copy_panel_merged_text_with_policy(&panel, &session, merged_request(&["2", "1"]), false).unwrap();
    assert_eq!((denied.outcome, denied.reason), (CopyOutcome::NotWritten, Some(ErrorCode::PermissionUnknown)));
    assert_eq!(f.control.written.lock().unwrap().created, 0);
    panel.ready(&session, &window).unwrap();
    let result = f.runtime.copy_panel_merged_text(&panel, &session, merged_request(&["2", "1"])).unwrap();
    assert_eq!(result.outcome, CopyOutcome::Copied);
    assert_eq!(last_written_text(&f), STANDARD.decode(text("second\r\n\r\nfirst").data).unwrap());

    let raw = f.runtime.copy_panel_merged_text_with_policy(&panel, &session, merged_request(&["2", "1"]), false).unwrap();
    assert_eq!(raw.outcome, CopyOutcome::Copied);
    assert_eq!(last_written_text(&f), STANDARD.decode(text("  second  \r\n\r\n  first \t ").data).unwrap());
    assert_eq!(f.runtime.copy_panel_text(&panel, &session, request()).unwrap().outcome, CopyOutcome::Copied);
    assert_eq!(last_written_text(&f), STANDARD.decode(text("first").data).unwrap());
    assert_eq!(f.runtime.copy_panel(&panel, &session, request(), WriteFormat::Text).unwrap().outcome, CopyOutcome::Copied);
    assert_eq!(last_written_text(&f), STANDARD.decode(text("  first \t ").data).unwrap());
}

#[test]
fn automatic_cleaning_panel_merge_rejects_whole_write_after_one_body_fails() {
    let config = br#"{"schema_version":1,"enabled":true,"rules":[
        {"enabled":true,"source":"","kind":"any","contains":"","action":"html_to_text"}
    ]}"#;
    let f = automatic_cleaning_fixture(config, "<p>first</p>");
    f.runtime.set_enabled(true).unwrap();
    f.runtime.inject_response(2, response(vec![text("<script>hidden</script>")])).unwrap();
    f.committed.recv_timeout(Duration::from_secs(2)).unwrap();
    let panel = crate::manual_panel::PanelSessions::new(true);
    let window = ManualPanelWindow;
    let session = panel.open(&window).unwrap().session_id.unwrap();
    panel.ready(&session, &window).unwrap();

    let result = f.runtime.copy_panel_merged_text(&panel, &session, merged_request(&["1", "2"])).unwrap();
    assert_eq!((result.outcome, result.reason), (CopyOutcome::NotWritten, Some(ErrorCode::CleaningFailed)));
    assert_eq!(f.control.written.lock().unwrap().created, 0);
    let raw = f.runtime.copy_panel_merged_text_with_policy(&panel, &session, merged_request(&["1", "2"]), false).unwrap();
    assert_eq!(raw.outcome, CopyOutcome::Copied);
    assert_eq!(last_written_text(&f), STANDARD.decode(text("<p>first</p>\r\n\r\n<script>hidden</script>").data).unwrap());
}

#[test]
fn merged_copy_shares_permit_across_hide_and_is_ignored_by_capture() {
    let f = fixture(vec![text("first")]);
    f.runtime.set_enabled(true).unwrap();
    f.runtime.inject_response(2, response(vec![text("second")])).unwrap();
    f.committed.recv_timeout(Duration::from_secs(2)).unwrap();

    let panel = Arc::new(crate::manual_panel::PanelSessions::new(true));
    let window = ManualPanelWindow;
    let old = panel.open(&window).unwrap().session_id.unwrap();
    let denied = f.runtime.copy_panel_merged_text(&panel, &old, merged_request(&["2", "1"])).unwrap();
    assert_eq!((denied.outcome, denied.reason), (CopyOutcome::NotWritten, Some(ErrorCode::PermissionUnknown)));
    panel.ready(&old, &window).unwrap();
    f.control.block.store(2, Ordering::Release);
    let (runtime, sessions, session) = (f.runtime.clone(), panel.clone(), old.clone());
    let copying = std::thread::spawn(move || runtime.copy_panel_merged_text(&sessions, &session, merged_request(&["2", "1"])).unwrap());
    f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
    panel.hide(&old, &window, false).unwrap();
    let fresh = panel.open(&window).unwrap().session_id.unwrap();
    panel.ready(&fresh, &window).unwrap();
    let busy = f.runtime.copy_panel_merged_text(&panel, &fresh, merged_request(&["1", "2"])).unwrap();
    assert_eq!((busy.outcome, busy.reason), (CopyOutcome::NotWritten, Some(ErrorCode::Busy)));
    assert_outcome(copied(&f), CopyOutcome::NotWritten, Some(ErrorCode::Busy));
    f.release.send(()).unwrap();
    let result = copying.join().unwrap();
    assert_eq!((result.clip_ids, result.outcome, result.reason, result.missing_clip_id),
        (vec!["2".to_owned(), "1".to_owned()], CopyOutcome::Copied, None, None));
    assert_eq!(panel.snapshot().session_id.as_deref(), Some(fresh.as_str()));
    let written = f.control.written.lock().unwrap();
    assert_eq!(written.transferred.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(),
        [INTERNAL, HISTORY, CLOUD, "CF_UNICODETEXT"]);
    let merged = "second\r\n\r\nfirst";
    assert_eq!(STANDARD.encode(&written.transferred[3].1), text(merged).data);
    let marker = STANDARD.encode(&written.transferred[0].1);
    drop(written);
    let mut internal = response(vec![text(merged)]);
    internal.sequence_before = 50;
    internal.sequence_locked = 50;
    internal.sequence_after = 50;
    internal.owner.hwnd = Some("99".into());
    internal.internal_origin = Some(marker);
    f.runtime.inject_response(50, internal).unwrap();
    assert_eq!(f.runtime.status().counters.ignored, "1");
    assert_eq!(f.runtime.status().history.items, 2);
}

#[test]
fn merged_copy_reports_first_missing_id_and_refuses_failed_live_store() {
    let f = fixture(vec![text("first")]);
    let panel = crate::manual_panel::PanelSessions::new(true);
    let window = ManualPanelWindow;
    let session = panel.open(&window).unwrap().session_id.unwrap();
    panel.ready(&session, &window).unwrap();
    let missing = f.runtime.copy_panel_merged_text(&panel, &session, merged_request(&["1", "4", "3"])).unwrap();
    assert_eq!((missing.outcome, missing.reason, missing.missing_clip_id.as_deref()),
        (CopyOutcome::NotWritten, Some(ErrorCode::NotFound), Some("4")));
    f.runtime.shared.state.lock().unwrap().storage_failed = true;
    let failed = f.runtime.copy_panel_merged_text(&panel, &session, merged_request(&["1", "4"])).unwrap();
    assert_eq!((failed.outcome, failed.reason, failed.missing_clip_id),
        (CopyOutcome::NotWritten, Some(ErrorCode::StorageUnavailable), None));
    assert_eq!(f.control.written.lock().unwrap().created, 0);
    f.runtime.shared.state.lock().unwrap().storage_failed = false;
}

#[test]
fn merged_copy_open_timeout_keeps_permit_until_cleanup_and_never_empties() {
    let f = fixture(vec![text("first")]);
    f.runtime.set_enabled(true).unwrap();
    f.runtime.inject_response(2, response(vec![text("second")])).unwrap();
    f.committed.recv_timeout(Duration::from_secs(2)).unwrap();
    f.runtime.set_enabled(false).unwrap();

    let panel = Arc::new(crate::manual_panel::PanelSessions::new(true));
    let window = ManualPanelWindow;
    let session = panel.open(&window).unwrap().session_id.unwrap();
    panel.ready(&session, &window).unwrap();
    f.control.block.store(13, Ordering::Release);
    let (runtime, sessions, old) = (f.runtime.clone(), panel.clone(), session.clone());
    let copying = std::thread::spawn(move || runtime.copy_panel_merged_text(&sessions, &old, merged_request(&["2", "1"])).unwrap());
    f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
    let timed_out = copying.join().unwrap();
    assert_eq!((timed_out.outcome, timed_out.reason, timed_out.missing_clip_id),
        (CopyOutcome::Unknown, Some(ErrorCode::Timeout), None));
    assert_outcome(copied(&f), CopyOutcome::NotWritten, Some(ErrorCode::Busy));
    f.release.send(()).unwrap();
    let started = Instant::now();
    while f.runtime.shared.copy_busy.load(Ordering::Acquire) {
        assert!(started.elapsed() < Duration::from_secs(2), "writer cleanup did not release permit");
        std::thread::sleep(Duration::from_millis(5));
    }
    let written = f.control.written.lock().unwrap();
    assert_eq!((written.calls, written.closed, written.dropped), (2, 1, 1));
    assert!(written.transferred.is_empty());
}
