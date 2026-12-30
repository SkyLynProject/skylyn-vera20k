//! Shared-adapter bridge over core `LogicalCommandQueue<skylyn::ra2::runtime::Order>`.
//!
//! Production staging facade shared by Bot and Copilot:
//! 1. intake W15/runtime proposals before native submission (`StageIntent`,
//!    `intake_proposal`, `stage_intent`) — enqueue is NEVER submitted;
//! 2. validate/drain bounded per-frame batches (`drain_batch`, default 100
//!    orders / 100 unit entries per callback frame) with priority/fairness/aging
//!    and current-fact callbacks;
//! 3. hand each drained `StagedIntent` to the existing final W15/Gateway submit
//!    and report the real outcome through `finalize_drained` (or the
//!    `drain_and_finalize` loop). Only `FinalSubmitResult::Accepted` with a
//!    real `HostAcceptance` (existing Gateway attempt id, tick, optional
//!    native ticket) records a `NativeSubmissionWitness`.
//!
//! It never mints NativeTicket/Attempt/Submitted. Refusals are bounded retries
//! with deterministic backoff that end in local cancellation; post-submission
//! effects are recorded at most once; manual hold uses `cancel_actor`; context
//! changes use the O(1) barrier.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use skylyn::core::intent_queue::{
    ActionClass, ActionSignature, ActorCancelReport, BackpressureReason, CancelOutcome,
    CancelReason, CohortId, DrainBudget, IntentDraft, IntentId, IntentStage, IntentSubject,
    IntentTemplate, LogicalCommandQueue, NativeSubmissionWitness, PendingReason, Priority,
    QueueConfig, QueueError, QueueStamp, RejectReason, TargetRef, ValidationContext,
    ValidationOutcome, HOST_MAX_ORDERS_PER_FRAME, HOST_MAX_UNIT_ENTRIES_PER_FRAME,
};
use skylyn::core::gateway::{NativeTicket, Proposal};
use skylyn::core::recovery::{ObligationKind, RecoveryPackage};
use skylyn::core::{ActorId, CommandScope, Domain, Resource, TaskId, Tick};
use skylyn::ra2::runtime::{Order, Runtime};

/// Preferred shared per-frame staging drain: 100 orders / 100 unit entries.
pub const DEFAULT_MAX_ORDERS_PER_FRAME: usize = 100;
pub const DEFAULT_MAX_UNIT_ENTRIES_PER_FRAME: usize = 100;
pub const DEFAULT_MAX_VALIDATIONS_PER_FRAME: usize = 256;
/// Bounded refusal retry: after this many local/final refusals the local intent
/// is cancelled (FinalRejected) instead of retrying forever.
pub const DEFAULT_MAX_REFUSALS_PER_INTENT: u32 = 16;
pub const DEFAULT_RETRY_BASE_DELAY: Tick = 30;
pub const DEFAULT_RETRY_MAX_DELAY: Tick = 240;
/// Bounded ring used for p95 acceptance wait (logical ticks, no wall clock).
pub const WAIT_SAMPLE_CAPACITY: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BridgeConfig {
    pub queue: QueueConfig,
    /// Shared per-frame native order cap (all bridge drains in one frame).
    pub max_orders_per_frame: usize,
    /// Shared per-frame unit-entry cap (one single-actor order = one entry).
    pub max_unit_entries_per_frame: usize,
    /// Bound on current-fact validation work per drain call.
    pub max_validations_per_frame: usize,
    /// Refusal-retry ceiling; reaching it cancels the local pending intent.
    pub max_refusals_per_intent: u32,
    /// Deterministic exponential backoff base/max in logical ticks.
    pub retry_base_delay: Tick,
    pub retry_max_delay: Tick,
}
impl Default for BridgeConfig {
    fn default() -> Self {
        Self { queue: QueueConfig::default(),
            max_orders_per_frame: DEFAULT_MAX_ORDERS_PER_FRAME,
            max_unit_entries_per_frame: DEFAULT_MAX_UNIT_ENTRIES_PER_FRAME,
            max_validations_per_frame: DEFAULT_MAX_VALIDATIONS_PER_FRAME,
            max_refusals_per_intent: DEFAULT_MAX_REFUSALS_PER_INTENT,
            retry_base_delay: DEFAULT_RETRY_BASE_DELAY,
            retry_max_delay: DEFAULT_RETRY_MAX_DELAY }
    }
}
impl BridgeConfig {
    pub fn sanitized(mut self) -> Self {
        self.queue = self.queue.sanitized();
        self.max_orders_per_frame = self.max_orders_per_frame
            .clamp(1, HOST_MAX_ORDERS_PER_FRAME);
        self.max_unit_entries_per_frame = self.max_unit_entries_per_frame
            .clamp(1, HOST_MAX_UNIT_ENTRIES_PER_FRAME);
        self.max_validations_per_frame = self.max_validations_per_frame.max(1);
        self.max_refusals_per_intent = self.max_refusals_per_intent.max(1);
        self.retry_base_delay = self.retry_base_delay.max(1);
        self.retry_max_delay = self.retry_max_delay.max(self.retry_base_delay);
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BridgeBudget {
    pub max_orders: usize,
    pub max_unit_entries: usize,
    pub validation_limit: usize,
}
impl BridgeBudget {
    pub const fn new(max_orders: usize, max_unit_entries: usize) -> Self {
        let limit = if max_orders > 0 { max_orders } else { 1 };
        Self { max_orders, max_unit_entries, validation_limit: limit }
    }
    pub const fn with_validation(max_orders: usize, max_unit_entries: usize,
        validation_limit: usize) -> Self {
        Self { max_orders, max_unit_entries, validation_limit }
    }
}

/// Local desired intent draft over a real Order. `scope`, `signature`, `class`,
/// and `target` are deterministically derived from the Order unless overridden.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageIntent {
    pub actor: ActorId,
    pub cohort: Option<CohortId>,
    pub task: TaskId,
    pub task_revision: u64,
    pub domain: Domain,
    pub order: Order,
    pub priority: Priority,
    pub due_at: Tick,
    pub expires_at: Tick,
    pub source_revision: u64,
    pub claims: Vec<Resource>,
    pub class: Option<ActionClass>,
    pub target: Option<TargetRef>,
}
impl StageIntent {
    pub fn new(actor: ActorId, task: TaskId, domain: Domain, order: Order,
        now: Tick, ttl: Tick) -> Self {
        Self { actor, cohort: None, task, task_revision: 1, domain, order,
            priority: Priority::NORMAL, due_at: now,
            expires_at: now.saturating_add(ttl.max(1)), source_revision: 1,
            claims: Vec::new(), class: None, target: None }
    }
    /// Intake an existing runtime/W15 Gateway proposal before native submit.
    /// The proposal's actor/task/revision/domain/action are preserved exactly;
    /// its action is submitted only after this bridge drains it for final
    /// W15/Gateway admission.
    pub fn from_proposal(proposal: &Proposal<Order>, now: Tick, ttl: Tick) -> Self {
        let mut request = Self::new(proposal.actor, proposal.task, proposal.domain,
            proposal.action, now, ttl);
        request.task_revision = proposal.revision;
        request
    }
    /// Pre-admission intake for a W15 proposal whose L2 TaskId/revision is not
    /// allocated yet. Acceptance may then carry the real assigned task/revision;
    /// the actor, current validation and real Gateway attempt/ticket still bind.
    pub fn pre_admission(actor: ActorId, domain: Domain, order: Order,
        now: Tick, ttl: Tick) -> Self {
        let mut request = Self::new(actor, TaskId(0), domain, order, now, ttl);
        request.task_revision = 0;
        request
    }
    /// Pre-admission intake derived from a W15/Gateway proposal: actor, domain
    /// and action come from the proposal, while task/revision stay wildcard
    /// (0) until final W15 assigns the real L2 task.
    pub fn pre_admission_proposal(proposal: &Proposal<Order>, now: Tick, ttl: Tick) -> Self {
        Self::pre_admission(proposal.actor, proposal.domain, proposal.action, now, ttl)
    }
    /// Intake a W15/Gateway proposal preserving its task/revision; unassigned
    /// tasks (TaskId(0)) become the wildcard revision 0.
    pub fn from_any_proposal(proposal: &Proposal<Order>, now: Tick, ttl: Tick) -> Self {
        let mut request = Self::from_proposal(proposal, now, ttl);
        if request.task == TaskId(0) { request.task_revision = 0; }
        request
    }
    pub fn priority(mut self, priority: Priority) -> Self { self.priority = priority; self }
    pub fn cohort(mut self, cohort: CohortId) -> Self { self.cohort = Some(cohort); self }
    pub fn source_revision(mut self, revision: u64) -> Self { self.source_revision = revision; self }
    pub fn task_revision(mut self, revision: u64) -> Self { self.task_revision = revision; self }
    pub fn expires_at(mut self, expires_at: Tick) -> Self { self.expires_at = expires_at; self }
    pub fn due_at(mut self, due_at: Tick) -> Self { self.due_at = due_at; self }
    pub fn with_class(mut self, class: ActionClass) -> Self { self.class = Some(class); self }
    pub fn with_target(mut self, target: TargetRef) -> Self { self.target = Some(target); self }
    pub fn with_claims(mut self, claims: Vec<Resource>) -> Self { self.claims = claims; self }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StageOutcome {
    /// Staged locally as Queued (NOT native submitted; no ticket).
    Queued(IntentId),
    /// Replaced a previous replaceable same-actor/scope intent.
    Replaced { intent_id: IntentId, superseded: IntentId },
    /// Canonical duplicate: existing intent id kept, no new slot.
    Duplicate(IntentId),
    /// Existing irreversible pending intent blocks this scope/action.
    Conflict { existing: IntentId },
    Backpressure(BackpressureReason),
    Rejected(RejectReason),
}
impl StageOutcome {
    /// Intent id for outcomes that refer to a live local staged intent.
    pub fn intent_id(&self) -> Option<IntentId> {
        match self {
            Self::Queued(id) | Self::Duplicate(id) => Some(*id),
            Self::Replaced { intent_id, .. } | Self::Conflict { existing: intent_id } => {
                Some(*intent_id)
            }
            Self::Backpressure(_) | Self::Rejected(_) => None,
        }
    }
    /// True when the logical intent is now queued locally (new, replaced or
    /// already-present duplicate). Still never a native submission.
    pub fn is_queued(&self) -> bool {
        matches!(self, Self::Queued(_) | Self::Replaced { .. } | Self::Duplicate(_))
    }
}

/// Real acceptance evidence supplied by the caller AFTER the existing Gateway
/// created an attempt and the Host accepted the native order. The bridge never
/// constructs attempt ids or tickets; it only validates/binds this token to the
/// drained intent and converts it into a `NativeSubmissionWitness`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostAcceptance {
    pub actor: ActorId,
    pub task: TaskId,
    pub task_revision: u64,
    /// Existing Gateway attempt id (never a local queue sequence).
    pub attempt_id: u64,
    /// Gateway/Host acceptance tick (`>= staged.last_validation`, `<= now`).
    pub tick: Tick,
    /// Exact native ingress ticket returned by a Ticketed Host sink, or None
    /// for a genuinely TicketlessObserved sink. Passed through, never invented.
    pub ticket: Option<NativeTicket>,
    /// Accepted unit entries for this single-actor staged intent (1).
    pub accepted_units: usize,
}
impl HostAcceptance {
    pub const fn single(actor: ActorId, task: TaskId, task_revision: u64,
        attempt_id: u64, tick: Tick, ticket: Option<NativeTicket>) -> Self {
        Self { actor, task, task_revision, attempt_id, tick, ticket, accepted_units: 1 }
    }
}

/// Real outcome of the final W15/Gateway submission for one drained intent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinalSubmitResult {
    /// Host accepted the native order; carries the real Gateway attempt token.
    Accepted(HostAcceptance),
    /// The final submit actually called the Host and the Host refused it.
    HostRejected { retry_at: Option<Tick> },
    /// Final W15/Gateway deferred before any Host call (not attempted).
    Deferred { reason: PendingReason, retry_at: Option<Tick> },
    /// Final W15/Gateway/policy cancelled this local pending intent.
    Cancelled(CancelReason),
}

/// Local disposition after `finalize_drained`; only `NativeSubmitted` has a
/// real Gateway witness and never implies an observed world effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinalizeOutcome {
    NativeSubmitted { attempt_id: u64 },
    Deferred { retry_at: Option<Tick> },
    Cancelled,
}

/// Result of one `drain_and_finalize` frame pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BridgeFrameReport {
    pub drain: BridgeDrain,
    pub submitted: usize,
    pub host_rejected: usize,
    pub deferred: usize,
    pub cancelled: usize,
    pub errors: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BridgeError {
    Queue(QueueError),
    UnknownIntent,
    NotNativeSubmitted,
    InvalidStage(IntentStage),
    InvalidWitness,
    InvalidAcceptance,
    InvalidEffectObservation,
    EffectBeforeSubmission,
    EffectAlreadyObserved,
    GroupIntentUnsupported,
}
impl From<QueueError> for BridgeError {
    fn from(value: QueueError) -> Self {
        match value {
            QueueError::InvalidWitness => Self::InvalidWitness,
            other => Self::Queue(other),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BridgeValidation {
    pub checked: usize,
    pub ready: usize,
    pub deferred: usize,
    pub invalidated: usize,
    pub expired: usize,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BridgeDrain {
    pub intents: Vec<StagedIntent>,
    pub validation: BridgeValidation,
    pub orders_used_this_frame: usize,
    pub entries_used_this_frame: usize,
    pub orders_left_this_frame: usize,
    pub entries_left_this_frame: usize,
    pub budget_exhausted: bool,
}

/// One locally staged Order ready for final revalidation + W15/Gateway submit.
/// Contains no ticket/attempt/native-accepted claim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedIntent {
    pub intent_id: IntentId,
    pub actor: ActorId,
    pub cohort: Option<CohortId>,
    pub task: TaskId,
    pub task_revision: u64,
    pub domain: Domain,
    pub scope: CommandScope,
    pub order: Order,
    pub signature: ActionSignature,
    pub priority: Priority,
    pub class: ActionClass,
    pub due_at: Tick,
    pub expires_at: Tick,
    pub claims: Vec<Resource>,
    pub target: TargetRef,
    pub queued_at: Tick,
    pub last_validation: Tick,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefusedOutcome {
    /// Local/final-W15/Gateway refusal re-deferred the intent for bounded retry.
    Deferred { retry_at: Option<Tick> },
    /// Refusal ceiling reached: the local pending intent was cancelled.
    Cancelled { refusals: u32 },
    /// Native refusal observed after submission; Gateway remains settlement owner.
    NativeRefusalRecorded,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BridgeMetrics {
    /// Total local logical intents enqueued (inserted + replaced).
    pub queued: u64,
    /// Explicit plan name for `queued`: logical candidates enqueued, never
    /// equal to native submissions.
    pub intents_enqueued: u64,
    /// Current live local pending intents in the queue.
    pub depth: usize,
    /// Plan name for `depth`.
    pub queue_depth: usize,
    /// Logical wait ticks of the oldest live local intent as of the last call.
    pub oldest_wait: Tick,
    /// p95 logical wait (staging -> acceptance) over a bounded recent ring.
    pub p95_wait: Tick,
    /// Native submissions recorded only with a real Gateway witness.
    pub submitted: u64,
    /// Actual final submit calls reported by the caller (Host accepted+refused).
    pub commands_attempted: u64,
    /// Host-confirmed accepted commands (equals `submitted`).
    pub commands_accepted: u64,
    /// Unit entries accepted by the Host; for single-actor intents one each.
    pub unit_entries_accepted: u64,
    /// Drained local intents handed to final W15/Gateway submission.
    pub staged: u64,
    pub backpressure: u64,
    pub duplicate: u64,
    pub replaced: u64,
    pub conflict: u64,
    pub rejected: u64,
    pub drained: u64,
    pub effects: u64,
    /// Plan name for `effects`.
    pub effects_observed: u64,
    pub refused: u64,
    /// Refusals re-deferred with a retry schedule (bounded retry).
    pub retry_deferred: u64,
    /// Local intents cancelled because the refusal ceiling was reached.
    pub retry_exhausted: u64,
    pub cancelled: u64,
    pub invalidated: u64,
    pub expired: u64,
    pub validation_ready: u64,
    pub validation_deferred: u64,
    pub validation_invalid: u64,
}

#[derive(Clone, Copy, Default)]
struct Counters {
    queued: u64, submitted: u64, backpressure: u64, duplicate: u64, replaced: u64,
    conflict: u64, rejected: u64, drained: u64, effects: u64, refused: u64,
    cancelled: u64, invalidated: u64, expired: u64, validation_ready: u64,
    validation_deferred: u64, validation_invalid: u64, staged: u64, attempted: u64,
    unit_entries_accepted: u64, retry_deferred: u64, retry_exhausted: u64,
}

pub struct IntentBridge {
    config: BridgeConfig,
    queue: LogicalCommandQueue<Order>,
    counters: Counters,
    validation_queue: VecDeque<IntentId>,
    validation_set: BTreeSet<IntentId>,
    retry_after: BTreeMap<IntentId, Tick>,
    refusal_counts: BTreeMap<IntentId, u32>,
    pending_tick: BTreeMap<IntentId, Tick>,
    pending_age: BTreeSet<(Tick, IntentId)>,
    wait_samples: VecDeque<u64>,
    last_now: Tick,
    frame_tick: Option<Tick>,
    frame_orders_used: usize,
    frame_entries_used: usize,
}
impl IntentBridge {
    pub fn new(stamp: QueueStamp, config: BridgeConfig) -> Self {
        let config = config.sanitized();
        Self { config, queue: LogicalCommandQueue::new(stamp, config.queue),
            counters: Counters::default(), validation_queue: VecDeque::new(),
            validation_set: BTreeSet::new(), retry_after: BTreeMap::new(),
            refusal_counts: BTreeMap::new(), pending_tick: BTreeMap::new(),
            pending_age: BTreeSet::new(), wait_samples: VecDeque::new(), last_now: 0,
            frame_tick: None, frame_orders_used: 0, frame_entries_used: 0 }
    }
    pub fn with_default(stamp: QueueStamp) -> Self { Self::new(stamp, BridgeConfig::default()) }
    pub fn config(&self) -> BridgeConfig { self.config }
    pub fn queue(&self) -> &LogicalCommandQueue<Order> { &self.queue }
    pub fn stamp(&self) -> QueueStamp { self.queue.stamp() }
    pub fn barrier(&self) -> u64 { self.queue.barrier() }
    pub fn metrics(&self) -> BridgeMetrics {
        let c = self.counters;
        let depth = self.queue.live_count();
        BridgeMetrics { queued: c.queued, intents_enqueued: c.queued,
            depth, queue_depth: depth, oldest_wait: self.oldest_wait(),
            p95_wait: self.p95_wait(), submitted: c.submitted,
            commands_attempted: c.attempted, commands_accepted: c.submitted,
            unit_entries_accepted: c.unit_entries_accepted, staged: c.staged,
            backpressure: c.backpressure, duplicate: c.duplicate, replaced: c.replaced,
            conflict: c.conflict, rejected: c.rejected, drained: c.drained,
            effects: c.effects, effects_observed: c.effects, refused: c.refused,
            retry_deferred: c.retry_deferred, retry_exhausted: c.retry_exhausted,
            cancelled: c.cancelled, invalidated: c.invalidated, expired: c.expired,
            validation_ready: c.validation_ready, validation_deferred: c.validation_deferred,
            validation_invalid: c.validation_invalid }
    }
    pub fn stage(&self, intent_id: IntentId) -> Option<IntentStage> { self.queue.stage(intent_id) }
    pub fn pending_reason(&self, intent_id: IntentId) -> Option<PendingReason> {
        self.queue.pending_reason(intent_id)
    }
    pub fn submission_witness(&self, intent_id: IntentId) -> Option<NativeSubmissionWitness> {
        self.queue.submission_witness(intent_id)
    }
    pub fn effect_observed_at(&self, intent_id: IntentId) -> Option<Tick> {
        self.queue.effect_observed_at(intent_id)
    }
    /// Deterministic bounded retry tick for the given 1-based refusal count.
    pub fn retry_at_for(&self, now: Tick, refusal_count: u32) -> Tick {
        let shift = refusal_count.saturating_sub(1).min(8);
        let delay = self.config.retry_base_delay
            .saturating_mul(1u64 << shift).min(self.config.retry_max_delay);
        now.saturating_add(delay)
    }
    fn add_validation(&mut self, id: IntentId) {
        if self.validation_set.insert(id) { self.validation_queue.push_back(id); }
    }
    fn drop_validation(&mut self, id: IntentId) {
        self.validation_set.remove(&id);
        self.retry_after.remove(&id);
        self.refusal_counts.remove(&id);
    }
    fn track_pending(&mut self, id: IntentId, tick: Tick) {
        if let Some(old) = self.pending_tick.insert(id, tick) {
            self.pending_age.remove(&(old, id));
        }
        self.pending_age.insert((tick, id));
    }
    fn untrack_pending(&mut self, id: IntentId) {
        if let Some(at) = self.pending_tick.remove(&id) {
            self.pending_age.remove(&(at, id));
        }
    }
    fn prune_pending(&mut self) {
        loop {
            let Some(&(at, id)) = self.pending_age.iter().next() else { break; };
            let live = matches!(self.queue.stage(id), Some(stage) if !stage.is_terminal());
            if live { break; }
            self.pending_age.remove(&(at, id));
            if self.pending_tick.get(&id) == Some(&at) { self.pending_tick.remove(&id); }
        }
    }
    fn oldest_wait(&self) -> Tick {
        for &(at, id) in self.pending_age.iter() {
            if matches!(self.queue.stage(id), Some(stage) if !stage.is_terminal()) {
                return self.last_now.saturating_sub(at);
            }
        }
        0
    }
    fn p95_wait(&self) -> Tick {
        if self.wait_samples.is_empty() { return 0; }
        let mut samples: Vec<Tick> = self.wait_samples.iter().copied().collect();
        samples.sort_unstable();
        let n = samples.len();
        let rank = ((n.saturating_mul(95)).saturating_add(99) / 100).saturating_sub(1);
        samples[rank.min(n - 1)]
    }
    fn record_wait(&mut self, now: Tick, queued_at: Option<Tick>) {
        let Some(queued_at) = queued_at else { return; };
        self.wait_samples.push_back(now.saturating_sub(queued_at));
        while self.wait_samples.len() > WAIT_SAMPLE_CAPACITY { self.wait_samples.pop_front(); }
    }
    /// Stage a local desired intent and mark it Planned+Queued. Dedup/replacement/
    /// conflict/backpressure are reported explicitly; no native submit occurs.
    pub fn stage_intent(&mut self, request: StageIntent, now: Tick)
        -> Result<StageOutcome, BridgeError> {
        self.last_now = now;
        let scope = order_scope(&request.order, request.actor);
        let signature = order_signature(&request.order);
        let class = request.class.unwrap_or_else(|| order_class(&request.order));
        let target = request.target.unwrap_or_else(|| order_target(&request.order, signature));
        let order = request.order;
        let template = IntentTemplate { task: request.task, task_revision: request.task_revision,
            domain: request.domain, scope, desired: order, signature, priority: request.priority,
            due_at: request.due_at, expires_at: request.expires_at,
            source_revision: request.source_revision, class, claims: request.claims, target };
        let draft = IntentDraft { template, actor: request.actor, cohort: request.cohort };
        let outcome = self.queue.propose(draft, now);
        match outcome {
            skylyn::core::intent_queue::InsertOutcome::Inserted(id) => {
                self.queue.plan(id, now)?;
                self.queue.queue(id, now)?;
                self.counters.queued = self.counters.queued.saturating_add(1);
                self.add_validation(id);
                self.track_pending(id, now);
                self.prune_pending();
                Ok(StageOutcome::Queued(id))
            }
            skylyn::core::intent_queue::InsertOutcome::Replaced { intent_id, superseded } => {
                self.queue.plan(intent_id, now)?;
                self.queue.queue(intent_id, now)?;
                self.counters.queued = self.counters.queued.saturating_add(1);
                self.counters.replaced = self.counters.replaced.saturating_add(1);
                self.drop_validation(superseded);
                self.untrack_pending(superseded);
                self.add_validation(intent_id);
                self.track_pending(intent_id, now);
                self.prune_pending();
                Ok(StageOutcome::Replaced { intent_id, superseded })
            }
            skylyn::core::intent_queue::InsertOutcome::Duplicate(id) => {
                self.counters.duplicate = self.counters.duplicate.saturating_add(1);
                Ok(StageOutcome::Duplicate(id))
            }
            skylyn::core::intent_queue::InsertOutcome::Conflict { existing } => {
                self.counters.conflict = self.counters.conflict.saturating_add(1);
                Ok(StageOutcome::Conflict { existing })
            }
            skylyn::core::intent_queue::InsertOutcome::Backpressure(reason) => {
                self.counters.backpressure = self.counters.backpressure.saturating_add(1);
                Ok(StageOutcome::Backpressure(reason))
            }
            skylyn::core::intent_queue::InsertOutcome::Rejected(reason) => {
                self.counters.rejected = self.counters.rejected.saturating_add(1);
                Ok(StageOutcome::Rejected(reason))
            }
        }
    }
    /// Intake an existing runtime/W15 Gateway proposal before native submit.
    pub fn intake_proposal(&mut self, proposal: &Proposal<Order>, now: Tick,
        ttl: Tick, priority: Priority) -> Result<StageOutcome, BridgeError> {
        let request = StageIntent::from_proposal(proposal, now, ttl).priority(priority);
        self.stage_intent(request, now)
    }
    /// Bounded per-frame drain: validate up to validation_limit queued/deferred
    /// intents with current facts, then take up to the shared frame remaining
    /// max orders/unit entries (100/100 defaults). Returned staged intents are
    /// still LOCAL and must pass final W15/Gateway admission before native submit.
    pub fn drain_batch(&mut self, now: Tick, budget: BridgeBudget,
        ctx: &ValidationContext<'_>) -> BridgeDrain {
        self.last_now = now;
        if self.frame_tick != Some(now) {
            self.frame_tick = Some(now);
            self.frame_orders_used = 0;
            self.frame_entries_used = 0;
        }
        let orders_left = self.config.max_orders_per_frame
            .saturating_sub(self.frame_orders_used);
        let entries_left = self.config.max_unit_entries_per_frame
            .saturating_sub(self.frame_entries_used);
        let allowed_orders = budget.max_orders.min(orders_left);
        let allowed_entries = budget.max_unit_entries.min(entries_left);
        if allowed_orders == 0 || allowed_entries == 0 || budget.validation_limit == 0 {
            return BridgeDrain {
                orders_used_this_frame: self.frame_orders_used,
                entries_used_this_frame: self.frame_entries_used,
                orders_left_this_frame: orders_left,
                entries_left_this_frame: entries_left,
                budget_exhausted: true, ..BridgeDrain::default() };
        }
        let validation_limit = budget.validation_limit
            .min(self.config.max_validations_per_frame);
        let mut validation = BridgeValidation::default();
        let mut examined = 0usize;
        let mut requeue: Vec<IntentId> = Vec::new();
        while examined < validation_limit {
            let Some(id) = self.validation_queue.pop_front() else { break; };
            if !self.validation_set.contains(&id) { continue; }
            examined += 1;
            validation.checked += 1;
            match self.retry_after.get(&id).copied() {
                Some(until) if now < until => {
                    validation.deferred += 1;
                    self.counters.validation_deferred = self.counters.validation_deferred.saturating_add(1);
                    // Do not re-examine the same deferred intent again in this
                    // drain pass; return it to the back after the loop.
                    requeue.push(id);
                    continue;
                }
                Some(_) => { self.retry_after.remove(&id); }
                None => {}
            }
            self.validation_set.remove(&id);
            match self.queue.validate_ready(id, ctx) {
                ValidationOutcome::Ready(_) => {
                    validation.ready += 1;
                    self.counters.validation_ready = self.counters.validation_ready.saturating_add(1);
                }
                ValidationOutcome::Deferred(_) => {
                    validation.deferred += 1;
                    self.counters.validation_deferred = self.counters.validation_deferred.saturating_add(1);
                    if self.validation_set.insert(id) { requeue.push(id); }
                }
                ValidationOutcome::Invalidated(_) => {
                    validation.invalidated += 1;
                    self.counters.validation_invalid = self.counters.validation_invalid.saturating_add(1);
                    self.untrack_pending(id);
                    self.refusal_counts.remove(&id);
                }
                ValidationOutcome::Expired => {
                    validation.expired += 1;
                    self.counters.expired = self.counters.expired.saturating_add(1);
                    self.untrack_pending(id);
                    self.refusal_counts.remove(&id);
                }
                ValidationOutcome::InvalidStage(stage) => {
                    if stage.is_terminal() || matches!(stage, IntentStage::Ready | IntentStage::AwaitingFinal) {
                        self.untrack_pending(id);
                        self.refusal_counts.remove(&id);
                    }
                }
                ValidationOutcome::UnknownIntent => {
                    self.untrack_pending(id);
                    self.refusal_counts.remove(&id);
                }
            }
        }
        for id in requeue { self.validation_queue.push_back(id); }
        let works = self.queue.take_ready(now, DrainBudget::new(allowed_orders, allowed_entries));
        let mut intents = Vec::with_capacity(works.len());
        for work in works {
            if let skylyn::core::intent_queue::ReadyWork::Single(ready) = work {
                let t = ready.template;
                intents.push(StagedIntent {
                    intent_id: ready.intent_id, actor: ready.actor, cohort: ready.cohort,
                    task: t.task, task_revision: t.task_revision, domain: t.domain, scope: t.scope,
                    order: t.desired, signature: t.signature, priority: t.priority, class: t.class,
                    due_at: t.due_at, expires_at: t.expires_at, claims: t.claims, target: t.target,
                    queued_at: ready.queued_at, last_validation: ready.last_validation,
                });
            }
        }
        let used = intents.len();
        self.frame_orders_used = self.frame_orders_used.saturating_add(used);
        self.frame_entries_used = self.frame_entries_used.saturating_add(used);
        self.counters.drained = self.counters.drained.saturating_add(used as u64);
        self.counters.staged = self.counters.staged.saturating_add(used as u64);
        self.prune_pending();
        let orders_left = self.config.max_orders_per_frame.saturating_sub(self.frame_orders_used);
        let entries_left = self.config.max_unit_entries_per_frame.saturating_sub(self.frame_entries_used);
        BridgeDrain { intents, validation,
            orders_used_this_frame: self.frame_orders_used,
            entries_used_this_frame: self.frame_entries_used,
            orders_left_this_frame: orders_left,
            entries_left_this_frame: entries_left,
            budget_exhausted: orders_left == 0 || entries_left == 0 }
    }
    /// Record an ACTUAL Gateway acceptance for a drained intent. Only a
    /// NativeSubmissionWitness created from the existing Gateway attempt after
    /// Host acceptance is accepted; the bridge never creates tickets/attempts.
    pub fn record_native_submitted(&mut self, intent_id: IntentId,
        witness: NativeSubmissionWitness, now: Tick) -> Result<(), BridgeError> {
        self.last_now = now;
        let queued_at = self.queue.intent(intent_id).and_then(|v| v.queued_at);
        self.queue.record_native_submission(intent_id, witness, now)?;
        self.drop_validation(intent_id);
        self.untrack_pending(intent_id);
        self.counters.attempted = self.counters.attempted.saturating_add(1);
        self.counters.submitted = self.counters.submitted.saturating_add(1);
        self.counters.unit_entries_accepted = self.counters.unit_entries_accepted.saturating_add(1);
        self.record_wait(now, queued_at);
        self.prune_pending();
        Ok(())
    }
    /// Cancel only local pending single-actor intents owned by this exact
    /// ActorId (Queued/Deferred/Ready/AwaitingFinal). Never touches other
    /// actors, never cancels Cohort-subject intents for one member's hold, and
    /// never withdraws a NativeSubmitted intent/attempt.
    pub fn cancel_actor(&mut self, actor: ActorId, reason: CancelReason, now: Tick)
        -> ActorCancelReport {
        self.last_now = now;
        let report = self.queue.cancel_actor(actor, reason, now);
        for &id in &report.cancelled {
            self.drop_validation(id);
            self.untrack_pending(id);
        }
        self.counters.cancelled = self.counters.cancelled
            .saturating_add(report.cancelled.len() as u64);
        self.prune_pending();
        report
    }
    /// Cancel only a local (not native submitted) intent. Accepted native
    /// orders are never withdrawn; AlreadyNativeSubmitted is returned unchanged.
    pub fn record_cancelled(&mut self, intent_id: IntentId, reason: CancelReason,
        now: Tick) -> CancelOutcome {
        self.last_now = now;
        let outcome = self.queue.cancel_intent(intent_id, reason, now);
        if matches!(outcome, CancelOutcome::Cancelled { .. }) {
            self.drop_validation(intent_id);
            self.untrack_pending(intent_id);
            self.counters.cancelled = self.counters.cancelled.saturating_add(1);
            self.prune_pending();
        }
        outcome
    }
    /// Record real post-submission effect evidence for a native-submitted intent.
    /// Local/AwaitingFinal/unknown intents are rejected; duplicate effect
    /// observations for the same intent are rejected; this method never
    /// fabricates an effect or a native receipt.
    pub fn record_effect(&mut self, intent_id: IntentId, now: Tick) -> Result<(), BridgeError> {
        self.record_effect_at(intent_id, now, now)
    }
    /// As `record_effect` with an explicit observation tick (must be after the
    /// real submission witness and not in the future).
    pub fn record_effect_at(&mut self, intent_id: IntentId, observed_at: Tick,
        now: Tick) -> Result<(), BridgeError> {
        self.last_now = now;
        if observed_at > now { return Err(BridgeError::InvalidEffectObservation); }
        let Some(witness) = self.queue.submission_witness(intent_id) else {
            return Err(BridgeError::NotNativeSubmitted);
        };
        if observed_at < witness.tick() { return Err(BridgeError::EffectBeforeSubmission); }
        match self.queue.record_effect(intent_id, observed_at) {
            Ok(_) => {
                self.counters.effects = self.counters.effects.saturating_add(1);
                Ok(())
            }
            Err(QueueError::EffectAlreadyObserved) => Err(BridgeError::EffectAlreadyObserved),
            Err(QueueError::EffectNotSubmitted) => Err(BridgeError::NotNativeSubmitted),
            Err(QueueError::UnknownIntent) => Err(BridgeError::UnknownIntent),
            Err(QueueError::EffectBeforeSubmission) => Err(BridgeError::EffectBeforeSubmission),
            Err(_) => Err(BridgeError::InvalidStage(IntentStage::NativeSubmitted)),
        }
    }
    fn plan_refusal(&mut self, intent_id: IntentId, reason: PendingReason,
        retry_at: Option<Tick>, now: Tick) -> Result<RefusalPlan, BridgeError> {
        let count = {
            let entry = self.refusal_counts.entry(intent_id).or_insert(0);
            *entry = entry.saturating_add(1);
            *entry
        };
        if count >= self.config.max_refusals_per_intent {
            return match self.queue.cancel_intent(intent_id, CancelReason::FinalRejected, now) {
                CancelOutcome::Cancelled { .. } => {
                    self.counters.cancelled = self.counters.cancelled.saturating_add(1);
                    self.counters.retry_exhausted = self.counters.retry_exhausted.saturating_add(1);
                    self.drop_validation(intent_id);
                    self.untrack_pending(intent_id);
                    self.refusal_counts.remove(&intent_id);
                    self.prune_pending();
                    Ok(RefusalPlan::Cancelled(count))
                }
                CancelOutcome::AlreadyNativeSubmitted =>
                    Err(BridgeError::InvalidStage(IntentStage::NativeSubmitted)),
                CancelOutcome::AlreadyTerminal(stage) => Err(BridgeError::InvalidStage(stage)),
                CancelOutcome::UnknownIntent => Err(BridgeError::UnknownIntent),
            };
        }
        let at = Some(retry_at.unwrap_or_else(|| self.retry_at_for(now, count)));
        if let Some(t) = at { self.retry_after.insert(intent_id, t); }
        if !self.queue.defer(intent_id, reason, at, now) {
            let stage = self.queue.stage(intent_id).unwrap_or(IntentStage::Invalidated);
            let entry = self.refusal_counts.entry(intent_id).or_insert(count);
            *entry = count.saturating_sub(1);
            return Err(BridgeError::InvalidStage(stage));
        }
        self.add_validation(intent_id);
        self.counters.retry_deferred = self.counters.retry_deferred.saturating_add(1);
        Ok(RefusalPlan::Deferred(at))
    }
    /// Record a local/final-W15/Gateway refusal: re-defer with bounded retry
    /// (automatic deterministic backoff when 'retry_at' is None; after
    /// 'max_refusals_per_intent' the local intent is cancelled FinalRejected)
    /// or a native refusal after submission (Gateway owns settlement; the
    /// queued intent remains NativeSubmitted). Never native success.
    pub fn record_refused(&mut self, intent_id: IntentId, retry_at: Option<Tick>,
        now: Tick) -> Result<RefusedOutcome, BridgeError> {
        self.last_now = now;
        match self.queue.stage(intent_id) {
            Some(IntentStage::NativeSubmitted) => {
                self.counters.refused = self.counters.refused.saturating_add(1);
                Ok(RefusedOutcome::NativeRefusalRecorded)
            }
            Some(stage) if matches!(stage, IntentStage::Queued | IntentStage::Deferred
                | IntentStage::Ready | IntentStage::AwaitingFinal) => {
                let plan = self.plan_refusal(intent_id, PendingReason::FinalRefused,
                    retry_at, now)?;
                self.counters.refused = self.counters.refused.saturating_add(1);
                match plan {
                    RefusalPlan::Deferred(at) => Ok(RefusedOutcome::Deferred { retry_at: at }),
                    RefusalPlan::Cancelled(refusals) => {
                        Ok(RefusedOutcome::Cancelled { refusals })
                    }
                }
            }
            Some(stage) => Err(BridgeError::InvalidStage(stage)),
            None => Err(BridgeError::UnknownIntent),
        }
    }
    /// Finalize one drained (AwaitingFinal) staged intent using the real final
    /// W15/Gateway outcome. Only Accepted(HostAcceptance) records a real
    /// NativeSubmissionWitness; HostRejected counts an attempted Host call and
    /// uses bounded retry/cancel; Deferred never counts as attempted;
    /// Cancelled withdraws only local work.
    pub fn finalize_drained(&mut self, staged: &StagedIntent,
        result: FinalSubmitResult, now: Tick) -> Result<FinalizeOutcome, BridgeError> {
        self.last_now = now;
        let Some(view) = self.queue.intent(staged.intent_id) else {
            return Err(BridgeError::UnknownIntent);
        };
        if view.stage != IntentStage::AwaitingFinal {
            return Err(BridgeError::InvalidStage(view.stage));
        }
        let IntentSubject::Actor { actor: subject_actor, .. } = view.subject else {
            return Err(BridgeError::GroupIntentUnsupported);
        };
        if subject_actor != staged.actor || view.template.task != staged.task
            || view.template.task_revision != staged.task_revision
            || view.template.signature != staged.signature
            || view.template.scope != staged.scope
        {
            return Err(BridgeError::InvalidStage(view.stage));
        }
        match result {
            FinalSubmitResult::Accepted(acceptance) => {
                if acceptance.attempt_id == 0
                    || acceptance.accepted_units != 1
                    || acceptance.actor != staged.actor
                    || acceptance.task == TaskId(0)
                    || acceptance.task_revision == 0
                    || acceptance.tick > now
                    || acceptance.tick < staged.last_validation
                {
                    return Err(BridgeError::InvalidAcceptance);
                }
                if staged.task != TaskId(0)
                    && (acceptance.task != staged.task
                        || (staged.task_revision != 0
                            && acceptance.task_revision != staged.task_revision))
                {
                    return Err(BridgeError::InvalidAcceptance);
                }
                self.counters.attempted = self.counters.attempted.saturating_add(1);
                let witness = NativeSubmissionWitness::from_gateway(
                    acceptance.attempt_id, acceptance.tick);
                self.queue.record_native_submission(staged.intent_id, witness, now)?;
                self.drop_validation(staged.intent_id);
                self.untrack_pending(staged.intent_id);
                self.counters.submitted = self.counters.submitted.saturating_add(1);
                self.counters.unit_entries_accepted = self.counters.unit_entries_accepted
                    .saturating_add(acceptance.accepted_units as u64);
                self.record_wait(now, Some(staged.queued_at));
                self.prune_pending();
                Ok(FinalizeOutcome::NativeSubmitted { attempt_id: acceptance.attempt_id })
            }
            FinalSubmitResult::HostRejected { retry_at } => {
                self.counters.attempted = self.counters.attempted.saturating_add(1);
                let plan = self.plan_refusal(staged.intent_id, PendingReason::FinalRefused,
                    retry_at, now)?;
                self.counters.refused = self.counters.refused.saturating_add(1);
                match plan {
                    RefusalPlan::Deferred(at) => Ok(FinalizeOutcome::Deferred { retry_at: at }),
                    RefusalPlan::Cancelled(_) => Ok(FinalizeOutcome::Cancelled),
                }
            }
            FinalSubmitResult::Deferred { reason, retry_at } => {
                if !self.queue.defer(staged.intent_id, reason, retry_at, now) {
                    let stage = self.queue.stage(staged.intent_id)
                        .unwrap_or(IntentStage::Invalidated);
                    return Err(BridgeError::InvalidStage(stage));
                }
                match retry_at {
                    Some(t) => { self.retry_after.insert(staged.intent_id, t); }
                    None => { self.retry_after.remove(&staged.intent_id); }
                }
                self.add_validation(staged.intent_id);
                Ok(FinalizeOutcome::Deferred { retry_at })
            }
            FinalSubmitResult::Cancelled(reason) => {
                match self.queue.cancel_intent(staged.intent_id, reason, now) {
                    CancelOutcome::Cancelled { .. } => {
                        self.drop_validation(staged.intent_id);
                        self.untrack_pending(staged.intent_id);
                        self.counters.cancelled = self.counters.cancelled.saturating_add(1);
                        self.prune_pending();
                        Ok(FinalizeOutcome::Cancelled)
                    }
                    CancelOutcome::AlreadyNativeSubmitted =>
                        Err(BridgeError::InvalidStage(IntentStage::NativeSubmitted)),
                    CancelOutcome::AlreadyTerminal(stage) => Err(BridgeError::InvalidStage(stage)),
                    CancelOutcome::UnknownIntent => Err(BridgeError::UnknownIntent),
                }
            }
        }
    }
    /// One-frame production handoff: drain bounded ready work, hand each staged
    /// intent to 'final_submit' (the existing final W15/Gateway submit), then
    /// bind accepted outcomes to real witnesses / bounded refusal retry.
    pub fn drain_and_finalize<F>(&mut self, now: Tick, budget: BridgeBudget,
        ctx: &ValidationContext<'_>, mut final_submit: F) -> BridgeFrameReport
    where F: FnMut(&StagedIntent) -> FinalSubmitResult {
        let drain = self.drain_batch(now, budget, ctx);
        let mut report = BridgeFrameReport { drain: drain.clone(), ..Default::default() };
        for staged in &drain.intents {
            let result = final_submit(staged);
            let host_rejected = matches!(result, FinalSubmitResult::HostRejected { .. });
            match self.finalize_drained(staged, result, now) {
                Ok(FinalizeOutcome::NativeSubmitted { .. }) => report.submitted += 1,
                Ok(FinalizeOutcome::Deferred { .. }) => {
                    if host_rejected { report.host_rejected += 1; } else { report.deferred += 1; }
                }
                Ok(FinalizeOutcome::Cancelled) => report.cancelled += 1,
                Err(_) => report.errors += 1,
            }
        }
        report
    }
    /// O(1) authority/session/grant/authority-epoch/rule-digest context change.
    pub fn observe_context(&mut self, stamp: QueueStamp) -> skylyn::core::intent_queue::BarrierReport {
        let report = self.queue.observe_context(stamp);
        if report.changed {
            self.validation_queue.clear();
            self.validation_set.clear();
            self.retry_after.clear();
            self.refusal_counts.clear();
            self.pending_age.clear();
            self.pending_tick.clear();
            self.counters.invalidated = self.counters.invalidated.saturating_add(report.invalidated as u64);
        }
        report
    }
    pub fn invalidate_all(&mut self) -> skylyn::core::intent_queue::BarrierReport {
        let report = self.queue.invalidate_all();
        self.validation_queue.clear();
        self.validation_set.clear();
        self.retry_after.clear();
        self.refusal_counts.clear();
        self.pending_age.clear();
        self.pending_tick.clear();
        self.counters.invalidated = self.counters.invalidated.saturating_add(report.invalidated as u64);
        report
    }
    pub fn expire_due(&mut self, now: Tick, limit: usize) -> skylyn::core::intent_queue::ExpireReport {
        self.last_now = now;
        let report = self.queue.expire_due(now, limit);
        self.counters.expired = self.counters.expired.saturating_add(report.removed as u64);
        self.prune_pending();
        report
    }
    pub fn cleanup_invalid(&mut self, limit: usize) -> skylyn::core::intent_queue::CleanupReport {
        self.queue.cleanup_invalid(limit)
    }
}

enum RefusalPlan {
    Deferred(Option<Tick>),
    Cancelled(u32),
}

/// Resolve real Host acceptance for a drained intent from Runtime's existing
/// Gateway recovery projection (the MoveProbe pattern generalized). Returns
/// None unless exactly one Active obligation matches actor/domain/(task /
/// revision when staged) and the supplied ticket (None = ticketless sink).
/// Never mints an attempt id or ticket; only real Gateway state is projected.
pub fn acceptance_from_runtime(runtime: &Runtime, staged: &StagedIntent,
    ticket: Option<NativeTicket>, now: Tick) -> Option<HostAcceptance> {
    let bytes = runtime.export_recovery(now).ok()?;
    let package = RecoveryPackage::decode(&bytes).ok()?;
    let mut found: Option<HostAcceptance> = None;
    for obligation in package.obligations {
        if obligation.kind != ObligationKind::Active
            || obligation.actor != staged.actor
            || obligation.domain != staged.domain
            || obligation.attempt_id == 0
            || obligation.ticket != ticket
        {
            continue;
        }
        if staged.task != TaskId(0)
            && (obligation.task_id != staged.task
                || (staged.task_revision != 0 && obligation.revision != staged.task_revision))
        {
            continue;
        }
        if found.is_some() { return None; }
        found = Some(HostAcceptance {
            actor: obligation.actor,
            task: obligation.task_id,
            task_revision: obligation.revision,
            attempt_id: obligation.attempt_id,
            tick: now,
            ticket,
            accepted_units: 1,
        });
    }
    found
}

fn fnv(b: &[u8], mut h: u64) -> u64 {
    for &byte in b { h ^= u64::from(byte); h = h.wrapping_mul(0x100000001b3); }
    h
}
/// Deterministic 256-bit signature of a real Order (Debug encoding is stable
/// for the in-process bridge; canonical key also includes actor/scope/task).
pub fn order_signature(order: &Order) -> ActionSignature {
    let text = format!("{order:?}");
    let bytes = text.as_bytes();
    ActionSignature::new(
        fnv(bytes, 0xcbf29ce484222325),
        fnv(bytes, 0x84222325cbf29ce4 ^ u64::from(bytes.len() as u32)),
        fnv(bytes, 0x9e3779b97f4a7c15),
        fnv(bytes, 0xd6e8feb86659fd93),
    )
}
pub fn order_tag(order: &Order) -> u64 {
    match order {
        Order::Regroup { .. } => 1, Order::RegionalSupport { .. } => 2,
        Order::Ability { .. } => 3, Order::Hospital { .. } => 4,
        Order::RepairVehicle { .. } => 5, Order::Asset { .. } => 6,
        Order::InfantryPose { .. } => 7, Order::GuardGround { .. } => 8,
        Order::EvadeGround { .. } => 9, Order::HospitalApproach { .. } => 10,
        Order::Expansion { .. } => 11, Order::Mobility { .. } => 12,
        Order::Specialist { .. } => 13, Order::Scout { .. } => 14,
        Order::ReconMove { .. } => 15, Order::FallBack { .. } => 16,
        Order::CrateMove { .. } => 17, Order::CrateStop { .. } => 18,
        Order::Attack { .. } => 19, Order::Advance { .. } => 20,
        Order::Engage { .. } => 21, Order::CombatMove { .. } => 22,
        Order::Deploy { .. } => 23, Order::Queue(_) => 24,
        Order::QueueDefense(_) => 25, Order::PlaceDefense(..) => 26,
        Order::Train(..) => 27, Order::Collect(..) => 28,
        Order::RecoverHarvest { .. } => 29, Order::Harvest { .. } => 30,
        Order::Place(..) => 31, Order::Grind { .. } => 32,
        Order::NeutralControl { .. } => 33, Order::Bunker { .. } => 34,
        Order::ForceAttackCell { .. } => 35, Order::FortificationMove { .. } => 36,
        Order::MusterMove { .. } => 37, Order::WithdrawalMove { .. } => 38,
        Order::WithdrawalStop { .. } => 39, Order::ProtectedStrike { .. } => 40,
        Order::PackYard { .. } => 41, Order::TogglePrimaryFactory { .. } => 42,
        Order::PlantC4 { .. } => 43, Order::ManualMove { .. } => 44,
    }
}
pub fn order_target(order: &Order, signature: ActionSignature) -> TargetRef {
    let cell = match order {
        Order::Scout { cell, .. } => cell.0,
        Order::ReconMove { post, .. } | Order::FallBack { post, .. }
        | Order::CombatMove { post, .. } => post.cell.0,
        Order::CrateMove { cell, .. } | Order::CrateStop { cell, .. } => cell.0,
        Order::Place(_, cell) | Order::PlaceDefense(_, cell) => cell.0,
        Order::ForceAttackCell { cell, .. } | Order::FortificationMove { cell, .. }
        | Order::MusterMove { cell, .. } | Order::WithdrawalMove { cell, .. }
        | Order::ManualMove { cell, .. } => cell.0,
        Order::WithdrawalStop { at, .. } | Order::PackYard { at, .. }
        | Order::TogglePrimaryFactory { at, .. } | Order::Deploy { at, .. }
        | Order::PlantC4 { at, .. } => at.0,
        _ => 0,
    };
    TargetRef { kind: order_tag(order), identity: signature.0[0], cell }
}
/// Exclusive native scope mapping. Actor-local movement/combat/house/unit
/// actions share `ManualMove` as the actor-exclusive slot; target-keyed
/// specialist lanes keep their exact negative Deployment lane.
pub fn order_scope(order: &Order, actor: ActorId) -> CommandScope {
    match order {
        Order::ManualMove { .. } => CommandScope::ManualMove,
        Order::Ability { .. } => CommandScope::StrategicAbility,
        Order::Hospital { .. } => CommandScope::HospitalService,
        Order::RepairVehicle { .. } => CommandScope::VehicleRepair,
        Order::InfantryPose { .. } => CommandScope::InfantryPose(actor.native),
        Order::Asset { a } => CommandScope::InfantryPose(a.actor().id.native.checked_neg().unwrap_or(0)),
        Order::Expansion { a } if a.post.is_none() => CommandScope::Deployment(a.plot.actor.native),
        Order::Specialist { action, .. } => action.lane_scope().unwrap_or(CommandScope::ManualMove),
        Order::Deploy { .. } => CommandScope::Deployment(actor.native),
        Order::Queue(_) | Order::Place(..) => CommandScope::Building,
        Order::QueueDefense(_) | Order::PlaceDefense(..) => CommandScope::Defense,
        Order::Train(_, kind) | Order::Collect(_, kind) => kind.scope(),
        _ => CommandScope::ManualMove,
    }
}
/// Safe conservative class: idempotent movement/guard/attack orders are
/// Replaceable; production/deploy/ability/specialist/service/irreversible
/// effects stay Irreversible (never silently superseded/evicted).
pub fn order_class(order: &Order) -> ActionClass {
    match order {
        Order::ManualMove { .. } | Order::Regroup { .. } | Order::RegionalSupport { .. }
        | Order::HospitalApproach { .. } | Order::Scout { .. } | Order::ReconMove { .. }
        | Order::FallBack { .. } | Order::CrateMove { .. } | Order::CrateStop { .. }
        | Order::Attack { .. } | Order::Advance { .. } | Order::Engage { .. }
        | Order::CombatMove { .. } | Order::InfantryPose { .. }
        | Order::GuardGround { .. } | Order::EvadeGround { .. }
        | Order::MusterMove { .. } | Order::WithdrawalMove { .. }
        | Order::WithdrawalStop { .. } | Order::FortificationMove { .. }
        | Order::Harvest { .. } | Order::RecoverHarvest { .. } => ActionClass::Replaceable,
        _ => ActionClass::Irreversible,
    }
}

/// True when a fresh runtime/W15 Proposal is the same logical action as a
/// drained StagedIntent, so an admission gate may let it proceed to final W15/
/// Gateway submit. A pre-admission staged intent (task 0 / revision 0) matches
/// the later W15-assigned task; an existing staged intent requires the exact
/// task and revision. Correlation only; never proof of acceptance.
pub fn proposal_matches_staged(proposal: &Proposal<Order>, staged: &StagedIntent) -> bool {
    proposal.actor == staged.actor
        && proposal.domain == staged.domain
        && proposal.action == staged.order
        && (staged.task == TaskId(0)
            || (proposal.task == staged.task
                && (staged.task_revision == 0 || proposal.revision == staged.task_revision)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use skylyn::core::intent_queue::{BackpressureReason, QueueConfig, RejectReason};
    use skylyn::ra2::CellKey;
    use skylyn::ra2::runtime::reinforce::Product;

    fn stamp() -> QueueStamp {
        QueueStamp { session: 9, grant: 7, authority_epoch: 1, rule_digest: 0xabc }
    }
    fn actor(n: i64) -> ActorId {
        ActorId { session: 9, native: n, incarnation: 1 }
    }
    fn all_live(_: ActorId) -> bool { true }
    fn all_auth(_: ActorId, _: Domain) -> bool { true }
    fn all_target(_: &TargetRef) -> bool { true }
    fn ctx(now: Tick) -> ValidationContext<'static> {
        ValidationContext { now, actor_live: &all_live, actor_authorized: &all_auth,
            target_valid: &all_target, quota_available: true }
    }
    fn move_order(n: i64, cell: i64) -> Order {
        Order::ManualMove { ty: 70, at: CellKey(n), cell: CellKey(cell) }
    }
    fn stage_move(now: Tick, n: i64) -> StageIntent {
        StageIntent::new(actor(n), TaskId(n as u64), Domain::Forces,
            move_order(n, 1000 + n), now, 10_000)
    }
    fn ready_one(bridge: &mut IntentBridge, now: Tick) -> StagedIntent {
        let batch = bridge.drain_batch(now, BridgeBudget::new(10, 10), &ctx(now));
        assert!(batch.intents.len() <= 1);
        batch.intents.into_iter().next().expect("one staged intent")
    }

    #[test]
    fn stage_dedup_replacement_witness_effect_cancel_and_refusal_roundtrip() {
        let now = 10;
        let mut b = IntentBridge::new(stamp(), BridgeConfig::default());
        let outcome = b.stage_intent(stage_move(now, 1), now).unwrap();
        let id1 = match outcome { StageOutcome::Queued(id) => id, other => panic!("{other:?}") };
        assert_eq!(b.stage(id1), Some(IntentStage::Queued));
        assert_eq!(b.metrics().queued, 1);
        assert_eq!(b.metrics().depth, 1);
        assert!(b.stage_intent(stage_move(now, 1), now).unwrap() == StageOutcome::Duplicate(id1));
        assert_eq!(b.metrics().duplicate, 1);
        // Same actor/scope different action replaces the replaceable local intent.
        let mut replaced = stage_move(now, 1);
        replaced.order = move_order(1, 2000);
        let id2 = match b.stage_intent(replaced, now).unwrap() {
            StageOutcome::Replaced { intent_id, superseded } => {
                assert_eq!(superseded, id1); intent_id
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(b.stage(id1), Some(IntentStage::Superseded));
        assert_eq!(b.metrics().replaced, 1);
        assert_eq!(b.metrics().queued, 2);
        let drained = b.drain_batch(now, BridgeBudget::new(10, 10), &ctx(now));
        assert_eq!(drained.intents.len(), 1);
        let staged = &drained.intents[0];
        assert_eq!(staged.intent_id, id2);
        assert_eq!(staged.actor, actor(1));
        assert_eq!(staged.order, move_order(1, 2000));
        assert_eq!(staged.class, ActionClass::Replaceable);
        assert_eq!(staged.scope, CommandScope::ManualMove);
        assert_eq!(b.stage(id2), Some(IntentStage::AwaitingFinal));
        assert!(b.submission_witness(id2).is_none(), "no fake ticket/witness before accept");
        // No native submission without a real Gateway witness.
        assert_eq!(b.record_native_submitted(id2, NativeSubmissionWitness::from_gateway(0, now), now),
            Err(BridgeError::InvalidWitness));
        assert_eq!(b.record_effect(id2, now), Err(BridgeError::NotNativeSubmitted));
        assert_eq!(b.record_native_submitted(id2, NativeSubmissionWitness::from_gateway(7, now), now),
            Ok(()));
        assert_eq!(b.stage(id2), Some(IntentStage::NativeSubmitted));
        assert_eq!(b.submission_witness(id2).map(|w| w.attempt_id()), Some(7));
        assert_eq!(b.metrics().submitted, 1);
        b.record_effect(id2, now).unwrap();
        assert_eq!(b.metrics().effects, 1);
        assert_eq!(b.record_effect(id1, now), Err(BridgeError::NotNativeSubmitted));
        // Accepted native order is never locally withdrawn.
        assert_eq!(b.record_cancelled(id2, CancelReason::UserRevoked, now),
            CancelOutcome::AlreadyNativeSubmitted);
        assert_eq!(b.metrics().cancelled, 0);
        // Local refusal defers with bounded retry, then revalidates.
        let id3 = match b.stage_intent(stage_move(now, 2), now).unwrap() {
            StageOutcome::Queued(id) => id, other => panic!("{other:?}") };
        let taken = ready_one(&mut b, now);
        assert_eq!(taken.intent_id, id3);
        assert_eq!(b.record_refused(id3, Some(now + 5), now).unwrap(),
            RefusedOutcome::Deferred { retry_at: Some(now + 5) });
        assert_eq!(b.stage(id3), Some(IntentStage::Deferred));
        assert!(b.drain_batch(now + 1, BridgeBudget::new(10, 10), &ctx(now + 1)).intents.is_empty());
        let retried = b.drain_batch(now + 5, BridgeBudget::new(10, 10), &ctx(now + 5));
        assert_eq!(retried.intents.len(), 1);
        assert_eq!(retried.intents[0].intent_id, id3);
        assert_eq!(b.record_refused(id3, None, now + 5).unwrap(),
            RefusedOutcome::Deferred { retry_at: Some(now + 5 + 60) });
        // Cancel a local (deferred) intent.
        assert!(matches!(b.record_cancelled(id3, CancelReason::ManualOverride, now + 5),
            CancelOutcome::Cancelled { previous: IntentStage::Deferred, .. }));
        assert_eq!(b.metrics().cancelled, 1);
        // Irreversible conflict/dedup.
        let irr = StageIntent::new(actor(3), TaskId(3), Domain::Production,
            Order::Queue(100), now, 10_000);
        let irr_id = match b.stage_intent(irr.clone(), now).unwrap() {
            StageOutcome::Queued(id) => id, other => panic!("{other:?}") };
        let other_irr = StageIntent::new(actor(3), TaskId(3), Domain::Production,
            Order::Queue(101), now, 10_000);
        assert_eq!(b.stage_intent(other_irr, now).unwrap(),
            StageOutcome::Conflict { existing: irr_id });
        assert_eq!(b.stage_intent(irr, now).unwrap(), StageOutcome::Duplicate(irr_id));
        assert_eq!(b.metrics().conflict, 1);
        assert_eq!(b.metrics().backpressure, 0);
        // Native refusal after acceptance is only recorded; queue keeps NativeSubmitted.
        let irr_taken = b.drain_batch(now + 5, BridgeBudget::new(10, 10), &ctx(now + 5));
        assert_eq!(irr_taken.intents.len(), 1);
        assert_eq!(irr_taken.intents[0].intent_id, irr_id);
        b.record_native_submitted(irr_id, NativeSubmissionWitness::from_gateway(9, now + 5), now + 5).unwrap();
        assert_eq!(b.record_refused(irr_id, None, now + 5).unwrap(), RefusedOutcome::NativeRefusalRecorded);
        assert_eq!(b.stage(irr_id), Some(IntentStage::NativeSubmitted));
        // Two prior local refusals (id3) plus this native refusal observation.
        assert_eq!(b.metrics().refused, 3);
    }

    #[test]
    fn frame_budget_shared_limit_and_capacity_backpressure() {
        let now = 10;
        let cfg = BridgeConfig { queue: QueueConfig { capacity: 4, irreversible_reserve: 1, ..QueueConfig::default() },
            max_orders_per_frame: 100, max_unit_entries_per_frame: 100, max_validations_per_frame: 100,
            ..BridgeConfig::default() };
        let mut b = IntentBridge::new(stamp(), cfg);
        for n in 1..=3 {
            assert!(matches!(b.stage_intent(stage_move(now, n), now).unwrap(), StageOutcome::Queued(_)));
        }
        assert_eq!(b.stage_intent(stage_move(now, 4), now).unwrap(),
            StageOutcome::Backpressure(BackpressureReason::ReplaceableCapacity));
        let irr = StageIntent::new(actor(9), TaskId(9), Domain::Production, Order::Queue(100), now, 10_000);
        assert!(matches!(b.stage_intent(irr, now).unwrap(), StageOutcome::Queued(_)));
        let irr2 = StageIntent::new(actor(10), TaskId(10), Domain::Production, Order::Queue(101), now, 10_000);
        assert_eq!(b.stage_intent(irr2, now).unwrap(),
            StageOutcome::Backpressure(BackpressureReason::IrreversibleCapacity));
        assert_eq!(b.metrics().backpressure, 2);
        let first = b.drain_batch(now, BridgeBudget::new(100, 100), &ctx(now));
        assert_eq!(first.intents.len(), 4);
        assert_eq!(first.orders_used_this_frame, 4);
        assert_eq!(first.entries_used_this_frame, 4);
        assert_eq!(first.orders_left_this_frame, 96);
        assert!(first.budget_exhausted == false);
        // 200 intents under a 100-order/100-entry shared frame cap: 100 then 0 same frame.
        let cfg200 = BridgeConfig { queue: QueueConfig::default(),
            max_orders_per_frame: 100, max_unit_entries_per_frame: 100, max_validations_per_frame: 100,
            ..BridgeConfig::default() };
        let mut b2 = IntentBridge::new(stamp(), cfg200);
        for n in 1..=200 {
            assert!(matches!(b2.stage_intent(stage_move(now, n), now).unwrap(), StageOutcome::Queued(_)));
        }
        let first = b2.drain_batch(now, BridgeBudget::new(100, 100), &ctx(now));
        assert_eq!(first.intents.len(), 100);
        assert!(first.budget_exhausted);
        assert!(first.validation.checked <= 100);
        let second = b2.drain_batch(now, BridgeBudget::new(100, 100), &ctx(now));
        assert!(second.intents.is_empty() && second.budget_exhausted);
        for intent in &first.intents {
            b2.record_native_submitted(intent.intent_id,
                NativeSubmissionWitness::from_gateway(100 + intent.intent_id.0, now), now).unwrap();
        }
        let next = b2.drain_batch(now + 1, BridgeBudget::new(100, 100), &ctx(now + 1));
        assert_eq!(next.intents.len(), 100);
        assert_eq!(b2.metrics().submitted, 100);
        assert_eq!(b2.metrics().depth, 100);
        for intent in &next.intents {
            b2.record_native_submitted(intent.intent_id,
                NativeSubmissionWitness::from_gateway(500 + intent.intent_id.0, now + 1), now + 1).unwrap();
        }
        assert_eq!(b2.metrics().submitted, 200);
        assert_eq!(b2.metrics().drained, 200);
        assert_eq!(b2.metrics().depth, 0);
        assert_eq!(b2.metrics().queued, 200);
    }

    #[test]
    fn twenty_thousand_intents_100_unit_batches_and_context_invalidation() {
        let now = 10;
        let cfg = BridgeConfig { queue: QueueConfig::default(),
            max_orders_per_frame: 100, max_unit_entries_per_frame: 100, max_validations_per_frame: 100,
            ..BridgeConfig::default() };
        let mut b = IntentBridge::new(stamp(), cfg);
        for n in 1..=20_000i64 {
            let intent = StageIntent::new(actor(n), TaskId(n as u64), Domain::Forces,
                move_order(n, 1_000_000 + n), now, 100_000);
            assert!(matches!(b.stage_intent(intent, now).unwrap(), StageOutcome::Queued(_)));
        }
        assert_eq!(b.metrics().depth, 20_000);
        assert_eq!(b.metrics().queued, 20_000);
        let mut frames = 0usize;
        let mut submitted = 0usize;
        let mut effects = 0usize;
        let mut tick = now;
        loop {
            frames += 1;
            assert!(frames <= 250, "bounded 100-unit batch loop");
            let batch = b.drain_batch(tick, BridgeBudget::new(100, 100), &ctx(tick));
            assert!(batch.intents.len() <= 100);
            assert!(batch.validation.checked <= 100);
            if batch.intents.is_empty() { break; }
            for intent in &batch.intents {
                assert_eq!(b.stage(intent.intent_id), Some(IntentStage::AwaitingFinal));
                let attempt = 10_000 + intent.intent_id.0;
                b.record_native_submitted(intent.intent_id,
                    NativeSubmissionWitness::from_gateway(attempt, tick), tick).unwrap();
                b.record_effect(intent.intent_id, tick).unwrap();
                submitted += 1;
                effects += 1;
            }
            if submitted == 20_000 { break; }
            tick += 1;
        }
        assert_eq!(frames, 200, "20k at 100 units/frame");
        assert_eq!((submitted, effects), (20_000, 20_000));
        let m = b.metrics();
        assert_eq!((m.submitted, m.drained, m.effects, m.depth), (20_000, 20_000, 20_000, 0));
        assert_eq!(b.queue().live_count(), 0);
        // Authority/rule/session context invalidation blocks old staged intents O(1).
        let mut old_ids = Vec::new();
        for n in 30_001..=30_500i64 {
            let intent = StageIntent::new(actor(n), TaskId(n as u64), Domain::Forces,
                move_order(n, 2_000_000 + n), tick, 10_000);
            match b.stage_intent(intent, tick).unwrap() {
                StageOutcome::Queued(id) => old_ids.push(id), other => panic!("{other:?}"),
            }
        }
        let report = b.observe_context(QueueStamp { authority_epoch: 2, ..stamp() });
        assert!(report.changed);
        assert_eq!(report.invalidated, 500);
        assert_eq!(b.metrics().invalidated, 500);
        assert_eq!(b.metrics().depth, 0);
        assert!(b.drain_batch(tick + 1, BridgeBudget::new(100, 100), &ctx(tick + 1)).intents.is_empty());
        for id in &old_ids {
            assert_eq!(b.stage(*id), Some(IntentStage::Invalidated));
        }
        // New context works and roundtrips a fresh order.
        let new_id = match b.stage_intent(StageIntent::new(actor(99_001), TaskId(99_001),
            Domain::Forces, move_order(99_001, 3_000_000), tick + 1, 10_000), tick + 1).unwrap() {
            StageOutcome::Queued(id) => id, other => panic!("{other:?}"),
        };
        let batch = b.drain_batch(tick + 2, BridgeBudget::new(100, 100), &ctx(tick + 2));
        assert_eq!(batch.intents.len(), 1);
        assert_eq!(batch.intents[0].intent_id, new_id);
        b.record_native_submitted(new_id, NativeSubmissionWitness::from_gateway(77_001, tick + 2), tick + 2).unwrap();
        // Rule digest change invalidates staged work too; old-session staging is rejected.
        let rid = match b.stage_intent(StageIntent::new(actor(99_002), TaskId(99_002),
            Domain::Forces, move_order(99_002, 3_100_000), tick + 3, 10_000), tick + 3).unwrap() {
            StageOutcome::Queued(id) => id, other => panic!("{other:?}"),
        };
        let rr = b.observe_context(QueueStamp { rule_digest: 0xdef, authority_epoch: 2, ..stamp() });
        assert!(rr.changed && rr.invalidated == 1);
        assert_eq!(b.stage(rid), Some(IntentStage::Invalidated));
        let bad = StageIntent::new(ActorId { session: 8, native: 1, incarnation: 1 }, TaskId(1),
            Domain::Forces, move_order(1, 1), tick + 4, 10_000);
        assert_eq!(b.stage_intent(bad, tick + 4).unwrap(),
            StageOutcome::Rejected(RejectReason::InvalidSession));
        assert_eq!(b.metrics().rejected, 1);
        let sr = b.observe_context(QueueStamp { session: 10, grant: 8, authority_epoch: 1, rule_digest: 0xabc });
        assert!(sr.changed);
    }

    #[test]
    fn order_derivation_is_deterministic_and_exclusive_scope_is_preserved() {
        let now = 10;
        assert_eq!(order_signature(&move_order(1, 2)), order_signature(&move_order(1, 2)));
        assert_ne!(order_signature(&move_order(1, 2)), order_signature(&move_order(1, 3)));
        assert_eq!(order_scope(&move_order(1, 2), actor(1)), CommandScope::ManualMove);
        assert_eq!(order_scope(&Order::Queue(100), actor(1)), CommandScope::Building);
        assert_eq!(order_scope(&Order::Train(42, Product::Armor), actor(1)), CommandScope::Vehicle);
        assert_eq!(order_class(&move_order(1, 2)), ActionClass::Replaceable);
        assert_eq!(order_class(&Order::Queue(100)), ActionClass::Irreversible);
        assert_eq!(order_target(&move_order(1, 77), order_signature(&move_order(1, 77))).cell, 77);
        // Different exclusive scopes on one actor are independent bridge slots.
        let mut b = IntentBridge::with_default(stamp());
        let a = b.stage_intent(stage_move(now, 5), now).unwrap();
        let building = StageIntent::new(actor(5), TaskId(5), Domain::Production,
            Order::Queue(100), now, 10_000);
        let c = b.stage_intent(building, now).unwrap();
        assert!(matches!((a, c), (StageOutcome::Queued(_), StageOutcome::Queued(_))));
        assert_eq!(b.metrics().depth, 2);
        // Same-tick invalid manual-ish rejection: expired window.
        let expired = StageIntent::new(actor(6), TaskId(6), Domain::Forces,
            move_order(6, 9), now, 10).expires_at(now);
        assert_eq!(b.stage_intent(expired, now).unwrap(),
            StageOutcome::Rejected(RejectReason::ExpiredWindow));
    }
}
