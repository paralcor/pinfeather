//! Pure native IME contracts. Callers own sampling, effects and resource lifetimes.
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Composition { NoComposition, Composing, Unknown }

#[derive(Clone, Copy)]
pub(crate) struct NextResult {
    pub hresult: i32,
    pub fetched: u32,
    pub object_present: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct ContextRead { pub identity: u64, pub next: Option<NextResult> }

#[derive(Clone, Copy)]
/// Identities are actor-assigned while canonical COM references remain held, never raw pointers.
pub(crate) struct ContextStack<'a> {
    pub document: u64,
    pub contexts: &'a [u64],
    pub base: u64,
    pub top: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct Snapshot<'a> {
    pub before: ContextStack<'a>,
    pub after: ContextStack<'a>,
    pub reads: &'a [ContextRead],
    pub version_before: u64,
    pub version_after: u64,
    pub subscriptions_ready: bool,
}

impl ContextStack<'_> {
    fn valid(self) -> bool {
        self.document != 0 && (1..=2).contains(&self.contexts.len())
            && self.contexts.iter().all(|id| *id != 0)
            && (self.contexts.len() == 1 || self.contexts[0] != self.contexts[1])
            && self.contexts.contains(&self.base) && self.contexts.contains(&self.top)
            && ((self.contexts.len() == 1) == (self.base == self.top))
    }
}

pub(crate) fn classify(s: Snapshot<'_>) -> Composition {
    if !s.subscriptions_ready || !s.before.valid() || !s.after.valid()
        || s.before.document != s.after.document || s.before.base != s.after.base
        || s.before.top != s.after.top || s.before.contexts.len() != s.after.contexts.len()
        || !s.before.contexts.iter().all(|id| s.after.contexts.contains(id))
        || s.version_before == 0 || s.version_before != s.version_after
        || s.reads.len() != s.before.contexts.len() {
        return Composition::Unknown;
    }
    for (index, read) in s.reads.iter().enumerate() {
        if !s.before.contexts.contains(&read.identity)
            || s.reads[..index].iter().any(|prior| prior.identity == read.identity) {
            return Composition::Unknown;
        }
    }
    let mut unknown = false;
    for read in s.reads {
        match read.next {
            Some(NextResult { hresult: 0, fetched: 1, object_present: true }) => return Composition::Composing,
            Some(NextResult { hresult: 1, fetched: 0, object_present: false }) => {},
            _ => unknown = true,
        }
    }
    if unknown { Composition::Unknown } else { Composition::NoComposition }
}

/// Arithmetic for a future CAS update; this function performs no shared-memory access.
pub(crate) fn next_source_version(current: u64) -> u64 {
    if current == 0 { 0 } else { current.checked_add(1).unwrap_or(0) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// The owner allocates non-reused IDs; this constructor only validates their nonzero encoding.
pub(crate) struct Scope { helper: u128, binding: u64, subject: u128 }
impl Scope {
    pub(crate) fn new(helper: u128, binding: u64, subject: u128) -> Option<Self> {
        (helper != 0 && binding != 0 && subject != 0).then_some(Self { helper, binding, subject })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage { Capture, Present, PreWrite, Final }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ticket { pub scope: Scope, pub request: u64, pub stage: Stage }

#[derive(Clone, Copy)]
pub(crate) struct Reply { pub ticket: Ticket, pub composition: Composition, pub version: u64 }

#[derive(Clone, Copy)]
pub(crate) struct Check { pub now: Instant, pub version: u64, pub target_valid: bool }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Denial { Composing, Unknown, SourceChanged, TargetChanged, Deadline, Cancelled }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Receive { Ignored, Accepted, Rejected(Denial) }

fn check_current(deadline: Instant, pinned: Option<u64>, check: Check) -> Result<(), Denial> {
    if check.now >= deadline { return Err(Denial::Deadline); }
    if !check.target_valid { return Err(Denial::TargetChanged); }
    if check.version == 0 || pinned.is_some_and(|version| version != check.version) {
        return Err(Denial::SourceChanged);
    }
    Ok(())
}

fn check_reply(deadline: Instant, pinned: Option<u64>, reply: Reply, check: Check) -> Result<(), Denial> {
    check_current(deadline, pinned, check)?;
    if reply.version != check.version { return Err(Denial::SourceChanged); }
    match reply.composition {
        Composition::NoComposition => Ok(()),
        Composition::Composing => Err(Denial::Composing),
        Composition::Unknown => Err(Denial::Unknown),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InvocationPhase {
    Capturing, AwaitingReady, CheckingPresent, Presenting, Ready, Terminal(Denial),
}

pub(crate) struct Invocation {
    ticket: Ticket,
    deadline: Instant,
    capture_version: Option<u64>,
    phase: InvocationPhase,
}
impl Invocation {
    pub(crate) fn new(scope: Scope, deadline: Instant) -> Self {
        Self { ticket: Ticket { scope, request: 1, stage: Stage::Capture }, deadline,
            capture_version: None, phase: InvocationPhase::Capturing }
    }
    pub(crate) fn phase(&self) -> InvocationPhase { self.phase }
    pub(crate) fn pending(&self) -> Option<Ticket> {
        matches!(self.phase, InvocationPhase::Capturing | InvocationPhase::CheckingPresent).then_some(self.ticket)
    }
    pub(crate) fn receive(&mut self, reply: Reply, check: Check) -> Receive {
        if reply.ticket != self.ticket { return Receive::Ignored; }
        match self.phase {
            InvocationPhase::Terminal(why) => return Receive::Rejected(why),
            InvocationPhase::Capturing | InvocationPhase::CheckingPresent => {},
            _ => return Receive::Ignored,
        }
        if let Err(why) = check_reply(self.deadline, self.capture_version, reply, check) {
            self.reject(why);
            return Receive::Rejected(why);
        }
        if self.phase == InvocationPhase::Capturing {
            self.capture_version = Some(reply.version);
            self.phase = InvocationPhase::AwaitingReady;
        } else {
            self.phase = InvocationPhase::Presenting;
        }
        Receive::Accepted
    }
    pub(crate) fn ready(&mut self, scope: Scope, check: Check) -> Option<Ticket> {
        if scope != self.ticket.scope || self.phase != InvocationPhase::AwaitingReady { return None; }
        if let Err(why) = check_current(self.deadline, self.capture_version, check) {
            self.reject(why);
            return None;
        }
        self.ticket = Ticket { request: 2, stage: Stage::Present, ..self.ticket };
        self.phase = InvocationPhase::CheckingPresent;
        Some(self.ticket)
    }
    pub(crate) fn consume_present(&mut self, ticket: Ticket, check: Check) -> bool {
        if ticket != self.ticket || self.phase != InvocationPhase::Presenting { return false; }
        if let Err(why) = check_current(self.deadline, self.capture_version, check) {
            self.reject(why);
            return false;
        }
        self.phase = InvocationPhase::Ready;
        true
    }
    fn reject(&mut self, why: Denial) {
        if !matches!(self.phase, InvocationPhase::Terminal(_)) { self.phase = InvocationPhase::Terminal(why); }
    }
    pub(crate) fn cancel(&mut self) { self.reject(Denial::Cancelled); }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LeasePhase {
    CheckingPreWrite, Armed, CheckingFinal, FinalVerified, SendPermitConsumed, Revoked(Denial),
}

/// Eligibility only: no method writes the clipboard or dispatches input.
pub(crate) struct PasteLease {
    ticket: Ticket,
    deadline: Instant,
    version: Option<u64>,
    phase: LeasePhase,
}
impl PasteLease {
    pub(crate) fn new(scope: Scope, deadline: Instant) -> Self {
        Self { ticket: Ticket { scope, request: 1, stage: Stage::PreWrite }, deadline,
            version: None, phase: LeasePhase::CheckingPreWrite }
    }
    pub(crate) fn phase(&self) -> LeasePhase { self.phase }
    pub(crate) fn pending(&self) -> Option<Ticket> {
        matches!(self.phase, LeasePhase::CheckingPreWrite | LeasePhase::CheckingFinal).then_some(self.ticket)
    }
    pub(crate) fn receive(&mut self, reply: Reply, check: Check) -> Receive {
        if reply.ticket != self.ticket { return Receive::Ignored; }
        match self.phase {
            LeasePhase::Revoked(why) => return Receive::Rejected(why),
            LeasePhase::CheckingPreWrite | LeasePhase::CheckingFinal => {},
            _ => return Receive::Ignored,
        }
        if let Err(why) = check_reply(self.deadline, self.version, reply, check) {
            self.revoke(why);
            return Receive::Rejected(why);
        }
        if self.phase == LeasePhase::CheckingPreWrite {
            self.version = Some(reply.version);
            self.phase = LeasePhase::Armed;
        } else {
            self.phase = LeasePhase::FinalVerified;
        }
        Receive::Accepted
    }
    pub(crate) fn allows_write(&mut self, check: Check) -> bool {
        if self.phase != LeasePhase::Armed { return false; }
        if let Err(why) = check_current(self.deadline, self.version, check) {
            self.revoke(why);
            return false;
        }
        true
    }
    /// Called after the writer result; requesting a read does not establish a clipboard fact.
    pub(crate) fn begin_final(&mut self, scope: Scope, check: Check) -> Option<Ticket> {
        if scope != self.ticket.scope || !self.allows_write(check) { return None; }
        self.ticket = Ticket { request: 2, stage: Stage::Final, ..self.ticket };
        self.phase = LeasePhase::CheckingFinal;
        Some(self.ticket)
    }
    pub(crate) fn consume_send(&mut self, check: Check) -> bool {
        if self.phase != LeasePhase::FinalVerified { return false; }
        if let Err(why) = check_current(self.deadline, self.version, check) {
            self.revoke(why);
            return false;
        }
        self.phase = LeasePhase::SendPermitConsumed;
        true
    }
    fn revoke(&mut self, why: Denial) {
        if !matches!(self.phase, LeasePhase::Revoked(_) | LeasePhase::SendPermitConsumed) {
            self.phase = LeasePhase::Revoked(why);
        }
    }
    pub(crate) fn cancel(&mut self) { self.revoke(Denial::Cancelled); }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BootstrapPhase {
    Starting, ClaimHeld, RootHeld, DispatcherReady, Authenticated, Observing, Rejected, RetainedBlocked,
}

/// The owner reports completed actions. These states do not acquire native resources.
pub(crate) struct Bootstrap { tag: u128, phase: BootstrapPhase }
impl Bootstrap {
    pub(crate) fn new(tag: u128) -> Option<Self> {
        (tag != 0).then_some(Self { tag, phase: BootstrapPhase::Starting })
    }
    pub(crate) fn phase(&self) -> BootstrapPhase { self.phase }
    pub(crate) fn claim(&mut self, header_tag: u128) -> bool {
        if self.phase != BootstrapPhase::Starting { return false; }
        if header_tag != self.tag {
            self.fail();
            return false;
        }
        self.phase = BootstrapPhase::ClaimHeld;
        true
    }
    pub(crate) fn advance(&mut self, next: BootstrapPhase) -> bool {
        if matches!((self.phase, next),
            (BootstrapPhase::ClaimHeld, BootstrapPhase::RootHeld)
            | (BootstrapPhase::RootHeld, BootstrapPhase::DispatcherReady)
            | (BootstrapPhase::DispatcherReady, BootstrapPhase::Authenticated)
            | (BootstrapPhase::Authenticated, BootstrapPhase::Observing)) {
            self.phase = next;
            return true;
        }
        self.fail();
        false
    }
    pub(crate) fn fail(&mut self) {
        self.phase = if self.holds_claim() { BootstrapPhase::RetainedBlocked } else { BootstrapPhase::Rejected };
    }
    pub(crate) fn holds_claim(&self) -> bool {
        !matches!(self.phase, BootstrapPhase::Starting | BootstrapPhase::Rejected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const EMPTY: NextResult = NextResult { hresult: 1, fetched: 0, object_present: false };
    const OBJECT: NextResult = NextResult { hresult: 0, fetched: 1, object_present: true };
    fn stack(contexts: &[u64]) -> ContextStack<'_> {
        ContextStack { document: 9, contexts, base: contexts.first().copied().unwrap_or(0),
            top: contexts.last().copied().unwrap_or(0) }
    }
    fn snapshot<'a>(contexts: &'a [u64], reads: &'a [ContextRead]) -> Snapshot<'a> {
        Snapshot { before: stack(contexts), after: stack(contexts), reads,
            version_before: 7, version_after: 7, subscriptions_ready: true }
    }
    fn scope(subject: u128) -> Scope { Scope::new(11, 3, subject).unwrap() }
    fn check(now: Instant, version: u64) -> Check { Check { now, version, target_valid: true } }
    fn reply(ticket: Ticket, composition: Composition, version: u64) -> Reply {
        Reply { ticket, composition, version }
    }
    fn captured(now: Instant) -> Invocation {
        let mut i = Invocation::new(scope(1), now + Duration::from_secs(2));
        let r = reply(i.pending().unwrap(), Composition::NoComposition, 7);
        assert_eq!(i.receive(r, check(now, 7)), Receive::Accepted);
        i
    }
    fn presenting(now: Instant) -> Invocation {
        let mut i = captured(now);
        let t = i.ready(scope(1), check(now, 7)).unwrap();
        assert_eq!(i.receive(reply(t, Composition::NoComposition, 7), check(now, 7)), Receive::Accepted);
        i
    }
    fn armed(now: Instant) -> PasteLease {
        let mut l = PasteLease::new(scope(2), now + Duration::from_secs(3));
        let t = l.pending().unwrap();
        assert_eq!(l.receive(reply(t, Composition::NoComposition, 7), check(now, 7)), Receive::Accepted);
        l
    }

    #[test]
    fn explicit_empty_complete_contexts_are_required_for_no_composition() {
        let ids = [10, 20];
        let reads = [ContextRead { identity: 10, next: Some(EMPTY) }, ContextRead { identity: 20, next: Some(EMPTY) }];
        let mut s = snapshot(&ids, &reads);
        assert_eq!(classify(s), Composition::NoComposition);
        let reversed = [20, 10];
        s.after.contexts = &reversed;
        assert_eq!(classify(s), Composition::NoComposition);
    }

    #[test]
    fn a_composition_in_lower_context_blocks_even_when_other_is_unavailable() {
        let ids = [10, 20];
        for other in [Some(EMPTY), None] {
            let reads = [ContextRead { identity: 10, next: Some(OBJECT) }, ContextRead { identity: 20, next: other }];
            assert_eq!(classify(snapshot(&ids, &reads)), Composition::Composing);
            let reads = [reads[1], reads[0]];
            assert_eq!(classify(snapshot(&ids, &reads)), Composition::Composing);
        }
    }

    #[test]
    fn failed_missing_and_contradictory_enumeration_never_become_idle() {
        let ids = [10];
        let invalid = [None,
            Some(NextResult { hresult: -1, ..EMPTY }), Some(NextResult { hresult: 2, ..EMPTY }),
            Some(NextResult { hresult: 0, ..EMPTY }), Some(NextResult { fetched: 1, ..EMPTY }),
            Some(NextResult { object_present: true, ..EMPTY }),
            Some(NextResult { fetched: 0, ..OBJECT }), Some(NextResult { fetched: 2, ..OBJECT }),
            Some(NextResult { object_present: false, ..OBJECT }), Some(NextResult { hresult: 1, ..OBJECT })];
        for next in invalid {
            assert_eq!(classify(snapshot(&ids, &[ContextRead { identity: 10, next }])), Composition::Unknown);
        }
    }

    #[test]
    fn incomplete_stack_subscription_or_reentrant_generation_is_unknown() {
        let ids = [10]; let reads = [ContextRead { identity: 10, next: Some(EMPTY) }];
        let base = snapshot(&ids, &reads);
        let changed = [20]; let duplicate = [10, 10]; let oversized = [10, 20, 30]; let zero = [0];
        for s in [Snapshot { subscriptions_ready: false, ..base },
            Snapshot { version_before: 0, version_after: 0, ..base }, Snapshot { version_after: 8, ..base },
            Snapshot { before: ContextStack { document: 0, ..base.before }, ..base },
            Snapshot { after: ContextStack { document: 8, ..base.after }, ..base },
            Snapshot { before: stack(&[]), after: stack(&[]), reads: &[], ..base },
            Snapshot { after: stack(&changed), ..base },
            Snapshot { before: stack(&duplicate), after: stack(&duplicate), ..base },
            Snapshot { before: stack(&oversized), after: stack(&oversized), ..base },
            Snapshot { before: stack(&zero), after: stack(&zero), ..base },
            Snapshot { after: ContextStack { top: 20, ..base.after }, ..base },
            Snapshot { reads: &[], ..base }] {
            assert_eq!(classify(s), Composition::Unknown);
        }
        let two = [10, 20];
        let dup_reads = [reads[0], reads[0]];
        assert_eq!(classify(snapshot(&two, &dup_reads)), Composition::Unknown);
        let partial = [reads[0], ContextRead { identity: 20, next: None }];
        assert_eq!(classify(snapshot(&two, &partial)), Composition::Unknown);
        let reversed = ContextStack { base: 20, top: 10, ..stack(&two) };
        assert_eq!(classify(Snapshot { after: reversed, ..snapshot(&two, &partial) }), Composition::Unknown);
    }

    #[test]
    fn zero_and_exhausted_source_versions_are_absorbing() {
        assert_eq!(next_source_version(0), 0);
        assert_eq!(next_source_version(7), 8);
        assert_eq!(next_source_version(u64::MAX - 1), u64::MAX);
        assert_eq!(next_source_version(u64::MAX), 0);
        assert_eq!(next_source_version(next_source_version(u64::MAX)), 0);
    }

    #[test]
    fn routing_identities_must_be_nonzero() {
        for (helper, binding, subject) in [(0, 1, 1), (1, 0, 1), (1, 1, 0)] {
            assert_eq!(Scope::new(helper, binding, subject), None);
        }
        assert!(Scope::new(u128::MAX, u64::MAX, u128::MAX).is_some());
        assert!(Bootstrap::new(0).is_none());
    }

    #[test]
    fn composing_or_unknown_capture_cannot_wait_for_a_later_empty_present() {
        let now = Instant::now();
        for (state, why) in [(Composition::Composing, Denial::Composing), (Composition::Unknown, Denial::Unknown)] {
            let mut i = Invocation::new(scope(1), now + Duration::from_secs(2));
            let t = i.pending().unwrap();
            assert_eq!(i.receive(reply(t, state, 7), check(now, 7)), Receive::Rejected(why));
            assert!(i.ready(scope(1), check(now, 7)).is_none());
            let late = Ticket { request: 2, stage: Stage::Present, ..t };
            i.receive(reply(late, Composition::NoComposition, 7), check(now, 7));
            assert!(!i.consume_present(late, check(now, 7)));
            i.cancel();
            assert_eq!(i.phase(), InvocationPhase::Terminal(why));
        }
        assert_eq!(captured(now).phase(), InvocationPhase::AwaitingReady);
    }

    #[test]
    fn fresh_capture_and_present_allow_exactly_one_presentation_permit() {
        let now = Instant::now(); let mut i = presenting(now); let t = i.ticket;
        assert!(i.consume_present(t, check(now, 7)));
        assert_eq!(i.phase(), InvocationPhase::Ready);
        assert!(!i.consume_present(t, check(now, 7)));
        assert!(i.ready(scope(1), check(now, 7)).is_none());
    }

    #[test]
    fn presentation_consumption_requires_the_current_ticket_even_after_a_valid_read() {
        let now = Instant::now(); let mut i = presenting(now); let t = i.ticket;
        for wrong in [Ticket { scope: scope(9), ..t }, Ticket { request: 1, ..t }, Ticket { stage: Stage::Capture, ..t }] {
            assert!(!i.consume_present(wrong, check(now, 7)));
            assert_eq!(i.phase(), InvocationPhase::Presenting);
        }
        assert!(i.consume_present(t, check(now, 7)));
    }

    #[test]
    fn reply_version_must_match_the_current_source_even_at_the_first_read() {
        let now = Instant::now();
        for version in [0, 8] {
            let mut i = Invocation::new(scope(1), now + Duration::from_secs(2)); let t = i.ticket;
            assert_eq!(i.receive(reply(t, Composition::NoComposition, version), check(now, 7)), Receive::Rejected(Denial::SourceChanged));
            let mut l = PasteLease::new(scope(2), now + Duration::from_secs(3)); let t = l.ticket;
            assert_eq!(l.receive(reply(t, Composition::NoComposition, version), check(now, 7)), Receive::Rejected(Denial::SourceChanged));
            assert!(!l.allows_write(check(now, 7)));
        }
    }

    #[test]
    fn out_of_order_and_duplicate_ready_cannot_skip_present_read() {
        let now = Instant::now(); let mut i = Invocation::new(scope(1), now + Duration::from_secs(2));
        let capture = i.pending().unwrap();
        assert!(i.ready(scope(1), check(now, 7)).is_none());
        let fake = Ticket { request: 2, stage: Stage::Present, ..capture };
        assert_eq!(i.receive(reply(fake, Composition::NoComposition, 7), check(now, 7)), Receive::Ignored);
        assert_eq!(i.receive(reply(capture, Composition::NoComposition, 7), check(now, 7)), Receive::Accepted);
        let present = i.ready(scope(1), check(now, 7)).unwrap();
        assert!(i.ready(scope(1), check(now, 7)).is_none());
        assert!(!i.consume_present(present, check(now, 7)));
        assert_eq!(i.receive(reply(capture, Composition::NoComposition, 7), check(now, 7)), Receive::Ignored);
        assert_eq!(i.phase(), InvocationPhase::CheckingPresent);
    }

    #[test]
    fn stale_routing_is_ignored_without_poisoning_the_current_invocation() {
        let now = Instant::now(); let mut i = Invocation::new(scope(1), now + Duration::from_secs(2));
        let t = i.pending().unwrap();
        for wrong in [Ticket { scope: scope(9), ..t }, Ticket { request: 0, ..t },
            Ticket { scope: Scope::new(12, 3, 1).unwrap(), ..t },
            Ticket { scope: Scope::new(11, 4, 1).unwrap(), ..t }, Ticket { stage: Stage::Final, ..t }] {
            assert_eq!(i.receive(reply(wrong, Composition::NoComposition, 7), check(now, 7)), Receive::Ignored);
            assert!(!i.consume_present(wrong, check(now, 7)));
            assert!(i.ready(wrong.scope, check(now, 7)).is_none());
            assert_eq!(i.phase(), InvocationPhase::Capturing);
        }
        assert_eq!(i.receive(reply(t, Composition::NoComposition, 7), check(now, 7)), Receive::Accepted);
        assert!(i.ready(scope(9), check(now, 7)).is_none());
        assert_eq!(i.phase(), InvocationPhase::AwaitingReady);
    }

    #[test]
    fn changed_capture_version_cannot_be_refreshed_into_the_same_invocation() {
        let now = Instant::now(); let mut i = captured(now);
        assert!(i.ready(scope(1), check(now, 8)).is_none());
        assert_eq!(i.phase(), InvocationPhase::Terminal(Denial::SourceChanged));
        assert!(i.ready(scope(1), check(now, 7)).is_none());
        let mut i = captured(now); let t = i.ready(scope(1), check(now, 7)).unwrap();
        assert_eq!(i.receive(reply(t, Composition::NoComposition, 8), check(now, 8)), Receive::Rejected(Denial::SourceChanged));
        let mut i = presenting(now);
        assert!(!i.consume_present(i.ticket, check(now, 8)));
        assert!(!i.consume_present(i.ticket, check(now, 7)));
    }

    #[test]
    fn deadline_target_and_source_are_checked_at_capture_and_actual_consumption() {
        let now = Instant::now();
        for (c, why) in [(check(now + Duration::from_secs(2), 7), Denial::Deadline),
            (Check { target_valid: false, ..check(now, 7) }, Denial::TargetChanged),
            (check(now, 0), Denial::SourceChanged)] {
            let mut i = Invocation::new(scope(1), now + Duration::from_secs(2)); let t = i.ticket;
            assert_eq!(i.receive(reply(t, Composition::NoComposition, c.version), c), Receive::Rejected(why));
            let mut i = presenting(now);
            assert!(!i.consume_present(i.ticket, c));
            assert_eq!(i.phase(), InvocationPhase::Terminal(why));
        }
    }

    #[test]
    fn a_new_stage_does_not_reset_the_invocation_deadline() {
        let now = Instant::now(); let mut i = captured(now);
        let t = i.ready(scope(1), check(now + Duration::from_secs(1), 7)).unwrap();
        assert_eq!(i.receive(reply(t, Composition::NoComposition, 7), check(now + Duration::from_secs(2), 7)), Receive::Rejected(Denial::Deadline));
    }

    #[test]
    fn cancelling_any_pre_presentation_phase_is_terminal() {
        let now = Instant::now();
        for phase in 0..4 {
            let mut i = if phase == 0 { Invocation::new(scope(1), now + Duration::from_secs(2)) } else { captured(now) };
            if phase >= 2 { let t = i.ready(scope(1), check(now, 7)).unwrap();
                if phase == 3 { assert_eq!(i.receive(reply(t, Composition::NoComposition, 7), check(now, 7)), Receive::Accepted); }
            }
            let old = i.ticket; i.cancel();
            i.receive(reply(old, Composition::NoComposition, 7), check(now, 7));
            assert!(i.ready(scope(1), check(now, 7)).is_none());
            assert!(!i.consume_present(old, check(now, 7)));
            assert_eq!(i.phase(), InvocationPhase::Terminal(Denial::Cancelled));
        }
    }

    #[test]
    fn composing_or_unknown_present_cannot_open_the_panel() {
        let now = Instant::now();
        for state in [Composition::Composing, Composition::Unknown] {
            let mut i = captured(now); let t = i.ready(scope(1), check(now, 7)).unwrap();
            assert!(matches!(i.receive(reply(t, state, 7), check(now, 7)), Receive::Rejected(_)));
            assert!(!i.consume_present(t, check(now, 7)));
        }
    }

    #[test]
    fn lease_requires_prewrite_and_final_then_consumes_send_only_once() {
        let now = Instant::now(); let mut l = PasteLease::new(scope(2), now + Duration::from_secs(3));
        let pre = l.pending().unwrap();
        assert!(!l.allows_write(check(now, 7))); assert!(!l.consume_send(check(now, 7)));
        assert!(l.begin_final(scope(2), check(now, 7)).is_none());
        assert_eq!(l.receive(reply(Ticket { stage: Stage::Final, request: 2, ..pre }, Composition::NoComposition, 7), check(now, 7)), Receive::Ignored);
        assert_eq!(l.receive(reply(pre, Composition::NoComposition, 7), check(now, 7)), Receive::Accepted);
        assert!(l.allows_write(check(now, 7))); assert!(!l.consume_send(check(now, 7)));
        let final_ticket = l.begin_final(scope(2), check(now, 7)).unwrap();
        assert!(!l.allows_write(check(now, 7))); assert!(l.begin_final(scope(2), check(now, 7)).is_none());
        assert_eq!(l.receive(reply(pre, Composition::NoComposition, 7), check(now, 7)), Receive::Ignored);
        assert_eq!(l.receive(reply(final_ticket, Composition::NoComposition, 7), check(now, 7)), Receive::Accepted);
        assert!(l.consume_send(check(now, 7))); assert!(!l.consume_send(check(now, 7)));
        assert_eq!(l.phase(), LeasePhase::SendPermitConsumed);
    }

    #[test]
    fn lease_dirty_after_prewrite_never_rearms_on_a_later_empty_final() {
        let now = Instant::now(); let mut l = armed(now);
        assert!(!l.allows_write(check(now, 8))); assert!(!l.allows_write(check(now, 7)));
        assert!(l.begin_final(scope(2), check(now, 7)).is_none());
        let mut l = armed(now); let t = l.begin_final(scope(2), check(now, 7)).unwrap();
        assert_eq!(l.receive(reply(t, Composition::NoComposition, 8), check(now, 8)), Receive::Rejected(Denial::SourceChanged));
        l.receive(reply(t, Composition::NoComposition, 7), check(now, 7));
        assert!(!l.consume_send(check(now, 7)));
        assert_eq!(l.phase(), LeasePhase::Revoked(Denial::SourceChanged));
    }

    #[test]
    fn unknown_or_composing_reads_revoke_the_operation_at_either_read_stage() {
        let now = Instant::now();
        for state in [Composition::Composing, Composition::Unknown] {
            for final_stage in [false, true] {
                let mut l = if final_stage { armed(now) } else { PasteLease::new(scope(2), now + Duration::from_secs(3)) };
                let t = if final_stage { l.begin_final(scope(2), check(now, 7)).unwrap() } else { l.pending().unwrap() };
                assert!(matches!(l.receive(reply(t, state, 7), check(now, 7)), Receive::Rejected(_)));
                l.receive(reply(t, Composition::NoComposition, 7), check(now, 7));
                assert!(!l.allows_write(check(now, 7))); assert!(!l.consume_send(check(now, 7)));
            }
        }
    }

    #[test]
    fn final_replay_cannot_cross_service_binding_operation_request_or_stage() {
        let now = Instant::now(); let mut l = armed(now);
        assert!(l.begin_final(scope(9), check(now, 7)).is_none());
        assert_eq!(l.phase(), LeasePhase::Armed);
        let t = l.begin_final(scope(2), check(now, 7)).unwrap();
        for wrong in [Ticket { scope: scope(1), ..t }, Ticket { request: 1, ..t },
            Ticket { scope: Scope::new(12, 3, 2).unwrap(), ..t },
            Ticket { scope: Scope::new(11, 4, 2).unwrap(), ..t }, Ticket { stage: Stage::Present, ..t }] {
            assert_eq!(l.receive(reply(wrong, Composition::NoComposition, 7), check(now, 7)), Receive::Ignored);
            assert_eq!(l.phase(), LeasePhase::CheckingFinal);
        }
        assert_eq!(l.receive(reply(t, Composition::NoComposition, 7), check(now, 7)), Receive::Accepted);
    }

    #[test]
    fn cancelled_expired_or_invalid_target_lease_cannot_authorize_effects() {
        let now = Instant::now();
        for c in [check(now + Duration::from_secs(3), 7), check(now, 0), Check { target_valid: false, ..check(now, 7) }] {
            let mut l = armed(now); assert!(!l.allows_write(c)); assert!(!l.allows_write(check(now, 7)));
            let mut l = armed(now); let t = l.begin_final(scope(2), check(now, 7)).unwrap();
            assert_eq!(l.receive(reply(t, Composition::NoComposition, 7), check(now, 7)), Receive::Accepted);
            assert!(!l.consume_send(c)); assert!(!l.consume_send(check(now, 7)));
        }
        for phase in 0..4 {
            let mut l = if phase == 0 { PasteLease::new(scope(2), now + Duration::from_secs(3)) } else { armed(now) };
            if phase >= 2 { let t = l.begin_final(scope(2), check(now, 7)).unwrap();
                if phase == 3 { assert_eq!(l.receive(reply(t, Composition::NoComposition, 7), check(now, 7)), Receive::Accepted); }
            }
            let t = l.ticket; l.cancel();
            l.receive(reply(t, Composition::NoComposition, 7), check(now, 7));
            assert_eq!(l.phase(), LeasePhase::Revoked(Denial::Cancelled));
            assert!(!l.allows_write(check(now, 7))); assert!(!l.consume_send(check(now, 7)));
        }
    }

    #[test]
    fn bootstrap_cannot_create_persistent_resources_before_claim() {
        for next in [BootstrapPhase::ClaimHeld, BootstrapPhase::RootHeld, BootstrapPhase::DispatcherReady, BootstrapPhase::Authenticated, BootstrapPhase::Observing] {
            let mut b = Bootstrap::new(101).unwrap();
            assert!(!b.advance(next)); assert_eq!(b.phase(), BootstrapPhase::Rejected);
            assert!(!b.holds_claim()); assert!(!b.claim(101));
        }
    }

    #[test]
    fn bootstrap_cannot_skip_root_dispatcher_or_authentication_after_claim() {
        let stages = [BootstrapPhase::RootHeld, BootstrapPhase::DispatcherReady, BootstrapPhase::Authenticated];
        for (completed, forbidden) in [(0, BootstrapPhase::DispatcherReady), (1, BootstrapPhase::Authenticated), (2, BootstrapPhase::Observing)] {
            let mut b = Bootstrap::new(101).unwrap(); assert!(b.claim(101));
            for next in stages.iter().take(completed) { assert!(b.advance(*next)); }
            assert!(!b.advance(forbidden));
            assert_eq!(b.phase(), BootstrapPhase::RetainedBlocked); assert!(b.holds_claim());
        }
    }

    #[test]
    fn bootstrap_retains_claim_after_failure_at_every_accepted_stage() {
        let stages = [BootstrapPhase::RootHeld, BootstrapPhase::DispatcherReady, BootstrapPhase::Authenticated, BootstrapPhase::Observing];
        for completed in 0..=stages.len() {
            let mut b = Bootstrap::new(101).unwrap(); assert!(b.claim(101));
            for next in stages.iter().take(completed) { assert!(b.advance(*next)); }
            assert!(b.holds_claim()); b.fail(); b.fail();
            assert_eq!(b.phase(), BootstrapPhase::RetainedBlocked); assert!(b.holds_claim());
            assert!(!b.claim(102)); assert!(!b.advance(BootstrapPhase::Starting));
            assert_eq!(b.phase(), BootstrapPhase::RetainedBlocked);
        }
    }

    #[test]
    fn bootstrap_stale_tag_cannot_adopt_a_recreated_slot() {
        let mut b = Bootstrap::new(101).unwrap();
        assert!(!b.claim(102)); assert_eq!(b.phase(), BootstrapPhase::Rejected);
        assert!(!b.claim(101)); assert!(!b.advance(BootstrapPhase::RootHeld));
        let mut b = Bootstrap::new(101).unwrap(); assert!(b.claim(101));
        assert!(!b.claim(101)); assert!(!b.claim(102));
        assert_eq!(b.phase(), BootstrapPhase::ClaimHeld);
        assert!(b.advance(BootstrapPhase::RootHeld));
        assert!(!b.advance(BootstrapPhase::Observing));
        assert_eq!(b.phase(), BootstrapPhase::RetainedBlocked);
    }
}
