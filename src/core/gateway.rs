use super::{ActorId, Authority, Coordinator, Domain, TaskId, Tick};
use std::collections::{BTreeMap, BTreeSet};

/// Bound on archived (non-active) attempts per Gateway. Active pending and
/// recent attempts are never evicted; only the oldest archived history entry
/// is dropped first, with an explicit counter.
pub const MAX_ARCHIVE_ATTEMPTS: usize = 256;

/// Provenance of a Gateway carried across Runtime suspension/restore. The
/// source Runtime's session/grant/start/namespace identify the authority
/// context in which its pending attempts and quota holds were admitted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GatewayOrigin {
    pub session: u64,
    pub grant: u64,
    pub started: Tick,
    pub namespace: u32,
}

#[derive(Clone, Debug)]
pub struct ReceiptCandidate<A> {
    pub actor: ActorId,
    pub attempt_id: u64,
    pub task: TaskId,
    pub revision: u64,
    pub action: A,
    /// Authority/session/grant provenance of the Gateway that owns this
    /// candidate. Active and detached contexts keep distinct origins.
    pub origin: Option<GatewayOrigin>,
    /// True when owned by a suspended/detached historical context.
    pub detached: bool,
}
/// Pure attribution output across one or more Gateway contexts (active and
/// detached). `blockers` counts matching pending/Sent asks for issuer-less
/// hints; `attributable` lists only exact eligible candidates.
#[derive(Clone, Debug)]
pub struct ReceiptCandidates<A> {
    pub attributable: Vec<ReceiptCandidate<A>>,
    pub blockers: usize,
}
impl<A> Default for ReceiptCandidates<A> {
    fn default() -> Self { Self { attributable: Vec::new(), blockers: 0 } }
}
impl<A> ReceiptCandidates<A> {
    pub fn merge(&mut self, other: Self) {
        self.blockers = self.blockers.saturating_add(other.blockers);
        self.attributable.extend(other.attributable);
    }
    /// Exact receipt/ticket attribution with current-origin preference: at
    /// most one active candidate wins; if no active candidate exists, at most
    /// one detached/historical candidate may win; otherwise ambiguous/None.
    pub fn unique_exact_prefer_active(self) -> Option<ReceiptCandidate<A>>
    where A: Clone,
    {
        let active: Vec<_> = self.attributable.iter()
            .filter(|candidate| !candidate.detached).cloned().collect();
        if active.len() > 1 { return None; }
        if let Some(active) = active.into_iter().next() { return Some(active); }
        if self.attributable.len() == 1 { self.attributable.into_iter().next() } else { None }
    }
    /// Single-pass contract: issuer-less hints require at most one matching
    /// pending/Sent blocker and exactly one attributable candidate (never
    /// preferred by active/detached origin); exact command_id receipts use
    /// exact token plus active-origin-first attribution, rejecting ambiguity.
    /// Returns None on zero or ambiguous candidates (diagnostic/unknown; never
    /// guesses, never settles a second same-signature context).
    pub fn unique(self, receipt: NativeReceipt) -> Option<ReceiptCandidate<A>>
    where A: Clone,
    {
        if receipt.command_id == 0 {
            if self.blockers > 1 || self.attributable.len() != 1 { return None; }
            return self.attributable.into_iter().next();
        }
        self.unique_exact_prefer_active()
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal<A> {
    pub task: TaskId,
    pub revision: u64,
    pub actor: ActorId,
    pub domain: Domain,
    pub action: A,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Submit {
    Submitted,
    Rejected,
    Deferred,
    Denied,
    Duplicate,
}
/// Bounded per-tick accounting of actual Gateway dispositions. Submitted
/// means immediate sink acceptance, not a queued native effect or success.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameAudit {
    pub tick: Tick,
    pub submitted: u64,
    pub rejected: u64,
    pub deferred: u64,
    pub denied: u64,
    pub duplicate: u64,
}
impl FrameAudit {
    pub fn host_attempts(self) -> u64 {
        self.submitted.saturating_add(self.rejected)
    }
    fn note(&mut self, s: Submit) {
        let count = match s {
            Submit::Submitted => &mut self.submitted,
            Submit::Rejected => &mut self.rejected,
            Submit::Deferred => &mut self.deferred,
            Submit::Denied => &mut self.denied,
            Submit::Duplicate => &mut self.duplicate,
        };
        *count = count.saturating_add(1);
    }
}
/// An immediate host return is not a task outcome.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttemptState {
    SubmitRejected,
    Sent,
    NativeAcceptedHint,
    NativeRefusedHint(i64),
    /// Exact receiver refusal with no individual refusal reason on the wire.
    NativeDispatchRefused,
    /// Exact but partial, cancelled, not-dispatched or otherwise incomplete.
    NativeDispatchIncomplete,
    EffectObserved,
    /// A domain endpoint was positively lost; no successful effect credited.
    ObjectiveLost,
    TimedOutUnknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum CommandScope {
    Building,
    Vehicle,
    Infantry,
    Defense,
    Naval,
    Aircraft,
    Deployment(i64),
    SpecialistTransport,
    SpecialistCapture,
    SpecialistRepair,
    SpecialistSpy,
    SpecialistGarrison,
    SpecialistConvoy,
    StrategicAbility,
    HospitalService,
    VehicleRepair,
    InfantryPose(i64),
    /// Explicit user-armored single-actor manual move (ClientCopilot
    /// TicketlessObserved path). One shared pending manual move at a time;
    /// the exact actor/task/revision/action still identify the attempt.
    ManualMove,
}

/// Observation without a caller token. Even a unique match is only a hint.
#[derive(Clone, Copy)]
pub struct NativeReceipt {
    /// Engine's correlation value when the emitter in fact supplies one.
    /// Zero means no action token is available; never fills missing ticks.
    pub command_id: u64,
    pub tick: Tick,
    pub subject: i64,
    pub code: i64,
    pub other: i64,
    pub cell: i64,
    pub type_id: i32,
    pub result: Result<(), i64>,
}

/// Opaque adapter-issued token, scoped by an authenticated native owner.
/// The key is not Gateway.sequence and zero may be a valid native key.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct NativeTicket {
    pub owner: i64,
    pub key: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeDispatchState {
    NotDispatched,
    ReceiverResults,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeDispatchReceipt {
    pub ticket: NativeTicket,
    pub tick: Tick,
    pub state: NativeDispatchState,
    pub requested: u16,
    pub applied: u16,
    pub refused: u16,
    pub product_entity: Option<i64>,
}
impl NativeDispatchReceipt {
    pub fn fully_applied(self) -> bool {
        self.state == NativeDispatchState::ReceiverResults && self.requested > 0
            && self.applied == self.requested && self.refused == 0
    }
    pub fn fully_refused(self) -> bool {
        self.state == NativeDispatchState::ReceiverResults && self.requested > 0
            && self.refused == self.requested && self.applied == 0
    }
}

/// Declared execution protocol of a command sink. A receipt-bearing protocol
/// must supply an exact per-command ticket for every accepted order and only
/// an exact fully-applied receiver dispatch receipt may establish an effect.
/// A genuinely ticketless protocol (e.g. legacy single-bit enqueue) never
/// authorizes effect_checked by itself: the domain must independently observe
/// a current-world effect witness after submission and pass it to
/// `Gateway::effect_checked_observed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionProtocol {
    Ticketed,
    TicketlessObserved,
}
/// Read-only projection of a Gateway pending/history attempt for the
/// portable recovery adapter. It never exposes mutable Gateway internals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryAttemptView<A> {
    pub actor: ActorId,
    pub attempt_id: u64,
    pub task: TaskId,
    pub revision: u64,
    pub domain: Domain,
    pub action: A,
    pub scope: Option<CommandScope>,
    pub ticket: Option<NativeTicket>,
    pub epoch: u64,
    pub tick: Tick,
    pub state: AttemptState,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryAttemptError {
    ActorPending,
    ScopePending,
    DuplicateAttemptId(u64),
    DuplicateTicket(NativeTicket),
    InvalidAttempt,
}
#[derive(Clone, Debug)]
pub struct Attempt<A> {
    pub state: AttemptState,
    pub id: u64,

    pub task: TaskId,
    pub revision: u64,
    pub domain: Domain,
    pub action: A,
    pub tick: Tick,
    /// Grant epoch under which this attempt was admitted.
    pub epoch: u64,
    pub submitted: bool,
    /// Protocol actually binding this attempt. Returning a ticket upgrades the
    /// attempt to Ticketed even if the sink declared TicketlessObserved.
    pub execution_protocol: ExecutionProtocol,
    pub native_ticket: Option<NativeTicket>,
    /// A receiver outcome is evidence, never the task's world effect.
    pub dispatch: Option<NativeDispatchReceipt>,
}
/// Host adapter implements this and rechecks its current native authority.
pub trait CommandSink<A> {
    fn submit(&mut self, actor: ActorId, action: &A) -> bool;
    /// Explicit protocol contract of this sink. The default preserves the
    /// legacy single-bit protocol (ticketless, independent observation only).
    /// A host that emits per-command ingress tickets MUST override this with
    /// `ExecutionProtocol::Ticketed` so an accepted order missing its ticket
    /// fails closed instead of being misclassified as ticketless.
    fn execution_protocol(&self) -> ExecutionProtocol {
        ExecutionProtocol::TicketlessObserved
    }
    /// Optional exact transport token from this submission. Legacy/native
    /// sinks keep their existing bool path; no invented correlation value.
    fn submit_with_ticket(&mut self, actor: ActorId, action: &A)
        -> (bool, Option<NativeTicket>)
    {
        (self.submit(actor, action), None)
    }
}
/// Only this path can invoke a sink from policy code. This slice implements
/// movement (idempotent); non-idempotent commands need stronger receipts.
pub struct Gateway<A> {
    sequence: u64,
    pub min_interval: Tick,
    last: BTreeMap<ActorId, Attempt<A>>,
    /// Read-only historical attempts retired from the active map by pruning,
    /// suspension or restoration. History is never matched as pending and
    /// never returns to the active authorization path.
    archive: Vec<(ActorId, Attempt<A>)>,
    archive_dropped: u64,
    audit: Option<FrameAudit>,
    unresolved: BTreeMap<CommandScope, ActorId>,
    tickets: BTreeMap<NativeTicket, Option<ActorId>>,
    origin: Option<GatewayOrigin>,
}
impl<A: Clone + Eq> Gateway<A> {
    pub fn new(min_interval: Tick) -> Self {
        Self {
            sequence: 0,
            min_interval: min_interval.max(1),
            last: BTreeMap::new(),
            archive: Vec::new(),
            archive_dropped: 0,
            audit: None,
            unresolved: BTreeMap::new(),
            tickets: BTreeMap::new(),
            origin: None,
        }
    }
    pub fn origin(&self) -> Option<GatewayOrigin> { self.origin }
    pub(crate) fn set_origin(&mut self, origin: GatewayOrigin) { self.origin = Some(origin); }
    pub fn has_attempts(&self) -> bool {
        !self.last.is_empty() || !self.unresolved.is_empty() || !self.tickets.is_empty()
    }
    pub fn archive_len(&self) -> usize { self.archive.len() }
    pub fn archive_dropped(&self) -> u64 { self.archive_dropped }
    pub fn history_len(&self) -> usize { self.last.len().saturating_add(self.archive.len()) }
    pub fn archived(&self) -> &[(ActorId, Attempt<A>)] { &self.archive }
    pub fn archived_state(&self, actor: ActorId) -> Option<AttemptState> {
        self.archive.iter().rev().find(|(id, _)| *id == actor)
            .map(|(_, attempt)| attempt.state)
    }
    pub fn pending_task_ids(&self) -> Vec<TaskId> {
        let pending = self.unresolved.values().filter_map(|actor| self.last.get(actor))
            .map(|attempt| attempt.task);
        let history = self.archive.iter().map(|(_, attempt)| attempt.task);
        pending.chain(history).collect()
    }
    /// Whether every currently unresolved attempt belongs to the caller's
    /// authority/session and is compatible with the current tasks. Attempts
    /// that fail this check must be isolated instead of restored as active.
    pub fn pending_compatible(&self, session: u64, grant: u64,
        current: impl Fn(TaskId, ActorId, u64) -> bool) -> bool
    {
        for &actor in self.unresolved.values() {
            let Some(attempt) = self.last.get(&actor) else { return false; };
            if actor.session != session || attempt.epoch != grant
                || !current(attempt.task, actor, attempt.revision)
            {
                return false;
            }
        }
        true
    }
    pub fn begin_frame(&mut self, now: Tick) {
        if self.audit.is_none_or(|a| now > a.tick) {
            self.audit = Some(FrameAudit {
                tick: now,
                ..Default::default()
            });
        }
    }
    pub fn audit(&self) -> Option<FrameAudit> {
        self.audit
    }
    fn note(&mut self, now: Tick, result: Submit) -> Submit {
        self.begin_frame(now);
        if let Some(a) = self.audit.as_mut().filter(|a| a.tick == now) {
            a.note(result);
        }
        result
    }
    fn archive_attempt(&mut self, actor: ActorId, attempt: Attempt<A>) {
        if self.archive.len() >= MAX_ARCHIVE_ATTEMPTS {
            self.archive.remove(0);
            self.archive_dropped = self.archive_dropped.saturating_add(1);
        }
        self.archive.push((actor, attempt));
    }
    fn archive_retiring(&mut self, keep: impl Fn(&ActorId, &Attempt<A>) -> bool) {
        let mut kept = BTreeMap::new();
        for (id, attempt) in std::mem::take(&mut self.last) {
            if keep(&id, &attempt) {
                kept.insert(id, attempt);
            } else {
                self.archive_attempt(id, attempt);
            }
        }
        self.last = kept;
    }
    pub fn prune(&mut self, now: Tick) {
        let unresolved: BTreeSet<ActorId> = self.unresolved.values().copied().collect();
        self.archive_retiring(|id, a| {
            unresolved.contains(id) || now.saturating_sub(a.tick) < 3600
        });
        self.tickets.retain(|ticket, actor| match actor {
            Some(actor) => self.last.get(&*actor).is_some_and(|a| a.native_ticket == Some(*ticket)),
            None => self.last.values().any(|a| a.native_ticket == Some(*ticket)),
        });
    }

    pub fn retain_unresolved(&mut self) {
        let unresolved: BTreeSet<ActorId> = self.unresolved.values().copied().collect();
        self.archive_retiring(|id, _| unresolved.contains(id));
        self.tickets.retain(|ticket, actor| match actor {
            Some(actor) => self.last.get(&*actor).is_some_and(|a| a.native_ticket == Some(*ticket)),
            None => self.last.values().any(|a| a.native_ticket == Some(*ticket)),
        });
    }

    pub fn pending(&self, scope: CommandScope) -> bool {
        self.unresolved.contains_key(&scope)
    }
    /// Inspection only: the domain must provide current native evidence
    /// before removing a retained irreversible attempt.
    pub(crate) fn pending_attempt(&self, scope: CommandScope) -> Option<&Attempt<A>> {
        self.unresolved.get(&scope).and_then(|id| self.last.get(id))
    }
    /// Identity of the retained native issuer, not a renewed L2 grant.
    pub(crate) fn pending_actor(&self, scope: CommandScope) -> Option<ActorId> {
        self.unresolved.get(&scope).copied()
    }
    fn recovery_pending_state(state: AttemptState) -> bool {
        !matches!(state, AttemptState::EffectObserved
            | AttemptState::ObjectiveLost | AttemptState::SubmitRejected)
    }
    /// Pure read-only view of active unresolved plus last pending attempts.
    /// Archived history is available separately via archived_recovery_attempts;
    /// neither method mutates or exposes private mutable state.
    pub fn recovery_attempts(&self) -> Vec<RecoveryAttemptView<A>> {
        let mut scopes: BTreeMap<ActorId, CommandScope> = BTreeMap::new();
        for (scope, actor) in &self.unresolved {
            scopes.entry(*actor).or_insert(*scope);
        }
        let mut views = Vec::new();
        for (actor, attempt) in &self.last {
            let unresolved = scopes.contains_key(actor);
            if !unresolved && !(attempt.submitted && Self::recovery_pending_state(attempt.state)) {
                continue;
            }
            views.push(RecoveryAttemptView {
                actor: *actor,
                attempt_id: attempt.id,
                task: attempt.task,
                revision: attempt.revision,
                domain: attempt.domain,
                action: attempt.action.clone(),
                scope: scopes.get(actor).copied(),
                ticket: attempt.native_ticket,
                epoch: attempt.epoch,
                tick: attempt.tick,
                state: attempt.state,
            });
        }
        views
    }
    /// Pure read-only view of archived attempts that still represent open or
    /// unconfirmed obligations (never completed effects/lost outcomes).
    pub fn archived_recovery_attempts(&self) -> Vec<RecoveryAttemptView<A>> {
        let mut views = Vec::new();
        for (actor, attempt) in &self.archive {
            if !attempt.submitted || !Self::recovery_pending_state(attempt.state) {
                continue;
            }
            views.push(RecoveryAttemptView {
                actor: *actor,
                attempt_id: attempt.id,
                task: attempt.task,
                revision: attempt.revision,
                domain: attempt.domain,
                action: attempt.action.clone(),
                scope: None,
                ticket: attempt.native_ticket,
                epoch: attempt.epoch,
                tick: attempt.tick,
                state: attempt.state,
            });
        }
        views
    }
    /// Controlled restore used only by validated recovery import. It inserts
    /// one exact pending attempt preserving task/revision/actor/action/domain/
    /// ticket/attempt_id/epoch/tick, always as Sent/unconfirmed (never as a
    /// success or dispatched effect), and rejects duplicates/conflicts without
    /// mutating this Gateway.
    pub fn restore_recovery_attempt(&mut self, view: RecoveryAttemptView<A>)
        -> Result<(), RecoveryAttemptError>
    {
        if view.attempt_id == 0 || view.actor.native <= 0 || view.actor.incarnation == 0 {
            return Err(RecoveryAttemptError::InvalidAttempt);
        }
        if self.last.contains_key(&view.actor)
            || self.unresolved.values().any(|actor| *actor == view.actor)
        {
            return Err(RecoveryAttemptError::ActorPending);
        }
        if self.last.values().any(|attempt| attempt.id == view.attempt_id)
            || self.archive.iter().any(|(_, attempt)| attempt.id == view.attempt_id)
        {
            return Err(RecoveryAttemptError::DuplicateAttemptId(view.attempt_id));
        }
        if let Some(scope) = view.scope
            && self.unresolved.contains_key(&scope)
        {
            return Err(RecoveryAttemptError::ScopePending);
        }
        if let Some(ticket) = view.ticket
            && (self.tickets.contains_key(&ticket)
                || self.last.values().any(|attempt| attempt.native_ticket == Some(ticket)))
        {
            return Err(RecoveryAttemptError::DuplicateTicket(ticket));
        }
        if let Some(scope) = view.scope {
            self.unresolved.insert(scope, view.actor);
        }
        if let Some(ticket) = view.ticket {
            self.tickets.insert(ticket, Some(view.actor));
        }
        self.sequence = self.sequence.max(view.attempt_id);
        let execution_protocol = if view.ticket.is_some() {
            ExecutionProtocol::Ticketed
        } else {
            ExecutionProtocol::TicketlessObserved
        };
        self.last.insert(view.actor, Attempt {
            state: AttemptState::Sent,
            id: view.attempt_id,
            task: view.task,
            revision: view.revision,
            domain: view.domain,
            action: view.action,
            tick: view.tick,
            epoch: view.epoch,
            submitted: true,
            execution_protocol,
            native_ticket: view.ticket,
            dispatch: None,
        });
        Ok(())
    }

    pub fn submit_guarded<G>(
        &mut self,
        scope: CommandScope,
        l2: &Coordinator<G>,
        auth: &Authority,
        now: Tick,
        proposal: Proposal<A>,
        sink: &mut impl CommandSink<A>,
    ) -> Submit {
        if self.audit.is_some_and(|a| now < a.tick) {
            return self.note(now, Submit::Denied);
        }
        if self.pending(scope) {
            return self.note(now, Submit::Deferred);
        }
        let actor = proposal.actor;
        let result = self.submit(l2, auth, now, proposal, sink);
        if result == Submit::Submitted {
            self.unresolved.insert(scope, actor);
        }
        result
    }

    /// Release only on a domain effect belonging to the exact pending action.
    /// Legacy callers that do not carry task revision/actor identity retain
    /// this entry point; runtime production/domain paths should use
    /// `effect_checked` so a reused numeric id or revised task cannot settle
    /// an unrelated attempt.
    pub fn effect(&mut self, scope: CommandScope, task: TaskId, action: &A, now: Tick) -> bool {
        self.effect_inner(scope, task, None, None, action, now, None)
    }

    /// Exact identity form: task, revision, actor and action must all match the
    /// still-pending guarded attempt. Late effects never release a resumed or
    /// replaced task, even if the numeric TaskId/action coincidentally match.
    /// Ticketed attempts require an exact fully-applied dispatch receipt;
    /// ticketless attempts are rejected here (no independent evidence exists).
    pub fn effect_checked(&mut self, scope: CommandScope, task: TaskId, revision: u64,
        actor: ActorId, action: &A, now: Tick) -> bool
    {
        self.effect_inner(scope, task, Some(revision), Some(actor), action, now, None)
    }
    /// Exact identity form for a protocol that genuinely has no receiver
    /// ticket, with explicit independent effect evidence: `observed_at` is
    /// the tick of the domain's already-validated current-world observation
    /// (e.g. exact native event + state transition, completed lane/pose/
    /// delivery witness). The witness must be strictly after submission and
    /// not in the future. A Ticketed attempt ignores the witness and still
    /// requires its exact fully-applied dispatch receipt; a missing ticket or
    /// any non-applied/partial/refused receipt can never settle here.
    pub fn effect_checked_observed(&mut self, scope: CommandScope, task: TaskId,
        revision: u64, actor: ActorId, action: &A, now: Tick, observed_at: Tick) -> bool
    {
        self.effect_inner(scope, task, Some(revision), Some(actor), action, now, Some(observed_at))
    }
    fn effect_inner(&mut self, scope: CommandScope, task: TaskId, revision: Option<u64>,
        actor: Option<ActorId>, action: &A, now: Tick, observed_at: Option<Tick>) -> bool
    {
        let Some(&owner) = self.unresolved.get(&scope) else { return false; };
        if actor.is_some_and(|expected| owner != expected) { return false; }
        let Some(attempt) = self.last.get_mut(&owner) else { return false; };
        if attempt.task != task || &attempt.action != action || now <= attempt.tick
            || revision.is_some_and(|r| attempt.revision != r)
        { return false; }
        let effect_verified = match attempt.execution_protocol {
            ExecutionProtocol::Ticketed => attempt.native_ticket.is_some()
                && attempt.dispatch.is_some_and(|r| r.fully_applied() && r.tick <= now),
            ExecutionProtocol::TicketlessObserved => attempt.native_ticket.is_none()
                && attempt.dispatch.is_none()
                && observed_at.is_some_and(|at| at > attempt.tick && at <= now),
        };
        if !effect_verified { return false; }
        attempt.state = AttemptState::EffectObserved;
        self.unresolved.remove(&scope);
        true
    }

    /// The domain has observed fresh evidence that the exact fully refused
    /// command did not change its guarded native lane. This is NOT an effect.
    pub(crate) fn settle_refused(&mut self, scope: CommandScope, task: TaskId,
        action: &A, now: Tick) -> bool
    {
        self.settle_refused_inner(scope, task, None, None, action, now)
    }
    pub(crate) fn settle_refused_checked(&mut self, scope: CommandScope, task: TaskId,
        revision: u64, actor: ActorId, action: &A, now: Tick) -> bool
    {
        self.settle_refused_inner(scope, task, Some(revision), Some(actor), action, now)
    }
    fn settle_refused_inner(&mut self, scope: CommandScope, task: TaskId,
        revision: Option<u64>, actor: Option<ActorId>, action: &A, now: Tick) -> bool
    {
        let Some(&owner) = self.unresolved.get(&scope) else { return false; };
        if actor.is_some_and(|expected| owner != expected) { return false; }
        let Some(a) = self.last.get_mut(&owner) else { return false; };
        if a.task != task || &a.action != action || now <= a.tick
            || revision.is_some_and(|r| a.revision != r)
            || !a.dispatch.is_some_and(|r| r.fully_refused() && r.requested == 1 && now >= r.tick)
        { return false; }
        a.state = AttemptState::NativeDispatchRefused;
        self.unresolved.remove(&scope);
        true
    }

    /// Retire an exact guarded attempt after a domain proves endpoint loss.
    /// The single receiver must already have drained; an incomplete dispatch
    /// and timeout are not permission to release an outstanding write.
    pub(crate) fn settle_lost(&mut self, scope: CommandScope, task: TaskId,
        action: &A, now: Tick) -> bool
    {
        self.settle_lost_inner(scope, task, None, None, action, now)
    }
    pub(crate) fn settle_lost_checked(&mut self, scope: CommandScope, task: TaskId,
        revision: u64, actor: ActorId, action: &A, now: Tick) -> bool
    {
        self.settle_lost_inner(scope, task, Some(revision), Some(actor), action, now)
    }
    fn settle_lost_inner(&mut self, scope: CommandScope, task: TaskId,
        revision: Option<u64>, actor: Option<ActorId>, action: &A, now: Tick) -> bool
    {
        let Some(&owner) = self.unresolved.get(&scope) else { return false; };
        if actor.is_some_and(|expected| owner != expected) { return false; }
        let Some(a) = self.last.get_mut(&owner) else { return false; };
        if a.task != task || &a.action != action || now <= a.tick
            || revision.is_some_and(|r| a.revision != r)
            || !a.dispatch.is_some_and(|r| r.requested == 1 && r.tick <= now
                && (r.fully_applied() || r.fully_refused()))
        { return false; }
        a.state = AttemptState::ObjectiveLost;
        self.unresolved.remove(&scope);
        true
    }

    /// Observe the exact native intent of a reversible order. This is not
    /// task completion or causality, and cannot release guarded obligations.
    pub fn observe_reversible(&mut self, actor: ActorId, task: TaskId, revision: u64,
        action: &A, now: Tick) -> bool {
        if self.unresolved.values().any(|a| *a == actor) { return false; }
        self.observe_reversible_matching(actor, task, revision, now, |candidate| candidate == action)
    }

    /// A reversible confirmation can observe the resulting intent rather
    /// than the synthetic order that reached the move controller. It must
    /// still name the exact current actor, task and task revision, and stay
    /// after submission. Non-idempotent attempts are never released here.
    pub fn observe_reversible_matching(
        &mut self,
        actor: ActorId,
        task: TaskId,
        revision: u64,
        now: Tick,
        matches: impl Fn(&A) -> bool,
    ) -> bool {
        if self.unresolved.values().any(|a| *a == actor) { return false; }
        let Some(attempt) = self.last.get_mut(&actor) else { return false; };
        if !attempt.submitted || attempt.task != task || attempt.revision != revision
            || !matches(&attempt.action) || now <= attempt.tick { return false; }
        // A known non-applied dispatch receipt must not be overridden by a
        // later reversible-intent observation either.
        if attempt.dispatch.is_some_and(|r| !r.fully_applied()) { return false; }
        attempt.state = AttemptState::EffectObserved;
        true
    }

    pub fn time_out(&mut self, scope: CommandScope) {
        if let Some(attempt) = self
            .unresolved
            .get(&scope)
            .and_then(|id| self.last.get_mut(id))
        {
            attempt.state = AttemptState::TimedOutUnknown;
        }
    }

    /// Explicit timeout release for a shared scope: mark the pending attempt
    /// TimedOutUnknown, move it to the bounded history archive (preserving
    /// exact actor/task/action/ticket identity), and clear active unresolved
    /// so a later, newly authorized attempt may use the scope. Historical
    /// attempts remain non-settleable: their ticket is removed from the active
    /// lookup and late receipts never touch a later attempt in `last`.
    /// Other scopes/actors are untouched. Returns true when a pending entry
    /// for `scope` was released.
    pub fn retire_timeout(&mut self, scope: CommandScope) -> bool {
        let Some(owner) = self.unresolved.remove(&scope) else { return false; };
        // Never touch an actor's `last` attempt while another scope still
        // holds it unresolved (defensive isolation for other scopes).
        if self.unresolved.values().any(|actor| *actor == owner) {
            return true;
        }
        let Some(mut attempt) = self.last.remove(&owner) else { return true; };
        attempt.state = AttemptState::TimedOutUnknown;
        if let Some(ticket) = attempt.native_ticket
            && self.tickets.get(&ticket) == Some(&Some(owner))
        {
            self.tickets.remove(&ticket);
        }
        self.archive_attempt(owner, attempt);
        true
    }

    /// Correlate exact native command-drain evidence to one still-retained
    /// attempt. This never releases a guarded scope, completes a task or
    /// invents a refusal reason. Duplicates and late superseded tokens no-op.
    pub fn dispatch_receipt(&mut self, receipt: NativeDispatchReceipt)
        -> Option<(ActorId, u64, A)>
    {
        let actor = self.tickets.get(&receipt.ticket).copied().flatten()?;
        let attempt = self.last.get_mut(&actor)?;
        if !attempt.submitted || attempt.native_ticket != Some(receipt.ticket)
            || receipt.tick <= attempt.tick || attempt.dispatch.is_some()
            || receipt.requested == 0
            || receipt.product_entity.is_some_and(|id| id <= 0
                || receipt.requested != 1 || !receipt.fully_applied())
            || (receipt.state != NativeDispatchState::ReceiverResults
                && (receipt.applied != 0 || receipt.refused != 0))
            || (receipt.state == NativeDispatchState::ReceiverResults
                && receipt.applied == 0 && receipt.refused == 0)
        {
            return None;
        }
        attempt.dispatch = Some(receipt);
        // A delayed report must not regress already witnessed effects.
        if !matches!(attempt.state, AttemptState::EffectObserved | AttemptState::ObjectiveLost) {
            attempt.state = if receipt.fully_applied() {
                AttemptState::NativeAcceptedHint
            } else if receipt.fully_refused() {
                AttemptState::NativeDispatchRefused
            } else {
                AttemptState::NativeDispatchIncomplete
            };
        }
        Some((actor, attempt.id, attempt.action.clone()))
    }

    /// Pure (non-mutating) candidate enumeration for an exact dispatch ticket.
    /// Mirrors dispatch_receipt's validation rules; callers collect active and
    /// detached contexts first and settle only the uniquely attributed owner.
    pub fn dispatch_candidates(&self, receipt: NativeDispatchReceipt)
        -> ReceiptCandidates<A>
    {
        let mut result = ReceiptCandidates::default();
        let Some(actor) = self.tickets.get(&receipt.ticket).copied().flatten() else {
            return result;
        };
        let Some(attempt) = self.last.get(&actor) else { return result; };
        if !attempt.submitted || attempt.native_ticket != Some(receipt.ticket)
            || receipt.tick <= attempt.tick || attempt.dispatch.is_some()
            || receipt.requested == 0
            || receipt.product_entity.is_some_and(|id| id <= 0
                || receipt.requested != 1 || !receipt.fully_applied())
            || (receipt.state != NativeDispatchState::ReceiverResults
                && (receipt.applied != 0 || receipt.refused != 0))
            || (receipt.state == NativeDispatchState::ReceiverResults
                && receipt.applied == 0 && receipt.refused == 0)
        {
            return result;
        }
        result.attributable.push(ReceiptCandidate {
            actor,
            attempt_id: attempt.id,
            task: attempt.task,
            revision: attempt.revision,
            action: attempt.action.clone(),
            origin: self.origin(),
            detached: false,
        });
        result
    }

    /// Pure (non-mutating) candidate enumeration for receipt attribution.
    /// Mirrors the active Gateway's receipt rules so a caller can collect
    /// active plus all detached/history contexts first and only then settle a
    /// uniquely attributed candidate. `blockers` counts matching pending/Sent
    /// asks (including ticketed/out-of-window ones) for issuer-less hints.
    pub fn receipt_candidates(
        &self,
        house: Option<i64>,
        receipt: NativeReceipt,
        matches: impl Fn(ActorId, &A, NativeReceipt) -> bool,
    ) -> ReceiptCandidates<A> {
        let mut result = ReceiptCandidates::default();
        if receipt.command_id == 0 {
            let mut unresolved_actors = BTreeSet::new();
            for &actor in self.unresolved.values() {
                unresolved_actors.insert(actor);
                if house.is_some_and(|h| actor.native != h) { continue; }
                let Some(attempt) = self.last.get(&actor) else { continue; };
                if matches(actor, &attempt.action, receipt) {
                    result.blockers = result.blockers.saturating_add(1);
                }
            }
            for (actor, attempt) in &self.last {
                if unresolved_actors.contains(actor) || attempt.state != AttemptState::Sent {
                    continue;
                }
                if house.is_some_and(|h| actor.native != h) { continue; }
                if matches(*actor, &attempt.action, receipt) {
                    result.blockers = result.blockers.saturating_add(1);
                }
            }
        }
        for (actor, attempt) in &self.last {
            if house.is_some_and(|h| actor.native != h)
                || attempt.state != AttemptState::Sent
                || attempt.native_ticket.is_some()
                || receipt.tick < attempt.tick
                || receipt.tick - attempt.tick > 120
                || receipt.command_id != 0 && attempt.id != receipt.command_id
            { continue; }
            if matches(*actor, &attempt.action, receipt) {
                result.attributable.push(ReceiptCandidate {
                    actor: *actor,
                    attempt_id: attempt.id,
                    task: attempt.task,
                    revision: attempt.revision,
                    action: attempt.action.clone(),
                    origin: self.origin(),
                    detached: false,
                });
            }
        }
        result
    }

    pub fn receipt(
        &mut self,
        receipt: NativeReceipt,
        matches: impl Fn(ActorId, &A, NativeReceipt) -> bool,
    ) -> bool {
        self.receipt_matching(receipt, |actor, action, event| matches(actor, action, event).then_some(())).is_some()
    }
    /// Select from all live attempts using only the house returned by the
    /// native event. Returns the terminal-state hint, even for non-Train
    /// actions, and the matched action so its domain can account for it.
    pub fn receipt_matching<O>(
        &mut self,
        receipt: NativeReceipt,
        matches: impl Fn(ActorId, &A, NativeReceipt) -> Option<O>,
    ) -> Option<(bool, O)> {
        let result = self.receipt_filter(None, receipt, matches)?;
        Some(result)
    }
    pub fn receipt_matching_house<O>(
        &mut self,
        house: i64,
        receipt: NativeReceipt,
        matches: impl Fn(ActorId, &A, NativeReceipt) -> Option<O>,
    ) -> Option<(bool, O)> {
        self.receipt_filter(Some(house), receipt, matches)
    }
    fn receipt_filter<O>(
        &mut self,
        house: Option<i64>,
        receipt: NativeReceipt,
        matches: impl Fn(ActorId, &A, NativeReceipt) -> Option<O>,
    ) -> Option<(bool, O)> {
        // Issuer-less hints (command_id == 0, e.g. ORDER_REFUSED) are only
        // accepted when exactly one pending attempt carries the signature.
        // Count all pending attempts, including ticketed ones (never matched
        // heuristically), old/out-of-window holds and multiple scopes for the
        // same actor: any second same-signature pending makes the hint
        // ambiguous and must be ignored. Exact command_id receipts keep the
        // precise path below unchanged.
        if receipt.command_id == 0 {
            let mut pending = 0usize;
            let mut unresolved_actors = BTreeSet::new();
            for &actor in self.unresolved.values() {
                unresolved_actors.insert(actor);
                if house.is_some_and(|h| actor.native != h) { continue; }
                let Some(attempt) = self.last.get(&actor) else { continue; };
                if matches(actor, &attempt.action, receipt).is_some() {
                    pending = pending.saturating_add(1);
                }
            }
            for (actor, attempt) in &self.last {
                if unresolved_actors.contains(actor) || attempt.state != AttemptState::Sent {
                    continue;
                }
                if house.is_some_and(|h| actor.native != h) { continue; }
                if matches(*actor, &attempt.action, receipt).is_some() {
                    pending = pending.saturating_add(1);
                }
            }
            if pending > 1 { return None; }
        }
        let mut candidates = Vec::new();
        for (actor, attempt) in &self.last {
            if house.is_some_and(|h| actor.native != h)
                || attempt.state != AttemptState::Sent
                // A correlated attempt is never attributed by a generic
                // actor/command hint, even if only one candidate exists.
                || attempt.native_ticket.is_some()
                || receipt.tick < attempt.tick
                || receipt.tick - attempt.tick > 120
                || receipt.command_id != 0 && attempt.id != receipt.command_id
            { continue; }
            if let Some(output) = matches(*actor, &attempt.action, receipt) {
                candidates.push((*actor, output));
            }
        }
        let [(actor, _output)] = candidates.as_slice() else { return None; };
        let attempt = self.last.get_mut(actor)?;
        if attempt.state != AttemptState::Sent { return None; }
        attempt.state = match receipt.result {
            Ok(()) => AttemptState::NativeAcceptedHint,
            Err(reason) => AttemptState::NativeRefusedHint(reason),
        };
        Some((true, candidates.pop()?.1))
    }
    /// The exact current sent token if a native adapter reports a terminal
    /// command result. Do not infer the current order from issuer identity.
    pub fn last(&self, actor: ActorId) -> Option<&Attempt<A>> {
        self.last.get(&actor)
    }
    /// Whether an accepted attempt for this exact task is still tracked in
    /// the active/last map (rule invalidation keeps submitted obligations for
    /// settlement while cancelling unsubmitted cached plans).
    pub fn has_submitted_task(&self, task: TaskId) -> bool {
        self.last.values().any(|a| a.submitted && a.task == task)
    }
    pub fn submit<G>(
        &mut self,
        l2: &Coordinator<G>,
        auth: &Authority,
        now: Tick,
        p: Proposal<A>,
        sink: &mut impl CommandSink<A>,
    ) -> Submit {
        let result = self.submit_impl(l2, auth, now, p, sink, false);
        self.note(now, result)
    }
    /// Explicit retry of an idempotent action after positive current host
    /// observation that its native intent is no longer in effect. The domain
    /// caller must never use this path for a non-idempotent production order.
    pub(crate) fn retry_idempotent<G>(
        &mut self,
        l2: &Coordinator<G>,
        auth: &Authority,
        now: Tick,
        p: Proposal<A>,
        sink: &mut impl CommandSink<A>,
    ) -> Submit {
        let result = self.submit_impl(l2, auth, now, p, sink, true);
        self.note(now, result)
    }
    fn submit_impl<G>(
        &mut self,
        l2: &Coordinator<G>,
        auth: &Authority,
        now: Tick,
        p: Proposal<A>,
        sink: &mut impl CommandSink<A>,
        retry: bool,
    ) -> Submit {
        // A delayed proposal may name a different actor with no debounce
        // history. Reject it using the Gateway's monotonic frame boundary.
        if self.audit.is_some_and(|a|now<a.tick) {
            return Submit::Denied;
        }
        if !l2.permits_revision(p.task, p.revision, p.actor, p.domain, auth, now) {
            return Submit::Denied;
        }
        if self.unresolved.iter().any(|(scope,actor)| *actor==p.actor
            || actor.native==p.actor.native && matches!(scope,
                CommandScope::Deployment(_)|CommandScope::SpecialistTransport|
                CommandScope::SpecialistCapture|CommandScope::SpecialistRepair|
                CommandScope::SpecialistSpy|CommandScope::SpecialistGarrison|CommandScope::SpecialistConvoy|CommandScope::HospitalService|CommandScope::VehicleRepair|CommandScope::InfantryPose(_))) {
            return Submit::Deferred;
        }
        if let Some(last) = self.last.get(&p.actor) {
            if last.submitted
                && last.task == p.task
                && last.revision == p.revision
                && last.action == p.action
                && !retry
            {
                return Submit::Duplicate;
            }
            if now.saturating_sub(last.tick)
                < if last.submitted {
                    self.min_interval
                } else {
                    self.min_interval.max(30)
                }
            {
                return Submit::Deferred;
            }
        }
        self.sequence = self.sequence.saturating_add(1);
        let declared_protocol = sink.execution_protocol();
        let (accepted, ticket) = sink.submit_with_ticket(p.actor, &p.action);
        let native_ticket = if accepted { ticket } else { None };
        // A returned ticket binds the attempt to the Ticketed protocol even if
        // a sink misdeclared the default; absence of a ticket never upgrades a
        // Ticketed sink to a ticketless one.
        let execution_protocol = if native_ticket.is_some() {
            ExecutionProtocol::Ticketed
        } else {
            declared_protocol
        };
        let old = self.last.get(&p.actor).and_then(|a| a.native_ticket);
        if let Some(old) = old
            && Some(old) != native_ticket && self.tickets.get(&old) == Some(&Some(p.actor))
        {
            self.tickets.remove(&old);
        }
        if let Some(ticket) = native_ticket {
            // A conforming source never reuses a ticket. On conflict keep
            // an ambiguous tombstone until no matching attempt remains.
            self.tickets.entry(ticket).and_modify(|actor| *actor = None)
                .or_insert(Some(p.actor));
        }
        self.last.insert(
            p.actor,
            Attempt {
                id: self.sequence,
                state: if accepted {
                    AttemptState::Sent
                } else {
                    AttemptState::SubmitRejected
                },
                task: p.task,
                revision: p.revision,
                domain: p.domain,
                action: p.action,
                tick: now,
                epoch: auth.epoch,
                submitted: accepted,
                execution_protocol,
                native_ticket,
                dispatch: None,
            },
        );
        if accepted {
            Submit::Submitted
        } else {
            Submit::Rejected
        }
    }
}

#[cfg(test)]
mod round21_identity_tests {
    use super::*;
    use super::super::{TaskSpec, task_namespace, EndReason};
    #[derive(Default)]
    struct Sink(u32);
    impl CommandSink<i32> for Sink {
        fn submit(&mut self, _: ActorId, _: &i32) -> bool { self.0 += 1; true }
    }
    fn actor(session: u64, native: i64) -> ActorId {
        ActorId { session, native, incarnation: 1 }
    }
    fn authority(a: ActorId) -> Authority {
        Authority { epoch: 1, allowed: [(a, Domain::Production)].into() }
    }
    fn assign(c: &mut Coordinator<i32>, a: ActorId, au: &Authority) -> TaskId {
        c.assign(TaskSpec { actor: a, domain: Domain::Production, goal: 77, claims: vec![],
            deadline: 100, no_progress_limit: 50 }, au, 1).unwrap()
    }
    #[test]
    fn checked_effect_requires_exact_actor_revision_and_action() {
        let a = actor(1, 20);
        let b = ActorId { incarnation: 2, ..a };
        let au = authority(a);
        let mut c: Coordinator<i32> = Coordinator::default();
        let id = assign(&mut c, a, &au);
        let mut gate = Gateway::new(1);
        let mut sink = Sink::default();
        let scope = CommandScope::Vehicle;
        let p = Proposal { actor: a, task: id, revision: 1, domain: Domain::Production, action: 77 };
        assert_eq!(gate.submit_guarded(scope, &c, &au, 1, p, &mut sink), Submit::Submitted);
        assert!(!gate.effect_checked(scope, id, 1, b, &77, 2));
        assert!(!gate.effect_checked(scope, id, 2, a, &77, 2));
        assert!(!gate.effect_checked(scope, id, 1, a, &78, 2));
        assert!(!gate.effect_checked(scope, id, 1, a, &77, 1));
        assert!(gate.pending(scope));
        assert!(gate.effect_checked_observed(scope, id, 1, a, &77, 3, 2));
        assert!(!gate.pending(scope));
        assert_eq!(gate.last(a).unwrap().state, AttemptState::EffectObserved);
    }
    #[test]
    fn distinct_namespace_id_cannot_release_another_incarnations_attempt() {
        let a = actor(1, 20);
        let au = authority(a);
        let ns_old = task_namespace(1, 1, 1);
        let ns_new = task_namespace(2, 2, 1);
        assert_ne!(ns_old, ns_new);
        let mut old: Coordinator<i32> = Coordinator::with_namespace(ns_old);
        let mut new: Coordinator<i32> = Coordinator::with_namespace(ns_new);
        let old_id = assign(&mut old, a, &au);
        let new_id = assign(&mut new, a, &au);
        assert_ne!(old_id, new_id);
        let mut gate = Gateway::new(1);
        let mut sink = Sink::default();
        let scope = CommandScope::Building;
        let p = Proposal { actor: a, task: old_id, revision: 1, domain: Domain::Production, action: 77 };
        assert_eq!(gate.submit_guarded(scope, &old, &au, 1, p, &mut sink), Submit::Submitted);
        assert!(!gate.effect_checked(scope, new_id, 1, a, &77, 5));
        assert!(gate.pending(scope));
        assert_eq!(gate.last(a).unwrap().state, AttemptState::Sent);
        assert!(gate.effect_checked_observed(scope, old_id, 1, a, &77, 6, 5));
        assert!(!gate.effect_checked_observed(scope, old_id, 1, a, &77, 6, 1));
        assert!(!gate.pending(scope));
    }
    #[test]
    fn resumed_task_revision_cannot_claim_the_previous_attempts_effect() {
        let a = actor(1, 21);
        let au = authority(a);
        let mut c: Coordinator<i32> = Coordinator::default();
        let id = assign(&mut c, a, &au);
        let mut gate = Gateway::new(1);
        let mut sink = Sink::default();
        let scope = CommandScope::Vehicle;
        let p = Proposal { actor: a, task: id, revision: 1, domain: Domain::Production, action: 77 };
        assert_eq!(gate.submit_guarded(scope, &c, &au, 1, p, &mut sink), Submit::Submitted);
        c.pause_at(id, EndReason::Deadline, 2);
        assert_eq!(c.resume(id, 100, &std::collections::BTreeSet::new(), &au, 3), Ok(2));
        assert!(!gate.effect_checked(scope, id, 2, a, &77, 4));
        assert!(gate.pending(scope));
    }
    #[test]
    fn archive_is_bounded_and_drops_oldest_history_with_explicit_count() {
        let mut c: Coordinator<i32> = Coordinator::default();
        let mut gate = Gateway::new(1);
        let mut sink = Sink::default();
        let total = MAX_ARCHIVE_ATTEMPTS + 44;
        for n in 0..total {
            let a = actor(1, 100 + n as i64);
            let au = authority(a);
            let id = assign(&mut c, a, &au);
            let p = Proposal { actor: a, task: id, revision: 1,
                domain: Domain::Production, action: 77 };
            assert_eq!(gate.submit(&c, &au, 1, p, &mut sink), Submit::Submitted);
        }
        gate.retain_unresolved();
        assert_eq!(gate.archive_len(), MAX_ARCHIVE_ATTEMPTS);
        assert_eq!(gate.archive_dropped(), 44);
        assert_eq!(gate.history_len(), MAX_ARCHIVE_ATTEMPTS);
        assert_eq!(gate.archived().len(), MAX_ARCHIVE_ATTEMPTS);
        assert_eq!(gate.archived_state(actor(1, 100)), None,
            "oldest archived attempt evicted first");
        assert_eq!(gate.archived_state(actor(1, 100 + total as i64 - 1)),
            Some(AttemptState::Sent), "newest history retained");
    }
    struct TicketSink(NativeTicket);
    impl CommandSink<i32> for TicketSink {
        fn submit(&mut self, _: ActorId, _: &i32) -> bool { panic!("ticket required") }
        fn submit_with_ticket(&mut self, _: ActorId, _: &i32)
            -> (bool, Option<NativeTicket>) { (true, Some(self.0)) }
    }
    #[test]
    fn effect_checked_requires_fully_applied_dispatch_when_receipt_present() {
        let a = actor(1, 30);
        let au = authority(a);
        let scope = CommandScope::Vehicle;
        let action = 77_i32;
        let ticket = NativeTicket { owner: 42, key: 1_u64 << 32 };
        for (state, requested, applied, refused, allow) in [
            (NativeDispatchState::ReceiverResults, 1, 0, 1, false),
            (NativeDispatchState::NotDispatched, 1, 0, 0, false),
            (NativeDispatchState::Cancelled, 1, 0, 0, false),
            (NativeDispatchState::ReceiverResults, 2, 1, 1, false),
            (NativeDispatchState::ReceiverResults, 1, 1, 0, true),
        ] {
            let mut c: Coordinator<i32> = Coordinator::default();
            let id = assign(&mut c, a, &au);
            let mut gate = Gateway::new(1);
            let mut sink = TicketSink(ticket);
            let p = Proposal { actor: a, task: id, revision: 1,
                domain: Domain::Production, action };
            assert_eq!(gate.submit_guarded(scope, &c, &au, 1, p, &mut sink), Submit::Submitted);
            let receipt = NativeDispatchReceipt { ticket, tick: 2, state, requested,
                applied, refused, product_entity: None };
            // Missing dispatch receipt is not fully applied: strict effect and
            // legacy entry fail, and an observed witness cannot bypass a
            // ticketed protocol.
            assert!(!gate.effect_checked(scope, id, 1, a, &action, 3));
            assert!(!gate.effect_checked_observed(scope, id, 1, a, &action, 3, 3));
            assert!(gate.dispatch_receipt(receipt).is_some());
            assert_eq!(gate.effect_checked(scope, id, 1, a, &action, 3), allow,
                "state={state:?} applied={applied} refused={refused}");
            assert_eq!(gate.pending(scope), !allow);
            assert_eq!(gate.last(a).unwrap().state == AttemptState::EffectObserved, allow);
        }
        // Ticketless protocol: dispatch == None no longer allows plain
        // effect_checked/legacy effect; only explicit independent observation
        // evidence at a tick after submission can settle it.
        let mut c: Coordinator<i32> = Coordinator::default();
        let id = assign(&mut c, a, &au);
        let mut gate = Gateway::new(1);
        let mut sink = Sink::default();
        let p = Proposal { actor: a, task: id, revision: 1,
            domain: Domain::Production, action };
        assert_eq!(gate.submit_guarded(scope, &c, &au, 1, p, &mut sink), Submit::Submitted);
        assert_eq!(gate.last(a).unwrap().execution_protocol, ExecutionProtocol::TicketlessObserved);
        assert!(!gate.effect(scope, id, &action, 3));
        assert!(!gate.effect_checked(scope, id, 1, a, &action, 3));
        assert!(!gate.effect_checked_observed(scope, id, 1, a, &action, 3, 1));
        assert!(!gate.effect_checked_observed(scope, id, 1, a, &action, 3, 4));
        assert!(gate.pending(scope));
        assert!(gate.effect_checked_observed(scope, id, 1, a, &action, 3, 3));
        assert!(!gate.pending(scope));
    }
    #[test]
    fn retire_timeout_archives_exact_attempt_releases_scope_and_isolates_old_ticket() {
        let a = actor(1, 40);
        let b = actor(1, 41);
        let au = Authority { epoch: 1, allowed: [(a, Domain::Production), (b, Domain::Production)].into() };
        let mut c: Coordinator<i32> = Coordinator::default();
        let mut gate = Gateway::new(1);
        let scope = CommandScope::StrategicAbility;
        let other = CommandScope::Vehicle;
        let old_id = assign(&mut c, a, &au);
        let other_id = assign(&mut c, b, &au);
        let old_ticket = NativeTicket { owner: 42, key: 11_u64 << 32 };
        let other_ticket = NativeTicket { owner: 42, key: 12_u64 << 32 };
        let new_ticket = NativeTicket { owner: 42, key: 13_u64 << 32 };
        assert_eq!(gate.submit_guarded(scope, &c, &au, 1, Proposal { actor: a, task: old_id,
            revision: 1, domain: Domain::Production, action: 77 },
            &mut TicketSink(old_ticket)), Submit::Submitted);
        assert_eq!(gate.submit_guarded(other, &c, &au, 1, Proposal { actor: b, task: other_id,
            revision: 1, domain: Domain::Production, action: 77 },
            &mut TicketSink(other_ticket)), Submit::Submitted);
        assert!(gate.retire_timeout(scope));
        assert!(!gate.pending(scope));
        assert!(gate.pending(other), "other scope remains pending");
        assert!(gate.last(a).is_none());
        assert_eq!(gate.archived_state(a), Some(AttemptState::TimedOutUnknown));
        assert_eq!(gate.last(b).unwrap().state, AttemptState::Sent);
        assert!(!gate.retire_timeout(scope), "second retire is a no-op");
        let old_receipt = NativeDispatchReceipt { ticket: old_ticket, tick: 2,
            state: NativeDispatchState::ReceiverResults, requested: 1, applied: 1,
            refused: 0, product_entity: None };
        assert!(gate.dispatch_receipt(old_receipt).is_none());
        // Newly authorized attempt for the same actor/shared scope is accepted.
        c.cancel_at(old_id, 2);
        let new_action = 78_i32;
        let new_id = c.assign(TaskSpec { actor: a, domain: Domain::Production,
            goal: new_action, claims: vec![], deadline: 100, no_progress_limit: 50 },
            &au, 3).unwrap();
        assert_eq!(gate.submit_guarded(scope, &c, &au, 4, Proposal { actor: a, task: new_id,
            revision: 1, domain: Domain::Production, action: new_action },
            &mut TicketSink(new_ticket)), Submit::Submitted);
        assert!(gate.pending(scope));
        assert_eq!(gate.last(a).unwrap().state, AttemptState::Sent);
        assert!(gate.dispatch_receipt(old_receipt).is_none(),
            "old ticket cannot credit a new attempt");
        assert_eq!(gate.last(a).unwrap().state, AttemptState::Sent);
        assert!(gate.pending(scope));
        let new_receipt = NativeDispatchReceipt { ticket: new_ticket, tick: 5,
            state: NativeDispatchState::ReceiverResults, requested: 1, applied: 1,
            refused: 0, product_entity: None };
        assert!(gate.dispatch_receipt(new_receipt).is_some());
        assert_eq!(gate.last(a).unwrap().state, AttemptState::NativeAcceptedHint);
        assert_eq!(gate.archived_state(a), Some(AttemptState::TimedOutUnknown));
        assert!(!gate.effect_checked(scope, old_id, 1, a, &77, 6));
        assert!(gate.effect_checked(scope, new_id, 1, a, &new_action, 6));
    }
    struct MissingTicketSink;
    impl CommandSink<i32> for MissingTicketSink {
        fn execution_protocol(&self) -> ExecutionProtocol { ExecutionProtocol::Ticketed }
        fn submit(&mut self, _: ActorId, _: &i32) -> bool { true }
        fn submit_with_ticket(&mut self, _: ActorId, _: &i32)
            -> (bool, Option<NativeTicket>) { (true, None) }
    }
    #[test]
    fn missing_ticket_non_applied_and_timeout_never_settle_effect() {
        let a = actor(1, 50);
        let au = authority(a);
        let scope = CommandScope::StrategicAbility;
        let action = 77_i32;
        let mut c: Coordinator<i32> = Coordinator::default();
        let id = assign(&mut c, a, &au);
        // A Ticketed sink that accepts without returning its required ticket
        // fails closed for every effect path (including observed witness).
        let mut gate = Gateway::new(1);
        let p = Proposal { actor: a, task: id, revision: 1,
            domain: Domain::Production, action };
        assert_eq!(gate.submit_guarded(scope, &c, &au, 1, p, &mut MissingTicketSink),
            Submit::Submitted);
        assert_eq!(gate.last(a).unwrap().execution_protocol, ExecutionProtocol::Ticketed);
        assert!(!gate.effect_checked(scope, id, 1, a, &action, 3));
        assert!(!gate.effect_checked_observed(scope, id, 1, a, &action, 3, 3));
        assert!(!gate.effect(scope, id, &action, 3));
        assert!(gate.pending(scope));
        // Timeout release archives the missing-receipt attempt; it cannot be
        // mistaken for a successful effect or block a new authorized attempt.
        assert!(gate.retire_timeout(scope));
        assert_eq!(gate.archived_state(a), Some(AttemptState::TimedOutUnknown));
        assert!(!gate.pending(scope));
        // Fully refused / partial / not-dispatched ticketed receipts: effects
        // are denied; refused settles only via exact refused path; partial or
        // unknown cannot settle via refused/lost and remains pending.
        let ticket = NativeTicket { owner: 42, key: 21_u64 << 32 };
        for (state, requested, applied, refused, can_refuse, can_lost) in [
            (NativeDispatchState::ReceiverResults, 1, 0, 1, true, false),
            (NativeDispatchState::ReceiverResults, 2, 1, 1, false, false),
            (NativeDispatchState::NotDispatched, 1, 0, 0, false, false),
            (NativeDispatchState::Cancelled, 1, 0, 0, false, false),
        ] {
            let mut c: Coordinator<i32> = Coordinator::default();
            let id = assign(&mut c, a, &au);
            let mut gate = Gateway::new(1);
            assert_eq!(gate.submit_guarded(scope, &c, &au, 1,
                Proposal { actor: a, task: id, revision: 1,
                    domain: Domain::Production, action },
                &mut TicketSink(ticket)), Submit::Submitted);
            let receipt = NativeDispatchReceipt { ticket, tick: 2, state,
                requested, applied, refused, product_entity: None };
            assert!(gate.dispatch_receipt(receipt).is_some());
            assert!(!gate.effect_checked(scope, id, 1, a, &action, 3));
            assert!(!gate.effect_checked_observed(scope, id, 1, a, &action, 3, 3));
            assert!(!gate.effect(scope, id, &action, 3));
            assert_eq!(gate.settle_refused_checked(scope, id, 1, a, &action, 3), can_refuse);
            assert_eq!(gate.settle_lost_checked(scope, id, 1, a, &action, 3), can_lost);
            assert_eq!(gate.pending(scope), !can_refuse);
            assert_ne!(gate.last(a).unwrap().state, AttemptState::EffectObserved);
        }
    }

    #[test]
    fn receipt_candidates_are_pure_and_require_unique_provenance() {
        let a = actor(1, 70);
        let b = actor(1, 71);
        let au = Authority { epoch: 1, allowed: [(a, Domain::Production), (b, Domain::Production)].into() };
        let mut c: Coordinator<i32> = Coordinator::default();
        let id_a = assign(&mut c, a, &au);
        let id_b = assign(&mut c, b, &au);
        let origin = GatewayOrigin { session: 1, grant: 1, started: 1, namespace: 0 };
        let mut gate = Gateway::new(1);
        gate.set_origin(origin);
        let mut sink = Sink::default();
        assert_eq!(gate.submit_guarded(CommandScope::StrategicAbility, &c, &au, 1,
            Proposal { actor: a, task: id_a, revision: 1, domain: Domain::Production, action: 77 },
            &mut sink), Submit::Submitted);
        assert_eq!(gate.submit_guarded(CommandScope::Vehicle, &c, &au, 1,
            Proposal { actor: b, task: id_b, revision: 1, domain: Domain::Production, action: 77 },
            &mut sink), Submit::Submitted);
        let hint = NativeReceipt { command_id: 0, tick: 2, subject: 0, code: 9, other: 0,
            cell: 0, type_id: 77, result: Ok(()) };
        let matches = |_: ActorId, action: &i32, _: NativeReceipt| *action == 77;
        let candidates = gate.receipt_candidates(None, hint, matches);
        assert_eq!(candidates.blockers, 2);
        assert_eq!(candidates.attributable.len(), 2);
        assert!(candidates.attributable.iter().all(|x|
            x.origin == Some(origin) && !x.detached && x.action == 77));
        assert!(candidates.clone().unique(hint).is_none(), "two active matches are ambiguous");
        assert!(gate.pending(CommandScope::StrategicAbility));
        assert!(gate.pending(CommandScope::Vehicle));
        assert_eq!(gate.last(a).unwrap().state, AttemptState::Sent);
        assert_eq!(gate.last(b).unwrap().state, AttemptState::Sent);
        let a_id = gate.last(a).unwrap().id;
        let exact = NativeReceipt { command_id: a_id, ..hint };
        let exact_c = gate.receipt_candidates(None, exact, matches);
        assert_eq!(exact_c.attributable.len(), 1);
        assert_eq!(exact_c.attributable[0].actor, a);
        let chosen = exact_c.clone().unique(exact).expect("unique exact");
        assert_eq!(chosen.attempt_id, a_id);
        assert!(gate.pending(CommandScope::StrategicAbility));
        // Exact active-origin preference over a detached candidate with the
        // same numeric command id; issuer-less hint never uses that preference.
        let mut mixed = exact_c.clone();
        mixed.blockers = 2;
        mixed.attributable.push(ReceiptCandidate {
            actor: b, attempt_id: a_id, task: id_b, revision: 1, action: 77,
            origin: Some(GatewayOrigin { session: 0, grant: 0, started: 0, namespace: 0 }),
            detached: true,
        });
        let active = mixed.clone().unique(exact).expect("active exact preferred");
        assert_eq!(active.actor, a);
        assert!(!active.detached);
        assert!(mixed.unique(hint).is_none(), "issuer-less hint rejects cross-context ambiguity");
        // Pure dispatch ticket candidates: no mutation until settlement.
        let ticket = NativeTicket { owner: 42, key: 5_u64 << 32 };
        let mut c2: Coordinator<i32> = Coordinator::default();
        let id2 = assign(&mut c2, a, &au);
        let mut gate2 = Gateway::new(1);
        gate2.set_origin(origin);
        assert_eq!(gate2.submit_guarded(CommandScope::Vehicle, &c2, &au, 1,
            Proposal { actor: a, task: id2, revision: 1, domain: Domain::Production, action: 77 },
            &mut TicketSink(ticket)), Submit::Submitted);
        let dispatch = NativeDispatchReceipt { ticket, tick: 2,
            state: NativeDispatchState::ReceiverResults, requested: 1, applied: 1,
            refused: 0, product_entity: None };
        let dc = gate2.dispatch_candidates(dispatch);
        assert_eq!(dc.attributable.len(), 1);
        assert_eq!(dc.attributable[0].origin, Some(origin));
        assert_eq!(dc.attributable[0].action, 77);
        assert!(gate2.last(a).unwrap().dispatch.is_none());
        assert!(dc.clone().unique_exact_prefer_active().is_some());
        assert!(gate2.dispatch_receipt(dispatch).is_some());
        assert!(gate2.dispatch_candidates(dispatch).attributable.is_empty(),
            "duplicate exact ticket has no candidate after settlement");
    }
}
