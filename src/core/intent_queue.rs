//! LogicalCommandQueue: staged, cancellable local desired intents between policy/
//! W15 logical selection and the existing Gateway.
//!
//! This is deliberately NOT a second Gateway and NOT a native outbox. A queued,
//! deferred or ready intent has no native ticket, no Gateway attempt and no
//! Host acceptance. Only [`LogicalCommandQueue::record_native_submission`] /
//! [`LogicalCommandQueue::record_group_chunk_submission`] may move an intent to
//! [`IntentStage::NativeSubmitted`], and only with a caller-supplied
//! [`NativeSubmissionWitness`] obtained from the real Gateway after Host
//! acceptance. Ticket/attempt ownership stays with Gateway/Recovery.
//!
//! Design properties:
//! - stable internal `IntentId` (never reused, never a native sequence/ticket);
//! - O(1) epoch/session/grant/authority/rule-digest barrier via a monotonic
//!   queue barrier: no intent scan is needed to block old work, and cleanup is
//!   incremental with a bounded cursor;
//! - indexed canonical dedup + per-actor/scope (or cohort) exclusive ownership;
//! - 8 priority buckets, FIFO rings, deterministic ring/sequence tie-breaks and
//!   bounded aging promotion (no full-queue sort or random iteration);
//! - finite TTL expiry index and bounded terminal summaries;
//! - cohort/group intents keep one shared template plus a member cursor and
//!   emit chunks bounded by `max_chunk_units`, never above Host Order MAX_UNITS.
//! - one caller frame budget covers both single orders and group chunk unit
//!   entries; the queue never bumps a native frame/ordinal counter itself.
//!
//! Integration hooks (Runtime/W15/Gateway owners; this module changes none of them):
//! 1. Policy / W15 logical collect builds `IntentDraft` or `GroupIntentDraft` and
//!    calls `propose` / `propose_group` once per frame with the current `QueueStamp`.
//! 2. `plan` records logical selection; `queue` stages the cancellable local
//!    desired intent; `defer` records NotDue / Quota / FinalBackpressure without
//!    manufacturing a native submit; `validate_ready` performs current actor,
//!    target, authority, session/grant/rule barrier and quota revalidation.
//! 3. `take_ready(now, DrainBudget)` drains at most one shared frame's orders and
//!    unit entries. Final W15 review and the existing Gateway remain authoritative.
//!    Only after real Host acceptance call `record_native_submission` (single) or
//!    `record_group_chunk_submission` (exact chunk) with the existing Gateway
//!    attempt id via `NativeSubmissionWitness::from_gateway`; never pass a local
//!    sequence or reuse an old ticket across frames.
//! 4. Final refusal/backpressure calls `defer` or `cancel_intent`; already accepted
//!    native orders/chunks are never withdrawn by cancelling remaining local work.
//! 5. On session/grant/authority-epoch/rule-digest change or manual revoke call
//!    `observe_context` / `invalidate_all` for the O(1) barrier, and call
//!    `cleanup_invalid` / `expire_due` incrementally with bounded limits.
//! 6. Memory: default capacity 24,576 leaves 20,000 actor intents plus lanes;
//!    each slot stores one template + metadata (caller keeps `A` and `claims`
//!    compact); cohort intents store one template + sorted member cursor and
//!    materialize at most `max_chunk_units` members per chunk. Actual linear
//!    memory measurement belongs to the real WASM stress harness.

use super::{ActorId, CommandScope, Domain, Resource, TaskId, Tick};
use std::collections::{BTreeMap, BTreeSet, Bound, VecDeque};

/// Host Order unit-list ceiling observed by the architecture plan (last round 1024).
pub const HOST_ORDER_MAX_UNITS: usize = 1024;
/// Host shared SimModule per-frame order ceiling (not a target to saturate).
pub const HOST_MAX_ORDERS_PER_FRAME: usize = 256;
/// Host shared SimModule per-frame unit-entry ceiling (all callbacks share it).
pub const HOST_MAX_UNIT_ENTRIES_PER_FRAME: usize = 4096;
/// Default queue capacity: 20,000 own-actor intents plus bounded economic,
/// ability, house-wide and irreversible pending lanes.
pub const DEFAULT_CAPACITY: usize = 24_576;
/// Capacity reserved so replaceable intents cannot consume the irreversible lane.
pub const DEFAULT_IRREVERSIBLE_RESERVE: usize = 512;
/// Number of priority buckets (priority byte high 3 bits).
pub const PRIORITY_BUCKETS: usize = 8;
/// Default aging interval in ticks: each interval boosts an effective bucket.
pub const DEFAULT_AGING_INTERVAL: Tick = 120;
/// Bound on terminal summaries retained for diagnostics/query; native obligations
/// remain owned by Gateway/Recovery after the queue records their witness.
pub const MAX_TERMINAL_RECORDS: usize = 2048;
/// Bound on per-group chunk witness history retained in the terminal summary.
pub const MAX_GROUP_CHUNK_HISTORY: usize = 256;

/// Stable internal intent identity. Never a native sequence or ticket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IntentId(pub u64);

/// Stable logical cohort/group token supplied by the caller (not a Host handle).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CohortId(pub u64);

/// Priority byte; larger is more urgent. Buckets use the high 3 bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Priority(pub u8);
impl Priority {
    pub const BACKGROUND: Self = Self(0);
    pub const LOW: Self = Self(64);
    pub const NORMAL: Self = Self(128);
    pub const HIGH: Self = Self(192);
    pub const CRITICAL: Self = Self(255);
    pub const fn bucket(self) -> usize {
        let b = (self.0 >> 5) as usize;
        if b >= PRIORITY_BUCKETS { PRIORITY_BUCKETS - 1 } else { b }
    }
}

/// Deterministic caller-computed signature of the desired action (kind, target,
/// parameters). Equal signatures are treated as the same canonical action; the
/// queue uses this stable value rather than hashing arbitrary action objects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ActionSignature(pub [u64; 4]);
impl ActionSignature {
    pub const fn new(kind: u64, identity: u64, cell: u64, params: u64) -> Self {
        Self([kind, identity, cell, params])
    }
}

/// Engine-neutral target identity for current-fact revalidation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TargetRef {
    pub kind: u64,
    pub identity: u64,
    pub cell: i64,
}

/// Replaceable/idempotent movement/guard intents may be coalesced or superseded
/// locally. Irreversible effects (production/cancel, sale, deploy, conversion,
/// ability, specialist/exact repair/spy, etc.) get one pending lane and are
/// never silently evicted or locally withdrawn after native submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ActionClass {
    Replaceable,
    Irreversible,
}

/// Group native-order chunking policy. `Partial` permits one bounded chunk per
/// native order while keeping the remaining cursor; `Atomic` requires the whole
/// cohort in one native Order and is rejected when it exceeds the unit ceiling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChunkPolicy {
    Partial,
    Atomic,
}

/// Authority/session/grant/authority-epoch/rule-digest context. Any change bumps
/// the queue barrier once and invalidates all old intents in O(1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueueStamp {
    pub session: u64,
    pub grant: u64,
    pub authority_epoch: u64,
    pub rule_digest: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueConfig {
    pub capacity: usize,
    /// Slots reserved for irreversible intents; replaceable intents stop at
    /// `capacity - irreversible_reserve.min(capacity)`.
    pub irreversible_reserve: usize,
    /// Must be >= 1; clamped to `HOST_ORDER_MAX_UNITS` on construction.
    pub max_chunk_units: usize,
    /// Aging step in ticks; zero is sanitized to one.
    pub aging_interval: Tick,
}
impl Default for QueueConfig {
    fn default() -> Self {
        Self {
            capacity: DEFAULT_CAPACITY,
            irreversible_reserve: DEFAULT_IRREVERSIBLE_RESERVE,
            max_chunk_units: HOST_ORDER_MAX_UNITS,
            aging_interval: DEFAULT_AGING_INTERVAL,
        }
    }
}
impl QueueConfig {
    pub fn sanitized(mut self) -> Self {
        self.max_chunk_units = self.max_chunk_units.clamp(1, HOST_ORDER_MAX_UNITS);
        self.aging_interval = self.aging_interval.max(1);
        if self.capacity == 0 { self.capacity = 1; }
        if self.irreversible_reserve > self.capacity {
            self.irreversible_reserve = self.capacity;
        }
        self
    }
}

/// Per-take frame budget shared by all intents drained in one callback/frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrainBudget {
    pub max_orders: usize,
    pub max_unit_entries: usize,
}
impl Default for DrainBudget {
    fn default() -> Self {
        Self {
            max_orders: HOST_MAX_ORDERS_PER_FRAME,
            max_unit_entries: HOST_MAX_UNIT_ENTRIES_PER_FRAME,
        }
    }
}
impl DrainBudget {
    pub fn new(max_orders: usize, max_unit_entries: usize) -> Self {
        Self { max_orders, max_unit_entries }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingReason {
    NotDue,
    FactsUnknown,
    Quota,
    FinalBackpressure,
    FinalRefused,
    DeferredByPolicy,
    AwaitingEligibleChunk,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelReason {
    Superseded,
    PolicyCancelled,
    UserRevoked,
    ManualOverride,
    SessionChanged,
    GrantChanged,
    AuthorityLost,
    RuleDigestChanged,
    BarrierInvalidated,
    ActorLost,
    TargetChanged,
    FinalRejected,
    Expired,
}

/// Staged logical lifecycle. `AwaitingFinal` means handed to final W15/Gateway
/// review outside this queue; it is STILL not native submitted. Only
/// `NativeSubmitted` requires a Gateway witness. Terminal stages except
/// NativeSubmitted are local dispositions, not native withdrawal claims.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IntentStage {
    Proposed,
    Planned,
    Queued,
    Deferred,
    Ready,
    AwaitingFinal,
    NativeSubmitted,
    Cancelled,
    Expired,
    Superseded,
    Invalidated,
}
impl IntentStage {
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::NativeSubmitted | Self::Cancelled | Self::Expired
            | Self::Superseded | Self::Invalidated)
    }
    pub const fn is_local_pending(self) -> bool {
        !self.is_terminal()
    }
    pub const fn is_native_submitted(self) -> bool {
        matches!(self, Self::NativeSubmitted)
    }
}

/// Single-actor ownership (with optional cohort token) or explicit cohort token.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IntentSubject {
    Actor { actor: ActorId, cohort: Option<CohortId> },
    Cohort { cohort: CohortId },
}

/// Shared per-intent desired template. Cloned once per native handoff, never
/// duplicated per group member.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntentTemplate<A> {
    pub task: TaskId,
    pub task_revision: u64,
    pub domain: Domain,
    /// Exclusive native command scope used for actor mutual exclusion.
    pub scope: CommandScope,
    pub desired: A,
    pub signature: ActionSignature,
    pub priority: Priority,
    pub due_at: Tick,
    pub expires_at: Tick,
    pub source_revision: u64,
    pub class: ActionClass,
    /// Required logical resource claims (not paid, not leased by the queue).
    pub claims: Vec<Resource>,
    pub target: TargetRef,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntentDraft<A> {
    pub template: IntentTemplate<A>,
    pub actor: ActorId,
    pub cohort: Option<CohortId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupIntentDraft<A> {
    pub template: IntentTemplate<A>,
    pub cohort: CohortId,
    pub members: Vec<ActorId>,
    pub chunking: ChunkPolicy,
}

/// Real Gateway-side witness passed in after Host accepted the native order.
/// The queue never constructs tickets/attempts: callers pass the existing
/// Gateway attempt id (and the Gateway remains the NativeTicket owner).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeSubmissionWitness {
    attempt_id: u64,
    tick: Tick,
}
impl NativeSubmissionWitness {
    /// Only call with an attempt created by the existing Gateway after actual
    /// Host acceptance; never with a local queue sequence or provisional id.
    pub const fn from_gateway(attempt_id: u64, tick: Tick) -> Self {
        Self { attempt_id, tick }
    }
    pub const fn attempt_id(self) -> u64 { self.attempt_id }
    pub const fn tick(self) -> Tick { self.tick }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupChunkRecord {
    pub index: u32,
    pub start: usize,
    pub end: usize,
    pub units: usize,
    pub witness: NativeSubmissionWitness,
    pub submitted_at: Tick,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupCursor {
    pub members: Vec<ActorId>,
    pub cursor: usize,
    pub chunking: ChunkPolicy,
    pub inflight: Option<(usize, usize)>,
    pub chunks_submitted: u32,
    pub units_submitted: u64,
    pub chunks: Vec<GroupChunkRecord>,
}

#[derive(Clone, Debug)]
struct IntentRecord<A> {
    id: IntentId,
    template: IntentTemplate<A>,
    subject: IntentSubject,
    stage: IntentStage,
    created_at: Tick,
    queued_at: Option<Tick>,
    pending_reason: Option<PendingReason>,
    last_validation: Option<Tick>,
    finalizing_at: Option<Tick>,
    stamp: QueueStamp,
    barrier: u64,
    seq: u64,
    delayed_at: Option<Tick>,
    group: Option<GroupCursor>,
}

impl<A> IntentRecord<A> {
    fn canonical_key(&self) -> CanonicalKey {
        match self.subject {
            IntentSubject::Actor { actor, cohort } => CanonicalKey {
                actor: Some(actor), cohort,
                scope: self.template.scope,
                task: self.template.task,
                task_revision: self.template.task_revision,
                signature: self.template.signature,
            },
            IntentSubject::Cohort { cohort } => CanonicalKey {
                actor: None, cohort: Some(cohort),
                scope: self.template.scope,
                task: self.template.task,
                task_revision: self.template.task_revision,
                signature: self.template.signature,
            },
        }
    }
    fn exclusive_key(&self) -> ExclusiveKey {
        match self.subject {
            IntentSubject::Actor { actor, .. } => ExclusiveKey::Actor {
                actor, scope: self.template.scope,
            },
            IntentSubject::Cohort { cohort } => ExclusiveKey::Cohort(cohort),
        }
    }
    fn priority(&self) -> Priority { self.template.priority }
}

/// Indexed dedup key: actor (incl. incarnation/session) + cohort + scope +
/// task/revision + action signature. For a cohort intent actor is `None`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CanonicalKey {
    pub actor: Option<ActorId>,
    pub cohort: Option<CohortId>,
    pub scope: CommandScope,
    pub task: TaskId,
    pub task_revision: u64,
    pub signature: ActionSignature,
}

/// One live local intent per actor+exclusive scope, or per cohort token.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExclusiveKey {
    Actor { actor: ActorId, scope: CommandScope },
    Cohort(CohortId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InsertOutcome {
    Inserted(IntentId),
    Replaced { intent_id: IntentId, superseded: IntentId },
    Duplicate(IntentId),
    Backpressure(BackpressureReason),
    Conflict { existing: IntentId },
    Rejected(RejectReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackpressureReason {
    ReplaceableCapacity,
    IrreversibleCapacity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RejectReason {
    InvalidSession,
    EmptyCohort,
    InvalidWindow,
    ExpiredWindow,
    AtomicExceedsChunkLimit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueError {
    UnknownIntent,
    InvalidStage { found: IntentStage },
    InvalidWitness,
    GroupOnly,
    SingleOnly,
    CursorMismatch,
    SubmittedUnitsMismatch,
    EffectNotSubmitted,
    EffectAlreadyObserved,
    EffectBeforeSubmission,
}

/// Result of cancelling every live local intent touching one actor (manual
/// hold / player takeover). Already-native-submitted chunks stay untouched;
/// only remaining local work is withdrawn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActorCancelReport {
    pub examined: usize,
    pub cancelled: Vec<IntentId>,
    /// Native chunks already accepted for cancelled group intents; these are
    /// preserved and never withdrawn by local cancellation.
    pub native_chunks: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CancelOutcome {
    Cancelled { previous: IntentStage, native_chunks: usize },
    AlreadyNativeSubmitted,
    AlreadyTerminal(IntentStage),
    UnknownIntent,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BarrierReport {
    pub changed: bool,
    pub barrier: u64,
    pub invalidated: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExpireReport {
    pub removed: usize,
    pub examined: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CleanupReport {
    pub examined: usize,
    pub removed: usize,
    pub scan_complete: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValidationOutcome {
    Ready(IntentId),
    Deferred(PendingReason),
    Invalidated(CancelReason),
    Expired,
    InvalidStage(IntentStage),
    UnknownIntent,
}

/// Current fact/authority/quota callback bundle for revalidation before final
/// W15/Gateway admission. Group per-member final gates still run on each chunk.
pub struct ValidationContext<'a> {
    pub now: Tick,
    pub actor_live: &'a dyn Fn(ActorId) -> bool,
    pub actor_authorized: &'a dyn Fn(ActorId, Domain) -> bool,
    pub target_valid: &'a dyn Fn(&TargetRef) -> bool,
    pub quota_available: bool,
}

/// Single intent handed to final W15/Gateway review. Still local (no ticket).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadyIntent<A> {
    pub intent_id: IntentId,
    pub actor: ActorId,
    pub cohort: Option<CohortId>,
    pub template: IntentTemplate<A>,
    pub queued_at: Tick,
    pub last_validation: Tick,
}

/// One bounded native-order chunk of a cohort intent. All members are for the
/// same template/target/value; the caller must still pass each actor's current
/// final gate, W15 review and Gateway admission before native submission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadyGroupChunk<A> {
    pub intent_id: IntentId,
    pub cohort: CohortId,
    pub chunk_index: u32,
    pub cursor_start: usize,
    pub cursor_end: usize,
    pub total_members: usize,
    pub members: Vec<ActorId>,
    pub atomic: bool,
    pub template: IntentTemplate<A>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadyWork<A> {
    Single(ReadyIntent<A>),
    Group(ReadyGroupChunk<A>),
}
impl<A> ReadyWork<A> {
    pub fn intent_id(&self) -> IntentId {
        match self { Self::Single(s) => s.intent_id, Self::Group(g) => g.intent_id }
    }
    pub fn unit_entries(&self) -> usize {
        match self { Self::Single(_) => 1, Self::Group(g) => g.members.len() }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GroupChunkOutcome {
    pub cursor: usize,
    pub remaining: usize,
    pub completed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalSummary {
    pub intent_id: IntentId,
    pub stage: IntentStage,
    pub subject: IntentSubject,
    pub task: TaskId,
    pub scope: CommandScope,
    pub at: Tick,
    pub reason: Option<CancelReason>,
    pub superseded_by: Option<IntentId>,
    pub native_attempt: Option<u64>,
    pub native_tick: Option<Tick>,
    /// Tick at which independent post-submission effect observation was
    /// recorded; accepted at most once per native-submitted intent.
    pub effect_observed_at: Option<Tick>,
    pub group_chunks_submitted: u32,
    pub group_units_submitted: u64,
    pub group_chunks: Vec<GroupChunkRecord>,
}

/// Public read-only snapshot of a live (or logically invalidated) intent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntentView<A> {
    pub id: IntentId,
    pub stage: IntentStage,
    pub subject: IntentSubject,
    pub template: IntentTemplate<A>,
    pub created_at: Tick,
    pub queued_at: Option<Tick>,
    pub pending_reason: Option<PendingReason>,
    pub last_validation: Option<Tick>,
    pub group_cursor: Option<usize>,
    pub group_total: Option<usize>,
    pub chunking: Option<ChunkPolicy>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueueStats {
    pub inserted: u64,
    pub duplicates: u64,
    pub replaced: u64,
    pub backpressured: u64,
    pub rejected: u64,
    pub planned: u64,
    pub queued: u64,
    pub deferred: u64,
    pub validated_ready: u64,
    pub cancelled: u64,
    pub superseded: u64,
    pub expired: u64,
    pub invalidated: u64,
    pub native_submitted: u64,
    pub group_chunks_submitted: u64,
    pub group_units_submitted: u64,
    pub cleanup_removed: u64,
    pub barriers: u64,
}

/// Pure staged intent queue. All iteration uses ordered containers/rings; no
/// wall clock, random state or hash iteration affects selection order.
pub struct LogicalCommandQueue<A> {
    config: QueueConfig,
    stamp: QueueStamp,
    barrier: u64,
    next_id: u64,
    next_seq: u64,
    records: BTreeMap<IntentId, IntentRecord<A>>,
    canonical: BTreeMap<CanonicalKey, IntentId>,
    exclusive: BTreeMap<ExclusiveKey, IntentId>,
    queued_rings: [VecDeque<IntentId>; PRIORITY_BUCKETS],
    ready_rings: [VecDeque<IntentId>; PRIORITY_BUCKETS],
    delayed: BTreeSet<(Tick, IntentId)>,
    expiry: BTreeSet<(Tick, IntentId)>,
    /// Live (and lazily tombstoned) single-actor intents keyed by actor.
    /// Enables per-actor hold/takeover revocation without scanning the whole
    /// queue. Cohort intents stay under their cohort key and are never
    /// cancelled for one member's hold.
    actor_index: BTreeMap<ActorId, BTreeSet<IntentId>>,
    cleanup_cursor: Option<IntentId>,
    live_replaceable: usize,
    live_irreversible: usize,
    live_group: usize,
    terminal: BTreeMap<IntentId, TerminalSummary>,
    terminal_order: VecDeque<IntentId>,
    stats: QueueStats,
}

impl<A: Clone> LogicalCommandQueue<A> {
    pub fn new(stamp: QueueStamp, config: QueueConfig) -> Self {
        Self {
            config: config.sanitized(),
            stamp,
            barrier: 1,
            next_id: 1,
            next_seq: 1,
            records: BTreeMap::new(),
            canonical: BTreeMap::new(),
            exclusive: BTreeMap::new(),
            queued_rings: std::array::from_fn(|_| VecDeque::new()),
            ready_rings: std::array::from_fn(|_| VecDeque::new()),
            delayed: BTreeSet::new(),
            expiry: BTreeSet::new(),
            actor_index: BTreeMap::new(),
            cleanup_cursor: None,
            live_replaceable: 0,
            live_irreversible: 0,
            live_group: 0,
            terminal: BTreeMap::new(),
            terminal_order: VecDeque::new(),
            stats: QueueStats::default(),
        }
    }
    pub fn config(&self) -> QueueConfig { self.config }
    pub fn stamp(&self) -> QueueStamp { self.stamp }
    pub fn barrier(&self) -> u64 { self.barrier }
    pub fn stats(&self) -> QueueStats { self.stats }
    pub fn live_replaceable(&self) -> usize { self.live_replaceable }
    pub fn live_irreversible(&self) -> usize { self.live_irreversible }
    pub fn live_group(&self) -> usize { self.live_group }
    pub fn live_count(&self) -> usize { self.live_replaceable.saturating_add(self.live_irreversible) }
    /// Records retained in storage, including stale post-barrier tombstones
    /// awaiting incremental cleanup. Live logical count is [`Self::live_count`].
    pub fn stored_len(&self) -> usize { self.records.len() }
    pub fn is_empty(&self) -> bool { self.live_count() == 0 }
    pub fn replaceable_capacity(&self) -> usize {
        self.config.capacity.saturating_sub(self.config.irreversible_reserve)
    }

    /// Observe the current authority/session/grant/authority-epoch/rule-digest
    /// context. Any change is an O(1) barrier: old intents can no longer be
    /// validated, queued forward or drained even before cleanup runs.
    pub fn observe_context(&mut self, stamp: QueueStamp) -> BarrierReport {
        if stamp == self.stamp {
            return BarrierReport { changed: false, barrier: self.barrier, invalidated: 0 };
        }
        let invalidated = self.live_count();
        self.barrier = self.barrier.saturating_add(1);
        if invalidated > 0 { self.cleanup_cursor = None; }
        self.stamp = stamp;
        self.live_replaceable = 0;
        self.live_irreversible = 0;
        self.live_group = 0;
        self.stats.barriers = self.stats.barriers.saturating_add(1);
        self.stats.invalidated = self.stats.invalidated.saturating_add(invalidated as u64);
        BarrierReport { changed: true, barrier: self.barrier, invalidated }
    }

    /// Explicit O(1) revocation/manual-hold barrier without changing the stamp.
    pub fn invalidate_all(&mut self) -> BarrierReport {
        let invalidated = self.live_count();
        self.barrier = self.barrier.saturating_add(1);
        if invalidated > 0 { self.cleanup_cursor = None; }
        self.live_replaceable = 0;
        self.live_irreversible = 0;
        self.live_group = 0;
        self.stats.barriers = self.stats.barriers.saturating_add(1);
        self.stats.invalidated = self.stats.invalidated.saturating_add(invalidated as u64);
        BarrierReport { changed: true, barrier: self.barrier, invalidated }
    }

    fn record_live(&self, rec: &IntentRecord<A>) -> bool {
        rec.barrier == self.barrier && !rec.stage.is_terminal()
    }

    /// Incrementally remove stale post-barrier records from storage (bounded
    /// work per call). Active current-barrier records are never removed here.
    pub fn cleanup_invalid(&mut self, limit: usize) -> CleanupReport {
        let limit = limit.max(1);
        let mut ids = Vec::new();
        {
            let start = match self.cleanup_cursor {
                Some(id) => Bound::Excluded(id),
                None => Bound::Unbounded,
            };
            for (&id, _) in self.records.range((start, Bound::Unbounded)).take(limit) {
                ids.push(id);
            }
        }
        let examined = ids.len();
        let mut removed = 0usize;
        for &id in &ids {
            let stale = self.records.get(&id).is_some_and(|r| r.barrier != self.barrier);
            if stale && self.detach_record(id).is_some() {
                removed += 1;
                self.stats.cleanup_removed = self.stats.cleanup_removed.saturating_add(1);
            }
        }
        let last = ids.last().copied();
        let scan_complete = match last {
            Some(id) => self.records.range((Bound::Excluded(id), Bound::Unbounded)).next().is_none(),
            None => true,
        };
        self.cleanup_cursor = if scan_complete { None } else { last };
        CleanupReport { examined, removed, scan_complete }
    }

    /// Incrementally expire intents whose finite TTL elapsed. Uses the expiry
    /// index (O(removed log n)), never a full queue scan. Stale post-barrier
    /// records encountered here are reclaimed as storage cleanup too.
    pub fn expire_due(&mut self, now: Tick, limit: usize) -> ExpireReport {
        let limit = limit.max(1);
        let mut examined = 0usize;
        let mut removed = 0usize;
        while examined < limit {
            let Some(&(at, id)) = self.expiry.first() else { break; };
            if at > now { break; }
            self.expiry.pop_first();
            examined += 1;
            let Some(rec) = self.records.get(&id) else { continue; };
            if rec.template.expires_at != at { continue; }
            if rec.barrier != self.barrier {
                if self.detach_record(id).is_some() {
                    removed += 1;
                    self.stats.cleanup_removed = self.stats.cleanup_removed.saturating_add(1);
                }
                continue;
            }
            if self.finish_local(id, IntentStage::Expired, Some(CancelReason::Expired), now).is_some() {
                removed += 1;
                self.stats.expired = self.stats.expired.saturating_add(1);
            }
        }
        ExpireReport { removed, examined }
    }

    /// Promote delayed due/retry entries at `now` into the active queued rings.
    /// Returns the number promoted. O(due log n), never scans all intents.
    pub fn promote_due(&mut self, now: Tick) -> usize {
        let mut promoted = 0usize;
        let barrier = self.barrier;
        loop {
            let Some(&(at, id)) = self.delayed.first() else { break; };
            if at > now { break; }
            self.delayed.pop_first();
            let Some(rec) = self.records.get_mut(&id) else { continue; };
            if rec.delayed_at != Some(at) || rec.barrier != barrier || rec.stage.is_terminal() { continue; }
            rec.delayed_at = None;
            if matches!(rec.stage, IntentStage::Deferred | IntentStage::Queued) {
                rec.stage = IntentStage::Queued;
                rec.pending_reason = None;
                let bucket = rec.priority().bucket();
                self.queued_rings[bucket].push_back(id);
                promoted += 1;
            }
        }
        promoted
    }

    fn record_insert_outcome(&mut self, outcome: &InsertOutcome) {
        match outcome {
            InsertOutcome::Backpressure(_) => self.stats.backpressured = self.stats.backpressured.saturating_add(1),
            InsertOutcome::Rejected(_) => self.stats.rejected = self.stats.rejected.saturating_add(1),
            InsertOutcome::Duplicate(_) => self.stats.duplicates = self.stats.duplicates.saturating_add(1),
            InsertOutcome::Inserted(_) => self.stats.inserted = self.stats.inserted.saturating_add(1),
            InsertOutcome::Replaced { .. } => {
                self.stats.inserted = self.stats.inserted.saturating_add(1);
                self.stats.replaced = self.stats.replaced.saturating_add(1);
                self.stats.superseded = self.stats.superseded.saturating_add(1);
            }
            InsertOutcome::Conflict { .. } => self.stats.backpressured = self.stats.backpressured.saturating_add(1),
        }
    }

    fn check_window(template: &IntentTemplate<A>, now: Tick) -> Result<(), RejectReason> {
        if template.expires_at <= now { return Err(RejectReason::ExpiredWindow); }
        if template.due_at >= template.expires_at { return Err(RejectReason::InvalidWindow); }
        Ok(())
    }

    fn duplicate_merge(&mut self, id: IntentId, template: &IntentTemplate<A>) -> InsertOutcome {
        if let Some(rec) = self.records.get_mut(&id) {
            if template.expires_at > rec.template.expires_at {
                let old = rec.template.expires_at;
                self.expiry.remove(&(old, id));
                rec.template.expires_at = template.expires_at;
                self.expiry.insert((template.expires_at, id));
            }
            rec.template.source_revision = rec.template.source_revision.max(template.source_revision);
        }
        self.stats.duplicates = self.stats.duplicates.saturating_add(1);
        InsertOutcome::Duplicate(id)
    }

    fn find_live_canonical(&mut self, key: &CanonicalKey, now: Tick) -> Option<IntentId> {
        let id = *self.canonical.get(key)?;
        let live = self.records.get(&id).is_some_and(|r|
            self.record_live(r) && now < r.template.expires_at);
        if !live { self.canonical.remove(key); None } else { Some(id) }
    }
    fn find_live_exclusive(&mut self, key: &ExclusiveKey, now: Tick) -> Option<IntentId> {
        let id = *self.exclusive.get(key)?;
        let live = self.records.get(&id).is_some_and(|r|
            self.record_live(r) && now < r.template.expires_at);
        if !live { self.exclusive.remove(key); None } else { Some(id) }
    }
    fn detach_record(&mut self, id: IntentId) -> Option<IntentRecord<A>> {
        let rec = self.records.remove(&id)?;
        if let IntentSubject::Actor { actor, .. } = rec.subject {
            if let Some(ids) = self.actor_index.get_mut(&actor) {
                ids.remove(&id);
                if ids.is_empty() { self.actor_index.remove(&actor); }
            }
        }
        let ck = rec.canonical_key();
        if self.canonical.get(&ck) == Some(&id) { self.canonical.remove(&ck); }
        let ek = rec.exclusive_key();
        if self.exclusive.get(&ek) == Some(&id) { self.exclusive.remove(&ek); }
        if let Some(at) = rec.delayed_at { self.delayed.remove(&(at, id)); }
        self.expiry.remove(&(rec.template.expires_at, id));
        if rec.barrier == self.barrier && !rec.stage.is_terminal() {
            match rec.template.class {
                ActionClass::Replaceable => self.live_replaceable = self.live_replaceable.saturating_sub(1),
                ActionClass::Irreversible => self.live_irreversible = self.live_irreversible.saturating_sub(1),
            }
            if rec.group.is_some() { self.live_group = self.live_group.saturating_sub(1); }
        }
        Some(rec)
    }
    fn push_terminal(&mut self, summary: TerminalSummary) {
        let id = summary.intent_id;
        if self.terminal.insert(id, summary).is_some() {
            if let Some(pos) = self.terminal_order.iter().position(|&x| x == id) {
                self.terminal_order.remove(pos);
            }
        }
        self.terminal_order.push_back(id);
        while self.terminal_order.len() > MAX_TERMINAL_RECORDS {
            if let Some(old) = self.terminal_order.pop_front() { self.terminal.remove(&old); }
        }
    }
    fn summary_of(&self, rec: &IntentRecord<A>, stage: IntentStage, at: Tick,
        reason: Option<CancelReason>, superseded_by: Option<IntentId>,
        witness: Option<NativeSubmissionWitness>) -> TerminalSummary {
        let (chunks_submitted, units_submitted, chunks) = match &rec.group {
            Some(g) => (g.chunks_submitted, g.units_submitted,
                g.chunks.iter().rev().take(MAX_GROUP_CHUNK_HISTORY).rev().copied().collect()),
            None => (0, 0, Vec::new()),
        };
        TerminalSummary {
            intent_id: rec.id,
            stage,
            subject: rec.subject,
            task: rec.template.task,
            scope: rec.template.scope,
            at,
            reason,
            superseded_by,
            native_attempt: witness.map(|w| w.attempt_id),
            native_tick: witness.map(|w| w.tick),
            effect_observed_at: None,
            group_chunks_submitted: chunks_submitted,
            group_units_submitted: units_submitted,
            group_chunks: chunks,
        }
    }
    fn finish_local(&mut self, id: IntentId, stage: IntentStage,
        reason: Option<CancelReason>, now: Tick) -> Option<TerminalSummary> {
        let rec = self.detach_record(id)?;
        let summary = self.summary_of(&rec, stage, now, reason, None, None);
        self.push_terminal(summary.clone());
        Some(summary)
    }

    fn build_record(&mut self, template: IntentTemplate<A>, subject: IntentSubject,
        group: Option<GroupCursor>, now: Tick, id: IntentId) -> IntentRecord<A> {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        IntentRecord {
            id, template, subject, stage: IntentStage::Proposed,
            created_at: now, queued_at: None, pending_reason: None, last_validation: None,
            finalizing_at: None, stamp: self.stamp, barrier: self.barrier,
            seq, delayed_at: None, group,
        }
    }

    /// Stage a single-actor intent at `Proposed`. No native submit/ticket is created.
    pub fn propose(&mut self, draft: IntentDraft<A>, now: Tick) -> InsertOutcome {
        let _ = self.expire_due(now, 64);
        if self.stored_len() > self.config.capacity {
            let _ = self.cleanup_invalid(64);
        }
        let template = draft.template;
        if let Err(e) = Self::check_window(&template, now) {
            self.stats.rejected = self.stats.rejected.saturating_add(1);
            return InsertOutcome::Rejected(e);
        }
        if draft.actor.session != self.stamp.session {
            self.stats.rejected = self.stats.rejected.saturating_add(1);
            return InsertOutcome::Rejected(RejectReason::InvalidSession);
        }
        let subject = IntentSubject::Actor { actor: draft.actor, cohort: draft.cohort };
        self.propose_inner(template, subject, None, now)
    }

    /// Stage a cohort/group intent: one shared template plus a sorted/deduped
    /// member cursor. Atomic groups above `max_chunk_units` are rejected, never split.
    pub fn propose_group(&mut self, draft: GroupIntentDraft<A>, now: Tick) -> InsertOutcome {
        let _ = self.expire_due(now, 64);
        if self.stored_len() > self.config.capacity {
            let _ = self.cleanup_invalid(64);
        }
        let template = draft.template;
        if let Err(e) = Self::check_window(&template, now) {
            self.stats.rejected = self.stats.rejected.saturating_add(1);
            return InsertOutcome::Rejected(e);
        }
        let mut members = draft.members;
        if members.iter().any(|m| m.session != self.stamp.session) {
            self.stats.rejected = self.stats.rejected.saturating_add(1);
            return InsertOutcome::Rejected(RejectReason::InvalidSession);
        }
        members.sort_unstable();
        members.dedup();
        if members.is_empty() {
            self.stats.rejected = self.stats.rejected.saturating_add(1);
            return InsertOutcome::Rejected(RejectReason::EmptyCohort);
        }
        if draft.chunking == ChunkPolicy::Atomic && members.len() > self.config.max_chunk_units {
            self.stats.rejected = self.stats.rejected.saturating_add(1);
            return InsertOutcome::Rejected(RejectReason::AtomicExceedsChunkLimit);
        }
        let group = GroupCursor {
            members, cursor: 0, chunking: draft.chunking, inflight: None,
            chunks_submitted: 0, units_submitted: 0, chunks: Vec::new(),
        };
        let subject = IntentSubject::Cohort { cohort: draft.cohort };
        self.propose_inner(template, subject, Some(group), now)
    }

    fn propose_inner(&mut self, template: IntentTemplate<A>, subject: IntentSubject,
        group: Option<GroupCursor>, now: Tick) -> InsertOutcome {
        // Keys for lookup via a temporary record-free computation.
        let canonical = match subject {
            IntentSubject::Actor { actor, cohort } => CanonicalKey {
                actor: Some(actor), cohort, scope: template.scope,
                task: template.task, task_revision: template.task_revision,
                signature: template.signature,
            },
            IntentSubject::Cohort { cohort } => CanonicalKey {
                actor: None, cohort: Some(cohort), scope: template.scope,
                task: template.task, task_revision: template.task_revision,
                signature: template.signature,
            },
        };
        let exclusive = match subject {
            IntentSubject::Actor { actor, .. } => ExclusiveKey::Actor { actor, scope: template.scope },
            IntentSubject::Cohort { cohort } => ExclusiveKey::Cohort(cohort),
        };
        // Canonical duplicate first: same actor/cohort+scope+task/revision+signature.
        if let Some(existing_id) = self.find_live_canonical(&canonical, now) {
            let same_subject = match (self.records.get(&existing_id), &group) {
                (Some(rec), Some(new_group)) => rec.group.as_ref().is_some_and(|g|
                    g.members == new_group.members && g.chunking == new_group.chunking),
                (Some(rec), None) => rec.group.is_none() && rec.subject == subject,
                _ => false,
            };
            if same_subject {
                return self.duplicate_merge(existing_id, &template);
            }
            // Same key but changed group membership/policy: replace only if replaceable.
            if let Some(rec) = self.records.get(&existing_id) {
                if rec.template.class == ActionClass::Irreversible {
                    self.stats.backpressured = self.stats.backpressured.saturating_add(1);
                    return InsertOutcome::Conflict { existing: existing_id };
                }
            }
        }
        // Exclusive owner check (mutually exclusive actor/scope or cohort).
        let mut replaceable_existing = None;
        if let Some(existing_id) = self.find_live_exclusive(&exclusive, now) {
            // If canonical duplicate already handled, this is a different action/key.
            match self.records.get(&existing_id)
                .map(|r| (r.template.class, r.stage == IntentStage::AwaitingFinal))
            {
                Some((ActionClass::Replaceable, false)) => {
                    replaceable_existing = Some(existing_id)
                }
                Some((ActionClass::Replaceable, true)) => {
                    // A replaceable intent already handed to final W15/Gateway
                    // review may have a native order in flight this frame: never
                    // silently supersede it. The caller retries next frame.
                    self.stats.backpressured = self.stats.backpressured.saturating_add(1);
                    return InsertOutcome::Conflict { existing: existing_id };
                }
                Some((ActionClass::Irreversible, _)) => {
                    if canonical_key_of_record(self.records.get(&existing_id).expect("live")) == canonical {
                        return self.duplicate_merge(existing_id, &template);
                    }
                    self.stats.backpressured = self.stats.backpressured.saturating_add(1);
                    return InsertOutcome::Conflict { existing: existing_id };
                }
                None => {}
            }
        }
        let freed = if replaceable_existing.is_some() { 1 } else { 0 };
        let replaceable_after = self.live_replaceable
            .saturating_sub(freed)
            .saturating_add(usize::from(template.class == ActionClass::Replaceable));
        let irreversible_after = self.live_irreversible
            .saturating_add(usize::from(template.class == ActionClass::Irreversible));
        let total_after = replaceable_after.saturating_add(irreversible_after);
        if template.class == ActionClass::Replaceable {
            if replaceable_after > self.replaceable_capacity() || total_after > self.config.capacity {
                self.stats.backpressured = self.stats.backpressured.saturating_add(1);
                return InsertOutcome::Backpressure(BackpressureReason::ReplaceableCapacity);
            }
        } else if total_after > self.config.capacity {
            self.stats.backpressured = self.stats.backpressured.saturating_add(1);
            return InsertOutcome::Backpressure(BackpressureReason::IrreversibleCapacity);
        }
        // Capacity admission passed: allocate the stable internal id now.
        let id = IntentId(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        let mut superseded = None;
        if let Some(old) = replaceable_existing {
            if let Some(old_rec) = self.detach_record(old) {
                let summary = self.summary_of(&old_rec, IntentStage::Superseded, now,
                    Some(CancelReason::Superseded), Some(id), None);
                self.push_terminal(summary);
                superseded = Some(old);
            }
        }
        let rec = self.build_record(template.clone(), subject, group, now, id);
        let ck = rec.canonical_key();
        let ek = rec.exclusive_key();
        self.canonical.insert(ck, id);
        self.exclusive.insert(ek, id);
        self.expiry.insert((rec.template.expires_at, id));
        match rec.template.class {
            ActionClass::Replaceable => self.live_replaceable = self.live_replaceable.saturating_add(1),
            ActionClass::Irreversible => self.live_irreversible = self.live_irreversible.saturating_add(1),
        }
        if rec.group.is_some() { self.live_group = self.live_group.saturating_add(1); }
        self.records.insert(id, rec);
        if let IntentSubject::Actor { actor, .. } = subject {
            self.actor_index.entry(actor).or_default().insert(id);
        }
        let outcome = match superseded {
            Some(old) => InsertOutcome::Replaced { intent_id: id, superseded: old },
            None => InsertOutcome::Inserted(id),
        };
        self.record_insert_outcome(&outcome);
        outcome
    }

    /// Proposed -> Planned (logical W15 selection; still no native submit).
    pub fn plan(&mut self, id: IntentId, now: Tick) -> Result<IntentStage, QueueError> {
        let _ = self.expire_due(now, 32);
        let Some(rec) = self.records.get_mut(&id) else { return Err(QueueError::UnknownIntent); };
        if rec.barrier != self.barrier { return Err(QueueError::InvalidStage { found: IntentStage::Invalidated }); }
        if rec.stage != IntentStage::Proposed {
            return Err(QueueError::InvalidStage { found: rec.stage });
        }
        rec.stage = IntentStage::Planned;
        self.stats.planned = self.stats.planned.saturating_add(1);
        Ok(IntentStage::Planned)
    }

    /// Planned -> Queued local desired intent (cancellable, NOT native sent).
    /// Due-in-future intents enter the delayed index like a timer wheel.
    pub fn queue(&mut self, id: IntentId, now: Tick) -> Result<IntentStage, QueueError> {
        let _ = self.expire_due(now, 32);
        let due_at;
        let due_now;
        let bucket;
        let live;
        let barrier = self.barrier;
        {
            let Some(rec) = self.records.get_mut(&id) else { return Err(QueueError::UnknownIntent); };
            if rec.barrier != self.barrier { return Err(QueueError::InvalidStage { found: IntentStage::Invalidated }); }
            if rec.stage != IntentStage::Planned {
                return Err(QueueError::InvalidStage { found: rec.stage });
            }
            if let Some(old_at) = rec.delayed_at { self.delayed.remove(&(old_at, id)); }
            rec.stage = IntentStage::Queued;
            rec.queued_at = Some(now);
            rec.pending_reason = None;
            due_at = rec.template.due_at;
            due_now = due_at <= now;
            bucket = rec.priority().bucket();
            live = rec.barrier == barrier && !rec.stage.is_terminal();
            rec.delayed_at = if due_now { None } else { Some(due_at) };
        }
        if live && !due_now { self.delayed.insert((due_at, id)); }
        if live && due_now { self.queued_rings[bucket].push_back(id); }
        self.stats.queued = self.stats.queued.saturating_add(1);
        Ok(IntentStage::Queued)
    }

    /// Move a live queued/ready/awaiting-final intent to Deferred (local only).
    /// `not_before = Some(t)` schedules automatic Queued re-entry at `t`; None
    /// waits for an external condition and requires [`Self::requeue`] or a
    /// later [`Self::validate_ready`] call.
    pub fn defer(&mut self, id: IntentId, reason: PendingReason,
        not_before: Option<Tick>, now: Tick) -> bool {
        let _ = self.expire_due(now, 32);
        let mut delayed_at = None;
        let barrier = self.barrier;
        {
            let Some(rec) = self.records.get_mut(&id) else { return false; };
            if rec.barrier != barrier || rec.stage.is_terminal() { return false; }
            if !matches!(rec.stage, IntentStage::Queued | IntentStage::Ready
                | IntentStage::Deferred | IntentStage::AwaitingFinal) { return false; }
            if let Some(old_at) = rec.delayed_at.take() { self.delayed.remove(&(old_at, id)); }
            if let Some(g) = rec.group.as_mut() { g.inflight = None; }
            rec.finalizing_at = None;
            rec.stage = IntentStage::Deferred;
            rec.pending_reason = Some(reason);
            if let Some(at) = not_before.filter(|&at| at > now) {
                rec.delayed_at = Some(at);
                delayed_at = Some(at);
            }
        }
        if let Some(at) = delayed_at { self.delayed.insert((at, id)); }
        self.stats.deferred = self.stats.deferred.saturating_add(1);
        true
    }

    /// Deferred -> Queued once an external condition clears (or apply at `now`).
    pub fn requeue(&mut self, id: IntentId, now: Tick) -> bool {
        let due_now;
        let due_at;
        let bucket;
        let barrier = self.barrier;
        {
            let Some(rec) = self.records.get_mut(&id) else { return false; };
            if rec.barrier != barrier || rec.stage != IntentStage::Deferred { return false; }
            if let Some(old_at) = rec.delayed_at.take() { self.delayed.remove(&(old_at, id)); }
            rec.stage = IntentStage::Queued;
            rec.pending_reason = None;
            if rec.queued_at.is_none() { rec.queued_at = Some(now); }
            due_at = rec.template.due_at;
            due_now = due_at <= now;
            bucket = rec.priority().bucket();
            rec.delayed_at = if due_now { None } else { Some(due_at) };
        }
        if !due_now { self.delayed.insert((due_at, id)); } else { self.queued_rings[bucket].push_back(id); }
        true
    }

    /// Current-fact/authority/quota revalidation. Only valid intents become
    /// Ready. Stale epoch/rule/session/grant or actor/target loss invalidates
    /// the intent (terminal local disposition), never emits an old command.
    pub fn validate_ready(&mut self, id: IntentId, ctx: &ValidationContext<'_>)
        -> ValidationOutcome {
        let now = ctx.now;
        let _ = self.expire_due(now, 16);
        let (stage, stamp, barrier, due_at, expires_at, priority, bucket, subject, target, class) = {
            let Some(rec) = self.records.get(&id) else {
                return match self.terminal.get(&id) {
                    Some(t) if t.stage.is_terminal() => ValidationOutcome::InvalidStage(t.stage),
                    _ => ValidationOutcome::UnknownIntent,
                };
            };
            (rec.stage, rec.stamp, rec.barrier, rec.template.due_at,
                rec.template.expires_at, rec.template.priority, rec.priority().bucket(),
                rec.subject, rec.template.target, rec.template.class)
        };
        let _ = priority;
        if stage.is_terminal() { return ValidationOutcome::InvalidStage(stage); }
        if barrier != self.barrier || stamp != self.stamp {
            let reason = if stamp.session != self.stamp.session { CancelReason::SessionChanged }
                else if stamp.grant != self.stamp.grant { CancelReason::GrantChanged }
                else if stamp.authority_epoch != self.stamp.authority_epoch { CancelReason::AuthorityLost }
                else if stamp.rule_digest != self.stamp.rule_digest { CancelReason::RuleDigestChanged }
                else { CancelReason::BarrierInvalidated };
            let _ = self.finish_local(id, IntentStage::Invalidated, Some(reason), now);
            self.stats.invalidated = self.stats.invalidated.saturating_add(1);
            return ValidationOutcome::Invalidated(reason);
        }
        if now >= expires_at {
            let _ = self.finish_local(id, IntentStage::Expired, Some(CancelReason::Expired), now);
            self.stats.expired = self.stats.expired.saturating_add(1);
            return ValidationOutcome::Expired;
        }
        match stage {
            IntentStage::Queued | IntentStage::Deferred | IntentStage::Ready => {}
            IntentStage::AwaitingFinal => {
                return ValidationOutcome::InvalidStage(IntentStage::AwaitingFinal);
            }
            other => return ValidationOutcome::InvalidStage(other),
        }
        if due_at > now {
            if stage != IntentStage::Deferred {
                let _ = self.defer(id, PendingReason::NotDue, Some(due_at), now);
            }
            return ValidationOutcome::Deferred(PendingReason::NotDue);
        }
        if !ctx.quota_available {
            let _ = self.defer(id, PendingReason::Quota, None, now);
            return ValidationOutcome::Deferred(PendingReason::Quota);
        }
        if !(ctx.target_valid)(&target) {
            let _ = self.finish_local(id, IntentStage::Invalidated, Some(CancelReason::TargetChanged), now);
            self.stats.invalidated = self.stats.invalidated.saturating_add(1);
            return ValidationOutcome::Invalidated(CancelReason::TargetChanged);
        }
        if let IntentSubject::Actor { actor, .. } = subject {
            if !(ctx.actor_live)(actor) {
                let _ = self.finish_local(id, IntentStage::Invalidated, Some(CancelReason::ActorLost), now);
                self.stats.invalidated = self.stats.invalidated.saturating_add(1);
                return ValidationOutcome::Invalidated(CancelReason::ActorLost);
            }
            let domain = self.records.get(&id).map(|r| r.template.domain);
            if let Some(domain) = domain && !(ctx.actor_authorized)(actor, domain) {
                let _ = self.finish_local(id, IntentStage::Invalidated, Some(CancelReason::AuthorityLost), now);
                self.stats.invalidated = self.stats.invalidated.saturating_add(1);
                return ValidationOutcome::Invalidated(CancelReason::AuthorityLost);
            }
        }
        if let Some(rec) = self.records.get_mut(&id) {
            if rec.stage != IntentStage::Ready {
                rec.stage = IntentStage::Ready;
                rec.pending_reason = None;
                rec.last_validation = Some(now);
                self.ready_rings[bucket].push_back(id);
            } else {
                rec.last_validation = Some(now);
            }
        }
        let _ = class;
        self.stats.validated_ready = self.stats.validated_ready.saturating_add(1);
        ValidationOutcome::Ready(id)
    }

    fn prune_ready_front(&mut self, bucket: usize, now: Tick) {
        loop {
            let Some(&id) = self.ready_rings[bucket].front() else { break; };
            let keep = self.records.get(&id).is_some_and(|r|
                r.barrier == self.barrier && r.stage == IntentStage::Ready
                    && r.template.due_at <= now && now < r.template.expires_at
                    && r.group.as_ref().is_none_or(|g| g.inflight.is_none()));
            if keep { break; }
            self.ready_rings[bucket].pop_front();
        }
    }

    /// Deterministic snapshot of the next best Ready candidate: highest aged
    /// effective bucket, then oldest queued sequence, then IntentId. Only the
    /// fixed 8 bucket fronts are examined; no 20k sort.
    fn best_ready(&mut self, now: Tick) -> Option<(usize, IntentId)> {
        let mut best: Option<((usize, std::cmp::Reverse<u64>, IntentId), usize)> = None;
        for bucket in 0..PRIORITY_BUCKETS {
            self.prune_ready_front(bucket, now);
            let Some(&id) = self.ready_rings[bucket].front() else { continue; };
            let Some(rec) = self.records.get(&id) else { continue; };
            let base = rec.template.priority.bucket();
            let queued = rec.queued_at.unwrap_or(rec.created_at);
            let age = now.saturating_sub(queued);
            let boost = (age / self.config.aging_interval.max(1)) as usize;
            let effective = (base.saturating_add(boost)).min(PRIORITY_BUCKETS - 1);
            let key = (effective, std::cmp::Reverse(rec.seq), id);
            if best.as_ref().is_none_or(|(old, _)| key > *old) {
                best = Some((key, bucket));
            }
        }
        best.map(|(key, bucket)| (bucket, key.2))
    }

    /// Take up to `budget.max_orders` / `budget.max_unit_entries` Ready works for
    /// final W15/Gateway admission. Each returned single/group chunk is put in
    /// `AwaitingFinal` (group chunk inflight range is fixed) and is STILL not
    /// native submitted: caller must call record_native_submission / record
    /// group chunk submission with a real Gateway witness, or defer/cancel.
    pub fn take_ready(&mut self, now: Tick, budget: DrainBudget) -> Vec<ReadyWork<A>> {
        let _ = self.expire_due(now, 16);
        let _ = self.promote_due(now);
        let mut out = Vec::new();
        let mut orders_left = budget.max_orders;
        let mut entries_left = budget.max_unit_entries;
        while orders_left > 0 && entries_left > 0 {
            let Some((bucket, id)) = self.best_ready(now) else { break; };
            let Some(rec) = self.records.get(&id) else { break; };
            let single = rec.group.is_none();
            let template = rec.template.clone();
            if single {
                let Some(rec) = self.records.get_mut(&id) else { break; };
                self.ready_rings[bucket].pop_front();
                rec.stage = IntentStage::AwaitingFinal;
                rec.finalizing_at = Some(now);
                let (actor, cohort) = match rec.subject {
                    IntentSubject::Actor { actor, cohort } => (actor, cohort),
                    IntentSubject::Cohort { .. } => break,
                };
                let queued_at = rec.queued_at.unwrap_or(rec.created_at);
                let last_validation = rec.last_validation.unwrap_or(now);
                out.push(ReadyWork::Single(ReadyIntent {
                    intent_id: id, actor, cohort, template, queued_at, last_validation,
                }));
                orders_left -= 1;
                entries_left -= 1;
            } else {
                let (start, chunking, total, remaining) = match rec.group.as_ref() {
                    Some(g) => {
                        let total = g.members.len();
                        (g.cursor, g.chunking, total, total.saturating_sub(g.cursor))
                    }
                    None => break,
                };
                if remaining == 0 {
                    self.ready_rings[bucket].pop_front();
                    let _ = self.finish_local(id, IntentStage::Invalidated, Some(CancelReason::BarrierInvalidated), now);
                    continue;
                }
                let chunk_len = match chunking {
                    ChunkPolicy::Atomic => remaining,
                    ChunkPolicy::Partial => remaining
                        .min(self.config.max_chunk_units).min(entries_left),
                };
                if chunk_len == 0 || (chunking == ChunkPolicy::Atomic && chunk_len > entries_left) {
                    // Atomic group cannot fit the remaining frame entry budget;
                    // leave it queued-ready for the next frame rather than splitting.
                    break;
                }
                if chunking == ChunkPolicy::Atomic && chunk_len > self.config.max_chunk_units {
                    break;
                }
                self.ready_rings[bucket].pop_front();
                let Some(rec) = self.records.get_mut(&id) else { break; };
                let (chunk_members, chunk_index) = {
                    let Some(g) = rec.group.as_mut() else { break; };
                    let chunk_members = g.members[start..start + chunk_len].to_vec();
                    g.inflight = Some((start, start + chunk_len));
                    (chunk_members, g.chunks_submitted)
                };
                rec.stage = IntentStage::AwaitingFinal;
                rec.finalizing_at = Some(now);
                let cohort = match rec.subject { IntentSubject::Cohort { cohort } => cohort,
                    IntentSubject::Actor { .. } => break };
                out.push(ReadyWork::Group(ReadyGroupChunk {
                    intent_id: id, cohort, chunk_index,
                    cursor_start: start, cursor_end: start + chunk_len,
                    total_members: total, members: chunk_members,
                    atomic: chunking == ChunkPolicy::Atomic, template,
                }));
                orders_left -= 1;
                entries_left -= chunk_len;
            }
        }
        out
    }

    /// Record actual Gateway acceptance for a single-actor AwaitingFinal intent.
    /// No ticket/attempt is created here; `witness` must reference the existing
    /// Gateway attempt created after real Host acceptance.
    pub fn record_native_submission(&mut self, id: IntentId,
        witness: NativeSubmissionWitness, now: Tick) -> Result<(), QueueError> {
        if witness.attempt_id == 0 || witness.tick > now {
            return Err(QueueError::InvalidWitness);
        }
        let Some(rec) = self.records.get(&id) else { return Err(QueueError::UnknownIntent); };
        if rec.group.is_some() { return Err(QueueError::GroupOnly); }
        if rec.stage != IntentStage::AwaitingFinal {
            return Err(QueueError::InvalidStage { found: rec.stage });
        }
        if witness.tick < rec.finalizing_at.unwrap_or(rec.created_at) {
            return Err(QueueError::InvalidWitness);
        }
        let rec = self.detach_record(id).ok_or(QueueError::UnknownIntent)?;
        let summary = self.summary_of(&rec, IntentStage::NativeSubmitted, now,
            None, None, Some(witness));
        self.push_terminal(summary);
        self.stats.native_submitted = self.stats.native_submitted.saturating_add(1);
        Ok(())
    }

    /// Record actual Gateway acceptance for the currently inflight group chunk.
    /// Advances the membership cursor only for the exact chunk delivered. When
    /// members remain, the intent returns to Queued for fresh validation (not
    /// immediately Ready), preserving fairness and current-fact rechecks.
    pub fn record_group_chunk_submission(&mut self, id: IntentId,
        witness: NativeSubmissionWitness, submitted_units: usize, now: Tick)
        -> Result<GroupChunkOutcome, QueueError> {
        if witness.attempt_id == 0 || witness.tick > now {
            return Err(QueueError::InvalidWitness);
        }
        let barrier = self.barrier;
        let (start, end, remaining, bucket, priority, was_live, created) = {
            let Some(rec) = self.records.get(&id) else { return Err(QueueError::UnknownIntent); };
            if rec.group.is_none() { return Err(QueueError::SingleOnly); }
            if rec.stage != IntentStage::AwaitingFinal {
                return Err(QueueError::InvalidStage { found: rec.stage });
            }
            let Some(g) = rec.group.as_ref() else { return Err(QueueError::GroupOnly); };
            let Some((start, end)) = g.inflight else { return Err(QueueError::CursorMismatch); };
            if start != g.cursor { return Err(QueueError::CursorMismatch); }
            if submitted_units != end.saturating_sub(start) {
                return Err(QueueError::SubmittedUnitsMismatch);
            }
            (start, end, g.members.len().saturating_sub(end), rec.priority().bucket(),
                rec.priority(), rec.barrier == barrier && !rec.stage.is_terminal(),
                rec.finalizing_at.unwrap_or(rec.created_at))
        };
        let _ = priority;
        if witness.tick < created { return Err(QueueError::InvalidWitness); }
        let completed;
        {
            let Some(rec) = self.records.get_mut(&id) else { return Err(QueueError::UnknownIntent); };
            let Some(g) = rec.group.as_mut() else { return Err(QueueError::GroupOnly); };
            let units = end - start;
            let record = GroupChunkRecord {
                index: g.chunks_submitted, start, end, units, witness, submitted_at: now,
            };
            g.chunks_submitted = g.chunks_submitted.saturating_add(1);
            g.units_submitted = g.units_submitted.saturating_add(units as u64);
            g.chunks.push(record);
            if g.chunks.len() > MAX_GROUP_CHUNK_HISTORY {
                let drop_n = g.chunks.len() - MAX_GROUP_CHUNK_HISTORY;
                g.chunks.drain(0..drop_n);
            }
            g.cursor = end;
            g.inflight = None;
            rec.finalizing_at = None;
            completed = remaining == 0;
            if !completed {
                rec.stage = IntentStage::Queued;
                rec.queued_at = Some(now);
                rec.pending_reason = None;
                rec.last_validation = None;
                rec.delayed_at = None;
            }
        }
        self.stats.group_chunks_submitted = self.stats.group_chunks_submitted.saturating_add(1);
        self.stats.group_units_submitted = self.stats.group_units_submitted.saturating_add(submitted_units as u64);
        let _ = was_live;
        if completed {
            let Some(rec) = self.detach_record(id) else { return Err(QueueError::UnknownIntent); };
            let summary = self.summary_of(&rec, IntentStage::NativeSubmitted, now,
                None, None, Some(witness));
            self.push_terminal(summary);
            self.stats.native_submitted = self.stats.native_submitted.saturating_add(1);
        } else {
            self.queued_rings[bucket].push_back(id);
        }
        Ok(GroupChunkOutcome { cursor: end, remaining, completed })
    }

    /// Cancel only a local (not native submitted) intent. Accepted native
    /// orders are never withdrawn by this call; AwaitingFinal is still local.
    pub fn cancel_intent(&mut self, id: IntentId, reason: CancelReason, now: Tick) -> CancelOutcome {
        let stage = match self.records.get(&id) {
            Some(rec) if rec.barrier == self.barrier => rec.stage,
            Some(_) => {
                // Logically already invalidated by barrier; remove lazily and report.
                let _ = self.detach_record(id);
                return CancelOutcome::Cancelled {
                    previous: IntentStage::Invalidated, native_chunks: 0,
                };
            }
            None => {
                return match self.terminal.get(&id) {
                    Some(t) if t.stage == IntentStage::NativeSubmitted => CancelOutcome::AlreadyNativeSubmitted,
                    Some(t) => CancelOutcome::AlreadyTerminal(t.stage),
                    None => CancelOutcome::UnknownIntent,
                };
            }
        };
        if stage == IntentStage::NativeSubmitted { return CancelOutcome::AlreadyNativeSubmitted; }
        if stage.is_terminal() { return CancelOutcome::AlreadyTerminal(stage); }
        let native_chunks = self.records.get(&id)
            .and_then(|r| r.group.as_ref()).map_or(0, |g| g.chunks_submitted as usize);
        let _ = self.finish_local(id, IntentStage::Cancelled, Some(reason), now);
        self.stats.cancelled = self.stats.cancelled.saturating_add(1);
        CancelOutcome::Cancelled { previous: stage, native_chunks }
    }

    /// Cancel only local pending single-actor intents owned by this exact
    /// ActorId (Queued/Deferred/Ready/AwaitingFinal). Never touches another
    /// actor, never touches Cohort-subject intents, and never withdraws a
    /// NativeSubmitted intent. Indexed per actor, so bounded by that actor's
    /// own pending intents. Already-submitted native attempts/chunks remain
    /// owned by Gateway/Recovery and stay observable.
    pub fn cancel_actor(&mut self, actor: ActorId, reason: CancelReason, now: Tick)
        -> ActorCancelReport {
        let _ = self.expire_due(now, 16);
        let ids: Vec<IntentId> = self.actor_index.get(&actor)
            .map(|ids| ids.iter().copied().collect()).unwrap_or_default();
        let mut report = ActorCancelReport::default();
        for id in ids {
            report.examined += 1;
            let live = self.records.get(&id).filter(|r|
                r.barrier == self.barrier && !r.stage.is_terminal());
            let Some(rec) = live else { continue; };
            if !matches!(rec.subject, IntentSubject::Actor { actor: own, .. } if own == actor) {
                continue;
            }
            let previous = rec.stage;
            if matches!(previous, IntentStage::Proposed | IntentStage::Planned) {
                // Not yet a queued logical intent; still local and cancellable.
                if self.finish_local(id, IntentStage::Cancelled, Some(reason), now).is_some() {
                    self.stats.cancelled = self.stats.cancelled.saturating_add(1);
                    report.cancelled.push(id);
                }
                continue;
            }
            if matches!(self.cancel_intent(id, reason, now),
                CancelOutcome::Cancelled { .. })
            {
                report.cancelled.push(id);
            }
        }
        report
    }

    /// Record independent post-submission effect observation for a native-
    /// submitted intent. Valid only after a real Gateway witness was recorded,
    /// at or after the witness tick, and at most once.
    pub fn record_effect(&mut self, id: IntentId, now: Tick) -> Result<Tick, QueueError> {
        let Some(summary) = self.terminal.get(&id) else {
            return match self.records.get(&id) {
                Some(rec) if rec.stage.is_terminal() => Err(QueueError::EffectNotSubmitted),
                Some(_) => Err(QueueError::EffectNotSubmitted),
                None => Err(QueueError::UnknownIntent),
            };
        };
        if summary.stage != IntentStage::NativeSubmitted {
            return Err(QueueError::EffectNotSubmitted);
        }
        if summary.effect_observed_at.is_some() {
            return Err(QueueError::EffectAlreadyObserved);
        }
        let witness_tick = summary.native_tick.ok_or(QueueError::InvalidWitness)?;
        if now < witness_tick { return Err(QueueError::EffectBeforeSubmission); }
        if let Some(summary) = self.terminal.get_mut(&id) {
            summary.effect_observed_at = Some(now);
        }
        Ok(now)
    }

    pub fn intent(&self, id: IntentId) -> Option<IntentView<A>> {
        let rec = self.records.get(&id)?;
        let stage = if rec.barrier != self.barrier { IntentStage::Invalidated } else { rec.stage };
        Some(IntentView {
            id, stage, subject: rec.subject, template: rec.template.clone(),
            created_at: rec.created_at, queued_at: rec.queued_at,
            pending_reason: rec.pending_reason, last_validation: rec.last_validation,
            group_cursor: rec.group.as_ref().map(|g| g.cursor),
            group_total: rec.group.as_ref().map(|g| g.members.len()),
            chunking: rec.group.as_ref().map(|g| g.chunking),
        })
    }
    pub fn stage(&self, id: IntentId) -> Option<IntentStage> {
        if let Some(rec) = self.records.get(&id) {
            return Some(if rec.barrier != self.barrier { IntentStage::Invalidated } else { rec.stage });
        }
        self.terminal.get(&id).map(|t| t.stage)
    }
    pub fn terminal(&self, id: IntentId) -> Option<&TerminalSummary> { self.terminal.get(&id) }
    pub fn effect_observed_at(&self, id: IntentId) -> Option<Tick> {
        self.terminal.get(&id).and_then(|t| t.effect_observed_at)
    }
    pub fn pending_reason(&self, id: IntentId) -> Option<PendingReason> {
        self.records.get(&id).and_then(|r| r.pending_reason)
    }
    pub fn submission_witness(&self, id: IntentId) -> Option<NativeSubmissionWitness> {
        let t = self.terminal.get(&id)?;
        if t.stage != IntentStage::NativeSubmitted { return None; }
        Some(NativeSubmissionWitness {
            attempt_id: t.native_attempt?, tick: t.native_tick?,
        })
    }
    pub fn group_submission(&self, id: IntentId) -> Option<(u32, u64, Vec<GroupChunkRecord>)> {
        let t = self.terminal.get(&id)?;
        if t.stage != IntentStage::NativeSubmitted || t.group_chunks.is_empty() && t.group_chunks_submitted == 0 {
            return None;
        }
        Some((t.group_chunks_submitted, t.group_units_submitted, t.group_chunks.clone()))
    }
    /// Deterministic ordered iterator over currently live intents.
    pub fn live_ids(&self) -> impl Iterator<Item = IntentId> + '_ {
        self.records.iter().filter_map(|(&id, rec)|
            (rec.barrier == self.barrier && !rec.stage.is_terminal()).then_some(id))
    }
    /// Deterministic ordered iterator over all stored ids (including stale tombstones).
    pub fn stored_ids(&self) -> impl Iterator<Item = IntentId> + '_ {
        self.records.keys().copied()
    }
}

fn canonical_key_of_record<A>(rec: &IntentRecord<A>) -> CanonicalKey { rec.canonical_key() }

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Act { kind: u64, target: u64, cell: i64, extra: u64 }

    fn actor(n: i64) -> ActorId {
        ActorId { session: 1, native: n, incarnation: 1 }
    }
    fn stamp() -> QueueStamp {
        QueueStamp { session: 1, grant: 7, authority_epoch: 1, rule_digest: 0xabc }
    }
    fn template(now: Tick, kind: u64, target: u64, priority: Priority,
        class: ActionClass) -> IntentTemplate<Act> {
        IntentTemplate {
            task: TaskId(target.saturating_add(1)),
            task_revision: 1,
            domain: Domain::Forces,
            scope: CommandScope::ManualMove,
            desired: Act { kind, target, cell: target as i64, extra: 0 },
            signature: ActionSignature::new(kind, target, target, 0),
            priority,
            due_at: now,
            expires_at: now.saturating_add(10_000),
            source_revision: 1,
            class,
            claims: Vec::new(),
            target: TargetRef { kind, identity: target, cell: target as i64 },
        }
    }
    fn single(now: Tick, n: i64, kind: u64, priority: Priority,
        class: ActionClass) -> IntentDraft<Act> {
        IntentDraft {
            template: template(now, kind, n as u64, priority, class),
            actor: actor(n),
            cohort: None,
        }
    }
    fn group(now: Tick, cohort: u64, members: Vec<ActorId>,
        chunking: ChunkPolicy) -> GroupIntentDraft<Act> {
        GroupIntentDraft {
            template: template(now, 50, 777, Priority::NORMAL, ActionClass::Replaceable),
            cohort: CohortId(cohort),
            members,
            chunking,
        }
    }
    fn all_live(_: ActorId) -> bool { true }
    fn all_auth(_: ActorId, _: Domain) -> bool { true }
    fn all_target(_: &TargetRef) -> bool { true }
    fn default_ctx(now: Tick) -> ValidationContext<'static> {
        ValidationContext {
            now,
            actor_live: &all_live,
            actor_authorized: &all_auth,
            target_valid: &all_target,
            quota_available: true,
        }
    }
    fn witness(attempt: u64, tick: Tick) -> NativeSubmissionWitness {
        NativeSubmissionWitness::from_gateway(attempt, tick)
    }
    fn id_of(outcome: InsertOutcome) -> IntentId {
        match outcome {
            InsertOutcome::Inserted(id) | InsertOutcome::Duplicate(id) => id,
            InsertOutcome::Replaced { intent_id, .. } => intent_id,
            other => panic!("expected inserted, got {other:?}"),
        }
    }
    fn ready_single(q: &mut LogicalCommandQueue<Act>, draft: IntentDraft<Act>,
        now: Tick) -> IntentId {
        let id = id_of(q.propose(draft, now));
        assert_eq!(q.plan(id, now), Ok(IntentStage::Planned));
        assert_eq!(q.queue(id, now), Ok(IntentStage::Queued));
        assert_eq!(q.validate_ready(id, &default_ctx(now)), ValidationOutcome::Ready(id));
        id
    }
    fn queued_single(q: &mut LogicalCommandQueue<Act>, draft: IntentDraft<Act>,
        now: Tick) -> IntentId {
        let id = id_of(q.propose(draft, now));
        assert_eq!(q.plan(id, now), Ok(IntentStage::Planned));
        assert_eq!(q.queue(id, now), Ok(IntentStage::Queued));
        id
    }
    fn ready_group(q: &mut LogicalCommandQueue<Act>, draft: GroupIntentDraft<Act>,
        now: Tick) -> IntentId {
        let id = id_of(q.propose_group(draft, now));
        assert_eq!(q.plan(id, now), Ok(IntentStage::Planned));
        assert_eq!(q.queue(id, now), Ok(IntentStage::Queued));
        assert_eq!(q.validate_ready(id, &default_ctx(now)), ValidationOutcome::Ready(id));
        id
    }

    #[test]
    fn staged_lifecycle_never_fakes_native_submission() {
        let now = 10;
        let mut q = LogicalCommandQueue::<Act>::new(stamp(), QueueConfig::default());
        let id = id_of(q.propose(single(now, 1, 1, Priority::NORMAL, ActionClass::Replaceable), now));
        assert_eq!(q.stage(id), Some(IntentStage::Proposed));
        assert_eq!(q.validate_ready(id, &default_ctx(now)),
            ValidationOutcome::InvalidStage(IntentStage::Proposed));
        assert_eq!(q.plan(id, now), Ok(IntentStage::Planned));
        assert_eq!(q.queue(id, now), Ok(IntentStage::Queued));
        assert_eq!(q.validate_ready(id, &default_ctx(now)), ValidationOutcome::Ready(id));
        let works = q.take_ready(now, DrainBudget::new(8, 32));
        assert_eq!(works.len(), 1);
        assert!(matches!(&works[0], ReadyWork::Single(s) if s.intent_id == id));
        assert_eq!(q.stage(id), Some(IntentStage::AwaitingFinal));
        assert_ne!(q.stage(id), Some(IntentStage::NativeSubmitted));
        assert!(q.submission_witness(id).is_none());
        assert_eq!(q.record_native_submission(id, witness(0, now), now), Err(QueueError::InvalidWitness));
        assert_eq!(q.record_native_submission(id, witness(41, now - 1), now), Err(QueueError::InvalidWitness));
        assert_eq!(q.record_native_submission(id, witness(41, now), now), Ok(()));
        assert_eq!(q.stage(id), Some(IntentStage::NativeSubmitted));
        assert_eq!(q.submission_witness(id), Some(witness(41, now)));
        assert_eq!(q.cancel_intent(id, CancelReason::UserRevoked, now), CancelOutcome::AlreadyNativeSubmitted);
        assert_eq!(q.stage(id), Some(IntentStage::NativeSubmitted), "accepted native order is never locally withdrawn");
        assert_eq!(q.live_count(), 0);
        assert!(q.take_ready(now, DrainBudget::default()).is_empty());
        assert_eq!(q.stats().native_submitted, 1);
    }

    #[test]
    fn cancel_expiry_due_defer_and_fact_revalidation_contracts() {
        let now = 10;
        // Ready cancel and AwaitingFinal local cancel.
        let mut q = LogicalCommandQueue::<Act>::new(stamp(), QueueConfig::default());
        let a = ready_single(&mut q, single(now, 1, 1, Priority::NORMAL, ActionClass::Replaceable), now);
        assert_eq!(q.cancel_intent(a, CancelReason::PolicyCancelled, now),
            CancelOutcome::Cancelled { previous: IntentStage::Ready, native_chunks: 0 });
        assert_eq!(q.stage(a), Some(IntentStage::Cancelled));
        assert_eq!(q.cancel_intent(a, CancelReason::PolicyCancelled, now),
            CancelOutcome::AlreadyTerminal(IntentStage::Cancelled));
        assert_eq!(q.cancel_intent(IntentId(999_999), CancelReason::PolicyCancelled, now),
            CancelOutcome::UnknownIntent);
        let b = ready_single(&mut q, single(now, 2, 1, Priority::NORMAL, ActionClass::Replaceable), now);
        let w = q.take_ready(now, DrainBudget::new(8, 32));
        assert!(matches!(&w[0], ReadyWork::Single(s) if s.intent_id == b));
        assert_eq!(q.cancel_intent(b, CancelReason::ManualOverride, now),
            CancelOutcome::Cancelled { previous: IntentStage::AwaitingFinal, native_chunks: 0 });
        assert_eq!(q.live_count(), 0);

        // Future due enters delayed index; NotDue then promote and ready.
        let mut due = template(now, 1, 5, Priority::NORMAL, ActionClass::Replaceable);
        due.task = TaskId(5);
        let mut draft = single(now, 5, 1, Priority::NORMAL, ActionClass::Replaceable);
        draft.template.due_at = 100;
        draft.template.expires_at = 300;
        let d = queued_single(&mut q, draft, now);
        assert_eq!(q.validate_ready(d, &default_ctx(now)),
            ValidationOutcome::Deferred(PendingReason::NotDue));
        assert_eq!(q.stage(d), Some(IntentStage::Deferred));
        assert!(q.take_ready(50, DrainBudget::default()).is_empty());
        assert_eq!(q.promote_due(100), 1);
        assert_eq!(q.stage(d), Some(IntentStage::Queued));
        assert_eq!(q.validate_ready(d, &default_ctx(100)), ValidationOutcome::Ready(d));
        let taken = q.take_ready(100, DrainBudget::new(4, 8));
        assert!(matches!(&taken[0], ReadyWork::Single(s) if s.intent_id == d));
        assert_eq!(q.defer(d, PendingReason::FinalBackpressure, Some(200), 100), true);
        assert_eq!(q.stage(d), Some(IntentStage::Deferred));
        assert_eq!(q.promote_due(199), 0);
        assert_eq!(q.promote_due(200), 1);
        assert_eq!(q.stage(d), Some(IntentStage::Queued));
        assert_eq!(q.validate_ready(d, &default_ctx(200)), ValidationOutcome::Ready(d));
        let retaken = q.take_ready(200, DrainBudget::new(4, 8));
        assert!(matches!(&retaken[0], ReadyWork::Single(s) if s.intent_id == d));
        assert_eq!(q.record_native_submission(d, witness(51, 200), 200), Ok(()));

        // Quota deferral clears on a later validation without requeue.
        let mut quota = LogicalCommandQueue::<Act>::new(stamp(), QueueConfig::default());
        let c = queued_single(&mut quota, single(now, 6, 1, Priority::NORMAL, ActionClass::Replaceable), now);
        let no_quota = ValidationContext { now, quota_available: false, ..default_ctx(now) };
        assert_eq!(quota.validate_ready(c, &no_quota),
            ValidationOutcome::Deferred(PendingReason::Quota));
        assert_eq!(quota.pending_reason(c), Some(PendingReason::Quota));
        assert!(quota.take_ready(now, DrainBudget::default()).is_empty());
        assert_eq!(quota.validate_ready(c, &default_ctx(now)), ValidationOutcome::Ready(c));

        // Finite TTL expiry via expiry index.
        let mut short = single(now, 7, 1, Priority::NORMAL, ActionClass::Replaceable);
        short.template.expires_at = 50;
        let e = queued_single(&mut quota, short, now);
        let report = quota.expire_due(50, 16);
        assert!(report.removed >= 1);
        assert_eq!(quota.stage(e), Some(IntentStage::Expired));
        assert!(matches!(quota.terminal(e).map(|t| t.reason),
            Some(Some(CancelReason::Expired))));

        // Current-fact revalidation: actor/target/authority negatives invalidate.
        let mut facts = LogicalCommandQueue::<Act>::new(stamp(), QueueConfig::default());
        let x = queued_single(&mut facts, single(now, 8, 1, Priority::NORMAL, ActionClass::Replaceable), now);
        let dead = |_: ActorId| false;
        let ctx = ValidationContext { now, actor_live: &dead, ..default_ctx(now) };
        assert_eq!(facts.validate_ready(x, &ctx),
            ValidationOutcome::Invalidated(CancelReason::ActorLost));
        assert_eq!(facts.stage(x), Some(IntentStage::Invalidated));
        let y = queued_single(&mut facts, single(now, 9, 1, Priority::NORMAL, ActionClass::Replaceable), now);
        let unauth = |_: ActorId, _: Domain| false;
        let ctx = ValidationContext { now, actor_authorized: &unauth, ..default_ctx(now) };
        assert_eq!(facts.validate_ready(y, &ctx),
            ValidationOutcome::Invalidated(CancelReason::AuthorityLost));
        let z = queued_single(&mut facts, single(now, 10, 1, Priority::NORMAL, ActionClass::Replaceable), now);
        let stale_target = |_: &TargetRef| false;
        let ctx = ValidationContext { now, target_valid: &stale_target, ..default_ctx(now) };
        assert_eq!(facts.validate_ready(z, &ctx),
            ValidationOutcome::Invalidated(CancelReason::TargetChanged));
        assert_eq!(facts.live_count(), 0);
    }

    #[test]
    fn dedup_replacement_exclusive_scope_and_draft_validation() {
        let now = 10;
        let mut q = LogicalCommandQueue::<Act>::new(stamp(), QueueConfig::default());
        let mut d = single(now, 1, 1, Priority::NORMAL, ActionClass::Replaceable);
        d.template.expires_at = 100;
        let id1 = id_of(q.propose(d.clone(), now));
        let mut d2 = d.clone();
        d2.template.expires_at = 500;
        d2.template.source_revision = 3;
        assert_eq!(q.propose(d2, now), InsertOutcome::Duplicate(id1));
        assert_eq!(q.intent(id1).unwrap().template.expires_at, 500);
        assert_eq!(q.live_count(), 1);
        // Same actor+scope new signature replaces a replaceable intent.
        let old = id1;
        let new = match q.propose(single(now, 1, 2, Priority::NORMAL, ActionClass::Replaceable), now) {
            InsertOutcome::Replaced { intent_id, superseded } => {
                assert_eq!(superseded, old);
                intent_id
            }
            other => panic!("expected replacement, got {other:?}"),
        };
        assert_eq!(q.stage(old), Some(IntentStage::Superseded));
        assert_eq!(q.terminal(old).and_then(|t| t.superseded_by), Some(new));
        assert_eq!(q.live_count(), 1);
        // Irreversible existing cannot be silently replaced/evicted.
        let irr = id_of(q.propose(single(now, 2, 3, Priority::NORMAL, ActionClass::Irreversible), now));
        assert_eq!(q.propose(single(now, 2, 4, Priority::NORMAL, ActionClass::Replaceable), now),
            InsertOutcome::Conflict { existing: irr });
        assert_eq!(q.propose(single(now, 2, 5, Priority::NORMAL, ActionClass::Irreversible), now),
            InsertOutcome::Conflict { existing: irr });
        assert_eq!(q.propose(single(now, 2, 3, Priority::NORMAL, ActionClass::Irreversible), now),
            InsertOutcome::Duplicate(irr));
        // A replaceable pending intent may be replaced by a new irreversible one.
        let r3 = id_of(q.propose(single(now, 3, 6, Priority::NORMAL, ActionClass::Replaceable), now));
        let replaced = q.propose(single(now, 3, 7, Priority::NORMAL, ActionClass::Irreversible), now);
        assert!(matches!(replaced, InsertOutcome::Replaced { superseded, .. } if superseded == r3));
        // Different exclusive native scope on the same actor remains independent.
        let mut other_scope = single(now, 4, 1, Priority::NORMAL, ActionClass::Replaceable);
        other_scope.template.scope = CommandScope::Vehicle;
        assert!(matches!(q.propose(other_scope, now), InsertOutcome::Inserted(_)));
        // Draft window/session/cohort validation.
        let mut late = single(now, 5, 1, Priority::NORMAL, ActionClass::Replaceable);
        late.template.expires_at = now;
        assert_eq!(q.propose(late, now), InsertOutcome::Rejected(RejectReason::ExpiredWindow));
        let mut badwin = single(now, 5, 1, Priority::NORMAL, ActionClass::Replaceable);
        badwin.template.due_at = 100;
        badwin.template.expires_at = 100;
        assert_eq!(q.propose(badwin, now), InsertOutcome::Rejected(RejectReason::InvalidWindow));
        let mut badsession = single(now, 5, 1, Priority::NORMAL, ActionClass::Replaceable);
        badsession.actor.session = 99;
        assert_eq!(q.propose(badsession, now), InsertOutcome::Rejected(RejectReason::InvalidSession));
        assert_eq!(q.propose_group(group(now, 1, vec![], ChunkPolicy::Partial), now),
            InsertOutcome::Rejected(RejectReason::EmptyCohort));
        let mut badgroup = group(now, 2, vec![actor(1)], ChunkPolicy::Partial);
        badgroup.members[0].session = 99;
        assert_eq!(q.propose_group(badgroup, now), InsertOutcome::Rejected(RejectReason::InvalidSession));
        let atomic_many: Vec<ActorId> = (1..=1025).map(actor).collect();
        assert_eq!(q.propose_group(group(now, 3, atomic_many, ChunkPolicy::Atomic), now),
            InsertOutcome::Rejected(RejectReason::AtomicExceedsChunkLimit));
    }

    #[test]
    fn capacity_reserve_backpressure_and_expiry_reclaim() {
        let now = 10;
        let config = QueueConfig {
            capacity: 4, irreversible_reserve: 1,
            max_chunk_units: HOST_ORDER_MAX_UNITS, aging_interval: 10,
        };
        let mut q = LogicalCommandQueue::<Act>::new(stamp(), config);
        let mut ids = Vec::new();
        for n in 1..=3 {
            ids.push(id_of(q.propose(single(now, n, 1, Priority::NORMAL, ActionClass::Replaceable), now)));
        }
        assert_eq!(q.propose(single(now, 4, 1, Priority::NORMAL, ActionClass::Replaceable), now),
            InsertOutcome::Backpressure(BackpressureReason::ReplaceableCapacity));
        assert_eq!(q.stats().backpressured, 1);
        let irr = id_of(q.propose(single(now, 5, 2, Priority::NORMAL, ActionClass::Irreversible), now));
        assert_eq!(q.propose(single(now, 6, 2, Priority::NORMAL, ActionClass::Irreversible), now),
            InsertOutcome::Backpressure(BackpressureReason::IrreversibleCapacity));
        assert_eq!((q.live_replaceable(), q.live_irreversible(), q.live_count()), (3, 1, 4));
        // Duplicate at capacity coalesces without new slot or backpressure.
        assert_eq!(q.propose(single(now, 2, 1, Priority::NORMAL, ActionClass::Replaceable), now),
            InsertOutcome::Duplicate(ids[1]));
        // Same-actor replacement at capacity is net-zero capacity.
        let replacement = q.propose(single(now, 2, 9, Priority::NORMAL, ActionClass::Replaceable), now);
        assert!(matches!(replacement, InsertOutcome::Replaced { superseded, .. } if superseded == ids[1]));
        assert_eq!((q.live_replaceable(), q.live_irreversible()), (3, 1));
        // Expiry reclaims a slot; irreversible stays untouched.
        // Replace actor 3 with a short TTL replaceable (same actor+scope).
        let mut short = single(now, 3, 8, Priority::NORMAL, ActionClass::Replaceable);
        short.template.expires_at = 20;
        let short_id = match q.propose(short, now) {
            InsertOutcome::Replaced { intent_id, .. } => intent_id,
            other => panic!("expected replace at full capacity, got {other:?}"),
        };
        assert_eq!(q.expire_due(20, 8).removed, 1);
        assert_eq!(q.stage(short_id), Some(IntentStage::Expired));
        assert_eq!(q.stage(irr), Some(IntentStage::Proposed));
        let fresh = id_of(q.propose(single(now, 8, 1, Priority::NORMAL, ActionClass::Replaceable), now));
        assert_eq!(q.live_count(), 4);
        let _ = fresh;
        // Stale barrier storage is distinct from live capacity.
        let report = q.observe_context(QueueStamp { grant: 8, ..stamp() });
        assert!(report.changed);
        assert_eq!(q.live_count(), 0);
        assert!(q.stored_len() >= 4);
    }

    #[test]
    fn group_chunk_cursor_and_atomic_constraints() {
        let now = 10;
        let mut q = LogicalCommandQueue::<Act>::new(stamp(), QueueConfig::default());
        let mut members: Vec<ActorId> = (1..=20_000).map(actor).collect();
        members.push(actor(20_000));
        let gid = ready_group(&mut q, group(now, 77, members, ChunkPolicy::Partial), now);
        assert_eq!(q.intent(gid).unwrap().group_total, Some(20_000));
        let mut submitted = 0usize;
        let mut chunks = 0u32;
        let mut attempts = 0u64;
        loop {
            if q.stage(gid) == Some(IntentStage::Queued) {
                assert_eq!(q.validate_ready(gid, &default_ctx(now)), ValidationOutcome::Ready(gid));
            }
            let work = q.take_ready(now, DrainBudget::new(256, 4096));
            if work.is_empty() { break; }
            assert_eq!(work.len(), 1, "single group yields one chunk per validation");
            let ReadyWork::Group(g) = &work[0] else { panic!("expected group chunk") };
            assert!(g.members.len() <= HOST_ORDER_MAX_UNITS);
            assert!(g.members.len() <= 4096);
            assert_eq!(g.cursor_start, submitted);
            assert_eq!(g.cursor_end, submitted + g.members.len());
            assert!(g.members.windows(2).all(|w| w[0] < w[1]), "members sorted/deduped");
            assert_eq!(q.stage(gid), Some(IntentStage::AwaitingFinal));
            attempts += 1;
            let outcome = q.record_group_chunk_submission(gid, witness(attempts, now), g.members.len(), now).unwrap();
            submitted = outcome.cursor;
            chunks += 1;
            assert_eq!(q.stage(gid), Some(if outcome.completed { IntentStage::NativeSubmitted } else { IntentStage::Queued }));
            assert!(chunks < 100, "bounded chunk loop");
            if outcome.completed { break; }
        }
        assert_eq!(submitted, 20_000);
        assert_eq!(chunks, 20);
        assert_eq!(q.live_count(), 0);
        let (count, units, rows) = q.group_submission(gid).expect("native group summary");
        assert_eq!((count, units), (20, 20_000));
        assert_eq!(rows.len(), 20);
        assert_eq!(rows.iter().map(|r| r.units).sum::<usize>(), 20_000);
        assert_eq!(rows.iter().map(|r| r.witness.attempt_id()).max(), Some(20));
        assert!(q.terminal(gid).is_some_and(|t| t.stage == IntentStage::NativeSubmitted));

        // Atomic group fits exactly 1024 or is rejected at proposal, never split.
        let mut atomic_q = LogicalCommandQueue::<Act>::new(stamp(), QueueConfig::default());
        let big: Vec<ActorId> = (1..=1024).map(actor).collect();
        let aid = ready_group(&mut atomic_q, group(now, 5, big, ChunkPolicy::Atomic), now);
        let small_budget = atomic_q.take_ready(now, DrainBudget::new(1, 512));
        assert!(small_budget.is_empty(), "atomic group never splits to fit budget");
        assert_eq!(atomic_q.stage(aid), Some(IntentStage::Ready));
        let work = atomic_q.take_ready(now, DrainBudget::new(1, 1024));
        let ReadyWork::Group(chunk) = &work[0] else { panic!("atomic group") };
        assert!(chunk.atomic);
        assert_eq!(chunk.members.len(), 1024);
        assert_eq!(atomic_q.record_group_chunk_submission(aid, witness(1, now), 1024, now).unwrap().completed, true);
        assert_eq!(atomic_q.stage(aid), Some(IntentStage::NativeSubmitted));
    }

    #[test]
    fn group_chunk_rejects_bad_units_and_defer_clears_inflight_without_cursor_advance() {
        let now = 10;
        let mut q = LogicalCommandQueue::<Act>::new(stamp(), QueueConfig::default());
        let members: Vec<ActorId> = (1..=20).map(actor).collect();
        let gid = ready_group(&mut q, group(now, 10, members, ChunkPolicy::Partial), now);
        let work = q.take_ready(now, DrainBudget::new(1, 5));
        let ReadyWork::Group(chunk) = &work[0] else { panic!("group") };
        assert_eq!(chunk.members.len(), 5);
        assert_eq!(q.record_group_chunk_submission(gid, witness(1, now), 4, now), Err(QueueError::SubmittedUnitsMismatch));
        assert_eq!(q.record_group_chunk_submission(gid, witness(0, now), 5, now), Err(QueueError::InvalidWitness));
        assert_eq!(q.stage(gid), Some(IntentStage::AwaitingFinal));
        // Final W15/Gateway backpressure releases the inflight chunk without advancing cursor.
        assert!(q.defer(gid, PendingReason::FinalBackpressure, None, now));
        assert_eq!(q.intent(gid).unwrap().group_cursor, Some(0));
        assert!(q.requeue(gid, now));
        assert_eq!(q.validate_ready(gid, &default_ctx(now)), ValidationOutcome::Ready(gid));
        let work = q.take_ready(now, DrainBudget::new(1, 7));
        let ReadyWork::Group(chunk) = &work[0] else { panic!("group") };
        assert_eq!(chunk.cursor_start, 0);
        assert_eq!(chunk.members.len(), 7);
        assert_eq!(q.record_group_chunk_submission(gid, witness(2, now), 7, now).unwrap().cursor, 7);
        assert_eq!(q.intent(gid).unwrap().group_cursor, Some(7));
    }

    #[test]
    fn mixed_group_single_frame_budget_is_shared_and_bounded() {
        let now = 20;
        let mut q = LogicalCommandQueue::<Act>::new(stamp(), QueueConfig::default());
        let members: Vec<ActorId> = (1..=2500).map(actor).collect();
        let gid = ready_group(&mut q, group(now, 55, members, ChunkPolicy::Partial), now);
        let mut single_ids = Vec::new();
        for n in 1..=300 {
            single_ids.push(ready_single(&mut q,
                single(now, 10_000 + n, 2, Priority::HIGH, ActionClass::Replaceable), now));
        }
        let budget = DrainBudget::new(4, 1200);
        let mut attempts = 0u64;
        let mut group_submitted = 0usize;
        let mut singles_submitted = 0usize;
        let mut loops = 0usize;
        loop {
            loops += 1;
            assert!(loops < 10_000, "bounded drain");
            let work = q.take_ready(now, budget);
            if work.is_empty() { break; }
            assert!(work.len() <= budget.max_orders);
            let entries: usize = work.iter().map(|w| w.unit_entries()).sum();
            assert!(entries <= budget.max_unit_entries);
            for w in work {
                attempts += 1;
                match w {
                    ReadyWork::Single(s) => {
                        assert_eq!(q.record_native_submission(s.intent_id, witness(attempts, now), now), Ok(()));
                        singles_submitted += 1;
                    }
                    ReadyWork::Group(g) => {
                        assert_eq!(g.intent_id, gid);
                        assert!(g.members.len() <= HOST_ORDER_MAX_UNITS);
                        let out = q.record_group_chunk_submission(g.intent_id, witness(attempts, now),
                            g.members.len(), now).unwrap();
                        group_submitted = out.cursor;
                        if !out.completed {
                            assert_eq!(q.validate_ready(gid, &default_ctx(now)), ValidationOutcome::Ready(gid));
                        }
                    }
                }
            }
        }
        assert_eq!(singles_submitted, 300);
        assert_eq!(group_submitted, 2500);
        assert_eq!(q.live_count(), 0);
        assert_eq!(q.stats().group_units_submitted, 2500);
        assert_eq!(q.stats().group_chunks_submitted, 3);
        assert_eq!(q.stage(gid), Some(IntentStage::NativeSubmitted));
        let _ = single_ids;
    }

    #[test]
    fn priority_rings_fifo_and_aging_prevent_starvation() {
        let now = 0;
        let config = QueueConfig { aging_interval: 10, ..QueueConfig::default() };
        let mut q = LogicalCommandQueue::<Act>::new(stamp(), config);
        // Low priority intent queued first, fresh high priority always wins until aging.
        let low = ready_single(&mut q, single(now, 2, 1, Priority::LOW, ActionClass::Replaceable), now);
        let high1 = ready_single(&mut q, single(now, 1, 1, Priority::CRITICAL, ActionClass::Replaceable), now);
        let first = q.take_ready(now, DrainBudget::new(1, 10));
        assert!(matches!(&first[0], ReadyWork::Single(s) if s.intent_id == high1));
        assert_eq!(q.record_native_submission(high1, witness(1, now), now), Ok(()));
        let high2 = ready_single(&mut q, single(1, 3, 1, Priority::CRITICAL, ActionClass::Replaceable), 1);
        let second = q.take_ready(1, DrainBudget::new(1, 10));
        assert!(matches!(&second[0], ReadyWork::Single(s) if s.intent_id == high2));
        assert_eq!(q.record_native_submission(high2, witness(2, 1), 1), Ok(()));
        // At now=60 the LOW intent aged 60 ticks (boost 6 -> effective bucket 7) and
        // its older sequence beats a fresh CRITICAL intent of the same effective bucket.
        let high3 = ready_single(&mut q, single(60, 4, 1, Priority::CRITICAL, ActionClass::Replaceable), 60);
        let third = q.take_ready(60, DrainBudget::new(1, 10));
        assert!(matches!(&third[0], ReadyWork::Single(s) if s.intent_id == low),
            "aged low-priority work eventually wins");
        assert_eq!(q.record_native_submission(low, witness(3, 60), 60), Ok(()));
        let fourth = q.take_ready(60, DrainBudget::new(1, 10));
        assert!(matches!(&fourth[0], ReadyWork::Single(s) if s.intent_id == high3));
        // Equal priority FIFO by insertion sequence.
        let mut fifo = LogicalCommandQueue::<Act>::new(stamp(), QueueConfig::default());
        let a = ready_single(&mut fifo, single(now, 10, 1, Priority::NORMAL, ActionClass::Replaceable), now);
        let b = ready_single(&mut fifo, single(now, 11, 1, Priority::NORMAL, ActionClass::Replaceable), now);
        let c = ready_single(&mut fifo, single(now, 12, 1, Priority::NORMAL, ActionClass::Replaceable), now);
        for (i, expected) in [a, b, c].into_iter().enumerate() {
            let work = fifo.take_ready(now, DrainBudget::new(1, 10));
            assert!(matches!(&work[0], ReadyWork::Single(s) if s.intent_id == expected));
            assert_eq!(fifo.record_native_submission(expected, witness((i + 1) as u64, now), now), Ok(()));
        }
    }

    #[test]
    fn barrier_invalidation_is_o1_and_cleanup_is_incremental() {
        let now = 10;
        let config = QueueConfig { capacity: 100, irreversible_reserve: 10, ..QueueConfig::default() };
        let mut q = LogicalCommandQueue::<Act>::new(stamp(), config);
        let mut ids = Vec::new();
        for n in 1..=60 {
            ids.push(id_of(q.propose(single(now, n, 1, Priority::NORMAL, ActionClass::Replaceable), now)));
        }
        for &id in ids.iter().take(30) {
            assert_eq!(q.plan(id, now), Ok(IntentStage::Planned));
            assert_eq!(q.queue(id, now), Ok(IntentStage::Queued));
            assert_eq!(q.validate_ready(id, &default_ctx(now)), ValidationOutcome::Ready(id));
        }
        let same = q.observe_context(stamp());
        assert!(!same.changed);
        let old_barrier = q.barrier();
        let report = q.observe_context(QueueStamp { rule_digest: 0xdef, ..stamp() });
        assert!(report.changed);
        assert_eq!(report.barrier, old_barrier + 1);
        assert_eq!(report.invalidated, 60);
        assert_eq!(q.live_count(), 0);
        assert_eq!(q.stored_len(), 60, "O(1) barrier leaves records for incremental cleanup");
        assert_eq!(q.stage(ids[0]), Some(IntentStage::Invalidated));
        assert!(q.take_ready(now, DrainBudget::default()).is_empty());
        assert_eq!(q.validate_ready(ids[0], &default_ctx(now)),
            ValidationOutcome::Invalidated(CancelReason::RuleDigestChanged));
        assert_eq!(q.stored_len(), 59);
        let mut removed_total = 0usize;
        let mut rounds = 0usize;
        while q.stored_len() > 0 {
            let r = q.cleanup_invalid(10);
            assert!(r.examined <= 10);
            assert!(r.removed <= r.examined);
            removed_total += r.removed;
            rounds += 1;
            assert!(rounds < 20, "bounded cleanup rounds");
        }
        assert!(removed_total >= 59);
        assert_eq!(q.live_count(), 0);
        // Fresh context admits and works; IDs are never reused across barrier.
        let fresh = ready_single(&mut q, single(now, 900, 1, Priority::NORMAL, ActionClass::Replaceable), now);
        assert!(fresh.0 > ids.last().unwrap().0);
        let work = q.take_ready(now, DrainBudget::new(1, 4));
        assert!(matches!(&work[0], ReadyWork::Single(s) if s.intent_id == fresh));
        assert_eq!(q.record_native_submission(fresh, witness(1, now), now), Ok(()));
        // Explicit invalidate_all is an O(1) barrier too.
        let mut q2 = LogicalCommandQueue::<Act>::new(stamp(), QueueConfig::default());
        for n in 1..=5 {
            let _ = q2.propose(single(now, n, 1, Priority::NORMAL, ActionClass::Replaceable), now);
        }
        let r = q2.invalidate_all();
        assert_eq!((r.changed, r.invalidated), (true, 5));
        assert_eq!(q2.live_count(), 0);
        assert_eq!(q2.stage(IntentId(1)), Some(IntentStage::Invalidated));
        // Concrete stamp-change reasons surface when validation observes old work.
        for (change, expected) in [
            (QueueStamp { session: 2, ..stamp() }, CancelReason::SessionChanged),
            (QueueStamp { grant: 8, ..stamp() }, CancelReason::GrantChanged),
            (QueueStamp { authority_epoch: 2, ..stamp() }, CancelReason::AuthorityLost),
            (QueueStamp { rule_digest: 99, ..stamp() }, CancelReason::RuleDigestChanged),
        ] {
            let mut rq = LogicalCommandQueue::<Act>::new(stamp(), QueueConfig::default());
            let old = queued_single(&mut rq, single(now, 1, 1, Priority::NORMAL, ActionClass::Replaceable), now);
            let _ = rq.observe_context(change);
            assert_eq!(rq.validate_ready(old, &default_ctx(now)),
                ValidationOutcome::Invalidated(expected));
        }
    }

    #[test]
    fn twenty_thousand_actor_intents_are_bounded_and_graceful() {
        let now = 100;
        let mut q = LogicalCommandQueue::<Act>::new(stamp(), QueueConfig::default());
        // 20,000 distinct own actors with one desired intent each.
        let mut ids = Vec::with_capacity(20_000);
        for n in 1..=20_000i64 {
            let priority = if n % 5 == 0 { Priority::HIGH }
                else if n % 2 == 0 { Priority::NORMAL } else { Priority::LOW };
            let id = id_of(q.propose(single(now, n, 1 + (n as u64 % 7), priority,
                ActionClass::Replaceable), now));
            ids.push(id);
        }
        assert_eq!(q.live_count(), 20_000);
        assert_eq!(q.stored_len(), 20_000);
        // Fill replaceable lane to its limit (capacity - reserve), then explicit backpressure.
        let replaceable_limit = q.replaceable_capacity();
        let mut backpressured = 0usize;
        let mut next_n = 20_001i64;
        while q.propose(single(now, next_n, 1, Priority::LOW, ActionClass::Replaceable), now)
            != InsertOutcome::Backpressure(BackpressureReason::ReplaceableCapacity) {
            next_n += 1;
            assert!(next_n < 30_000);
        }
        backpressured += 1;
        assert_eq!(q.live_replaceable(), replaceable_limit);
        assert_eq!(q.live_count(), replaceable_limit);
        // Irreversible lane reserve still admits exactly its reserved slots.
        let mut irr_ids = Vec::new();
        for n in 0..q.config().irreversible_reserve as i64 {
            irr_ids.push(id_of(q.propose(single(now, 40_000 + n, 3, Priority::NORMAL,
                ActionClass::Irreversible), now)));
        }
        assert_eq!(q.propose(single(now, 99_999, 3, Priority::NORMAL, ActionClass::Irreversible), now),
            InsertOutcome::Backpressure(BackpressureReason::IrreversibleCapacity));
        backpressured += 1;
        assert_eq!(q.live_count(), q.config().capacity);
        assert_eq!(q.stats().backpressured as usize, backpressured);
        // Drain the 20,000-actor window in bounded frames; never more than budget.
        for &id in &ids {
            assert_eq!(q.plan(id, now), Ok(IntentStage::Planned));
            assert_eq!(q.queue(id, now), Ok(IntentStage::Queued));
            assert_eq!(q.validate_ready(id, &default_ctx(now)), ValidationOutcome::Ready(id));
        }
        let budget = DrainBudget::default();
        let mut attempts = 0u64;
        let mut submitted = 0usize;
        let mut frames = 0usize;
        let mut last_submitted = None;
        loop {
            frames += 1;
            assert!(frames <= 1000, "bounded frame loop");
            let work = q.take_ready(now, budget);
            if work.is_empty() { break; }
            assert!(work.len() <= budget.max_orders);
            let entries: usize = work.iter().map(|w| w.unit_entries()).sum();
            assert!(entries <= budget.max_unit_entries);
            for w in work {
                attempts += 1;
                let ReadyWork::Single(s) = w else { panic!("expected singles") };
                assert_eq!(q.record_native_submission(s.intent_id, witness(attempts, now), now), Ok(()));
                last_submitted = Some(s.intent_id);
                submitted += 1;
            }
        }
        assert_eq!(submitted, 20_000);
        assert_eq!(q.stats().native_submitted, 20_000);
        let last = last_submitted.expect("at least one intent submitted");
        assert_eq!(q.submission_witness(last).map(|w| w.attempt_id() > 0), Some(true));
        assert!(q.terminal(last).is_some());
        // Oldest terminal entries are bounded/evicted; active records are never evicted.
        assert!(q.terminal.len() <= MAX_TERMINAL_RECORDS);
        // Terminal history is bounded; live reserve/overflow intents remain bounded.
        assert!(q.terminal.len() <= MAX_TERMINAL_RECORDS);
        assert_eq!(q.live_count(), q.config().capacity - 20_000);
        assert!(q.stored_len() <= q.config().capacity);
        // Epoch barrier clears the remaining 4576 live intents in O(1), then bounded cleanup.
        let before = q.live_count();
        let barrier = q.observe_context(QueueStamp { grant: 9, ..stamp() });
        assert_eq!(barrier.invalidated, before);
        assert_eq!(q.live_count(), 0);
        let mut cleanup_rounds = 0usize;
        while q.stored_len() > 0 {
            let r = q.cleanup_invalid(256);
            assert!(r.examined <= 256);
            cleanup_rounds += 1;
            assert!(cleanup_rounds <= 64);
        }
        // Fresh work after the 20k burst + barrier still progresses normally.
        let after = ready_single(&mut q, single(now, 77_777, 1, Priority::NORMAL, ActionClass::Replaceable), now);
        let work = q.take_ready(now, DrainBudget::new(1, 4));
        assert!(matches!(&work[0], ReadyWork::Single(s) if s.intent_id == after));
        assert_eq!(q.record_native_submission(after, witness(attempts + 1, now), now), Ok(()));
        let _ = irr_ids;
    }

    #[test]
    fn twenty_thousand_burst_against_small_capacity_reports_explicit_backpressure() {
        let now = 30;
        let config = QueueConfig { capacity: 1024, irreversible_reserve: 128, ..QueueConfig::default() };
        let mut q = LogicalCommandQueue::<Act>::new(stamp(), config);
        let mut inserted = 0usize;
        let mut backpressure = 0usize;
        for n in 1..=20_000i64 {
            match q.propose(single(now, n, 1, Priority::LOW, ActionClass::Replaceable), now) {
                InsertOutcome::Inserted(_) => inserted += 1,
                InsertOutcome::Backpressure(BackpressureReason::ReplaceableCapacity) => backpressure += 1,
                other => panic!("unexpected outcome at 20k burst: {other:?}"),
            }
        }
        assert_eq!(inserted, 1024 - 128);
        assert_eq!(backpressure, 20_000 - inserted);
        assert_eq!(q.live_count(), inserted);
        assert_eq!(q.stored_len(), inserted);
        assert_eq!(q.stats().backpressured as usize, backpressure);
        // Irreversible reserve is preserved for explicit pending lanes.
        let reserve_limit = q.config().irreversible_reserve;
        let mut irr = 0usize;
        for n in 50_000..50_000 + reserve_limit as i64 + 5 {
            match q.propose(single(now, n, 2, Priority::NORMAL, ActionClass::Irreversible), now) {
                InsertOutcome::Inserted(_) => irr += 1,
                InsertOutcome::Backpressure(BackpressureReason::IrreversibleCapacity) => {}
                other => panic!("unexpected irreversible outcome: {other:?}"),
            }
        }
        assert_eq!(irr, reserve_limit);
        assert_eq!(q.live_count(), q.config().capacity);
        // Barrier + bounded cleanup handles the full burst without scanning in barrier.
        let report = q.invalidate_all();
        assert_eq!(report.invalidated, q.config().capacity);
        assert_eq!(q.live_count(), 0);
        let mut rounds = 0usize;
        while q.stored_len() > 0 {
            let _ = q.cleanup_invalid(128);
            rounds += 1;
            assert!(rounds <= 32);
        }
        assert_eq!(q.live_count(), 0);
    }

    #[test]
    fn replay_is_deterministic_across_identical_runs() {
        fn run() -> Vec<String> {
            let now = 10;
            let config = QueueConfig { capacity: 64, irreversible_reserve: 8, aging_interval: 5, ..QueueConfig::default() };
            let mut q = LogicalCommandQueue::<Act>::new(stamp(), config);
            let mut log = Vec::new();
            for n in 1..=16i64 {
                let kind = 1 + (n as u64 % 3);
                let priority = match n % 4 { 0 => Priority::HIGH, 1 => Priority::LOW, _ => Priority::NORMAL };
                let class = if n % 7 == 0 { ActionClass::Irreversible } else { ActionClass::Replaceable };
                let out = q.propose(single(now, n, kind, priority, class), now);
                log.push(format!("propose {n} {out:?}"));
                if let InsertOutcome::Inserted(id) | InsertOutcome::Replaced { intent_id: id, .. } = out {
                    if n % 5 != 0 {
                        let _ = q.plan(id, now);
                        let _ = q.queue(id, now);
                        let v = q.validate_ready(id, &default_ctx(now));
                        log.push(format!("validate {id:?} {v:?}"));
                    }
                }
            }
            let members: Vec<ActorId> = (100..140).map(actor).collect();
            let g = q.propose_group(group(now, 3, members, ChunkPolicy::Partial), now);
            log.push(format!("group {g:?}"));
            if let InsertOutcome::Inserted(gid) = g {
                let _ = q.plan(gid, now);
                let _ = q.queue(gid, now);
                let _ = q.validate_ready(gid, &default_ctx(now));
            }
            let mut attempts = 0u64;
            for step in 0..40 {
                let work = q.take_ready(now + step as Tick, DrainBudget::new(3, 6));
                log.push(format!("take {step} {:?}", work.iter().map(|w| (w.intent_id(), w.unit_entries())).collect::<Vec<_>>()));
                for w in work {
                    attempts += 1;
                    match w {
                        ReadyWork::Single(s) => {
                            let r = q.record_native_submission(s.intent_id, witness(attempts, now + step as Tick), now + step as Tick);
                            log.push(format!("submit {:?} {r:?}", s.intent_id));
                        }
                        ReadyWork::Group(g) => {
                            let r = q.record_group_chunk_submission(g.intent_id, witness(attempts, now + step as Tick),
                                g.members.len(), now + step as Tick);
                            log.push(format!("chunk {:?} {r:?}", g.intent_id));
                            if r.is_ok() { let _ = q.validate_ready(g.intent_id, &default_ctx(now + step as Tick)); }
                        }
                    }
                }
            }
            let _ = q.observe_context(QueueStamp { authority_epoch: 2, ..stamp() });
            let _ = q.cleanup_invalid(7);
            log.push(format!("stats {:?}", q.stats()));
            log.push(format!("live {} stored {}", q.live_count(), q.stored_len()));
            log
        }
        assert_eq!(run(), run());
    }

    #[test]
    fn repeated_barriers_without_explicit_cleanup_stay_bounded_during_admission() {
        let now = 10;
        let config = QueueConfig { capacity: 32, irreversible_reserve: 4, ..QueueConfig::default() };
        let mut q = LogicalCommandQueue::<Act>::new(stamp(), config);
        for round in 0..40u64 {
            for n in 1..=24i64 {
                let _ = q.propose(single(now, n, 1, Priority::LOW, ActionClass::Replaceable), now);
            }
            let _ = q.observe_context(QueueStamp { grant: round + 2, ..stamp() });
            assert!(q.stored_len() <= q.config().capacity + 64,
                "incremental admission cleanup keeps stale storage bounded");
            assert_eq!(q.live_count(), 0);
        }
        // Explicit cleanup drains any remaining tombstone; storage then goes to zero.
        let mut rounds = 0usize;
        while q.stored_len() > 0 {
            let _ = q.cleanup_invalid(32);
            rounds += 1;
            assert!(rounds <= 64);
        }
        assert_eq!(q.stored_len(), 0);
    }

    #[test]
    fn actor_hold_cancels_only_local_single_actor_intents_and_effect_is_once() {
        let now = 10;
        let mut q = LogicalCommandQueue::<Act>::new(stamp(), QueueConfig::default());
        let a1 = queued_single(&mut q, single(now, 1, 1, Priority::NORMAL, ActionClass::Replaceable), now);
        let a2 = queued_single(&mut q, single(now, 2, 2, Priority::NORMAL, ActionClass::Replaceable), now);
        let group_id = id_of(q.propose_group(
            group(now, 9, vec![actor(1), actor(2)], ChunkPolicy::Partial), now));
        assert_eq!(q.plan(group_id, now), Ok(IntentStage::Planned));
        assert_eq!(q.queue(group_id, now), Ok(IntentStage::Queued));
        // Manual hold of actor 1: cancels its single-actor intent only. Actor 2
        // and the cohort intent remain; cohort work is never cancelled for one
        // member's hold.
        let report = q.cancel_actor(actor(1), CancelReason::ManualOverride, now);
        assert_eq!(report.cancelled, vec![a1]);
        assert_eq!(report.native_chunks, 0);
        assert_eq!(q.stage(a1), Some(IntentStage::Cancelled));
        assert_eq!(q.terminal(a1).map(|t| t.reason), Some(Some(CancelReason::ManualOverride)));
        assert_eq!(q.stage(a2), Some(IntentStage::Queued));
        assert_eq!(q.stage(group_id), Some(IntentStage::Queued));
        assert_eq!(q.submission_witness(a1), None);
        assert!(q.cancel_actor(actor(1), CancelReason::ManualOverride, now).cancelled.is_empty());
        // Accepted native intent is never cancelled or removed by a later hold.
        let ready = ready_single(&mut q, single(now, 3, 3, Priority::NORMAL, ActionClass::Replaceable), now);
        let work = q.take_ready(now, DrainBudget::new(10, 10));
        assert_eq!(work.len(), 1);
        assert_eq!(q.record_native_submission(ready, witness(17, now), now), Ok(()));
        let later = q.cancel_actor(actor(3), CancelReason::ManualOverride, now + 1);
        assert!(later.cancelled.is_empty());
        assert_eq!(q.stage(ready), Some(IntentStage::NativeSubmitted));
        assert_eq!(q.submission_witness(ready).map(|w| w.attempt_id()), Some(17));
        // Effect observation: only after real submission, once, and not before
        // the witness tick.
        assert_eq!(q.record_effect(ready, now), Ok(now));
        assert_eq!(q.record_effect(ready, now + 1), Err(QueueError::EffectAlreadyObserved));
        assert_eq!(q.effect_observed_at(ready), Some(now));
        let pending = queued_single(&mut q, single(now, 4, 4, Priority::NORMAL, ActionClass::Replaceable), now);
        assert_eq!(q.record_effect(pending, now), Err(QueueError::EffectNotSubmitted));
        assert_eq!(q.record_effect(IntentId(9999), now), Err(QueueError::UnknownIntent));
    }

    #[test]
    fn awaiting_final_replaceable_intent_is_not_silently_superseded() {
        let now = 10;
        let mut q = LogicalCommandQueue::<Act>::new(stamp(), QueueConfig::default());
        let id1 = ready_single(&mut q, single(now, 1, 1, Priority::NORMAL, ActionClass::Replaceable), now);
        let work = q.take_ready(now, DrainBudget::new(10, 10));
        assert_eq!(work.len(), 1);
        assert_eq!(work[0].intent_id(), id1);
        assert_eq!(q.stage(id1), Some(IntentStage::AwaitingFinal));
        // Different action for the same actor/scope while the first is in final
        // admission: conflict, not a silent supersede that could orphan a real
        // native acceptance.
        let conflict = q.propose(single(now, 1, 2, Priority::NORMAL, ActionClass::Replaceable), now);
        assert_eq!(conflict, InsertOutcome::Conflict { existing: id1 });
        assert_eq!(q.stage(id1), Some(IntentStage::AwaitingFinal));
        assert_eq!(q.submission_witness(id1), None);
        // Once final admission defers it back to local Deferred, replacement works.
        assert!(q.defer(id1, PendingReason::FinalBackpressure, None, now));
        let replace = q.propose(single(now, 1, 2, Priority::NORMAL, ActionClass::Replaceable), now);
        match replace {
            InsertOutcome::Replaced { intent_id, superseded } => {
                assert_eq!(superseded, id1);
                assert_ne!(intent_id, id1);
                assert_eq!(q.stage(id1), Some(IntentStage::Superseded));
                assert_eq!(q.stage(intent_id), Some(IntentStage::Proposed));
            }
            other => panic!("expected replace, got {other:?}"),
        }
    }
}
