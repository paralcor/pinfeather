//! 合成字节测试，不访问系统剪贴板、用户库或桌面输入。
use pinfeather_lib::clipboard::capture::*;
use pinfeather_lib::store::Payload;
use pinfeather_lib::clipboard::protocol::WorkerMessage;
use std::collections::VecDeque;

fn text(value: &str) -> Payload {
    Payload { format_name: "CF_UNICODETEXT".into(), data: value.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect() }
}

#[test]
fn valid_original_formats_and_utf16_padding_are_preserved() {
    let mut padded = text("中文😀"); padded.data.extend_from_slice(&[0, 216, 255, 255]);
    assert_eq!(validate_payloads(&[padded]), Ok(()));
    assert_eq!(validate_payloads(&[Payload {format_name:"HTML Format".into(),data:b"<b>raw</b>".to_vec()}]), Ok(()));
    assert_eq!(validate_payloads(&[Payload {format_name:"PNG".into(),data:b"\x89PNG\r\n\x1a\n".to_vec()}]), Ok(()));
}

#[test]
fn invalid_utf16_and_png_are_rejected() {
    for data in [vec![65], vec![65,0], vec![0,216,0,0],vec![0,220,0,0]] {
        assert!(validate_payloads(&[Payload{format_name:"CF_UNICODETEXT".into(),data}]).is_err());
    }
    assert!(validate_payloads(&[Payload{format_name:"PNG".into(),data:b"not png".to_vec()}]).is_err());
}

#[derive(Default)]
struct FakeClock { ms:u64, sleeps:Vec<u64> }
impl Clock for FakeClock {
    fn now_ms(&self)->u64 {self.ms}
    fn sleep_ms(&mut self,ms:u64) {self.ms+=ms;self.sleeps.push(ms);}
}
struct Api {
    seq:VecDeque<u32>, last:u32, busy:usize, opened:bool, closes:usize,
    formats:Vec<(u32,String,Result<Vec<u8>,CaptureReason>)>, reads:Vec<u32>, owner:Owner,close_fails:bool,
}
impl Api {
    fn new()->Self {Self{seq:VecDeque::new(),last:1,busy:0,opened:false,closes:0,formats:vec![(13,"CF_UNICODETEXT".into(),Ok(text("same").data))],reads:vec![],owner:Owner::default(),close_fails:false}}
    fn marker(&mut self,name:&str,data:Result<Vec<u8>,CaptureReason>) {let id=100+self.formats.len() as u32;self.formats.insert(0,(id,name.into(),data));}
}
impl ClipboardApi for Api {
    fn sequence(&mut self)->u32 { if let Some(seq)=self.seq.pop_front(){self.last=seq;} self.last }
    fn open(&mut self)->bool {if self.busy>0 {self.busy-=1;false} else {self.opened=true;true}}
    fn close(&mut self)->Result<(),CaptureReason>{assert!(self.opened);self.opened=false;self.closes+=1;if self.close_fails{Err(CaptureReason::CloseFailed)}else{Ok(())}}
    fn owner(&mut self)->Owner {assert!(self.opened);self.owner.clone()}
    fn formats(&mut self)->Result<Vec<(u32,String)>,CaptureReason>{assert!(self.opened);Ok(self.formats.iter().map(|(id,n,_)|(*id,n.clone())).collect())}
    fn read(&mut self,id:u32,limit:usize)->Result<Vec<u8>,CaptureReason>{assert!(self.opened);self.reads.push(id);let bytes=self.formats.iter().find(|(i,_,_)|*i==id).unwrap().2.clone()?;if bytes.len()>limit {Err(CaptureReason::InvalidPayload)}else{Ok(bytes)}}
}
fn request()->WorkerMessage{WorkerMessage{version:1,capture_id:"capture-1".into(),policy_epoch:3}}
fn run(api:&mut Api)->CaptureResponse{capture_request(&request(),api,&mut FakeClock::default())}

#[test]
fn device_transfer_requires_an_absent_or_explicitly_allowed_cloud_marker() {
    for (value, allowed) in [
        (None, true),
        (Some(Ok(1u32.to_le_bytes().to_vec())), true),
        (Some(Ok(0u32.to_le_bytes().to_vec())), false),
        (Some(Ok(2u32.to_le_bytes().to_vec())), false),
        (Some(Ok(vec![1, 0])), false),
        (Some(Err(CaptureReason::ReadFailed)), false),
    ] {
        let mut api = Api::new();
        if let Some(data) = value { api.marker(CLOUD, data); }
        let response = run(&mut api);
        assert_eq!(response.result, CaptureResult::Captured);
        let mut wire = serde_json::to_value(response).unwrap();
        assert_eq!(wire["transfer_allowed"], allowed);
        wire.as_object_mut().unwrap().remove("transfer_allowed");
        let legacy: CaptureResponse = serde_json::from_value(wire).unwrap();
        assert_eq!(serde_json::to_value(legacy).unwrap()["transfer_allowed"], false);
    }
}

#[test]
fn privacy_markers_precede_payload_reads_and_cloud_is_local_neutral(){
    for name in [EXCLUDE,IGNORE]{let mut a=Api::new();a.marker(name,Err(CaptureReason::ReadFailed));let r=run(&mut a);assert_eq!(r.result,CaptureResult::Ignored);assert!(a.reads.is_empty());assert_eq!(a.closes,1);}
    for value in [0u32,1,2]{let mut a=Api::new();a.marker(HISTORY,Ok(value.to_le_bytes().to_vec()));assert_eq!(run(&mut a).result,if value==1 {CaptureResult::Captured}else{CaptureResult::Ignored});}
    for data in [Ok(vec![]),Ok(vec![1,0]),Err(CaptureReason::ReadFailed)]{let mut a=Api::new();a.marker(HISTORY,data);assert_eq!(run(&mut a).reason,Some(CaptureReason::InvalidHistoryMarker));assert!(!a.reads.contains(&13));}
    for data in [Ok(vec![0;4]),Ok(vec![1,0,0,0]),Ok(vec![2,0,0,0]),Err(CaptureReason::ReadFailed)]{let mut a=Api::new();a.marker(CLOUD,data);assert_eq!(run(&mut a).result,CaptureResult::Captured);}
}

#[test]
fn retries_keep_identity_five_attempts_and_close_each_successful_open(){
    let mut a=Api::new();a.busy=4;let mut clock=FakeClock::default();let r=capture_request(&request(),&mut a,&mut clock);
    assert_eq!(r.result,CaptureResult::Captured);assert_eq!(r.attempts,5);assert_eq!(r.capture_id,"capture-1");assert_eq!(clock.sleeps,vec![20,40,80,160]);assert_eq!(a.closes,1);
    let mut a=Api::new();a.busy=100;let r=capture_request(&request(),&mut a,&mut clock);assert_eq!(r.attempts,5);assert_eq!(r.reason,Some(CaptureReason::Busy));
    let mut a=Api::new();assert_eq!(run(&mut a).attempts,1);
}

#[test]
fn zero_and_unstable_sequence_never_mix_formats_and_wrap_is_equality_only(){
    let mut a=Api::new();a.last=0;assert_eq!(run(&mut a).reason,Some(CaptureReason::ZeroSequence));assert!(a.reads.is_empty());
    let mut a=Api::new();a.seq=VecDeque::from([u32::MAX,u32::MAX,1,1,1,1]);let r=run(&mut a);assert_eq!(r.result,CaptureResult::Captured);assert_eq!(r.sequence_before,1);assert_eq!(r.sequence_after,1);assert_eq!(r.attempts,2);assert_eq!(a.closes,2);
    let mut a=Api::new();a.formats[0].2=Err(CaptureReason::ReadFailed);assert_eq!(run(&mut a).result,CaptureResult::Failed);assert!(!a.opened);assert_eq!(a.closes,1);
}

#[test]
fn snapshot_protocol_accepts_real_bytes_and_rejects_ack_and_invalid_fields(){
    use pinfeather_lib::clipboard::protocol::{decode_snapshot,encode_snapshot,split_response_frame};
    let r=run(&mut Api::new());let frame=encode_snapshot(&r).unwrap();
    let decoded=decode_snapshot(split_response_frame(&frame).unwrap(),&request()).unwrap();assert_eq!(decoded.payloads,vec![text("same")]);assert!(decoded.response.formats.is_empty());
    let body=serde_json::to_vec(&serde_json::json!({"version":1,"capture_id":"capture-1","policy_epoch":3})).unwrap();assert!(decode_snapshot(&body,&request()).is_err());
    for change in ["kind","version","capture_id","policy_epoch","sequence_after","base64","unknown","owner","attempts","result"] {
        let mut v=serde_json::to_value(&r).unwrap();match change{
            "kind"=>v["kind"]="ack".into(),"version"=>v["version"]=2.into(),"capture_id"=>v["capture_id"]="wrong".into(),"policy_epoch"=>v["policy_epoch"]=4.into(),"sequence_after"=>v["sequence_after"]=0.into(),"base64"=>v["formats"][0]["data"]="!bad".into(),"unknown"=>v["extra"]=true.into(),"owner"=>v["owner"]["process"]="orphan".into(),"attempts"=>v["attempts"]=6.into(),_=>v["result"]="invented".into()};
        assert!(decode_snapshot(&serde_json::to_vec(&v).unwrap(),&request()).is_err(),"{change}");
    }
}

fn decoded()->pinfeather_lib::clipboard::protocol::ValidatedSnapshot{let r=run(&mut Api::new());pinfeather_lib::clipboard::protocol::decode_snapshot(&serde_json::to_vec(&r).unwrap(),&request()).unwrap()}
#[test]
fn paused_notifications_duplicates_wrap_and_notification_overrun_are_explicit(){
    use pinfeather_lib::runtime::*;
    let mut s=CaptureState::new("run");assert!(s.observe(1,0).is_none());assert!(s.begin_current(1).is_none());
    s.set_enabled(true);let first=s.observe(u32::MAX,1).unwrap();assert_eq!(s.observe(u32::MAX,2).unwrap(),first);let next=s.observe(1,3).unwrap();assert_ne!(first,next);assert_eq!(s.notification_count(),2);
    for n in 2..=255 {s.observe(n,4);}assert_eq!(s.notification_count(),256);let epoch=s.epoch;assert!(s.observe(256,4).is_none());assert_eq!(s.admission,Admission::Overloaded);assert_eq!(s.counters.overloaded,1);assert_eq!(s.epoch,epoch);assert!(s.begin_current(1).is_none());
}

#[test]
fn snapshot_queue_is_fifo_bounded_and_pause_cancels_old_epoch(){
    use pinfeather_lib::runtime::*;
    let mut s=CaptureState::new("run");s.set_enabled(true);
    for n in 1..=65 {s.observe(n,1);let ticket=s.begin_current(n).unwrap();let mut snap=decoded();snap.response.capture_id=ticket.message.capture_id.clone();snap.response.policy_epoch=ticket.message.policy_epoch;s.complete(ticket,snap);}
    assert_eq!(s.queue_usage().0,64);assert_eq!(s.admission,Admission::Overloaded);let first=s.pop_queued().unwrap();assert!(first.ticket.message.capture_id.ends_with("-1"));assert_eq!(s.queue_usage().0,63);
    s.set_enabled(true);s.observe(500,1);let ticket=s.begin_current(500).unwrap();let mut snap=decoded();snap.response.capture_id=ticket.message.capture_id.clone();snap.response.policy_epoch=ticket.message.policy_epoch;s.set_enabled(false);s.complete(ticket,snap);assert_eq!(s.queue_usage(),(0,0));assert!(s.counters.cancelled>0);
}

#[test]
fn every_format_at_byte_limit_and_one_byte_over_is_independently_checked(){
    use pinfeather_lib::contracts::{MAX_TEXT_FORMAT_BYTES,MAX_PNG_BYTES,MAX_PAYLOAD_TOTAL_BYTES};
    let mut unicode=vec![65u8;MAX_TEXT_FORMAT_BYTES];unicode[MAX_TEXT_FORMAT_BYTES-2..].fill(0);
    let mut png=vec![0;MAX_PNG_BYTES];png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    let payloads=vec![Payload{format_name:"CF_UNICODETEXT".into(),data:unicode},Payload{format_name:"HTML Format".into(),data:vec![65;MAX_TEXT_FORMAT_BYTES]},Payload{format_name:"PNG".into(),data:png}];
    assert_eq!(payloads.iter().map(|p|p.data.len()).sum::<usize>(),MAX_PAYLOAD_TOTAL_BYTES);assert_eq!(validate_payloads(&payloads),Ok(()));
    for p in &payloads {let mut over=p.clone();over.data.push(0);assert_eq!(validate_payloads(&[over]),Err(CaptureReason::InvalidPayload));}
    assert!(validate_payloads(&[text("a"),text("a")]).is_err());assert!(validate_payloads(&[Payload{format_name:"unknown".into(),data:vec![]}]).is_err());
}

fn complete_for(s:&mut pinfeather_lib::runtime::CaptureState,sequence:u32,mut snapshot:pinfeather_lib::clipboard::protocol::ValidatedSnapshot){
    s.observe(sequence,0);let ticket=s.begin_current(sequence).unwrap();snapshot.response.capture_id=ticket.message.capture_id.clone();snapshot.response.policy_epoch=ticket.message.policy_epoch;s.complete(ticket,snapshot);
}

#[test]
fn snapshot_byte_limit_overload_preserves_fifo_epoch_and_user_recovery(){
    use pinfeather_lib::runtime::*;
    let mut s=CaptureState::new("bytes");s.set_enabled(true);
    for n in 1..=4 {let mut snapshot=decoded();snapshot.payloads=vec![Payload{format_name:"PNG".into(),data:vec![0;8*1024*1024]}];complete_for(&mut s,n,snapshot);}
    assert_eq!(s.queue_usage(),(4,32*1024*1024));let epoch=s.epoch;complete_for(&mut s,5,decoded());assert_eq!(s.admission,Admission::Overloaded);assert_eq!(s.epoch,epoch);assert_eq!(s.queue_usage(),(4,32*1024*1024));
    s.set_enabled(true);assert_eq!(s.admission,Admission::Overloaded);s.pop_queued().unwrap();s.set_enabled(true);assert_eq!(s.admission,Admission::Active);assert_eq!(s.epoch,epoch);assert_eq!(s.queue_usage(),(3,24*1024*1024));
}

#[test]
fn owner_exclusions_unknown_source_and_same_text_distinct_captures(){
    use pinfeather_lib::runtime::*;
    let mut s=CaptureState::new("owner");s.set_enabled(true);complete_for(&mut s,1,decoded());complete_for(&mut s,2,decoded());
    let first=s.pop_queued().unwrap();let second=s.pop_queued().unwrap();assert_ne!(first.ticket.message.capture_id,second.ticket.message.capture_id);assert_eq!(first.snapshot.payloads,second.snapshot.payloads);
    s.set_exclusions(vec!["C:\\Synthetic\\excluded.exe".into()]);complete_for(&mut s,3,decoded());assert_eq!(s.queue_usage().0,0);assert_eq!(s.counters.ignored,1);
    let mut known=decoded();known.response.owner=Owner{hwnd:Some("7".into()),pid:Some(42),process:Some("c:\\synthetic\\EXCLUDED.exe".into())};complete_for(&mut s,4,known);assert_eq!(s.counters.ignored,2);
    let mut known=decoded();known.response.owner=Owner{hwnd:Some("7".into()),pid:Some(42),process:Some("C:\\Synthetic\\allowed.exe".into())};complete_for(&mut s,5,known);assert_eq!(s.queue_usage().0,1);
}

#[test]
fn busy_capture_does_not_block_observation_and_policy_change_cancels_late_reply(){
    use pinfeather_lib::runtime::*;
    let mut s=CaptureState::new("busy");s.set_enabled(true);s.observe(1,0);let ticket=s.begin_current(1).unwrap();assert!(s.begin_current(2).is_none());s.observe(2,1);s.observe(3,2);assert_eq!(s.notification_count(),2);
    let mut snapshot=decoded();snapshot.response.capture_id=ticket.message.capture_id.clone();snapshot.response.policy_epoch=ticket.message.policy_epoch;
    s.set_exclusions(vec!["C:\\blocked.exe".into()]);s.complete(ticket,snapshot);assert_eq!(s.counters.cancelled,3);assert_eq!(s.queue_usage().0,0);assert!(s.begin_current(3).is_none());
}

#[test]
fn invalid_internal_marker_cannot_suppress_external_snapshot_and_omitted_formats_are_bounded(){
    let mut a=Api::new();a.marker(INTERNAL,Ok(vec![0;28]));let r=run(&mut a);assert_eq!(r.result,CaptureResult::Captured);let d=pinfeather_lib::clipboard::protocol::decode_snapshot(&serde_json::to_vec(&r).unwrap(),&request()).unwrap();assert_eq!(d.internal_origin,Some(vec![0;28]));
    let mut a=Api::new();a.marker(INTERNAL,Err(CaptureReason::ReadFailed));assert_eq!(run(&mut a).result,CaptureResult::Captured);
    let mut a=Api::new();a.formats.push((999,"unknown-raw".into(),Err(CaptureReason::ReadFailed)));let r=run(&mut a);assert_eq!(r.omitted_formats,vec!["unknown-raw"]);assert!(!a.reads.contains(&999));
}

#[test]
fn covered_notifications_are_superseded_without_recapturing_current_version(){
    use pinfeather_lib::runtime::*;
    let mut s=CaptureState::new("versions");s.set_enabled(true);for n in [u32::MAX,1,2]{s.observe(n,0);}
    let ticket=s.begin_current(2).unwrap();assert_eq!(ticket.sequence,2);assert_eq!(s.notification_count(),0);assert_eq!(s.counters.superseded,2);
    let mut snapshot=decoded();snapshot.response.capture_id=ticket.message.capture_id.clone();snapshot.response.policy_epoch=ticket.message.policy_epoch;snapshot.response.sequence_before=2;snapshot.response.sequence_locked=2;snapshot.response.sequence_after=2;s.complete(ticket,snapshot);
    s.observe(2,1);assert!(s.begin_current(2).is_none());assert_eq!(s.queue_usage().0,1);assert_eq!(s.counters.superseded,2);
}

#[test]
fn sequence_value_reappearing_after_observed_change_is_a_new_capture(){
    use pinfeather_lib::runtime::*;
    let mut s=CaptureState::new("wrap");s.set_enabled(true);s.observe(u32::MAX,0);let ticket=s.begin_current(u32::MAX).unwrap();let first=ticket.message.capture_id.clone();
    let mut snapshot=decoded();snapshot.response.capture_id=ticket.message.capture_id.clone();snapshot.response.policy_epoch=ticket.message.policy_epoch;snapshot.response.sequence_before=u32::MAX;snapshot.response.sequence_locked=u32::MAX;snapshot.response.sequence_after=u32::MAX;s.complete(ticket,snapshot);
    s.observe(1,1);s.observe(u32::MAX,2);let ticket=s.begin_current(u32::MAX).expect("same numeric sequence after a real observed transition cannot reuse permanent identity");assert_ne!(ticket.message.capture_id,first);
}

#[test]
fn slow_read_uses_original_deadline_and_clears_all_payloads(){
    use std::{rc::Rc,cell::Cell};
    struct Time(Rc<Cell<u64>>);impl Clock for Time{fn now_ms(&self)->u64{self.0.get()}fn sleep_ms(&mut self,ms:u64){self.0.set(self.0.get()+ms)}}
    struct Slow(Api,Rc<Cell<u64>>);impl ClipboardApi for Slow{
        fn sequence(&mut self)->u32{self.0.sequence()}fn open(&mut self)->bool{self.0.open()}fn close(&mut self)->Result<(),CaptureReason>{self.0.close()}fn owner(&mut self)->Owner{self.0.owner()}fn formats(&mut self)->Result<Vec<(u32,String)>,CaptureReason>{self.0.formats()}
        fn read(&mut self,id:u32,limit:usize)->Result<Vec<u8>,CaptureReason>{self.1.set(760);self.0.read(id,limit)}
    }
    let time=Rc::new(Cell::new(0));let mut api=Slow(Api::new(),time.clone());let response=capture_request(&request(),&mut api,&mut Time(time));assert_eq!(response.reason,Some(CaptureReason::Deadline));assert!(response.formats.is_empty());assert_eq!(api.0.closes,1);
}

#[test]
fn failed_clipboard_close_discards_snapshot_and_is_not_retried(){
    let mut a=Api::new();a.close_fails=true;let r=run(&mut a);assert_eq!(r.result,CaptureResult::Failed);assert_eq!(r.reason,Some(CaptureReason::CloseFailed));assert!(r.formats.is_empty());assert_eq!(r.attempts,1);
}

#[test]
fn registered_runtime_ids_keep_privacy_semantics_regardless_of_producer_case(){
    use pinfeather_lib::clipboard::windows::RegisteredFormats;
    let names=["html format","png","excludeclipboardcontentfrommonitorprocessing","canincludeinclipboardhistory","canuploadtocloudclipboard","clipboard viewer ignore","pinfeather.internalorigin.v1"];
    let formats=RegisteredFormats::register(|name|0xc000+names.iter().position(|n|n.eq_ignore_ascii_case(name)).unwrap() as u32).unwrap();
    assert_eq!(formats.canonical_name(0xc002),Some(EXCLUDE));assert_eq!(formats.canonical_name(0xc003),Some(HISTORY));assert_eq!(formats.canonical_name(13),Some("CF_UNICODETEXT"));assert_eq!(formats.canonical_name(0xc100),None);
    assert!(RegisteredFormats::register(|_|0).is_err());assert!(RegisteredFormats::register(|_|0xc000).is_err());
}

#[test]
fn zero_sequence_breaks_previous_identity_until_a_valid_observation_returns(){
    use pinfeather_lib::runtime::*;
    let mut s=CaptureState::new("zero");s.set_enabled(true);let first=s.observe(7,0).unwrap();assert!(s.observe(0,1).is_none());let after=s.observe(7,2).unwrap();assert_ne!(first,after,"zero cannot prove continuity with the earlier observation");assert_eq!(s.counters.failed,1);assert_eq!(s.notice,Some(Notice::ZeroSequence));
}

#[test]
fn excluded_owner_path_uses_windows_unicode_case_comparison(){
    use pinfeather_lib::runtime::*;
    let mut s=CaptureState::new("unicode-owner");s.set_enabled(true);s.set_exclusions(vec!["C:\\研究\\ÄPP.exe".into()]);
    let mut snapshot=decoded();snapshot.response.owner=Owner{hwnd:Some("7".into()),pid:Some(42),process:Some("c:\\研究\\äpp.exe".into())};complete_for(&mut s,1,snapshot);assert_eq!(s.queue_usage().0,0);assert_eq!(s.notice,Some(Notice::ExcludedOwner));
}

#[test]
fn failure_after_user_pause_settles_old_request_as_cancelled(){
    use pinfeather_lib::runtime::*;
    let mut s=CaptureState::new("cancel");s.set_enabled(true);s.observe(1,0);let ticket=s.begin_current(1).unwrap();s.set_enabled(false);s.capture_failed(&ticket,false);assert_eq!(s.counters.cancelled,1);assert_eq!(s.counters.failed,0);assert_eq!(s.admission,Admission::UserPaused);
}

#[test]
fn history_denied_internal_write_keeps_only_origin_metadata_for_parent_classification(){
    let mut a=Api::new();a.marker(INTERNAL,Ok(vec![1;28]));a.marker(HISTORY,Ok(vec![0;4]));a.owner=Owner{hwnd:Some("99".into()),pid:Some(7),process:None};
    let response=run(&mut a);assert_eq!(response.reason,Some(CaptureReason::HistoryDenied));assert!(response.internal_origin.is_some());assert_eq!(response.owner.hwnd.as_deref(),Some("99"));assert!(response.formats.is_empty());assert!(!a.reads.contains(&13));
    let decoded=pinfeather_lib::clipboard::protocol::decode_snapshot(&serde_json::to_vec(&response).unwrap(),&request()).unwrap();assert_eq!(decoded.internal_origin,Some(vec![1;28]));
}

fn dib24() -> Vec<u8> {
    let mut bytes = vec![0u8; 40];
    bytes[0] = 40;
    bytes[4] = 1;
    bytes[8] = 2;
    bytes[12] = 1;
    bytes[14] = 24;
    // BGR, bottom row first, with intentionally nonzero padding.
    bytes.extend_from_slice(&[3, 2, 1, 99, 6, 5, 4, 77]);
    bytes
}

#[test]
fn dib_snapshot_keeps_mixed_text_and_exposes_only_canonical_png() {
    use pinfeather_lib::clipboard::protocol::decode_snapshot;
    let mut api = Api::new();
    api.formats.push((8, "CF_DIB".into(), Ok(dib24())));
    let snapshot = run(&mut api);
    assert_eq!(snapshot.result, CaptureResult::Captured);
    assert!(snapshot.omitted_formats.is_empty());
    let decoded = decode_snapshot(&serde_json::to_vec(&snapshot).unwrap(), &request()).unwrap();
    assert_eq!(decoded.payloads.len(), 2);
    assert_eq!(decoded.payloads[0], text("same"));
    assert_eq!(decoded.payloads[1].format_name, "PNG");
    let data = &decoded.payloads[1].data;
    let mut png = png::Decoder::new(std::io::Cursor::new(data))
        .read_info()
        .unwrap();
    let mut pixels = [0; 8];
    let image = png.next_frame(&mut pixels).unwrap();
    assert_eq!((image.width, image.height), (1, 2));
    assert_eq!(image.color_type, png::ColorType::Rgba);
    assert_eq!(pixels, [4, 5, 6, 255, 1, 2, 3, 255]);
}

#[test]
fn dib_windows_ids_are_fixed_not_registered_names() {
    use pinfeather_lib::clipboard::windows::RegisteredFormats;
    let mut index = 0xc000;
    let ids = RegisteredFormats::register(|_| {
        index += 1;
        index
    })
    .unwrap();
    for (id, name) in [(8, "CF_DIB"), (17, "CF_DIBV5")] {
        assert_eq!(ids.canonical_name(id), Some(name));
        assert_eq!(ids.id_for(name), Some(id));
        assert_eq!(format_limit(name), None);
    }
}

fn dibv5() -> Vec<u8> {
    let mut bytes = vec![0u8; 124];
    bytes[0] = 124;
    bytes[4] = 1;
    bytes[8..12].copy_from_slice(&(-2i32).to_le_bytes());
    bytes[12] = 1;
    bytes[14] = 32;
    bytes[16] = 3;
    bytes[20] = 8;
    // Standard BGRA masks, explicit alpha, sRGB, top down.
    for i in [42, 45, 48, 55] {
        bytes[i] = 255;
    }
    bytes[56..60].copy_from_slice(&0x73524742u32.to_le_bytes());
    bytes.extend_from_slice(&[3, 2, 1, 0, 6, 5, 4, 127]);
    bytes
}

fn dib_png(snapshot: &CaptureResponse) -> Vec<u8> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    assert_eq!(snapshot.result, CaptureResult::Captured);
    let images = snapshot
        .formats
        .iter()
        .filter(|f| f.name == "PNG")
        .collect::<Vec<_>>();
    assert_eq!(images.len(), 1);
    STANDARD.decode(&images[0].data).unwrap()
}

#[test]
fn dib_selection_prefers_valid_png_then_v5_and_retries_invalid_images_safely() {
    let mut api = Api::new();
    api.formats = vec![
        (8, "CF_DIB".into(), Ok(dib24())),
        (17, "CF_DIBV5".into(), Ok(dibv5())),
    ];
    let v5 = dib_png(&run(&mut api));
    assert_eq!(api.reads, [17]);
    let mut png = png::Decoder::new(std::io::Cursor::new(&v5))
        .read_info()
        .unwrap();
    let mut pixels = [0; 8];
    png.next_frame(&mut pixels).unwrap();
    assert_eq!(pixels, [1, 2, 3, 0, 4, 5, 6, 127]);

    api.formats.push((0xc001, "PNG".into(), Ok(v5.clone())));
    api.reads.clear();
    assert_eq!(dib_png(&run(&mut api)), v5);
    assert_eq!(api.reads, [0xc001]);
    api.formats[2].2 = Ok(b"\x89PNG\r\n\x1a\n".to_vec());
    assert_eq!(dib_png(&run(&mut api)), v5);
    api.formats[1].2 = Ok(dib24()); // V5 ID requires a V5 header.
    let rgb = dib_png(&run(&mut api));
    assert_ne!(rgb, v5);
    api.formats[0].2 = Err(CaptureReason::InvalidPayload);
    let rejected = run(&mut api);
    assert_eq!(rejected.result, CaptureResult::Failed);
    assert!(rejected.formats.is_empty());
}

#[test]
fn dib_reads_respect_exclusions_and_never_accept_fake_wire_formats() {
    use pinfeather_lib::clipboard::protocol::decode_snapshot;
    for name in [EXCLUDE, IGNORE, HISTORY] {
        let mut api = Api::new();
        api.formats.push((8, "CF_DIB".into(), Ok(dib24())));
        api.marker(name, Ok(vec![0; 4]));
        assert_eq!(run(&mut api).result, CaptureResult::Ignored);
        assert!(!api.reads.contains(&8));
    }
    for name in ["CF_DIB", "CF_DIBV5", "win32:8", "win32:17"] {
        let mut fake = run(&mut Api::new());
        fake.omitted_formats.push(name.into());
        assert!(decode_snapshot(&serde_json::to_vec(&fake).unwrap(), &request()).is_err());
        fake.omitted_formats.clear();
        fake.formats[0].name = name.into();
        assert!(decode_snapshot(&serde_json::to_vec(&fake).unwrap(), &request()).is_err());
    }
}

#[test]
fn dib_rejects_bad_layouts_before_returning_any_image() {
    let mut api = Api::new();
    api.formats = vec![(17, "CF_DIBV5".into(), Ok(dibv5()))];
    for (offset, bad) in [
        (0, 108),
        (4, 0),
        (4, 8193),
        (4, u32::MAX),
        (8, 0),
        (8, 1 << 31),
        (12, 32 << 16 | 2),
        (12, 16 << 16 | 1),
        (16, 4),
        (20, 7),
        (32, 2),
        (40, 0),
        (40, 0xff00),
        (48, 0xee),
        (52, 0xff),
        (56, 0x4c494e4b),
        (56, 0x4d424544),
        (108, 3),
        (112, 124),
        (116, 4),
        (120, 1),
    ] {
        let mut bytes = dibv5();
        bytes[offset..offset + 4].copy_from_slice(&bad.to_le_bytes());
        api.formats[0].2 = Ok(bytes);
        assert_eq!(
            run(&mut api).reason,
            Some(CaptureReason::InvalidPayload),
            "offset {offset}, {bad}"
        );
    }
    for end in 0..dibv5().len() {
        api.formats[0].2 = Ok(dibv5()[..end].to_vec());
        assert_eq!(
            run(&mut api).reason,
            Some(CaptureReason::InvalidPayload),
            "size {end}"
        );
    }
}

#[test]
fn dib_rejects_numeric_and_named_format_mismatches() {
    for (id, name) in [
        (0xc005, "CF_DIB"),
        (0xc006, "CF_DIBV5"),
        (8, "PNG"),
        (17, "CF_DIB"),
    ] {
        let mut api = Api::new();
        api.formats.push((id, name.into(), Ok(dib24())));
        assert_eq!(run(&mut api).reason, Some(CaptureReason::ReadFailed));
        assert!(api.reads.is_empty());
    }
}

#[test]
fn dib_fallback_rechecks_policy_and_resets_priority_when_sequence_changes() {
    let mut api = Api::new();
    api.formats.push((8, "CF_DIB".into(), Ok(dib24())));
    api.formats.push((0xc001, "PNG".into(), Ok(vec![0])));
    api.marker(HISTORY, Ok(1u32.to_le_bytes().to_vec()));
    api.seq = VecDeque::from([10, 10, 10, 11, 11, 11, 11, 11, 11]);
    let result = run(&mut api);
    assert_eq!(result.sequence_locked, 11);
    assert_eq!(result.attempts, 3);
    assert_eq!(api.closes, 3);
    assert_eq!(api.reads, [103, 0xc001, 13, 103, 0xc001, 13, 103, 8, 13]);
    assert_eq!(result.formats.len(), 2);
    assert_eq!(result.result, CaptureResult::Captured);
}

fn check_dib_pixel(bytes: Vec<u8>, expected: [u8; 4]) {
    let mut api = Api::new();
    api.formats.push((8, "CF_DIB".into(), Ok(bytes)));
    let snapshot = run(&mut api);
    assert_eq!(snapshot.result, CaptureResult::Captured);
    assert_eq!(snapshot.formats.len(), 2);
    assert_eq!(snapshot.formats[0].name, "CF_UNICODETEXT");
    let image = dib_png(&snapshot);
    let mut png = png::Decoder::new(std::io::Cursor::new(image))
        .read_info()
        .unwrap();
    let mut pixels = [0; 16];
    png.next_frame(&mut pixels).unwrap();
    assert_eq!(&pixels[..4], &expected);
}

fn indexed_dib(bits: u8, used: u32, byte: u8) -> Vec<u8> {
    let mut bytes = dib24()[..40].to_vec();
    bytes[8] = 1;
    bytes[14] = bits;
    bytes[32..36].copy_from_slice(&used.to_le_bytes());
    let colors = if used == 0 { 1 << bits } else { used as usize };
    bytes.resize(40 + colors * 4, 0);
    bytes[44..48].copy_from_slice(&[3, 2, 1, 0]);
    bytes.extend_from_slice(&[byte, 0xff, 0xff, 0xff]);
    bytes
}

#[test]
fn dib_palette_and_16_bit_preserve_mixed_text_and_normalized_png() {
    for (bits, used, index) in [(1, 0, 0x80), (4, 2, 0x10), (8, 2, 1), (8, 0, 1)] {
        check_dib_pixel(indexed_dib(bits, used, index), [1, 2, 3, 255]);
    }
    for (masks, pixel) in [
        (vec![], 0x7c00u16),
        (vec![0x7c00u32, 0x03e0, 0x001f], 0x7c00),
        (vec![0xf800u32, 0x07e0, 0x001f], 0xf800),
    ] {
        let mut bytes = dib24()[..40].to_vec();
        bytes[8] = 1;
        bytes[14] = 16;
        if !masks.is_empty() {
            bytes[16] = 3;
        }
        bytes.extend(masks.into_iter().flat_map(u32::to_le_bytes));
        bytes.extend_from_slice(&pixel.to_le_bytes());
        bytes.extend_from_slice(&[0xff, 0xff]);
        check_dib_pixel(bytes, [255, 0, 0, 255]);
    }
}

#[test]
fn dib_invalid_palette_size_index_and_padding_cannot_bypass_rejection() {
    let mut api = Api::new();
    let good = indexed_dib(8, 2, 1);
    let mut oversized = good.clone();
    oversized[32..36].copy_from_slice(&257u32.to_le_bytes());
    for bad in [
        oversized,
        good[..47].to_vec(),
        good[..51].to_vec(),
        indexed_dib(8, 2, 2),
        indexed_dib(4, 2, 0x20),
    ] {
        api.formats.truncate(1);
        api.formats.push((8, "CF_DIB".into(), Ok(bad)));
        let snapshot = run(&mut api);
        assert_eq!(snapshot.reason, Some(CaptureReason::InvalidPayload));
        assert!(snapshot.formats.is_empty());
    }
}

#[test]
fn dib_v5_rgb_observes_explicit_alpha_but_not_plain_reserved_bytes() {
    for (mask, expected) in [(0xff000000u32, [0, 127]), (0, [255, 255])] {
        let mut bytes = dibv5();
        bytes[16] = 0;
        bytes[52..56].copy_from_slice(&mask.to_le_bytes());
        let mut api = Api::new();
        api.formats.push((17, "CF_DIBV5".into(), Ok(bytes)));
        let image = dib_png(&run(&mut api));
        let mut png = png::Decoder::new(std::io::Cursor::new(image))
            .read_info()
            .unwrap();
        let mut pixels = [0; 8];
        png.next_frame(&mut pixels).unwrap();
        assert_eq!([pixels[3], pixels[7]], expected);
    }
}

#[test]
fn dib_escaped_registered_names_cannot_collide_on_the_wire() {
    use pinfeather_lib::clipboard::protocol::decode_snapshot;
    let mut api = Api::new();
    // A registered "CF_DIB" is escaped by WindowsClipboard::formats. Its
    // escaped spelling and the numeric placeholder may also be registered.
    for (id, name) in [
        (0xc001, "registered:CF_DIB"),
        (0xc002, "registered:CF_DIB"),
        (0xc003, "registered:49153"),
        (0xc004, "win32:8"),
    ] {
        api.formats
            .push((id, name.into(), Err(CaptureReason::ReadFailed)));
    }
    let response = run(&mut api);
    assert_eq!(api.reads, [13]);
    let snapshot = decode_snapshot(&serde_json::to_vec(&response).unwrap(), &request()).unwrap();
    assert_eq!(snapshot.payloads, vec![text("same")]);
    assert_eq!(snapshot.response.omitted_formats.len(), 4);
}

#[test]
fn dib_uncommon_valid_masks_omit_only_the_image_but_cannot_hide_damage() {
    use pinfeather_lib::clipboard::protocol::decode_snapshot;
    let mut bytes = dibv5();
    // Contiguous 10:10:10 RGB and 2-bit alpha. The preview doesn't decode this layout.
    for (i, mask) in [0x3ff00000u32, 0x000ffc00, 0x000003ff, 0xc0000000]
        .into_iter()
        .enumerate()
    {
        bytes[40 + i * 4..44 + i * 4].copy_from_slice(&mask.to_le_bytes());
    }
    let mut api = Api::new();
    api.formats.push((17, "CF_DIBV5".into(), Ok(bytes.clone())));
    let response = run(&mut api);
    let parsed = decode_snapshot(&serde_json::to_vec(&response).unwrap(), &request()).unwrap();
    assert_eq!(parsed.payloads, vec![text("same")]);
    assert_eq!(parsed.response.omitted_formats, ["unsupported:CF_DIBV5"]);
    api.formats.push((8, "CF_DIB".into(), Ok(dib24())));
    let alternate = run(&mut api);
    assert_eq!(alternate.formats.len(), 2);
    assert!(alternate.omitted_formats.is_empty());
    let mut fake = alternate;
    fake.omitted_formats.push("unsupported:CF_DIB".into());
    assert!(decode_snapshot(&serde_json::to_vec(&fake).unwrap(), &request()).is_err());

    api.formats.truncate(2);
    api.formats.push((0xc011, "PNG".into(), Ok(vec![0])));
    assert_eq!(run(&mut api).reason, Some(CaptureReason::InvalidPayload));
    api.formats.truncate(2);
    for bad in [0x000003fdu32, 0x000007ff, 0] {
        let mut broken = bytes.clone();
        broken[48..52].copy_from_slice(&bad.to_le_bytes());
        api.formats[1].2 = Ok(broken);
        assert_eq!(run(&mut api).reason, Some(CaptureReason::InvalidPayload));
    }
    bytes.pop();
    api.formats[1].2 = Ok(bytes);
    assert_eq!(run(&mut api).reason, Some(CaptureReason::InvalidPayload));
}

#[test]
fn dib_true_color_optimization_table_precedes_pixels_and_follows_masks() {
    for (bits, compression, masks, pixel) in [
        (16, 0, vec![], [0, 0x7c, 0, 0]),
        (16, 3, vec![0xf800u32, 0x07e0, 0x1f], [0, 0xf8, 0, 0]),
        (24, 0, vec![], [0, 0, 255, 0]),
        (32, 0, vec![], [0, 0, 255, 0]),
        (32, 3, vec![0xffu32, 0xff00, 0xff0000], [255, 0, 0, 0]),
    ] {
        for header in [40usize, 108, 124] {
            let mut bytes = vec![0u8; header];
            bytes[0] = header as u8;
            bytes[4] = 1;
            bytes[8] = 1;
            bytes[12] = 1;
            bytes[14] = bits;
            bytes[16] = compression;
            bytes[20] = 4;
            bytes[32] = 2;
            bytes[36] = 1;
            for (i, mask) in masks.iter().enumerate() {
                if header == 40 {
                    bytes.extend_from_slice(&mask.to_le_bytes());
                } else {
                    bytes[40 + 4 * i..44 + 4 * i].copy_from_slice(&mask.to_le_bytes());
                }
            }
            // A blue then a green RGBQUAD. The actual pixel is red.
            bytes.extend_from_slice(&[255, 0, 0, 0, 0, 255, 0, 0]);
            bytes.extend_from_slice(&pixel);
            check_dib_pixel(bytes.clone(), [255, 0, 0, 255]);
            for (used, important, trim) in [
                (2u32, 1u32, 1),
                (2, 1, 5),
                (3, 1, 0),
                (2, 3, 0),
                (u32::MAX, 0, 0),
                (0x40000000, 0, 0),
            ] {
                let mut bad = bytes[..bytes.len() - trim].to_vec();
                bad[32..36].copy_from_slice(&used.to_le_bytes());
                bad[36..40].copy_from_slice(&important.to_le_bytes());
                let mut api = Api::new();
                api.formats.push((8, "CF_DIB".into(), Ok(bad)));
                let result = run(&mut api);
                assert_eq!(result.reason, Some(CaptureReason::InvalidPayload));
                assert!(result.formats.is_empty());
            }
        }
    }
}

#[test]
fn dib_v5_rgb_ignores_reverse_color_masks_independently_of_alpha() {
    for (compression, alpha, expected) in [
        (0, 0xff000000u32, [255, 0, 0, 128]),
        (0, 0, [255, 0, 0, 255]),
        (3, 0xff000000, [0, 0, 255, 128]),
    ] {
        let mut bytes = dibv5();
        bytes[16] = compression;
        bytes[40..44].copy_from_slice(&0xffu32.to_le_bytes());
        bytes[48..52].copy_from_slice(&0xff0000u32.to_le_bytes());
        bytes[52..56].copy_from_slice(&alpha.to_le_bytes());
        bytes[124..128].copy_from_slice(&[0, 0, 255, 128]);
        check_dib_pixel(bytes, expected);
    }
}

#[test]
fn device_transfer_fails_closed_on_an_inconsistent_response_or_unreadable_internal_marker() {
    use pinfeather_lib::clipboard::protocol::decode_snapshot;
    let mut response = run(&mut Api::new());
    response.transfer_allowed = true;
    response.cloud_marker_anomaly = true;
    let validated = decode_snapshot(&serde_json::to_vec(&response).unwrap(), &request()).unwrap();
    assert!(!validated.response.transfer_allowed);
    let mut api = Api::new();
    api.marker(INTERNAL, Err(CaptureReason::ReadFailed));
    let response = run(&mut api);
    assert_eq!(response.result, CaptureResult::Captured);
    assert!(!response.transfer_allowed);
}
