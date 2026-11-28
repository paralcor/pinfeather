use super::{Evidence,Raw};
use serde::{Deserialize,Serialize};

#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Event {sequence:String,source:String,runtime_relation:String,control_type:String}
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Trace {
    schema:u8,basis:String,quality:String,callback_count:String,events:Vec<Event>,
    coverage:String,pairing:String,authorizes_paste:bool,
}
fn number(s:&str)->Option<u64>{if s.is_empty()||(s.len()>1&&s.starts_with('0'))||!s.bytes().all(|c|c.is_ascii_digit()){return None;}s.parse().ok()}
impl Trace {
    pub(super) fn valid(&self,e:&Evidence)->bool{
        if self.schema!=1||self.basis!="uia_callback_admission"||self.coverage!="not_proven"||self.pairing!="unpaired"||self.authorizes_paste||self.events.len()>64||!e.valid()||e.quality!=self.quality{return false;}
        let complete=match self.quality.as_str(){"complete_local"=>true,"unknown"=>false,_=>return false};
        let Some(count)=number(&self.callback_count)else{return false;};let mut previous=0;
        let(mut equal,mut different,mut returned,mut product,mut other,mut unknown,mut unavailable,mut target)=(false,false,false,false,false,false,false,false);
        for (i,row) in self.events.iter().enumerate(){
            let Some(seq)=number(&row.sequence)else{return false;};if seq==0||seq<=previous||seq>count||complete&&seq!=i as u64+1{return false;}previous=seq;
            match row.source.as_str(){
                "product"|"other"=>{if row.runtime_relation!="not_read"||row.control_type!="not_read"{return false;}if row.source=="product"{product=true;}else{other=true;}},
                "unknown"=>{if row.runtime_relation!="unavailable"||row.control_type!="unavailable"{return false;}unknown=true;unavailable=true;},
                "target"=>{target=true;if row.runtime_relation=="unavailable"&&row.control_type=="unavailable"{unavailable=true;}else{
                    if !["edit","document","pane","group","window","other"].contains(&row.control_type.as_str()){return false;}
                    match row.runtime_relation.as_str(){"equal"=>{equal=true;if different{returned=true;}},"different"=>different=true,_=>return false}
                }},_=>return false,
            }
        }
        if complete&&(count==0||count!=self.events.len() as u64||!target||unavailable){return false;}
        e.equal==equal&&e.different==different&&e.equal_after_different==returned&&e.product==product&&e.other==other&&e.unknown_pid==unknown&&e.unavailable==unavailable&&
            if complete{e.result=="recorded"&&e.initial_match}else{e.result=="unknown"}
    }
    pub(super) fn from_raw(raw:&Raw)->Result<Self,&'static str>{
        if raw.schema!=1||raw.row_count>64||[raw.facts.initial,raw.facts.equal,raw.facts.different,raw.facts.unavailable,raw.facts.returned,raw.facts.product,raw.facts.other,raw.facts.unknown,raw.facts.quality,raw.facts.unsubscribed].iter().any(|v|*v>1){return Err("invalid_native_trace");}
        let events=raw.rows[..raw.row_count as usize].iter().map(|r|{
            if r.reserved!=0{return Err("invalid_native_trace");}
            Ok(Event{sequence:r.sequence.to_string(),source:match r.source{0=>"unknown",1=>"other",2=>"target",4=>"product",_=>return Err("invalid_native_trace")}.into(),
                runtime_relation:match r.relation{0=>"unavailable",1=>"not_read",2=>"equal",3=>"different",_=>return Err("invalid_native_trace")}.into(),
                control_type:match r.control_type{0=>"unavailable",1=>"not_read",2=>"edit",3=>"document",4=>"pane",5=>"group",6=>"window",7=>"other",_=>return Err("invalid_native_trace")}.into()})
        }).collect::<Result<Vec<_>,_>>()?;
        Ok(Self{schema:1,basis:"uia_callback_admission".into(),quality:if raw.facts.quality==1{"complete_local"}else{"unknown"}.into(),callback_count:raw.callback_count.to_string(),events,coverage:"not_proven".into(),pairing:"unpaired".into(),authorizes_paste:false})
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Marker {
    #[default]
    NotReached,
    ClockUnavailable,
    Tick(u64),
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestoreTiming {
    pub(super) activation: Marker,
    pub(super) confirmed: Marker,
}

#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub(crate) struct WinEventSample {
    qpc: u64,
    generated_ms: u32,
    sequence: u32,
}

#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub(crate) struct WinEventTiming {
    accepted: WinEventSample,
    rejected: WinEventSample,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ArrivalPhase {
    Unknown,
    BeforeActivation,
    BeforeRestoreConfirmation,
    DuringRestore,
    AfterRestore,
    Ambiguous,
}

fn arrival_phase(tick: u64, start: Option<u64>, end: u64) -> ArrivalPhase {
    // Windows leaves cross-thread timestamps within one tick unordered.
    if start.is_some_and(|start| tick.abs_diff(start) <= 1) || tick.abs_diff(end) <= 1 {
        ArrivalPhase::Ambiguous
    } else if start.is_some_and(|start| tick < start) {
        ArrivalPhase::BeforeActivation
    } else if tick < end {
        if start.is_some() { ArrivalPhase::DuringRestore } else { ArrivalPhase::BeforeRestoreConfirmation }
    } else {
        ArrivalPhase::AfterRestore
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
struct WinEventArrival {
    sequence: u32,
    phase: ArrivalPhase,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum GenerationOrder {
    #[default]
    Indeterminate,
    AcceptedFirst,
    RejectedFirst,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub(super) struct WinEventPhase {
    accepted: Option<WinEventArrival>,
    rejected: Option<WinEventArrival>,
    generation_order: GenerationOrder,
}

impl WinEventPhase {
    pub(super) fn classify(snapshot: WinEventTiming, timing: RestoreTiming) -> Self {
        let WinEventTiming { accepted, rejected } = snapshot;
        if accepted.sequence != 0 && rejected.sequence != 0 && accepted.sequence >= rejected.sequence {
            return Self::default();
        }
        let boundaries = timing.boundaries().ok();
        let arrival = |sample: WinEventSample| {
            (sample.sequence != 0).then(|| WinEventArrival {
                sequence: sample.sequence,
                phase: match boundaries {
                    Some((start, end)) if (1..=i64::MAX as u64).contains(&sample.qpc) => {
                        arrival_phase(sample.qpc, start, end)
                    }
                    _ => ArrivalPhase::Unknown,
                },
            })
        };
        // A raw WinEvent millisecond value is comparable only within this short
        // round. Ties and counter rollover leave generation order indeterminate.
        let gap = accepted.generated_ms.abs_diff(rejected.generated_ms);
        let generation_order = if accepted.sequence == 0 || rejected.sequence == 0
            || !(1..=2_070_000).contains(&gap)
        {
            GenerationOrder::Indeterminate
        } else if accepted.generated_ms < rejected.generated_ms {
            GenerationOrder::AcceptedFirst
        } else {
            GenerationOrder::RejectedFirst
        };
        Self { accepted: arrival(accepted), rejected: arrival(rejected), generation_order }
    }
}

impl RestoreTiming {
    pub(crate) fn mark_activation(&mut self) {
        self.activation = Self::now();
    }

    pub(crate) fn mark_confirmed(&mut self) {
        self.confirmed = Self::now();
    }

    fn now() -> Marker {
        use windows_sys::Win32::System::Performance::QueryPerformanceCounter;

        let mut tick = 0;
        if unsafe { QueryPerformanceCounter(&mut tick) } != 0 && tick > 0 {
            Marker::Tick(tick as u64)
        } else {
            Marker::ClockUnavailable
        }
    }

    pub(super) fn activation_path(self) -> &'static str {
        match (self.activation, self.confirmed) {
            (Marker::NotReached, Marker::NotReached) => "not_reached",
            (Marker::NotReached, _) => "already_focused",
            _ => "explicit_activation",
        }
    }

    fn boundaries(self) -> Result<(Option<u64>, u64), PhaseStatus> {
        match (self.activation, self.confirmed) {
            (Marker::NotReached, Marker::NotReached) => Err(PhaseStatus::NoActivation),
            // Confirmation alone means the private path matched without an activation call.
            (Marker::NotReached, Marker::Tick(end)) if (1..=i64::MAX as u64).contains(&end) => {
                Ok((None, end))
            }
            (Marker::Tick(start), Marker::NotReached) if (1..=i64::MAX as u64).contains(&start) => {
                Err(PhaseStatus::RestoreUnconfirmed)
            }
            (Marker::Tick(start), Marker::Tick(end)) if start > 0 && start <= end && end <= i64::MAX as u64 => {
                Ok((Some(start), end))
            }
            _ => Err(PhaseStatus::Unknown),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PhaseStatus {
    #[default]
    Unknown,
    NoActivation,
    RestoreUnconfirmed,
    Classified,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PhaseCounts {
    before_activation: u8,
    #[serde(default, skip_serializing_if = "is_zero")]
    before_restore_confirmation: u8,
    during_restore: u8,
    after_restore: u8,
    ambiguous: u8,
}

fn is_zero(count: &u8) -> bool { *count == 0 }

impl PhaseCounts {
    fn record(&mut self, tick: u64, start: Option<u64>, end: u64) {
        match arrival_phase(tick, start, end) {
            ArrivalPhase::BeforeActivation => self.before_activation += 1,
            ArrivalPhase::BeforeRestoreConfirmation => self.before_restore_confirmation += 1,
            ArrivalPhase::DuringRestore => self.during_restore += 1,
            ArrivalPhase::AfterRestore => self.after_restore += 1,
            ArrivalPhase::Ambiguous => self.ambiguous += 1,
            ArrivalPhase::Unknown => {}
        }
    }

    fn total(self) -> usize {
        self.before_activation as usize + self.during_restore as usize
            + self.before_restore_confirmation as usize + self.after_restore as usize + self.ambiguous as usize
    }

    fn valid_for(self, explicit_activation: bool) -> bool {
        if explicit_activation {
            self.before_restore_confirmation == 0
        } else {
            self.before_activation == 0 && self.during_restore == 0
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PhaseEvidence {
    status: PhaseStatus,
    original: PhaseCounts,
    other_target: PhaseCounts,
}

impl PhaseEvidence {
    pub(super) fn classify(
        trace: &Trace,
        timing: RestoreTiming,
        ticks: &[u64; 64],
        unsubscribed: bool,
    ) -> Self {
        if !unsubscribed || trace.quality != "complete_local" {
            return Self::default();
        }
        let (start, end) = match timing.boundaries() {
            Ok(boundaries) => boundaries,
            Err(status) => return Self { status, ..Self::default() },
        };
        let mut evidence = Self { status: PhaseStatus::Classified, ..Self::default() };
        for (event, &tick) in trace.events.iter().zip(ticks) {
            if !(1..=i64::MAX as u64).contains(&tick) {
                return Self::default();
            }
            if event.source == "target" {
                let counts = if event.runtime_relation == "equal" {
                    &mut evidence.original
                } else {
                    &mut evidence.other_target
                };
                counts.record(tick, start, end);
            }
        }
        evidence
    }

    pub(super) fn valid(&self, trace: &Trace, timing: RestoreTiming) -> bool {
        if *self == Self::default() {
            return true;
        }
        if trace.quality != "complete_local" {
            return false;
        }
        match timing.boundaries() {
            Ok((start, _)) => {
                self.status == PhaseStatus::Classified
                    && self.original.valid_for(start.is_some())
                    && self.other_target.valid_for(start.is_some())
                    && self.original.total() == trace.events.iter().filter(|e| e.runtime_relation == "equal").count()
                    && self.other_target.total() == trace.events.iter().filter(|e| e.runtime_relation == "different").count()
            }
            Err(status) => *self == Self { status, ..Self::default() },
        }
    }
}

#[cfg(test)]
mod phase_tests {
    use super::*;

    fn trace() -> Trace {
        let mut raw = Raw::default();
        raw.schema = 1;
        raw.facts.quality = 1;
        raw.row_count = 8;
        raw.callback_count = 8;
        for (index, row) in raw.rows[..8].iter_mut().enumerate() {
            row.sequence = index as u64 + 1;
            row.source = 2;
            row.relation = if index < 4 { 2 } else { 3 };
            row.control_type = 2;
        }
        Trace::from_raw(&raw).unwrap()
    }

    #[test]
    fn phase_counts_split_original_and_other_target_and_preserve_uncertainty() {
        let mut ticks = [0; 64];
        ticks[..8].copy_from_slice(&[89, 150, 211, 201, 92, 190, 223, 99]);
        let timing = RestoreTiming { activation: Marker::Tick(100), confirmed: Marker::Tick(200) };
        let counts = PhaseCounts { before_activation: 1, during_restore: 1, after_restore: 1, ambiguous: 1, ..PhaseCounts::default() };

        let phase = PhaseEvidence::classify(&trace(), timing, &ticks, true);
        assert_eq!(phase.status, PhaseStatus::Classified);
        assert_eq!(phase.original, counts);
        assert_eq!(phase.other_target, counts);
        assert_eq!(PhaseEvidence::classify(&trace(), timing, &ticks, false), PhaseEvidence::default());
        ticks[7] = 0;
        assert_eq!(PhaseEvidence::classify(&trace(), timing, &ticks, true), PhaseEvidence::default());
    }

    #[test]
    fn phase_distinguishes_missing_progress_from_invalid_measurement() {
        let ticks = [1; 64];
        let phase = |activation, confirmed| {
            PhaseEvidence::classify(&trace(), RestoreTiming { activation, confirmed }, &ticks, true).status
        };
        assert_eq!(phase(Marker::NotReached, Marker::NotReached), PhaseStatus::NoActivation);
        assert_eq!(phase(Marker::Tick(100), Marker::NotReached), PhaseStatus::RestoreUnconfirmed);
        assert_eq!(phase(Marker::ClockUnavailable, Marker::Tick(200)), PhaseStatus::Unknown);
        assert_eq!(phase(Marker::Tick(200), Marker::Tick(100)), PhaseStatus::Unknown);
        assert_eq!(phase(Marker::Tick(0), Marker::Tick(100)), PhaseStatus::Unknown);
    }

    #[test]
    fn win_event_phase_separates_callback_arrival_from_generation_order() {
        let timing = RestoreTiming { activation: Marker::Tick(100), confirmed: Marker::Tick(200) };
        let accepted = WinEventSample { qpc: 150, generated_ms: 55, sequence: 3 };
        let rejected = WinEventSample { qpc: 250, generated_ms: 54, sequence: 5 };
        let phase = WinEventPhase::classify(WinEventTiming { accepted, rejected }, timing);
        assert_eq!(phase.accepted, Some(WinEventArrival { sequence: 3, phase: ArrivalPhase::DuringRestore }));
        assert_eq!(phase.rejected, Some(WinEventArrival { sequence: 5, phase: ArrivalPhase::AfterRestore }));
        assert_eq!(phase.generation_order, GenerationOrder::RejectedFirst);
    }

    #[test]
    fn phase_classifies_confirmation_without_an_activation_marker() {
        let timing = RestoreTiming { activation: Marker::NotReached, confirmed: Marker::Tick(100) };
        assert_eq!(timing.activation_path(), "already_focused");
        assert_eq!(RestoreTiming::default().activation_path(), "not_reached");
        assert_eq!(RestoreTiming { activation: Marker::ClockUnavailable, confirmed: Marker::Tick(100) }.activation_path(),
                   "explicit_activation");

        let accepted = WinEventSample { qpc: 90, generated_ms: 20, sequence: 2 };
        let rejected = WinEventSample { qpc: 120, generated_ms: 21, sequence: 3 };
        let win = WinEventPhase::classify(WinEventTiming { accepted, rejected }, timing);
        assert_eq!(win.accepted.unwrap().phase, ArrivalPhase::BeforeRestoreConfirmation);
        assert_eq!(win.rejected.unwrap().phase, ArrivalPhase::AfterRestore);

        let mut ticks = [0; 64];
        ticks[..8].copy_from_slice(&[89, 90, 99, 103, 92, 95, 101, 104]);
        let fixture = trace();
        let phase = PhaseEvidence::classify(&fixture, timing, &ticks, true);
        assert!(phase.valid(&fixture, timing));
        let counts = PhaseCounts { before_restore_confirmation: 2, after_restore: 1, ambiguous: 1, ..PhaseCounts::default() };
        assert_eq!(phase.original, counts);
        assert_eq!(phase.other_target, counts);
        let explicit = RestoreTiming { activation: Marker::Tick(80), confirmed: Marker::Tick(100) };
        assert!(!phase.valid(&fixture, explicit));
    }

    #[test]
    fn win_event_phase_preserves_boundary_and_missing_record_uncertainty() {
        let timing = RestoreTiming { activation: Marker::Tick(100), confirmed: Marker::Tick(200) };
        let accepted = WinEventSample { qpc: 99, generated_ms: u32::MAX, sequence: 1 };
        let mut rejected = WinEventSample { qpc: 0, generated_ms: 0, sequence: 2 };
        let phase = WinEventPhase::classify(WinEventTiming { accepted, rejected }, timing);
        assert_eq!(phase.generation_order, GenerationOrder::Indeterminate);
        assert_eq!(phase.accepted.unwrap().phase, ArrivalPhase::Ambiguous);
        assert_eq!(phase.rejected.unwrap().phase, ArrivalPhase::Unknown);

        rejected.sequence = 1;
        assert_eq!(WinEventPhase::classify(WinEventTiming { accepted, rejected }, timing), WinEventPhase::default());
        let phase = WinEventPhase::classify(WinEventTiming { accepted, rejected: WinEventSample::default() }, timing);
        assert!(phase.accepted.is_some());
        assert!(phase.rejected.is_none());
        assert_eq!(phase.generation_order, GenerationOrder::Indeterminate);
    }

    #[cfg(feature = "test-fixtures")]
    #[test]
    fn win_event_phase_native_close_publishes_only_first_transitions() {
        unsafe extern "C" {
            fn pf_watch_test_win_event_timing(out: *mut WinEventTiming) -> bool;
        }
        assert_eq!(std::mem::size_of::<WinEventSample>(), 16);
        assert_eq!(std::mem::align_of::<WinEventTiming>(), 8);
        assert_eq!(std::mem::size_of::<WinEventTiming>(), 32);
        let mut snapshot = WinEventTiming::default();
        assert!(unsafe { pf_watch_test_win_event_timing(&mut snapshot) });
        let timing = RestoreTiming { activation: Marker::Tick(100), confirmed: Marker::Tick(200) };
        let phase = WinEventPhase::classify(snapshot, timing);
        assert_eq!(serde_json::to_value(phase).unwrap(), serde_json::json!({
            "accepted": { "sequence": 2, "phase": "during_restore" },
            "rejected": { "sequence": 4, "phase": "after_restore" },
            "generation_order": "accepted_first",
        }));
    }
}
