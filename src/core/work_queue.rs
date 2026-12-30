//! Deterministic bounded incremental work scheduler for SkyLyn callbacks.
//!
//! The queue is a pure-Rust, engine-independent scheduler. It stores at most
//! `max_jobs` active jobs, organises ready jobs into four priority buckets
//! (P0 receipts/revocation/safety, P1 active combat/economy/production, P2
//! group/production/service, P3 strategy/background reconcile), and schedules
//! them by:
//!
//! 1. effective priority, promoted by wait-time aging up to `aging_floor`
//!    (P0 jobs are never demoted or delayed by aging; default promotions stop at
//!    P1 so safety remains strictly highest priority);
//! 2. aging boost, then earliest deadline, then longest wait;
//! 3. deterministic round-robin lane fairness with a configurable per-lane
//!    quota, ordered by stable `LaneId` keys;
//! 4. within a lane, earliest `due` then earliest deadline then enqueue
//!    sequence (`seq`), giving a stable deterministic tie-break.
//!
//! All time is caller-supplied logical frame/tick; there is no wall-clock,
//! random, or hash-order dependence. Every operation is bounded: enqueue,
//! finish, cancel, and wake cost O(log n); selecting the next due job scans at
//! most the configured maximum number of active lanes for each of four
//! priorities, cleans at most `max_stale_cleanup_per_poll` stale roots, and
//! dispatches at most `max_dispatches_per_frame` jobs per logical frame.
//! There is never a per-tick sort of all jobs.
//!
//! Invalidation uses O(1)/O(log scopes) barriers: `advance_epoch` blocks every
//! older job at once; `invalidate_scope` raises the minimum accepted version
//! for one scope. Stale jobs are rejected lazily with bounded cleanup and can
//! also be reclaimed via `purge_stale`. No stale job is ever dispatched.

use super::budget::{BudgetWindow, StepResult};
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::fmt;

/// Stable lane identifier. Callers map their lanes (front, economy, group,
/// reconcile, ...) to small ids; at most `max_lanes` distinct ids are accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LaneId(pub u16);

/// Stable scope identifier: an actor, group, region, seat, or composite token.
/// The scheduler treats it as an opaque stable id for parked wakeups and
/// per-scope version invalidation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScopeId(pub u64);

/// Scheduling priority; `P0` is the most urgent and `P3` the coldest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Priority {
    /// Receipts, revocation, and urgent safety work.
    P0 = 0,
    /// Active combat, economy, and production work.
    P1 = 1,
    /// Group, production, and service work.
    P2 = 2,
    /// Strategic, search, and background reconciliation work.
    P3 = 3,
}

impl Priority {
    /// Number of priority buckets.
    pub const COUNT: usize = 4;
    /// All priorities from most to least urgent.
    pub const ALL: [Self; Self::COUNT] = [Self::P0, Self::P1, Self::P2, Self::P3];

    /// Numeric rank; lower is more urgent.
    pub const fn rank(self) -> u8 {
        self as u8
    }

    /// Bucket index in `0..4`.
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Converts a bucket index back to a priority.
    pub const fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::P0),
            1 => Some(Self::P1),
            2 => Some(Self::P2),
            3 => Some(Self::P3),
            _ => None,
        }
    }

    /// Converts a rank in `0..=3` back to a priority.
    pub const fn from_rank(rank: u8) -> Option<Self> {
        match rank {
            0 => Some(Self::P0),
            1 => Some(Self::P1),
            2 => Some(Self::P2),
            3 => Some(Self::P3),
            _ => None,
        }
    }
}

/// Opaque continuation cursor carried by a job across slices and frames.
///
/// The scheduler never interprets the fields; callers can pack phase, chunk
/// offset, actor/group position, or a continuation token here. Equality and
/// ordering are deterministic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct WorkCursor {
    /// Coarse phase or sub-lane stage.
    pub phase: u32,
    /// Offset within the phase's deterministic sequence.
    pub offset: u32,
    /// Caller-defined continuation token (for example a packed identity or
    /// page stamp).
    pub token: u64,
}

impl WorkCursor {
    /// Initial cursor for a fresh job.
    pub const START: Self = Self {
        phase: 0,
        offset: 0,
        token: 0,
    };

    /// Builds a cursor from raw parts.
    pub const fn new(phase: u32, offset: u32, token: u64) -> Self {
        Self {
            phase,
            offset,
            token,
        }
    }
}

/// Stable opaque job handle. The generation changes whenever a slot is reused,
/// so stale handles can never cancel or finish a newer job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JobId {
    index: u32,
    generation: u64,
}

impl JobId {
    /// Internal slot index (diagnostic only; not a scheduling tie-break).
    pub const fn index(self) -> u32 {
        self.index
    }

    /// Slot generation for ABA protection.
    pub const fn generation(self) -> u64 {
        self.generation
    }
}

/// Specification for enqueuing a new job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobSpec {
    /// Lane that owns the job.
    pub lane: LaneId,
    /// Scope used for waiting-fact wakeups and version validation.
    pub scope: ScopeId,
    /// Base priority bucket.
    pub priority: Priority,
    /// Logical frame when the job becomes eligible.
    pub due: u64,
    /// Optional logical deadline. Must be `>= due` when present.
    pub deadline: Option<u64>,
    /// Task/projection/rule revision. Jobs below the scope's minimum accepted
    /// version are rejected or invalidated.
    pub version: u64,
    /// Epoch that must equal the scheduler's current epoch.
    pub epoch: u64,
    /// Initial continuation cursor.
    pub cursor: WorkCursor,
    /// Worst-case cost of the next bounded step (for budget gating).
    pub estimate: u64,
    /// Bounded work-unit allowance for the next step.
    pub work_units: u32,
}

impl JobSpec {
    /// Creates a default spec for `lane`/`scope` at `priority`, due at
    /// `due`, in epoch 0, version 0, with zero estimate and one work unit.
    pub const fn new(lane: LaneId, scope: ScopeId, priority: Priority, due: u64) -> Self {
        Self {
            lane,
            scope,
            priority,
            due,
            deadline: None,
            version: 0,
            epoch: 0,
            cursor: WorkCursor::START,
            estimate: 0,
            work_units: 1,
        }
    }

    /// Sets the epoch.
    pub const fn with_epoch(mut self, epoch: u64) -> Self {
        self.epoch = epoch;
        self
    }

    /// Sets the task/projection version.
    pub const fn with_version(mut self, version: u64) -> Self {
        self.version = version;
        self
    }

    /// Sets or clears the deadline.
    pub const fn with_deadline(mut self, deadline: Option<u64>) -> Self {
        self.deadline = deadline;
        self
    }

    /// Sets the continuation cursor.
    pub const fn with_cursor(mut self, cursor: WorkCursor) -> Self {
        self.cursor = cursor;
        self
    }

    /// Sets the next-step worst-case estimate.
    pub const fn with_estimate(mut self, estimate: u64) -> Self {
        self.estimate = estimate;
        self
    }

    /// Sets the next-step bounded work units.
    pub const fn with_work_units(mut self, work_units: u32) -> Self {
        self.work_units = work_units;
        self
    }
}

/// Snapshot of an enqueued or dispatched job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Job {
    /// Stable scheduler handle.
    pub id: JobId,
    /// Unique enqueue sequence; the final stable tie-break.
    pub seq: u64,
    /// Owning lane.
    pub lane: LaneId,
    /// Owning scope.
    pub scope: ScopeId,
    /// Base priority bucket.
    pub priority: Priority,
    /// Logical frame when the job becomes eligible.
    pub due: u64,
    /// Optional logical deadline.
    pub deadline: Option<u64>,
    /// Wait age captured at enqueue (zero) or at the last dispatch.
    pub age: u64,
    /// Task/projection/rule revision.
    pub version: u64,
    /// Scheduler epoch when the job was enqueued.
    pub epoch: u64,
    /// Continuation cursor.
    pub cursor: WorkCursor,
    /// Worst-case cost of the next bounded step.
    pub estimate: u64,
    /// Bounded work units for the next step.
    pub work_units: u32,
    /// Logical frame when the job was enqueued.
    pub enqueued_at: u64,
    /// Logical frame of the last dispatch, if any; waiting age resets from
    /// this point after service.
    pub last_service: Option<u64>,
    /// Number of dispatches that started after `deadline`.
    pub missed_deadlines: u32,
}

impl Job {
    /// Waiting age at `now`: time since the last service, or since enqueue if
    /// the job has not been served yet.
    pub fn wait_age(&self, now: u64) -> u64 {
        now.saturating_sub(self.last_service.unwrap_or(self.enqueued_at))
    }

    /// Whether `now` is past the deadline.
    pub fn is_late(&self, now: u64) -> bool {
        self.deadline.is_some_and(|deadline| now > deadline)
    }

    /// Effective priority at `now`, including deterministic aging promotion.
    /// Promotions never lower a job's priority and never demote P0.
    pub fn effective_priority(&self, now: u64, config: &WorkQueueConfig) -> Priority {
        let base = self.priority.rank();
        if base == Priority::P0.rank() {
            return Priority::P0;
        }
        let interval = config.aging_interval.max(1);
        let steps = (self.wait_age(now) / interval).min(3) as u8;
        let floor = config.aging_floor.rank();
        let target = base.saturating_sub(steps).max(floor).min(base);
        Priority::from_rank(target).unwrap_or(self.priority)
    }
}

/// Resumption parameters supplied when a job yields, retries, or continues.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobResume {
    /// Logical frame when the next bounded step becomes eligible.
    pub due: u64,
    /// Worst-case estimate of the next bounded step.
    pub estimate: u64,
    /// Bounded work units for the next step.
    pub work_units: u32,
}

impl JobResume {
    /// Builds resume parameters.
    pub const fn new(due: u64, estimate: u64, work_units: u32) -> Self {
        Self {
            due,
            estimate,
            work_units,
        }
    }
}

/// Terminal or transitional state after `finish_step`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FinishStatus {
    /// `Done` accepted; the job was removed.
    Completed,
    /// `Progress(cursor)` accepted; the job was reinserted for a later slice.
    Requeued,
    /// `Backpressure` accepted; the job was reinserted for a retry.
    Retried,
    /// `WaitingFacts` accepted; the job is parked until woken for its scope.
    Parked,
    /// `Cancelled` accepted; the job was removed without completing.
    Cancelled,
    /// The job was invalidated while in flight; the result was not accepted
    /// and the job was dropped. Callers must not commit state from a stale
    /// step.
    StaleDropped,
}

/// Result of a bounded `wake_scope` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WakeReport {
    /// Jobs moved back to the ready queue.
    pub woken: usize,
    /// Parked jobs dropped because their epoch/version became stale.
    pub stale_dropped: usize,
    /// Parked entries still waiting in the requested scope.
    pub remaining: usize,
}

/// Result of a bounded `purge_stale` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PurgeReport {
    /// Stale jobs removed.
    pub stale_dropped: usize,
    /// Bounded operations consumed (lane checks and pop checks).
    pub operations: usize,
}

/// Configuration for a `WorkQueue`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkQueueConfig {
    /// Maximum simultaneously active jobs (ready + parked + in-flight).
    pub max_jobs: usize,
    /// Maximum distinct lanes ever registered for statistics and queueing.
    pub max_lanes: usize,
    /// Maximum distinct scopes tracked in the version invalidation table.
    pub max_scopes: usize,
    /// Maximum consecutive dispatches from one lane in one priority before
    /// the lane round-robin advances. `1` is strict per-job round-robin.
    pub lane_quota: u16,
    /// Waiting age (in logical frames) required for one aging promotion step.
    pub aging_interval: u64,
    /// Highest priority that aging may promote a P1-P3 job to. Defaults to P1
    /// so aging never competes with P0 revocation/safety work.
    pub aging_floor: Priority,
    /// Maximum stale ready roots cleaned during one `next_due` call.
    pub max_stale_cleanup_per_poll: u32,
    /// Maximum dispatches from the queue per logical frame across callbacks.
    pub max_dispatches_per_frame: u32,
    /// Optional cap on the sum of dispatched job `work_units` per logical
    /// frame (for example ~100 legal unit transactions per sim frame). `0`
    /// disables this extra cap. If a single first job exceeds the cap, it is
    /// still allowed once so oversized slices cannot deadlock; subsequent jobs
    /// wait for the next frame. This is a host-policy ceiling layered on top
    /// of the real `BudgetWindow` cost envelope.
    pub max_work_units_per_frame: u64,
}

impl WorkQueueConfig {
    /// Default maximum active jobs (supports 20,000 jobs with headroom).
    pub const DEFAULT_MAX_JOBS: usize = 32_768;
    /// Default maximum distinct lanes.
    pub const DEFAULT_MAX_LANES: usize = 256;
    /// Default maximum tracked invalidation scopes.
    pub const DEFAULT_MAX_SCOPES: usize = 65_536;
    /// Default per-lane round-robin quota.
    pub const DEFAULT_LANE_QUOTA: u16 = 1;
    /// Default aging interval in logical frames (calibration starting point).
    pub const DEFAULT_AGING_INTERVAL: u64 = 30;
    /// Default stale cleanup budget per poll.
    pub const DEFAULT_STALE_CLEANUP: u32 = 16;
    /// Default dispatch cap per logical frame.
    pub const DEFAULT_MAX_DISPATCHES_PER_FRAME: u32 = 4096;

    /// Creates a configuration with defaults, overridden fields can be set
    /// through struct update syntax.
    pub const fn default_config() -> Self {
        Self {
            max_jobs: Self::DEFAULT_MAX_JOBS,
            max_lanes: Self::DEFAULT_MAX_LANES,
            max_scopes: Self::DEFAULT_MAX_SCOPES,
            lane_quota: Self::DEFAULT_LANE_QUOTA,
            aging_interval: Self::DEFAULT_AGING_INTERVAL,
            aging_floor: Priority::P1,
            max_stale_cleanup_per_poll: Self::DEFAULT_STALE_CLEANUP,
            max_dispatches_per_frame: Self::DEFAULT_MAX_DISPATCHES_PER_FRAME,
            max_work_units_per_frame: 0,
        }
    }

    /// Validates configuration invariants.
    pub const fn validate(&self) -> Result<(), QueueError> {
        if self.max_jobs == 0 || self.max_jobs > u32::MAX as usize {
            return Err(QueueError::InvalidConfig(
                "max_jobs must be in 1..=u32::MAX",
            ));
        }
        if self.max_lanes == 0 || self.max_lanes > u16::MAX as usize {
            return Err(QueueError::InvalidConfig("max_lanes must be in 1..=65535"));
        }
        if self.max_scopes == 0 {
            return Err(QueueError::InvalidConfig("max_scopes must be > 0"));
        }
        if self.lane_quota == 0 {
            return Err(QueueError::InvalidConfig("lane_quota must be > 0"));
        }
        if self.aging_interval == 0 {
            return Err(QueueError::InvalidConfig("aging_interval must be > 0"));
        }
        if self.max_dispatches_per_frame == 0 {
            return Err(QueueError::InvalidConfig(
                "max_dispatches_per_frame must be > 0",
            ));
        }
        Ok(())
    }
}

impl Default for WorkQueueConfig {
    fn default() -> Self {
        Self::default_config()
    }
}

/// Errors from work queue operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueError {
    /// Invalid `WorkQueueConfig`.
    InvalidConfig(&'static str),
    /// Active job capacity is full.
    CapacityExceeded {
        /// Configured maximum active jobs.
        max: usize,
    },
    /// Distinct lane registration capacity is full.
    LaneCapacityExceeded {
        /// Configured maximum distinct lanes.
        max: usize,
    },
    /// Scope invalidation table capacity is full.
    ScopeCapacityExceeded {
        /// Configured maximum tracked scopes.
        max: usize,
    },
    /// A job was enqueued with a non-current epoch.
    StaleEpoch {
        /// Current scheduler epoch.
        expected: u64,
        /// Epoch supplied by the job.
        actual: u64,
    },
    /// A job was enqueued with a version below its scope's minimum.
    StaleVersion {
        /// Scope whose minimum was violated.
        scope: ScopeId,
        /// Minimum accepted version.
        minimum: u64,
        /// Version supplied by the job.
        actual: u64,
    },
    /// Deadline is earlier than `due`.
    InvalidDeadline {
        /// Job due frame.
        due: u64,
        /// Job deadline frame.
        deadline: u64,
    },
    /// Epoch update was not strictly increasing.
    InvalidEpoch {
        /// Current epoch.
        current: u64,
        /// Requested epoch.
        requested: u64,
    },
    /// Epoch counter overflowed.
    EpochOverflow,
    /// Job handle does not identify a live job (unknown, cancelled, or stale
    /// slot generation).
    JobNotFound(JobId),
    /// Job is not currently in flight.
    JobNotInFlight(JobId),
    /// Job is not in a ready/parked state that accepts pre-dispatch updates.
    JobNotReady(JobId),
    /// `Progress` requires explicit resume parameters.
    ResumeRequired(JobId),
}

impl fmt::Display for QueueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(reason) => write!(f, "invalid work queue config: {reason}"),
            Self::CapacityExceeded { max } => write!(f, "job capacity exceeded (max {max})"),
            Self::LaneCapacityExceeded { max } => {
                write!(f, "lane capacity exceeded (max {max})")
            }
            Self::ScopeCapacityExceeded { max } => {
                write!(f, "scope invalidation capacity exceeded (max {max})")
            }
            Self::StaleEpoch { expected, actual } => {
                write!(f, "stale epoch: expected {expected}, got {actual}")
            }
            Self::StaleVersion {
                scope,
                minimum,
                actual,
            } => write!(
                f,
                "stale version for scope {}: minimum {minimum}, got {actual}",
                scope.0
            ),
            Self::InvalidDeadline { due, deadline } => {
                write!(f, "invalid deadline: due {due}, deadline {deadline}")
            }
            Self::InvalidEpoch { current, requested } => {
                write!(
                    f,
                    "epoch must increase: current {current}, requested {requested}"
                )
            }
            Self::EpochOverflow => f.write_str("epoch counter overflow"),
            Self::JobNotFound(id) => write!(f, "job not found: {id:?}"),
            Self::JobNotInFlight(id) => write!(f, "job not in flight: {id:?}"),
            Self::JobNotReady(id) => write!(f, "job is not ready: {id:?}"),
            Self::ResumeRequired(id) => {
                write!(f, "progress result requires resume parameters: {id:?}")
            }
        }
    }
}

impl std::error::Error for QueueError {}

/// Aggregate scheduler statistics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WorkQueueStats {
    /// Current epoch.
    pub epoch: u64,
    /// Active jobs (ready + parked + in-flight).
    pub active_jobs: usize,
    /// Jobs currently in ready queues.
    pub ready_jobs: usize,
    /// Jobs parked waiting for facts.
    pub parked_jobs: usize,
    /// Jobs dispatched and awaiting a finish call.
    pub in_flight_jobs: usize,
    /// Successful enqueues.
    pub enqueued: u64,
    /// Jobs reinserted after `Progress`.
    pub requeued: u64,
    /// Jobs reinserted after `Backpressure`.
    pub retried: u64,
    /// Parked jobs woken by `wake_scope`.
    pub woken: u64,
    /// Jobs completed with `Done`.
    pub completed: u64,
    /// Jobs removed by cancel or `Cancelled`.
    pub cancelled: u64,
    /// Jobs removed lazily or by purge because their epoch/version was stale.
    pub stale_dropped: u64,
    /// `next_due` calls stopped by `max_work_units_per_frame`.
    pub work_quota_hits: u64,
    /// Dispatches that started after the job's deadline.
    pub deadline_misses: u64,
    /// `next_due` calls denied because the head job's estimate did not fit.
    pub budget_denials: u64,
    /// `next_due` calls stopped by `max_dispatches_per_frame`.
    pub dispatch_cap_hits: u64,
    /// Maximum wait age observed at dispatch.
    pub max_wait_age: u64,
    /// Dispatches per priority bucket.
    pub dispatches: [u64; 4],
}

/// Per-lane statistics, bounded by `max_lanes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LaneStats {
    /// Jobs dispatched from this lane.
    pub dispatched: u64,
    /// Jobs completed from this lane.
    pub completed: u64,
    /// Jobs cancelled from this lane.
    pub cancelled: u64,
    /// Late dispatches from this lane.
    pub deadline_misses: u64,
    /// Maximum wait age observed at dispatch from this lane.
    pub max_wait_age: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlotState {
    Free,
    Ready,
    Parked,
    InFlight,
}

#[derive(Debug, Clone, Copy)]
struct Slot {
    generation: u64,
    state: SlotState,
    heap_pos: usize,
    job: Option<Job>,
}

impl Slot {
    fn free(generation: u64) -> Self {
        Self {
            generation,
            state: SlotState::Free,
            heap_pos: usize::MAX,
            job: None,
        }
    }
}

#[derive(Debug, Default)]
struct LaneHeap {
    heap: Vec<JobId>,
}

#[derive(Debug, Default)]
struct PriorityBuckets {
    lanes: BTreeMap<LaneId, LaneHeap>,
    last_lane: Option<LaneId>,
    streak: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct CandidateKey {
    effective_priority: u8,
    promotion_order: u8,
    deadline: u64,
    wait_age: Reverse<u64>,
    base_priority: u8,
    lane: u16,
    scope: u64,
    seq: u64,
}

#[derive(Debug, Clone, Copy)]
struct Candidate {
    priority: Priority,
    lane: LaneId,
    job_id: JobId,
    key: CandidateKey,
}

/// Deterministic bounded incremental scheduler.
#[derive(Debug)]
pub struct WorkQueue {
    config: WorkQueueConfig,
    epoch: u64,
    next_seq: u64,
    slots: Vec<Slot>,
    free: Vec<u32>,
    buckets: [PriorityBuckets; Priority::COUNT],
    waiting_by_scope: BTreeMap<ScopeId, BTreeMap<u64, JobId>>,
    scope_min_versions: BTreeMap<ScopeId, u64>,
    lane_stats: BTreeMap<LaneId, LaneStats>,
    stats: WorkQueueStats,
    dispatch_frame: Option<u64>,
    dispatch_count: u32,
    frame_work_units: u64,
    scratch_lanes: Vec<LaneId>,
    scratch_scopes: Vec<ScopeId>,
    scratch_waiting: Vec<(u64, JobId)>,
}

impl Default for WorkQueue {
    fn default() -> Self {
        Self::with_defaults()
    }
}

impl WorkQueue {
    /// Creates a validated work queue for `config`.
    pub fn new(config: WorkQueueConfig) -> Result<Self, QueueError> {
        config.validate()?;
        Ok(Self::build(config))
    }

    /// Creates a queue with `WorkQueueConfig::default()`.
    pub fn with_defaults() -> Self {
        Self::build(WorkQueueConfig::default_config())
    }

    fn build(config: WorkQueueConfig) -> Self {
        Self {
            config,
            epoch: 0,
            next_seq: 0,
            slots: Vec::new(),
            free: Vec::new(),
            buckets: std::array::from_fn(|_| PriorityBuckets::default()),
            waiting_by_scope: BTreeMap::new(),
            scope_min_versions: BTreeMap::new(),
            lane_stats: BTreeMap::new(),
            stats: WorkQueueStats::default(),
            dispatch_frame: None,
            dispatch_count: 0,
            frame_work_units: 0,
            scratch_lanes: Vec::with_capacity(config.max_lanes.min(1024)),
            scratch_scopes: Vec::new(),
            scratch_waiting: Vec::new(),
        }
    }

    /// Effective queue configuration.
    pub const fn config(&self) -> &WorkQueueConfig {
        &self.config
    }

    /// Current epoch barrier.
    pub const fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Aggregate statistics snapshot.
    pub const fn stats(&self) -> &WorkQueueStats {
        &self.stats
    }

    /// Per-lane statistics, if the lane has ever been registered.
    pub fn lane_stats(&self, lane: LaneId) -> Option<LaneStats> {
        self.lane_stats.get(&lane).copied()
    }

    /// Number of active jobs (ready + parked + in-flight).
    pub const fn active_len(&self) -> usize {
        self.stats.active_jobs
    }

    /// Number of ready jobs.
    pub const fn ready_len(&self) -> usize {
        self.stats.ready_jobs
    }

    /// Number of parked jobs.
    pub const fn parked_len(&self) -> usize {
        self.stats.parked_jobs
    }

    /// Sum of `work_units` dispatched in the current logical frame.
    pub const fn frame_work_units(&self) -> u64 {
        self.frame_work_units
    }

    /// Dynamically updates the per-frame work-unit ceiling (0 disables it).
    /// Useful for a host tick that adjusts the legal transaction target by
    /// current budget/latency pressure.
    pub fn set_frame_work_limit(&mut self, max_work_units: u64) {
        self.config.max_work_units_per_frame = max_work_units;
    }

    /// Dynamically updates the per-frame dispatch-count ceiling (must be > 0;
    /// values of 0 are clamped to 1).
    pub fn set_frame_dispatch_limit(&mut self, max_dispatches: u32) {
        self.config.max_dispatches_per_frame = max_dispatches.max(1);
    }

    /// Minimum accepted version for `scope` (0 when never invalidated).
    pub fn scope_min_version(&self, scope: ScopeId) -> u64 {
        self.scope_min_versions.get(&scope).copied().unwrap_or(0)
    }

    /// Whether a job with this epoch/version/scope is still current.
    pub fn accepts(&self, epoch: u64, version: u64, scope: ScopeId) -> bool {
        epoch == self.epoch && version >= self.scope_min_version(scope)
    }

    /// Reads a live job snapshot by handle. Returns `None` for unknown,
    /// cancelled, or stale-generation handles.
    pub fn job(&self, job_id: JobId) -> Option<Job> {
        let index = self.valid_slot_index(job_id).ok()?;
        self.slots[index].job
    }

    /// Updates the worst-case estimate and work-unit allowance of a ready
    /// job before dispatch (for example a host phase whose admission bound is
    /// derived from the current callback envelope). Heap ordering depends only
    /// on due/deadline/sequence, so ordering is unchanged and this is O(1).
    pub fn set_job_estimate(
        &mut self,
        job_id: JobId,
        estimate: u64,
        work_units: u32,
    ) -> Result<(), QueueError> {
        let index = self.valid_slot_index(job_id)?;
        if self.slots[index].state != SlotState::Ready {
            return Err(QueueError::JobNotReady(job_id));
        }
        let Some(job) = self.slots[index].job.as_mut() else {
            return Err(QueueError::JobNotFound(job_id));
        };
        job.estimate = estimate;
        job.work_units = work_units;
        Ok(())
    }

    /// Enqueues a new job at logical frame `now`.
    ///
    /// Validates deadline, epoch, scope version, lane capacity, and active job
    /// capacity. Costs O(log jobs_in_lane + log lanes).
    pub fn enqueue(&mut self, now: u64, spec: JobSpec) -> Result<Job, QueueError> {
        if let Some(deadline) = spec.deadline {
            if deadline < spec.due {
                return Err(QueueError::InvalidDeadline {
                    due: spec.due,
                    deadline,
                });
            }
        }
        if spec.epoch != self.epoch {
            return Err(QueueError::StaleEpoch {
                expected: self.epoch,
                actual: spec.epoch,
            });
        }
        let min_version = self.scope_min_version(spec.scope);
        if spec.version < min_version {
            return Err(QueueError::StaleVersion {
                scope: spec.scope,
                minimum: min_version,
                actual: spec.version,
            });
        }
        if self.stats.active_jobs >= self.config.max_jobs {
            return Err(QueueError::CapacityExceeded {
                max: self.config.max_jobs,
            });
        }
        if !self.lane_stats.contains_key(&spec.lane)
            && self.lane_stats.len() >= self.config.max_lanes
        {
            return Err(QueueError::LaneCapacityExceeded {
                max: self.config.max_lanes,
            });
        }

        self.lane_stats.entry(spec.lane).or_default();
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let index = match self.free.pop() {
            Some(index) => index as usize,
            None => {
                let index = self.slots.len();
                self.slots.push(Slot::free(0));
                index
            }
        };
        if index > u32::MAX as usize {
            return Err(QueueError::CapacityExceeded {
                max: self.config.max_jobs,
            });
        }
        let id = JobId {
            index: index as u32,
            generation: self.slots[index].generation,
        };
        let job = Job {
            id,
            seq,
            lane: spec.lane,
            scope: spec.scope,
            priority: spec.priority,
            due: spec.due,
            deadline: spec.deadline,
            age: 0,
            version: spec.version,
            epoch: spec.epoch,
            cursor: spec.cursor,
            estimate: spec.estimate,
            work_units: spec.work_units,
            enqueued_at: now,
            last_service: None,
            missed_deadlines: 0,
        };
        {
            let slot = &mut self.slots[index];
            slot.state = SlotState::Ready;
            slot.heap_pos = usize::MAX;
            slot.job = Some(job);
        }
        self.heap_push_ready(index);
        self.stats.active_jobs += 1;
        self.stats.ready_jobs += 1;
        self.stats.enqueued = self.stats.enqueued.saturating_add(1);
        self.stats.epoch = self.epoch;
        Ok(job)
    }

    /// Selects, pops, and returns the next affordable due job for `now`.
    ///
    /// Returns `None` when no job is due, the planning role/budget does not
    /// cover the best candidate's estimate, or the per-frame dispatch cap is
    /// reached. On budget denial the candidate stays queued and fairness state
    /// is unchanged; `stats().budget_denials` is incremented. On stale-root
    /// cleanup, at most `max_stale_cleanup_per_poll` roots are removed.
    ///
    /// The caller is expected to reserve the job's estimate immediately
    /// (`window.begin_planning(job.estimate)`) and later call
    /// `finish_step` with the step result.
    pub fn next_due(&mut self, now: u64, window: &BudgetWindow) -> Option<Job> {
        if self.stats.ready_jobs == 0 || !window.role().allows_planning() {
            return None;
        }
        match self.dispatch_frame {
            Some(frame) if frame == now => {
                if self.dispatch_count >= self.config.max_dispatches_per_frame {
                    self.stats.dispatch_cap_hits = self.stats.dispatch_cap_hits.saturating_add(1);
                    return None;
                }
            }
            _ => {
                self.dispatch_frame = Some(now);
                self.dispatch_count = 0;
                self.frame_work_units = 0;
            }
        }

        let mut cleanup_budget = self.config.max_stale_cleanup_per_poll;
        let mut best: Option<Candidate> = None;
        for priority in Priority::ALL {
            if let Some(candidate) = self.select_candidate(priority, now, &mut cleanup_budget) {
                let replace = match best {
                    Some(current) => candidate.key < current.key,
                    None => true,
                };
                if replace {
                    best = Some(candidate);
                }
            }
        }
        let candidate = best?;
        let estimate = self
            .slots
            .get(candidate.job_id.index() as usize)
            .and_then(|slot| slot.job)
            .map(|job| job.estimate)?;
        if !window.can_start_planning(estimate) {
            self.stats.budget_denials = self.stats.budget_denials.saturating_add(1);
            return None;
        }
        let work_units = self
            .slots
            .get(candidate.job_id.index() as usize)
            .and_then(|slot| slot.job)
            .map(|job| job.work_units as u64)
            .unwrap_or(0);
        if self.config.max_work_units_per_frame > 0
            && self.frame_work_units > 0
            && self.frame_work_units.saturating_add(work_units)
                > self.config.max_work_units_per_frame
        {
            self.stats.work_quota_hits = self.stats.work_quota_hits.saturating_add(1);
            return None;
        }
        self.pop_ready_job(candidate.job_id, now)
    }

    /// Directly claims one specific ready job (for example a fixed host phase)
    /// when it is current, due at `now`, affordable under `window`, and within
    /// the per-frame dispatch/work-unit limits.
    ///
    /// Unlike `next_due`, this never scans other priorities or lanes and does
    /// not rotate fairness across them; it removes the exact job from its lane
    /// heap in O(log jobs_in_lane). Stale or unknown handles, not-ready jobs,
    /// and jobs with `due > now` return `None` without mutating limits.
    pub fn claim_due(&mut self, job_id: JobId, now: u64, window: &BudgetWindow) -> Option<Job> {
        if !window.role().allows_planning() {
            return None;
        }
        let index = self.valid_slot_index(job_id).ok()?;
        if self.slots[index].state != SlotState::Ready {
            return None;
        }
        let job = self.slots[index].job?;
        if !self.job_is_current(&job) {
            // Stale ready jobs are reclaimed lazily at direct-claim time so
            // a host phase handle can never be blocked forever by a stale slot.
            // Remove the indexed heap entry before releasing the slot.
            let priority = job.priority;
            let lane = job.lane;
            let recorded_pos = self.slots[index].heap_pos;
            {
                let WorkQueue { slots, buckets, .. } = self;
                if let Some(lane_heap) = buckets[priority.index()].lanes.get_mut(&lane) {
                    let position = if recorded_pos < lane_heap.heap.len()
                        && lane_heap.heap[recorded_pos] == job_id
                    {
                        Some(recorded_pos)
                    } else {
                        lane_heap.heap.iter().position(|id| *id == job_id)
                    };
                    if let Some(position) = position {
                        heap_remove_at(&mut lane_heap.heap, slots, position);
                    }
                }
            }
            self.remove_lane_if_empty(priority, lane);
            self.release_slot(index);
            self.stats.stale_dropped = self.stats.stale_dropped.saturating_add(1);
            return None;
        }
        if job.due > now {
            return None;
        }
        match self.dispatch_frame {
            Some(frame) if frame == now => {
                if self.dispatch_count >= self.config.max_dispatches_per_frame {
                    self.stats.dispatch_cap_hits = self.stats.dispatch_cap_hits.saturating_add(1);
                    return None;
                }
            }
            _ => {
                self.dispatch_frame = Some(now);
                self.dispatch_count = 0;
                self.frame_work_units = 0;
            }
        }
        if !window.can_start_planning(job.estimate) {
            self.stats.budget_denials = self.stats.budget_denials.saturating_add(1);
            return None;
        }
        let work_units = job.work_units as u64;
        if self.config.max_work_units_per_frame > 0
            && self.frame_work_units > 0
            && self.frame_work_units.saturating_add(work_units)
                > self.config.max_work_units_per_frame
        {
            self.stats.work_quota_hits = self.stats.work_quota_hits.saturating_add(1);
            return None;
        }
        self.pop_ready_job(job_id, now)
    }

    /// Applies the result of a dispatched step to its in-flight job.
    ///
    /// * `Done` — removes the job; returns `Completed`.
    /// * `Progress(cursor)` — requires `resume`; reinserts the job with the
    ///   new cursor, due, estimate, and work units.
    /// * `WaitingFacts` — parks the job until `wake_scope` for its scope.
    /// * `Cancelled` — removes the job; returns `Cancelled`.
    /// * `Backpressure` — reinserts for retry using `resume`, or defaults to
    ///   `due = max(job.due, now + 1)` with the same estimate/work units.
    ///
    /// If the job became stale while in flight (epoch bump or scope version
    /// invalidation), the step result is not accepted, the job is dropped, and
    /// `StaleDropped` is returned. Callers must not commit state for a stale
    /// step.
    pub fn finish_step(
        &mut self,
        job_id: JobId,
        result: StepResult<WorkCursor>,
        resume: Option<JobResume>,
        now: u64,
    ) -> Result<FinishStatus, QueueError> {
        let index = self.valid_slot_index(job_id)?;
        if self.slots[index].state != SlotState::InFlight {
            return Err(QueueError::JobNotInFlight(job_id));
        }
        let Some(job) = self.slots[index].job else {
            return Err(QueueError::JobNotFound(job_id));
        };
        if !self.job_is_current(&job) {
            self.release_slot(index);
            self.stats.stale_dropped = self.stats.stale_dropped.saturating_add(1);
            return Ok(FinishStatus::StaleDropped);
        }
        match result {
            StepResult::Progress(cursor) => {
                let Some(resume) = resume else {
                    return Err(QueueError::ResumeRequired(job_id));
                };
                {
                    let slot = &mut self.slots[index];
                    let Some(stored) = slot.job.as_mut() else {
                        return Err(QueueError::JobNotFound(job_id));
                    };
                    stored.cursor = cursor;
                    stored.due = resume.due;
                    stored.estimate = resume.estimate;
                    stored.work_units = resume.work_units;
                    slot.state = SlotState::Ready;
                    slot.heap_pos = usize::MAX;
                }
                self.heap_push_ready(index);
                self.stats.in_flight_jobs -= 1;
                self.stats.ready_jobs += 1;
                self.stats.requeued = self.stats.requeued.saturating_add(1);
                Ok(FinishStatus::Requeued)
            }
            StepResult::Done => {
                self.release_slot(index);
                self.stats.completed = self.stats.completed.saturating_add(1);
                let lane = self.lane_stats.entry(job.lane).or_default();
                lane.completed = lane.completed.saturating_add(1);
                Ok(FinishStatus::Completed)
            }
            StepResult::Cancelled => {
                self.release_slot(index);
                self.stats.cancelled = self.stats.cancelled.saturating_add(1);
                let lane = self.lane_stats.entry(job.lane).or_default();
                lane.cancelled = lane.cancelled.saturating_add(1);
                Ok(FinishStatus::Cancelled)
            }
            StepResult::WaitingFacts => {
                {
                    let slot = &mut self.slots[index];
                    slot.state = SlotState::Parked;
                    slot.heap_pos = usize::MAX;
                }
                self.waiting_by_scope
                    .entry(job.scope)
                    .or_default()
                    .insert(job.seq, job_id);
                self.stats.in_flight_jobs -= 1;
                self.stats.parked_jobs += 1;
                Ok(FinishStatus::Parked)
            }
            StepResult::Backpressure => {
                let retry = match resume {
                    Some(resume) => resume,
                    None => JobResume {
                        due: job.due.max(now.saturating_add(1)),
                        estimate: job.estimate,
                        work_units: job.work_units,
                    },
                };
                {
                    let slot = &mut self.slots[index];
                    let Some(stored) = slot.job.as_mut() else {
                        return Err(QueueError::JobNotFound(job_id));
                    };
                    stored.due = retry.due;
                    stored.estimate = retry.estimate;
                    stored.work_units = retry.work_units;
                    slot.state = SlotState::Ready;
                    slot.heap_pos = usize::MAX;
                }
                self.heap_push_ready(index);
                self.stats.in_flight_jobs -= 1;
                self.stats.ready_jobs += 1;
                self.stats.retried = self.stats.retried.saturating_add(1);
                Ok(FinishStatus::Retried)
            }
        }
    }

    /// Cancels and removes a ready, parked, or in-flight job. Returns its last
    /// snapshot. Stale handles (old slot generations) return `JobNotFound`.
    pub fn cancel(&mut self, job_id: JobId) -> Result<Job, QueueError> {
        let index = self.valid_slot_index(job_id)?;
        let state = self.slots[index].state;
        if state == SlotState::Free {
            return Err(QueueError::JobNotFound(job_id));
        }
        let Some(job) = self.slots[index].job else {
            return Err(QueueError::JobNotFound(job_id));
        };
        match state {
            SlotState::Free => return Err(QueueError::JobNotFound(job_id)),
            SlotState::Ready => {
                let priority = job.priority;
                let lane = job.lane;
                let recorded_pos = self.slots[index].heap_pos;
                {
                    let WorkQueue { slots, buckets, .. } = self;
                    if let Some(lane_heap) = buckets[priority.index()].lanes.get_mut(&lane) {
                        let position = if recorded_pos < lane_heap.heap.len()
                            && lane_heap.heap[recorded_pos] == job_id
                        {
                            Some(recorded_pos)
                        } else {
                            lane_heap.heap.iter().position(|id| *id == job_id)
                        };
                        if let Some(position) = position {
                            heap_remove_at(&mut lane_heap.heap, slots, position);
                        }
                    }
                }
                self.remove_lane_if_empty(priority, lane);
                self.release_slot(index);
            }
            SlotState::Parked => {
                self.remove_waiting_entry(job.scope, job.seq, job_id);
                self.release_slot(index);
            }
            SlotState::InFlight => {
                self.release_slot(index);
            }
        }
        self.stats.cancelled = self.stats.cancelled.saturating_add(1);
        let lane = self.lane_stats.entry(job.lane).or_default();
        lane.cancelled = lane.cancelled.saturating_add(1);
        Ok(job)
    }

    /// Wakes up to `max_wake` parked jobs of `scope` in stable enqueue order.
    /// Stale parked jobs encountered are dropped; the call is bounded by
    /// `max_wake` inspected entries. `now` is the logical wake frame; the
    /// job's existing `due` is preserved (a due frame in the past is
    /// immediately eligible).
    pub fn wake_scope(&mut self, scope: ScopeId, now: u64, max_wake: usize) -> WakeReport {
        let _ = now;
        let Some(entries) = self.waiting_by_scope.get(&scope) else {
            return WakeReport {
                woken: 0,
                stale_dropped: 0,
                remaining: 0,
            };
        };
        if max_wake == 0 || entries.is_empty() {
            return WakeReport {
                woken: 0,
                stale_dropped: 0,
                remaining: entries.len(),
            };
        }
        let mut woken = 0usize;
        let mut stale_dropped = 0usize;
        let mut inspected = 0usize;
        while inspected < max_wake {
            let next = self
                .waiting_by_scope
                .get(&scope)
                .and_then(|map| map.iter().next().map(|(seq, id)| (*seq, *id)));
            let Some((seq, job_id)) = next else {
                break;
            };
            if let Some(map) = self.waiting_by_scope.get_mut(&scope) {
                map.remove(&seq);
            }
            if self
                .waiting_by_scope
                .get(&scope)
                .is_some_and(|map| map.is_empty())
            {
                self.waiting_by_scope.remove(&scope);
            }
            inspected += 1;
            let index = job_id.index() as usize;
            let valid = self.slots.get(index).is_some_and(|slot| {
                slot.generation == job_id.generation()
                    && slot.state == SlotState::Parked
                    && slot.job.is_some()
            });
            if !valid {
                continue;
            }
            let Some(job) = self.slots[index].job else {
                continue;
            };
            if !self.job_is_current(&job) {
                self.release_slot(index);
                self.stats.stale_dropped = self.stats.stale_dropped.saturating_add(1);
                stale_dropped += 1;
                continue;
            }
            {
                let slot = &mut self.slots[index];
                slot.state = SlotState::Ready;
                slot.heap_pos = usize::MAX;
            }
            self.heap_push_ready(index);
            self.stats.parked_jobs -= 1;
            self.stats.ready_jobs += 1;
            self.stats.woken = self.stats.woken.saturating_add(1);
            woken += 1;
        }
        let remaining = self.waiting_by_scope.get(&scope).map_or(0, |map| map.len());
        WakeReport {
            woken,
            stale_dropped,
            remaining,
        }
    }

    /// Reclaims stale ready roots and parked entries using at most
    /// `max_operations` lane/entry inspections and pops. Deterministic scan
    /// order: priority, then lane id, then parked scopes with enqueue order
    /// inside each scope. Returns the number of stale jobs dropped and
    /// operations consumed.
    pub fn purge_stale(&mut self, max_operations: usize) -> PurgeReport {
        let mut remaining_ops = max_operations;
        let mut operations = 0usize;
        let mut stale_dropped = 0usize;

        'ready: for priority in Priority::ALL {
            self.scratch_lanes.clear();
            self.scratch_lanes
                .extend(self.buckets[priority.index()].lanes.keys().copied());
            for index in 0..self.scratch_lanes.len() {
                if remaining_ops == 0 {
                    break 'ready;
                }
                let lane = self.scratch_lanes[index];
                remaining_ops -= 1;
                operations += 1;
                loop {
                    let Some(root_id) = self.buckets[priority.index()]
                        .lanes
                        .get(&lane)
                        .and_then(|lane_heap| lane_heap.heap.first().copied())
                    else {
                        break;
                    };
                    let Some(job) = self.slots[root_id.index() as usize].job else {
                        break;
                    };
                    if self.job_is_current(&job) {
                        break;
                    }
                    let popped = self.pop_ready_root_raw(priority, lane);
                    if popped != Some(root_id) {
                        break;
                    }
                    let root_index = root_id.index() as usize;
                    self.release_slot(root_index);
                    self.stats.stale_dropped = self.stats.stale_dropped.saturating_add(1);
                    stale_dropped += 1;
                    if remaining_ops == 0 {
                        break;
                    }
                    remaining_ops -= 1;
                    operations += 1;
                }
                self.remove_lane_if_empty(priority, lane);
            }
        }

        if remaining_ops > 0 {
            self.scratch_scopes.clear();
            self.scratch_scopes
                .extend(self.waiting_by_scope.keys().copied());
            'parked: for scope_index in 0..self.scratch_scopes.len() {
                if remaining_ops == 0 {
                    break;
                }
                let scope_id = self.scratch_scopes[scope_index];
                self.scratch_waiting.clear();
                if let Some(map) = self.waiting_by_scope.get(&scope_id) {
                    let take = remaining_ops.min(map.len());
                    self.scratch_waiting
                        .extend(map.iter().take(take).map(|(seq, id)| (*seq, *id)));
                }
                let entries = self.scratch_waiting.len();
                for entry_index in 0..entries {
                    if remaining_ops == 0 {
                        break 'parked;
                    }
                    let (seq, job_id) = self.scratch_waiting[entry_index];
                    remaining_ops -= 1;
                    operations += 1;
                    let parked = self.slots.get(job_id.index() as usize).is_some_and(|slot| {
                        slot.generation == job_id.generation()
                            && slot.state == SlotState::Parked
                            && slot.job.is_some()
                    });
                    if !parked {
                        if let Some(map) = self.waiting_by_scope.get_mut(&scope_id) {
                            map.remove(&seq);
                        }
                        continue;
                    }
                    let Some(job) = self.slots[job_id.index() as usize].job else {
                        continue;
                    };
                    if self.job_is_current(&job) {
                        continue;
                    }
                    if let Some(map) = self.waiting_by_scope.get_mut(&scope_id) {
                        map.remove(&seq);
                    }
                    self.release_slot(job_id.index() as usize);
                    self.stats.stale_dropped = self.stats.stale_dropped.saturating_add(1);
                    stale_dropped += 1;
                }
                if self
                    .waiting_by_scope
                    .get(&scope_id)
                    .is_some_and(|map| map.is_empty())
                {
                    self.waiting_by_scope.remove(&scope_id);
                }
            }
        }

        PurgeReport {
            stale_dropped,
            operations,
        }
    }

    /// Advances the global epoch barrier by one, invalidating every existing
    /// job in O(1) without scanning queues. New jobs must carry the new epoch.
    pub fn advance_epoch(&mut self) -> Result<u64, QueueError> {
        let next = self.epoch.checked_add(1).ok_or(QueueError::EpochOverflow)?;
        self.epoch = next;
        self.stats.epoch = next;
        Ok(next)
    }

    /// Sets a strictly larger epoch barrier, invalidating older jobs in O(1).
    pub fn set_epoch(&mut self, epoch: u64) -> Result<(), QueueError> {
        if epoch <= self.epoch {
            return Err(QueueError::InvalidEpoch {
                current: self.epoch,
                requested: epoch,
            });
        }
        self.epoch = epoch;
        self.stats.epoch = epoch;
        Ok(())
    }

    /// Raises the minimum accepted version for `scope`, invalidating older
    /// jobs in O(log scopes) without scanning. Jobs are rejected lazily at
    /// dispatch or reclamation. Returns `ScopeCapacityExceeded` if a new scope
    /// would exceed `max_scopes`.
    pub fn invalidate_scope(
        &mut self,
        scope: ScopeId,
        minimum_version: u64,
    ) -> Result<(), QueueError> {
        match self.scope_min_versions.get_mut(&scope) {
            Some(current) => {
                if minimum_version > *current {
                    *current = minimum_version;
                }
                Ok(())
            }
            None => {
                if minimum_version == 0 {
                    return Ok(());
                }
                if self.scope_min_versions.len() >= self.config.max_scopes {
                    return Err(QueueError::ScopeCapacityExceeded {
                        max: self.config.max_scopes,
                    });
                }
                self.scope_min_versions.insert(scope, minimum_version);
                Ok(())
            }
        }
    }

    // ---- internals -------------------------------------------------------

    fn job_is_current(&self, job: &Job) -> bool {
        self.accepts(job.epoch, job.version, job.scope)
    }

    fn valid_slot_index(&self, job_id: JobId) -> Result<usize, QueueError> {
        let index = job_id.index() as usize;
        match self.slots.get(index) {
            Some(slot)
                if slot.generation == job_id.generation() && slot.state != SlotState::Free =>
            {
                Ok(index)
            }
            _ => Err(QueueError::JobNotFound(job_id)),
        }
    }

    fn release_slot(&mut self, index: usize) {
        let Some(slot) = self.slots.get(index) else {
            return;
        };
        match slot.state {
            SlotState::Free => return,
            SlotState::Ready => {
                self.stats.ready_jobs = self.stats.ready_jobs.saturating_sub(1);
                self.stats.active_jobs = self.stats.active_jobs.saturating_sub(1);
            }
            SlotState::Parked => {
                self.stats.parked_jobs = self.stats.parked_jobs.saturating_sub(1);
                self.stats.active_jobs = self.stats.active_jobs.saturating_sub(1);
            }
            SlotState::InFlight => {
                self.stats.in_flight_jobs = self.stats.in_flight_jobs.saturating_sub(1);
                self.stats.active_jobs = self.stats.active_jobs.saturating_sub(1);
            }
        }
        let slot = &mut self.slots[index];
        slot.state = SlotState::Free;
        slot.job = None;
        slot.heap_pos = usize::MAX;
        slot.generation = slot.generation.wrapping_add(1);
        self.free.push(index as u32);
    }

    fn remove_waiting_entry(&mut self, scope: ScopeId, seq: u64, job_id: JobId) {
        let mut remove_scope = false;
        if let Some(map) = self.waiting_by_scope.get_mut(&scope) {
            if map.get(&seq) == Some(&job_id) {
                map.remove(&seq);
            } else {
                map.retain(|_, id| *id != job_id);
            }
            remove_scope = map.is_empty();
        }
        if remove_scope {
            self.waiting_by_scope.remove(&scope);
        }
    }

    fn remove_lane_if_empty(&mut self, priority: Priority, lane: LaneId) {
        let bucket = &mut self.buckets[priority.index()];
        let empty = bucket
            .lanes
            .get(&lane)
            .is_some_and(|lane_heap| lane_heap.heap.is_empty());
        if empty {
            bucket.lanes.remove(&lane);
            if bucket.last_lane == Some(lane) {
                bucket.last_lane = None;
                bucket.streak = 0;
            }
        }
    }

    fn heap_push_ready(&mut self, slot_index: usize) {
        let Some(job) = self.slots[slot_index].job else {
            return;
        };
        let priority = job.priority.index();
        let lane = job.lane;
        let job_id = job.id;
        let WorkQueue { slots, buckets, .. } = self;
        let lane_heap = buckets[priority]
            .lanes
            .entry(lane)
            .or_insert_with(LaneHeap::default);
        slots[slot_index].heap_pos = usize::MAX;
        heap_push(&mut lane_heap.heap, slots, job_id);
    }

    fn pop_ready_root_raw(&mut self, priority: Priority, lane: LaneId) -> Option<JobId> {
        let WorkQueue { slots, buckets, .. } = self;
        let lane_heap = buckets[priority.index()].lanes.get_mut(&lane)?;
        heap_pop_root(&mut lane_heap.heap, slots)
    }

    fn pop_ready_job(&mut self, job_id: JobId, now: u64) -> Option<Job> {
        let index = job_id.index() as usize;
        let slot = self.slots.get(index)?;
        if slot.state != SlotState::Ready {
            return None;
        }
        let job = slot.job?;
        let priority = job.priority;
        let lane = job.lane;
        let recorded_pos = slot.heap_pos;
        {
            let WorkQueue { slots, buckets, .. } = self;
            let lane_heap = buckets[priority.index()].lanes.get_mut(&lane)?;
            let position =
                if recorded_pos < lane_heap.heap.len() && lane_heap.heap[recorded_pos] == job_id {
                    Some(recorded_pos)
                } else {
                    lane_heap.heap.iter().position(|id| *id == job_id)
                };
            let position = position?;
            heap_remove_at(&mut lane_heap.heap, slots, position);
        }
        self.remove_lane_if_empty(priority, lane);
        let lane_still_active = self.buckets[priority.index()].lanes.contains_key(&lane);
        if lane_still_active {
            let bucket = &mut self.buckets[priority.index()];
            if bucket.last_lane == Some(lane) {
                bucket.streak = bucket.streak.saturating_add(1);
            } else {
                bucket.last_lane = Some(lane);
                bucket.streak = 1;
            }
        }
        let (snapshot, late) = {
            let slot = &mut self.slots[index];
            let Some(job) = slot.job.as_mut() else {
                return None;
            };
            let wait_age = job.wait_age(now);
            job.age = wait_age;
            let late = job.is_late(now);
            if late {
                job.missed_deadlines = job.missed_deadlines.saturating_add(1);
            }
            job.last_service = Some(now);
            slot.state = SlotState::InFlight;
            slot.heap_pos = usize::MAX;
            (*job, late)
        };
        self.stats.ready_jobs -= 1;
        self.stats.in_flight_jobs += 1;
        self.dispatch_count = self.dispatch_count.saturating_add(1);
        self.frame_work_units = self
            .frame_work_units
            .saturating_add(snapshot.work_units as u64);
        self.stats.dispatches[priority.index()] =
            self.stats.dispatches[priority.index()].saturating_add(1);
        self.stats.max_wait_age = self.stats.max_wait_age.max(snapshot.age);
        let lane_stats = self.lane_stats.entry(snapshot.lane).or_default();
        lane_stats.dispatched = lane_stats.dispatched.saturating_add(1);
        lane_stats.max_wait_age = lane_stats.max_wait_age.max(snapshot.age);
        if late {
            self.stats.deadline_misses = self.stats.deadline_misses.saturating_add(1);
            let lane_stats = self.lane_stats.entry(snapshot.lane).or_default();
            lane_stats.deadline_misses = lane_stats.deadline_misses.saturating_add(1);
        }
        Some(snapshot)
    }

    fn select_candidate(
        &mut self,
        priority: Priority,
        now: u64,
        cleanup_budget: &mut u32,
    ) -> Option<Candidate> {
        let bucket = &self.buckets[priority.index()];
        if bucket.lanes.is_empty() {
            return None;
        }
        // Build deterministic cyclic lane order starting at the fairness
        // anchor. Scans are bounded by the number of active lanes (<= max_lanes).
        self.scratch_lanes.clear();
        let start = match bucket.last_lane {
            Some(last)
                if bucket.streak < self.config.lane_quota && bucket.lanes.contains_key(&last) =>
            {
                Some(last)
            }
            Some(last) => bucket
                .lanes
                .range((std::ops::Bound::Excluded(last), std::ops::Bound::Unbounded))
                .next()
                .map(|(lane, _)| *lane)
                .or_else(|| bucket.lanes.keys().next().copied()),
            None => bucket.lanes.keys().next().copied(),
        }?;
        self.scratch_lanes
            .extend(bucket.lanes.range(start..).map(|(lane, _)| *lane));
        self.scratch_lanes
            .extend(bucket.lanes.range(..start).map(|(lane, _)| *lane));

        let lane_count = self.scratch_lanes.len();
        for order_index in 0..lane_count {
            let lane = self.scratch_lanes[order_index];
            loop {
                if !self.buckets[priority.index()].lanes.contains_key(&lane) {
                    break;
                }
                let Some(root_id) = self.buckets[priority.index()]
                    .lanes
                    .get(&lane)
                    .and_then(|lane_heap| lane_heap.heap.first().copied())
                else {
                    self.remove_lane_if_empty(priority, lane);
                    break;
                };
                let Some(job) = self.slots[root_id.index() as usize].job else {
                    break;
                };
                if !self.job_is_current(&job) {
                    if *cleanup_budget > 0 {
                        *cleanup_budget -= 1;
                        let popped = self.pop_ready_root_raw(priority, lane);
                        if popped != Some(root_id) {
                            break;
                        }
                        self.release_slot(root_id.index() as usize);
                        self.stats.stale_dropped = self.stats.stale_dropped.saturating_add(1);
                        continue;
                    }
                    break;
                }
                if job.due <= now {
                    let effective = job.effective_priority(now, &self.config);
                    let base = job.priority.rank();
                    let promotion = base.saturating_sub(effective.rank());
                    let key = CandidateKey {
                        effective_priority: effective.rank(),
                        promotion_order: u8::MAX - promotion,
                        deadline: job.deadline.unwrap_or(u64::MAX),
                        wait_age: Reverse(job.wait_age(now)),
                        base_priority: base,
                        lane: job.lane.0,
                        scope: job.scope.0,
                        seq: job.seq,
                    };
                    return Some(Candidate {
                        priority,
                        lane,
                        job_id: root_id,
                        key,
                    });
                }
                break;
            }
        }
        None
    }
}

// ---- deterministic indexed min-heap helpers --------------------------------

fn heap_less(slots: &[Slot], a: JobId, b: JobId) -> bool {
    let Some(job_a) = slots
        .get(a.index() as usize)
        .and_then(|slot| slot.job.as_ref())
    else {
        return a < b;
    };
    let Some(job_b) = slots
        .get(b.index() as usize)
        .and_then(|slot| slot.job.as_ref())
    else {
        return a < b;
    };
    (job_a.due, job_a.deadline.unwrap_or(u64::MAX), job_a.seq)
        < (job_b.due, job_b.deadline.unwrap_or(u64::MAX), job_b.seq)
}

fn heap_swap(heap: &mut [JobId], slots: &mut [Slot], left: usize, right: usize) {
    heap.swap(left, right);
    let left_id = heap[left];
    let right_id = heap[right];
    if let Some(slot) = slots.get_mut(left_id.index() as usize) {
        slot.heap_pos = left;
    }
    if let Some(slot) = slots.get_mut(right_id.index() as usize) {
        slot.heap_pos = right;
    }
}

fn heap_sift_up(heap: &mut [JobId], slots: &mut [Slot], mut position: usize) {
    while position > 0 {
        let parent = (position - 1) / 2;
        if heap_less(slots, heap[position], heap[parent]) {
            heap_swap(heap, slots, position, parent);
            position = parent;
        } else {
            break;
        }
    }
}

fn heap_sift_down(heap: &mut [JobId], slots: &mut [Slot], mut position: usize) {
    let len = heap.len();
    loop {
        let left = position.saturating_mul(2).saturating_add(1);
        if left >= len {
            break;
        }
        let right = left + 1;
        let mut smallest = left;
        if right < len && heap_less(slots, heap[right], heap[left]) {
            smallest = right;
        }
        if heap_less(slots, heap[smallest], heap[position]) {
            heap_swap(heap, slots, position, smallest);
            position = smallest;
        } else {
            break;
        }
    }
}

fn heap_push(heap: &mut Vec<JobId>, slots: &mut [Slot], job_id: JobId) {
    let position = heap.len();
    heap.push(job_id);
    if let Some(slot) = slots.get_mut(job_id.index() as usize) {
        slot.heap_pos = position;
    }
    heap_sift_up(heap, slots, position);
}

fn heap_remove_at(heap: &mut Vec<JobId>, slots: &mut [Slot], position: usize) -> Option<JobId> {
    if position >= heap.len() {
        return None;
    }
    let removed = heap[position];
    let last = heap.pop()?;
    if position < heap.len() {
        heap[position] = last;
        if let Some(slot) = slots.get_mut(last.index() as usize) {
            slot.heap_pos = position;
        }
        heap_sift_up(heap, slots, position);
        let settled = slots
            .get(last.index() as usize)
            .map_or(position, |slot| slot.heap_pos);
        heap_sift_down(heap, slots, settled);
    }
    if let Some(slot) = slots.get_mut(removed.index() as usize) {
        slot.heap_pos = usize::MAX;
    }
    Some(removed)
}

fn heap_pop_root(heap: &mut Vec<JobId>, slots: &mut [Slot]) -> Option<JobId> {
    heap_remove_at(heap, slots, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::budget::{BudgetPolicy, CallbackRole};

    const LANE_A: LaneId = LaneId(1);
    const LANE_B: LaneId = LaneId(2);
    const LANE_C: LaneId = LaneId(3);

    fn wide_window(budget: u64, frame: u64) -> BudgetWindow {
        BudgetWindow::new(
            budget,
            frame,
            CallbackRole::Tick,
            BudgetPolicy::new(30_000, 20_000),
        )
    }

    fn charge_step(window: &mut BudgetWindow, estimate: u64) {
        window.begin_planning(estimate).unwrap();
        window.charge_work(estimate).unwrap();
        window.settle_planning(estimate).unwrap();
    }

    fn dispatch_done(queue: &mut WorkQueue, window: &mut BudgetWindow, now: u64) -> Option<Job> {
        let job = queue.next_due(now, window)?;
        charge_step(window, job.estimate);
        let status = queue
            .finish_step(job.id, StepResult::Done, None, now)
            .unwrap();
        assert_eq!(status, FinishStatus::Completed);
        Some(job)
    }

    fn assert_queue_invariants(queue: &WorkQueue) {
        let stats = &queue.stats;
        assert_eq!(
            stats.active_jobs,
            stats.ready_jobs + stats.parked_jobs + stats.in_flight_jobs
        );
        assert!(stats.active_jobs <= queue.config.max_jobs);

        let mut counted_ready = 0usize;
        let mut counted_parked = 0usize;
        let mut counted_in_flight = 0usize;
        let mut heap_entries = 0usize;

        for priority in Priority::ALL {
            let bucket = &queue.buckets[priority.index()];
            for (lane, lane_heap) in &bucket.lanes {
                assert!(!lane_heap.heap.is_empty());
                for (position, id) in lane_heap.heap.iter().enumerate() {
                    heap_entries += 1;
                    let slot = &queue.slots[id.index() as usize];
                    assert_eq!(slot.state, SlotState::Ready);
                    assert_eq!(slot.heap_pos, position);
                    let Some(job) = slot.job else {
                        panic!("ready heap entry without job");
                    };
                    assert_eq!(job.id, *id);
                    assert_eq!(job.id.generation(), slot.generation);
                    assert_eq!(job.priority, priority);
                    assert_eq!(job.lane, *lane);
                    if position > 0 {
                        let parent = (position - 1) / 2;
                        assert!(!heap_less(&queue.slots, *id, lane_heap.heap[parent]));
                    }
                    counted_ready += 1;
                }
            }
            if let Some(last) = bucket.last_lane {
                assert!(bucket.lanes.contains_key(&last) || bucket.lanes.is_empty());
            }
        }

        let mut waiting_entries = 0usize;
        for (scope, map) in &queue.waiting_by_scope {
            assert!(!map.is_empty());
            for (seq, id) in map {
                waiting_entries += 1;
                let slot = &queue.slots[id.index() as usize];
                assert_eq!(slot.state, SlotState::Parked);
                let Some(job) = slot.job else {
                    panic!("waiting entry without job");
                };
                assert_eq!(job.id, *id);
                assert_eq!(job.seq, *seq);
                assert_eq!(job.scope, *scope);
                assert_eq!(job.id.generation(), slot.generation);
            }
        }

        let mut occupied = 0usize;
        for slot in &queue.slots {
            match slot.state {
                SlotState::Free => {
                    assert!(slot.job.is_none());
                    assert_eq!(slot.heap_pos, usize::MAX);
                }
                SlotState::Ready => {}
                SlotState::Parked => counted_parked += 1,
                SlotState::InFlight => counted_in_flight += 1,
            }
            if slot.state != SlotState::Free {
                occupied += 1;
                let job = slot.job.unwrap();
                assert_eq!(job.id.generation(), slot.generation);
            }
        }
        assert_eq!(counted_ready, stats.ready_jobs);
        assert_eq!(counted_ready, heap_entries);
        assert_eq!(counted_parked, stats.parked_jobs);
        assert_eq!(counted_parked, waiting_entries);
        assert_eq!(counted_in_flight, stats.in_flight_jobs);
        assert_eq!(occupied, stats.active_jobs);
        assert_eq!(queue.free.len() + occupied, queue.slots.len());
    }

    #[test]
    fn priority_buckets_run_p0_then_p1_then_p2_then_p3() {
        let config = WorkQueueConfig {
            aging_interval: 1000,
            max_dispatches_per_frame: 100,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        for (priority, lane, scope) in [
            (Priority::P3, LaneId(4), ScopeId(4)),
            (Priority::P2, LaneId(3), ScopeId(3)),
            (Priority::P1, LANE_B, ScopeId(2)),
            (Priority::P0, LANE_A, ScopeId(1)),
        ] {
            queue
                .enqueue(
                    0,
                    JobSpec::new(lane, scope, priority, 0)
                        .with_cursor(WorkCursor::new(9, 8, 7))
                        .with_estimate(100)
                        .with_work_units(3)
                        .with_version(2),
                )
                .unwrap();
        }
        let mut window = wide_window(500_000, 0);
        let mut seen = Vec::new();
        while let Some(job) = dispatch_done(&mut queue, &mut window, 0) {
            seen.push(job);
        }
        assert_eq!(seen.len(), 4);
        assert_eq!(
            seen.iter().map(|job| job.priority).collect::<Vec<_>>(),
            vec![Priority::P0, Priority::P1, Priority::P2, Priority::P3]
        );
        assert_eq!(seen[0].cursor, WorkCursor::new(9, 8, 7));
        assert_eq!(seen[0].estimate, 100);
        assert_eq!(seen[0].work_units, 3);
        assert_eq!(seen[0].version, 2);
        assert_eq!(seen[0].lane, LANE_A);
        assert_eq!(seen[0].scope, ScopeId(1));
        assert_eq!(queue.stats().dispatches, [1, 1, 1, 1]);
        assert_queue_invariants(&queue);
    }

    #[test]
    fn claim_due_claims_only_the_requested_ready_job() {
        let config = WorkQueueConfig {
            aging_interval: 10_000,
            max_dispatches_per_frame: 100,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        let p0 = queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(1), Priority::P0, 0).with_estimate(100),
            )
            .unwrap();
        let p3 = queue
            .enqueue(
                0,
                JobSpec::new(LANE_B, ScopeId(2), Priority::P3, 0).with_estimate(80),
            )
            .unwrap();
        let future = queue
            .enqueue(
                0,
                JobSpec::new(LANE_C, ScopeId(3), Priority::P3, 5).with_estimate(70),
            )
            .unwrap();
        let mut window = wide_window(500_000, 0);
        assert!(queue.claim_due(future.id, 0, &window).is_none());
        assert_eq!(queue.ready_len(), 3);
        assert_eq!(queue.stats().in_flight_jobs, 0);
        let claimed = queue.claim_due(p3.id, 0, &window).unwrap();
        assert_eq!(claimed.id, p3.id);
        assert_eq!(claimed.priority, Priority::P3);
        assert_eq!(queue.ready_len(), 2);
        assert_eq!(queue.stats().in_flight_jobs, 1);
        assert_eq!(queue.stats().dispatches, [0, 0, 0, 1]);
        assert!(queue.claim_due(p3.id, 0, &window).is_none());
        let next = queue.next_due(0, &window).unwrap();
        assert_eq!(next.id, p0.id);
        charge_step(&mut window, next.estimate);
        charge_step(&mut window, claimed.estimate);
        assert_eq!(
            queue
                .finish_step(next.id, StepResult::Done, None, 0)
                .unwrap(),
            FinishStatus::Completed
        );
        assert_eq!(
            queue
                .finish_step(claimed.id, StepResult::Done, None, 0)
                .unwrap(),
            FinishStatus::Completed
        );
        assert_eq!(queue.ready_len(), 1);
        assert_queue_invariants(&queue);
    }

    #[test]
    fn stable_tie_break_within_lane_is_due_deadline_and_enqueue_seq() {
        let config = WorkQueueConfig {
            aging_interval: 10_000,
            max_dispatches_per_frame: 100,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        let j0 = queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(1), Priority::P2, 5).with_estimate(10),
            )
            .unwrap();
        let j1 = queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(2), Priority::P2, 3).with_estimate(10),
            )
            .unwrap();
        let j2 = queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(3), Priority::P2, 3)
                    .with_deadline(Some(8))
                    .with_estimate(10),
            )
            .unwrap();
        let j3 = queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(4), Priority::P2, 3)
                    .with_deadline(Some(7))
                    .with_estimate(10),
            )
            .unwrap();
        let mut window = wide_window(500_000, 10);
        let mut seen = Vec::new();
        while let Some(job) = dispatch_done(&mut queue, &mut window, 10) {
            seen.push(job);
        }
        assert_eq!(
            seen.iter().map(|job| job.seq).collect::<Vec<_>>(),
            vec![j3.seq, j2.seq, j1.seq, j0.seq]
        );
        assert_eq!(seen[0].missed_deadlines, 1);
        assert_eq!(seen[1].missed_deadlines, 1);
        assert_eq!(seen[2].missed_deadlines, 0);
        assert_eq!(seen[3].missed_deadlines, 0);
        assert_eq!(seen[0].age, 10);
        assert_eq!(queue.stats().deadline_misses, 2);
        assert_queue_invariants(&queue);
    }

    #[test]
    fn lane_round_robin_and_quota_are_deterministic() {
        let config = WorkQueueConfig {
            lane_quota: 1,
            aging_interval: 10_000,
            max_dispatches_per_frame: 100,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        for lane in [
            LANE_A, LANE_A, LANE_A, LANE_B, LANE_B, LANE_B, LANE_C, LANE_C,
        ] {
            queue
                .enqueue(
                    0,
                    JobSpec::new(lane, ScopeId(1), Priority::P2, 0).with_estimate(10),
                )
                .unwrap();
        }
        let mut window = wide_window(500_000, 0);
        let mut lanes = Vec::new();
        while let Some(job) = dispatch_done(&mut queue, &mut window, 0) {
            lanes.push(job.lane);
        }
        assert_eq!(
            lanes,
            vec![
                LANE_A, LANE_B, LANE_C, LANE_A, LANE_B, LANE_C, LANE_A, LANE_B
            ]
        );

        let config = WorkQueueConfig {
            lane_quota: 2,
            aging_interval: 10_000,
            max_dispatches_per_frame: 100,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        for lane in [LANE_A, LANE_A, LANE_A, LANE_B, LANE_B, LANE_B] {
            queue
                .enqueue(
                    0,
                    JobSpec::new(lane, ScopeId(1), Priority::P2, 0).with_estimate(10),
                )
                .unwrap();
        }
        let mut window = wide_window(500_000, 0);
        let mut lanes = Vec::new();
        while let Some(job) = dispatch_done(&mut queue, &mut window, 0) {
            lanes.push(job.lane);
        }
        assert_eq!(lanes, vec![LANE_A, LANE_A, LANE_B, LANE_B, LANE_A, LANE_B]);
        assert_queue_invariants(&queue);
    }

    #[test]
    fn aging_promotes_starved_low_priority_and_never_demotes_p0() {
        let config = WorkQueueConfig {
            aging_interval: 5,
            aging_floor: Priority::P1,
            max_dispatches_per_frame: 100,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        let p3 = queue
            .enqueue(
                0,
                JobSpec::new(LANE_B, ScopeId(2), Priority::P3, 0).with_estimate(10),
            )
            .unwrap();
        assert_eq!(p3.effective_priority(0, &config), Priority::P3);
        assert_eq!(p3.effective_priority(4, &config), Priority::P3);
        assert_eq!(p3.effective_priority(5, &config), Priority::P2);
        assert_eq!(p3.effective_priority(10, &config), Priority::P1);
        assert_eq!(p3.effective_priority(10_000, &config), Priority::P1);

        let mut p0_job = p3;
        p0_job.priority = Priority::P0;
        assert_eq!(p0_job.effective_priority(10_000, &config), Priority::P0);

        let mut served_at = None;
        for frame in 0..30u64 {
            queue
                .enqueue(
                    frame,
                    JobSpec::new(LANE_A, ScopeId(1), Priority::P1, frame).with_estimate(10),
                )
                .unwrap();
            let mut window = wide_window(500_000, frame);
            let Some(job) = dispatch_done(&mut queue, &mut window, frame) else {
                panic!("fresh P1 job must be dispatched each frame");
            };
            if job.id == p3.id {
                served_at = Some(frame);
            }
            assert_queue_invariants(&queue);
            if served_at.is_some() {
                break;
            }
        }
        assert_eq!(served_at, Some(10));

        let floor_p2 = WorkQueueConfig {
            aging_floor: Priority::P2,
            ..config
        };
        assert_eq!(p3.effective_priority(10_000, &floor_p2), Priority::P2);
        let floor_p0 = WorkQueueConfig {
            aging_floor: Priority::P0,
            ..config
        };
        assert_eq!(p3.effective_priority(15, &floor_p0), Priority::P0);
        assert_eq!(p3.effective_priority(10_000, &floor_p0), Priority::P0);
        assert_eq!(p0_job.effective_priority(10_000, &floor_p0), Priority::P0);
    }

    #[test]
    fn deadline_miss_is_recorded_and_invalid_deadline_is_rejected() {
        let config = WorkQueueConfig {
            aging_interval: 10_000,
            max_dispatches_per_frame: 100,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        let err = queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(1), Priority::P1, 10).with_deadline(Some(9)),
            )
            .unwrap_err();
        assert_eq!(
            err,
            QueueError::InvalidDeadline {
                due: 10,
                deadline: 9
            }
        );

        let late = queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(1), Priority::P1, 0)
                    .with_deadline(Some(2))
                    .with_estimate(10),
            )
            .unwrap();
        let mut window = wide_window(500_000, 5);
        let job = dispatch_done(&mut queue, &mut window, 5).unwrap();
        assert_eq!(job.id, late.id);
        assert_eq!(job.age, 5);
        assert_eq!(job.missed_deadlines, 1);
        assert!(job.is_late(5));
        assert!(!job.is_late(2));
        assert_eq!(queue.stats().deadline_misses, 1);
        assert_eq!(queue.lane_stats(LANE_A).unwrap().deadline_misses, 1);

        queue
            .enqueue(
                5,
                JobSpec::new(LANE_A, ScopeId(1), Priority::P1, 5)
                    .with_deadline(Some(6))
                    .with_estimate(10),
            )
            .unwrap();
        let mut window = wide_window(500_000, 5);
        let on_time = dispatch_done(&mut queue, &mut window, 5).unwrap();
        assert_eq!(on_time.missed_deadlines, 0);
        assert_eq!(queue.stats().deadline_misses, 1);
        assert_queue_invariants(&queue);
    }

    #[test]
    fn cancel_ready_parked_and_inflight_with_generation_protection() {
        let config = WorkQueueConfig {
            max_jobs: 3,
            max_lanes: 4,
            max_scopes: 4,
            aging_interval: 10_000,
            max_dispatches_per_frame: 100,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        let a = queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(1), Priority::P2, 0).with_estimate(10),
            )
            .unwrap();
        let b = queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(1), Priority::P2, 0).with_estimate(10),
            )
            .unwrap();
        let c = queue
            .enqueue(
                0,
                JobSpec::new(LANE_B, ScopeId(2), Priority::P2, 0).with_estimate(10),
            )
            .unwrap();
        assert_eq!(
            queue
                .enqueue(0, JobSpec::new(LANE_B, ScopeId(2), Priority::P2, 0))
                .unwrap_err(),
            QueueError::CapacityExceeded { max: 3 }
        );

        let cancelled_b = queue.cancel(b.id).unwrap();
        assert_eq!(cancelled_b.id, b.id);
        assert!(matches!(
            queue.cancel(b.id),
            Err(QueueError::JobNotFound(_))
        ));
        assert_eq!(queue.active_len(), 2);
        assert_eq!(queue.ready_len(), 2);

        let mut window = wide_window(500_000, 0);
        let dispatched_a = queue.next_due(0, &window).unwrap();
        assert_eq!(dispatched_a.id, a.id);
        charge_step(&mut window, dispatched_a.estimate);
        assert_eq!(queue.stats().in_flight_jobs, 1);
        queue.cancel(dispatched_a.id).unwrap();
        assert_eq!(queue.stats().in_flight_jobs, 0);
        assert!(matches!(
            queue.finish_step(dispatched_a.id, StepResult::Done, None, 0),
            Err(QueueError::JobNotFound(_))
        ));

        let mut window = wide_window(500_000, 0);
        let next = queue.next_due(0, &window).unwrap();
        assert_eq!(next.id, c.id);
        charge_step(&mut window, next.estimate);
        assert_eq!(
            queue
                .finish_step(next.id, StepResult::WaitingFacts, None, 0)
                .unwrap(),
            FinishStatus::Parked
        );
        assert_eq!(queue.parked_len(), 1);
        queue.cancel(next.id).unwrap();
        assert_eq!(queue.parked_len(), 0);

        let d = queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(1), Priority::P2, 0).with_estimate(10),
            )
            .unwrap();
        assert_ne!(d.id, a.id);
        assert_ne!(d.id, b.id);
        assert_ne!(d.id, c.id);
        assert!(matches!(
            queue.cancel(a.id),
            Err(QueueError::JobNotFound(_))
        ));
        assert!(matches!(
            queue.cancel(b.id),
            Err(QueueError::JobNotFound(_))
        ));
        assert!(matches!(
            queue.cancel(c.id),
            Err(QueueError::JobNotFound(_))
        ));
        let mut window = wide_window(500_000, 0);
        let next = queue.next_due(0, &window).unwrap();
        assert_eq!(next.id, d.id);
        charge_step(&mut window, next.estimate);
        assert_eq!(
            queue
                .finish_step(next.id, StepResult::Cancelled, None, 0)
                .unwrap(),
            FinishStatus::Cancelled
        );
        assert_eq!(queue.active_len(), 0);
        assert_eq!(queue.stats().cancelled, 4);
        assert_queue_invariants(&queue);
    }

    #[test]
    fn waiting_facts_parks_until_bounded_wake_scope() {
        let config = WorkQueueConfig {
            max_jobs: 16,
            aging_interval: 10_000,
            max_dispatches_per_frame: 100,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        let mut ids = Vec::new();
        for index in 0..4u64 {
            let scope = if index == 3 { ScopeId(8) } else { ScopeId(7) };
            let lane = LaneId((index as u16 % 3) + 1);
            let job = queue
                .enqueue(
                    0,
                    JobSpec::new(lane, scope, Priority::P2, 0)
                        .with_cursor(WorkCursor::new(0, index as u32, 100 + index))
                        .with_estimate(10),
                )
                .unwrap();
            ids.push(job.id);
        }
        let mut window = wide_window(500_000, 0);
        let mut parked = 0;
        while let Some(job) = queue.next_due(0, &window) {
            charge_step(&mut window, job.estimate);
            assert_eq!(
                queue
                    .finish_step(job.id, StepResult::WaitingFacts, None, 0)
                    .unwrap(),
                FinishStatus::Parked
            );
            parked += 1;
        }
        assert_eq!(parked, 4);
        assert_eq!(queue.parked_len(), 4);
        assert_eq!(queue.ready_len(), 0);
        let noop = queue.wake_scope(ScopeId(7), 1, 0);
        assert_eq!(
            noop,
            WakeReport {
                woken: 0,
                stale_dropped: 0,
                remaining: 3
            }
        );
        let report = queue.wake_scope(ScopeId(7), 1, 2);
        assert_eq!(
            report,
            WakeReport {
                woken: 2,
                stale_dropped: 0,
                remaining: 1
            }
        );
        let mut window = wide_window(500_000, 1);
        let first = dispatch_done(&mut queue, &mut window, 1).unwrap();
        let second = dispatch_done(&mut queue, &mut window, 1).unwrap();
        assert!(first.seq < second.seq);
        assert!(first.seq <= 2 && second.seq <= 2);
        assert_eq!(queue.next_due(1, &window), None);

        let report = queue.wake_scope(ScopeId(7), 2, 5);
        assert_eq!(
            report,
            WakeReport {
                woken: 1,
                stale_dropped: 0,
                remaining: 0
            }
        );
        let mut window = wide_window(500_000, 2);
        let third = dispatch_done(&mut queue, &mut window, 2).unwrap();
        assert_eq!(third.cursor, WorkCursor::new(0, 2, 102));
        let none = queue.wake_scope(ScopeId(7), 3, 5);
        assert_eq!(
            none,
            WakeReport {
                woken: 0,
                stale_dropped: 0,
                remaining: 0
            }
        );
        let parked_scope8 = queue.job(ids[3]).unwrap();
        assert_eq!(parked_scope8.cursor, WorkCursor::new(0, 3, 103));
        let window = wide_window(500_000, 3);
        assert_eq!(queue.next_due(3, &window), None);

        queue.advance_epoch().unwrap();
        let report = queue.wake_scope(ScopeId(8), 4, 5);
        assert_eq!(
            report,
            WakeReport {
                woken: 0,
                stale_dropped: 1,
                remaining: 0
            }
        );
        assert_eq!(queue.active_len(), 0);
        assert_eq!(queue.stats().stale_dropped, 1);
        assert_queue_invariants(&queue);
    }

    #[test]
    fn progress_and_backpressure_preserve_continuation_and_resume_rules() {
        let config = WorkQueueConfig {
            aging_interval: 10_000,
            max_dispatches_per_frame: 100,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        let job = queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(1), Priority::P2, 0)
                    .with_version(3)
                    .with_estimate(100)
                    .with_work_units(8),
            )
            .unwrap();
        let mut window = wide_window(500_000, 1);
        let dispatched = queue.next_due(1, &window).unwrap();
        assert_eq!(dispatched.id, job.id);
        charge_step(&mut window, dispatched.estimate);
        let next_cursor = WorkCursor::new(1, 5, 99);
        assert_eq!(
            queue
                .finish_step(
                    job.id,
                    StepResult::Progress(next_cursor),
                    Some(JobResume::new(3, 150, 4)),
                    1
                )
                .unwrap(),
            FinishStatus::Requeued
        );
        let stored = queue.job(job.id).unwrap();
        assert_eq!(stored.cursor, next_cursor);
        assert_eq!(stored.due, 3);
        assert_eq!(stored.estimate, 150);
        assert_eq!(stored.work_units, 4);
        assert_eq!(stored.version, 3);
        assert_eq!(stored.id, job.id);
        assert_eq!(stored.seq, job.seq);
        assert_eq!(queue.ready_len(), 1);
        assert_eq!(queue.stats().requeued, 1);

        let window = wide_window(500_000, 2);
        assert_eq!(queue.next_due(2, &window), None);
        let mut window = wide_window(500_000, 3);
        let resumed = queue.next_due(3, &window).unwrap();
        assert_eq!(resumed.cursor, next_cursor);
        assert_eq!(resumed.estimate, 150);
        assert_eq!(resumed.work_units, 4);
        assert_eq!(resumed.id, job.id);
        charge_step(&mut window, resumed.estimate);
        assert_eq!(
            queue
                .finish_step(
                    job.id,
                    StepResult::Progress(WorkCursor::new(2, 0, 0)),
                    None,
                    3
                )
                .unwrap_err(),
            QueueError::ResumeRequired(job.id)
        );
        assert_eq!(queue.stats().in_flight_jobs, 1);
        assert_eq!(
            queue
                .finish_step(job.id, StepResult::Done, None, 3)
                .unwrap(),
            FinishStatus::Completed
        );
        assert_eq!(queue.active_len(), 0);

        let retry_job = queue
            .enqueue(
                0,
                JobSpec::new(LANE_B, ScopeId(2), Priority::P2, 0)
                    .with_cursor(WorkCursor::new(4, 4, 4))
                    .with_estimate(50)
                    .with_work_units(2),
            )
            .unwrap();
        let mut window = wide_window(500_000, 5);
        let dispatched = queue.next_due(5, &window).unwrap();
        assert_eq!(dispatched.id, retry_job.id);
        charge_step(&mut window, dispatched.estimate);
        assert_eq!(
            queue
                .finish_step(dispatched.id, StepResult::Backpressure, None, 5)
                .unwrap(),
            FinishStatus::Retried
        );
        let stored = queue.job(retry_job.id).unwrap();
        assert_eq!(stored.due, 6);
        assert_eq!(stored.cursor, WorkCursor::new(4, 4, 4));
        assert_eq!(stored.estimate, 50);
        let window = wide_window(500_000, 5);
        assert_eq!(queue.next_due(5, &window), None);
        let mut window = wide_window(500_000, 6);
        let dispatched = queue.next_due(6, &window).unwrap();
        assert_eq!(dispatched.id, retry_job.id);
        assert_eq!(dispatched.due, 6);
        charge_step(&mut window, dispatched.estimate);
        assert_eq!(
            queue
                .finish_step(
                    retry_job.id,
                    StepResult::Backpressure,
                    Some(JobResume::new(9, 70, 2)),
                    6
                )
                .unwrap(),
            FinishStatus::Retried
        );
        let stored = queue.job(retry_job.id).unwrap();
        assert_eq!(stored.due, 9);
        assert_eq!(stored.estimate, 70);
        assert_eq!(stored.work_units, 2);
        let window = wide_window(500_000, 8);
        assert_eq!(queue.next_due(8, &window), None);
        let mut window = wide_window(500_000, 9);
        let dispatched = queue.next_due(9, &window).unwrap();
        assert_eq!(dispatched.id, retry_job.id);
        charge_step(&mut window, dispatched.estimate);
        assert_eq!(
            queue
                .finish_step(retry_job.id, StepResult::Done, None, 9)
                .unwrap(),
            FinishStatus::Completed
        );
        assert_eq!(queue.stats().requeued, 1);
        assert_eq!(queue.stats().retried, 2);
        assert_eq!(queue.stats().completed, 2);
        assert_queue_invariants(&queue);
    }

    #[test]
    fn epoch_barrier_blocks_stale_jobs_with_bounded_cleanup() {
        let config = WorkQueueConfig {
            max_jobs: 128,
            max_lanes: 8,
            max_scopes: 8,
            aging_interval: 10_000,
            max_stale_cleanup_per_poll: 4,
            max_dispatches_per_frame: 100,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        for index in 0..48u64 {
            let priority = Priority::from_index((index % 4) as usize).unwrap();
            let lane = LaneId((index % 4) as u16 + 1);
            queue
                .enqueue(
                    0,
                    JobSpec::new(lane, ScopeId(index % 6), priority, 0).with_estimate(10),
                )
                .unwrap();
        }
        let mut window = wide_window(500_000, 0);
        let in_flight = queue.next_due(0, &window).unwrap();
        charge_step(&mut window, in_flight.estimate);
        assert_eq!(queue.stats().ready_jobs, 47);
        assert_eq!(queue.stats().in_flight_jobs, 1);
        assert_eq!(queue.stats().active_jobs, 48);

        assert_eq!(queue.advance_epoch().unwrap(), 1);
        assert_eq!(queue.epoch(), 1);
        assert_eq!(queue.stats().active_jobs, 48);
        assert_eq!(queue.stats().stale_dropped, 0);
        assert_eq!(
            queue.set_epoch(1).unwrap_err(),
            QueueError::InvalidEpoch {
                current: 1,
                requested: 1
            }
        );
        assert_eq!(
            queue.set_epoch(0).unwrap_err(),
            QueueError::InvalidEpoch {
                current: 1,
                requested: 0
            }
        );
        assert_eq!(
            queue
                .enqueue(0, JobSpec::new(LANE_A, ScopeId(1), Priority::P0, 0))
                .unwrap_err(),
            QueueError::StaleEpoch {
                expected: 1,
                actual: 0
            }
        );

        let before = queue.stats().stale_dropped;
        let window = wide_window(500_000, 1);
        assert_eq!(queue.next_due(1, &window), None);
        let first_cleanup = queue.stats().stale_dropped - before;
        assert!(first_cleanup > 0);
        assert!(first_cleanup <= config.max_stale_cleanup_per_poll as u64);
        let mut calls = 1usize;
        while queue.ready_len() > 0 {
            let before = queue.stats().stale_dropped;
            assert_eq!(queue.next_due(1, &window), None);
            let cleaned = queue.stats().stale_dropped - before;
            assert!(cleaned <= config.max_stale_cleanup_per_poll as u64);
            calls += 1;
            assert!(calls < 100, "cleanup must make bounded progress");
        }
        assert_eq!(queue.stats().stale_dropped, 47);
        assert_eq!(queue.stats().ready_jobs, 0);
        assert_eq!(queue.stats().active_jobs, 1);
        assert_eq!(
            queue
                .finish_step(in_flight.id, StepResult::Done, None, 1)
                .unwrap(),
            FinishStatus::StaleDropped
        );
        assert_eq!(queue.active_len(), 0);
        assert_eq!(queue.stats().stale_dropped, 48);
        assert_queue_invariants(&queue);

        let fresh = queue
            .enqueue(
                1,
                JobSpec::new(LANE_A, ScopeId(1), Priority::P2, 1)
                    .with_epoch(1)
                    .with_version(1)
                    .with_estimate(10),
            )
            .unwrap();
        let mut window = wide_window(500_000, 1);
        let dispatched = dispatch_done(&mut queue, &mut window, 1).unwrap();
        assert_eq!(dispatched.id, fresh.id);
        assert_eq!(dispatched.epoch, 1);

        let old = queue
            .enqueue(
                1,
                JobSpec::new(LANE_A, ScopeId(10), Priority::P2, 1)
                    .with_epoch(1)
                    .with_version(4)
                    .with_estimate(10),
            )
            .unwrap();
        let new = queue
            .enqueue(
                1,
                JobSpec::new(LANE_A, ScopeId(10), Priority::P2, 1)
                    .with_epoch(1)
                    .with_version(5)
                    .with_estimate(10),
            )
            .unwrap();
        queue.invalidate_scope(ScopeId(10), 5).unwrap();
        assert_eq!(queue.scope_min_version(ScopeId(10)), 5);
        assert!(!queue.accepts(1, 4, ScopeId(10)));
        assert!(queue.accepts(1, 5, ScopeId(10)));
        assert_eq!(
            queue
                .enqueue(
                    1,
                    JobSpec::new(LANE_A, ScopeId(10), Priority::P2, 1)
                        .with_epoch(1)
                        .with_version(4)
                )
                .unwrap_err(),
            QueueError::StaleVersion {
                scope: ScopeId(10),
                minimum: 5,
                actual: 4
            }
        );
        assert_eq!(old.id, old.id);
        let mut window = wide_window(500_000, 2);
        let dispatched = dispatch_done(&mut queue, &mut window, 2).unwrap();
        assert_eq!(dispatched.id, new.id);
        assert_eq!(queue.stats().stale_dropped, 49);
        assert_queue_invariants(&queue);
    }

    #[test]
    fn purge_stale_is_bounded_and_reclaims_ready_and_parked() {
        let config = WorkQueueConfig {
            max_jobs: 64,
            max_lanes: 8,
            max_scopes: 8,
            aging_interval: 10_000,
            max_stale_cleanup_per_poll: 0,
            max_dispatches_per_frame: 100,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        let mut window = wide_window(500_000, 0);
        let mut parked_ids = Vec::new();
        for index in 0..2u64 {
            let job = queue
                .enqueue(
                    0,
                    JobSpec::new(LANE_A, ScopeId(index), Priority::P2, 0).with_estimate(10),
                )
                .unwrap();
            let dispatched = queue.next_due(0, &window).unwrap();
            assert_eq!(dispatched.id, job.id);
            charge_step(&mut window, dispatched.estimate);
            queue
                .finish_step(dispatched.id, StepResult::WaitingFacts, None, 0)
                .unwrap();
            parked_ids.push(dispatched.id);
        }
        for _ in 0..20 {
            queue
                .enqueue(
                    0,
                    JobSpec::new(LANE_B, ScopeId(9), Priority::P1, 0).with_estimate(10),
                )
                .unwrap();
        }
        assert_eq!(queue.active_len(), 22);
        queue.advance_epoch().unwrap();

        // Opportunistic cleanup is disabled, so the epoch barrier alone must
        // prevent stale dispatch without scanning.
        let window = wide_window(500_000, 1);
        assert_eq!(queue.next_due(1, &window), None);
        assert_eq!(queue.stats().stale_dropped, 0);
        assert_eq!(queue.active_len(), 22);

        let mut total_dropped = 0usize;
        let mut guard = 0usize;
        while queue.active_len() > 0 {
            let report = queue.purge_stale(5);
            assert!(report.operations <= 5);
            assert!(report.stale_dropped <= report.operations);
            total_dropped += report.stale_dropped;
            if report.operations == 0 {
                break;
            }
            guard += 1;
            assert!(guard < 100, "purge must make bounded progress");
        }
        assert_eq!(total_dropped, 22);
        assert_eq!(queue.stats().stale_dropped, 22);
        assert_eq!(queue.active_len(), 0);
        assert_eq!(queue.parked_len(), 0);
        assert_eq!(queue.ready_len(), 0);
        for id in parked_ids {
            assert!(queue.job(id).is_none());
        }
        assert_queue_invariants(&queue);
    }

    #[test]
    fn purge_stale_reclaims_parked_entries_behind_a_valid_entry() {
        let config = WorkQueueConfig {
            max_jobs: 8,
            aging_interval: 10_000,
            max_dispatches_per_frame: 100,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        let current = queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(5), Priority::P2, 0)
                    .with_version(5)
                    .with_estimate(10),
            )
            .unwrap();
        let stale = queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(5), Priority::P2, 0)
                    .with_version(4)
                    .with_estimate(10),
            )
            .unwrap();
        let mut window = wide_window(500_000, 0);
        let mut parked = 0usize;
        while let Some(job) = queue.next_due(0, &window) {
            charge_step(&mut window, job.estimate);
            queue
                .finish_step(job.id, StepResult::WaitingFacts, None, 0)
                .unwrap();
            parked += 1;
        }
        assert_eq!(parked, 2);
        assert_eq!(queue.parked_len(), 2);
        queue.invalidate_scope(ScopeId(5), 5).unwrap();

        let first = queue.purge_stale(1);
        assert_eq!(first.operations, 1);
        assert_eq!(first.stale_dropped, 0);
        assert_eq!(queue.parked_len(), 2);
        let second = queue.purge_stale(2);
        assert_eq!(second.operations, 2);
        assert_eq!(second.stale_dropped, 1);
        assert_eq!(queue.parked_len(), 1);
        assert!(queue.job(current.id).is_some());
        assert!(queue.job(stale.id).is_none());
        let report = queue.wake_scope(ScopeId(5), 1, 10);
        assert_eq!(
            report,
            WakeReport {
                woken: 1,
                stale_dropped: 0,
                remaining: 0
            }
        );
        let mut window = wide_window(500_000, 1);
        let done = dispatch_done(&mut queue, &mut window, 1).unwrap();
        assert_eq!(done.id, current.id);
        assert_eq!(queue.active_len(), 0);
        assert_queue_invariants(&queue);
    }

    #[test]
    fn capacity_lane_and_config_limits_are_explicit() {
        assert!(WorkQueueConfig::default().validate().is_ok());
        assert!(WorkQueueConfig::default().max_jobs >= 20_000);
        for bad in [
            WorkQueueConfig {
                max_jobs: 0,
                ..WorkQueueConfig::default()
            },
            WorkQueueConfig {
                max_lanes: 0,
                ..WorkQueueConfig::default()
            },
            WorkQueueConfig {
                max_scopes: 0,
                ..WorkQueueConfig::default()
            },
            WorkQueueConfig {
                lane_quota: 0,
                ..WorkQueueConfig::default()
            },
            WorkQueueConfig {
                aging_interval: 0,
                ..WorkQueueConfig::default()
            },
            WorkQueueConfig {
                max_dispatches_per_frame: 0,
                ..WorkQueueConfig::default()
            },
        ] {
            assert!(matches!(
                WorkQueue::new(bad),
                Err(QueueError::InvalidConfig(_))
            ));
        }

        let config = WorkQueueConfig {
            max_jobs: 3,
            max_lanes: 2,
            max_scopes: 2,
            lane_quota: 2,
            aging_interval: 100,
            max_dispatches_per_frame: 10,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        let first = queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(1), Priority::P2, 0).with_estimate(10),
            )
            .unwrap();
        let second = queue
            .enqueue(
                0,
                JobSpec::new(LANE_B, ScopeId(1), Priority::P2, 0).with_estimate(10),
            )
            .unwrap();
        assert_eq!(
            queue
                .enqueue(0, JobSpec::new(LANE_C, ScopeId(1), Priority::P2, 0))
                .unwrap_err(),
            QueueError::LaneCapacityExceeded { max: 2 }
        );
        let third = queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(1), Priority::P2, 0).with_estimate(10),
            )
            .unwrap();
        assert_eq!(
            queue
                .enqueue(0, JobSpec::new(LANE_A, ScopeId(1), Priority::P2, 0))
                .unwrap_err(),
            QueueError::CapacityExceeded { max: 3 }
        );
        queue.cancel(first.id).unwrap();
        assert_eq!(
            queue
                .enqueue(0, JobSpec::new(LANE_C, ScopeId(1), Priority::P2, 0))
                .unwrap_err(),
            QueueError::LaneCapacityExceeded { max: 2 }
        );
        let replacement = queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(1), Priority::P2, 0).with_estimate(10),
            )
            .unwrap();
        assert_ne!(replacement.id, first.id);
        assert_eq!(queue.active_len(), 3);
        assert_eq!(queue.ready_len(), 3);
        assert_eq!(
            queue
                .enqueue(0, JobSpec::new(LANE_C, ScopeId(1), Priority::P2, 0))
                .unwrap_err(),
            QueueError::CapacityExceeded { max: 3 }
        );
        assert_eq!(second.id, second.id);
        assert_eq!(third.id, third.id);

        queue.invalidate_scope(ScopeId(99), 0).unwrap();
        queue.invalidate_scope(ScopeId(2), 1).unwrap();
        queue.invalidate_scope(ScopeId(3), 1).unwrap();
        assert_eq!(
            queue.invalidate_scope(ScopeId(4), 1).unwrap_err(),
            QueueError::ScopeCapacityExceeded { max: 2 }
        );
        queue.invalidate_scope(ScopeId(2), 2).unwrap();
        assert_eq!(queue.scope_min_version(ScopeId(2)), 2);
        assert_eq!(second.id, second.id);
        assert_queue_invariants(&queue);
    }

    #[test]
    fn variable_budget_gates_progress_and_preserves_reserves() {
        let config = WorkQueueConfig {
            aging_interval: 10_000,
            max_dispatches_per_frame: 1000,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        for index in 0..120u64 {
            let priority = Priority::from_index((index % 4) as usize).unwrap();
            let lane = LaneId((index % 4) as u16 + 1);
            queue
                .enqueue(
                    0,
                    JobSpec::new(lane, ScopeId(index), priority, 0).with_estimate(10_000),
                )
                .unwrap();
        }
        // Reserves total 50,000 (finish 30,000 + dispatch 20,000); no ceiling.
        let frames = [
            (500_000u64, 45usize),
            (250_000, 20),
            (100_000, 5),
            (500_000, 45),
            (500_000, 5),
        ];
        let mut total = 0usize;
        for (offset, (budget, expected)) in frames.into_iter().enumerate() {
            let frame = offset as u64;
            let mut window = BudgetWindow::new(
                budget,
                frame,
                CallbackRole::Tick,
                BudgetPolicy::new(30_000, 20_000),
            );
            let reservation = window.reserves_total();
            let mut count = 0usize;
            while let Some(job) = dispatch_done(&mut queue, &mut window, frame) {
                count += 1;
                assert_eq!(job.estimate, 10_000);
                assert!(window.remaining() >= reservation);
                assert!(!window.has_violation());
            }
            assert_eq!(count, expected, "frame {frame} budget {budget}");
            assert!(window.remaining() >= reservation);
            assert_eq!(window.violations(), 0);
            total += count;
            assert_queue_invariants(&queue);
        }
        assert_eq!(total, 120);
        assert_eq!(queue.active_len(), 0);
        assert_eq!(queue.stats().completed, 120);
        assert_eq!(queue.stats().dispatches.iter().sum::<u64>(), 120);

        // A low budget fully consumed by reserves runs no planning work, keeps
        // the head queued, and still allows urgent dispatch + finish charges.
        let mut low_queue = WorkQueue::new(WorkQueueConfig {
            aging_interval: 10_000,
            max_dispatches_per_frame: 100,
            ..WorkQueueConfig::default()
        })
        .unwrap();
        let low_job = low_queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(1), Priority::P0, 0).with_estimate(10_000),
            )
            .unwrap();
        let mut low_window = BudgetWindow::new(
            100_000,
            0,
            CallbackRole::Tick,
            BudgetPolicy::new(60_000, 40_000),
        );
        assert_eq!(low_queue.next_due(0, &low_window), None);
        assert_eq!(low_queue.stats().budget_denials, 1);
        assert_eq!(low_queue.ready_len(), 1);
        low_window.try_charge_dispatch(40_000).unwrap();
        low_window.try_charge_finish(60_000).unwrap();
        assert_eq!(low_window.remaining(), 0);
        assert!(!low_window.has_violation());
        assert_eq!(low_queue.ready_len(), 1);

        let mut next_window = BudgetWindow::new(
            250_000,
            1,
            CallbackRole::Tick,
            BudgetPolicy::new(60_000, 40_000),
        );
        let dispatched = dispatch_done(&mut low_queue, &mut next_window, 1).unwrap();
        assert_eq!(dispatched.id, low_job.id);
        assert!(next_window.remaining() >= 50_000);
        assert_queue_invariants(&low_queue);

        // A denied expensive head is not bypassed by a cheap lower-priority job.
        let mut mixed = WorkQueue::new(WorkQueueConfig {
            aging_interval: 10_000,
            max_dispatches_per_frame: 100,
            ..WorkQueueConfig::default()
        })
        .unwrap();
        let head = mixed
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(1), Priority::P1, 0).with_estimate(100_001),
            )
            .unwrap();
        mixed
            .enqueue(
                0,
                JobSpec::new(LANE_B, ScopeId(2), Priority::P3, 0).with_estimate(1_000),
            )
            .unwrap();
        let tight = BudgetWindow::new(
            150_000,
            0,
            CallbackRole::Tick,
            BudgetPolicy::new(30_000, 20_000),
        );
        assert_eq!(mixed.next_due(0, &tight), None);
        assert_eq!(mixed.stats().budget_denials, 1);
        assert_eq!(mixed.ready_len(), 2);
        let mut wide = BudgetWindow::new(
            200_000,
            1,
            CallbackRole::Tick,
            BudgetPolicy::new(30_000, 20_000),
        );
        let first = dispatch_done(&mut mixed, &mut wide, 1).unwrap();
        assert_eq!(first.id, head.id);
        let second = dispatch_done(&mut mixed, &mut wide, 1).unwrap();
        assert_eq!(second.priority, Priority::P3);
        assert_eq!(mixed.ready_len(), 0);
        assert_queue_invariants(&mixed);

        // Zero-estimate jobs still need a non-empty planning envelope.
        let mut zero = WorkQueue::new(WorkQueueConfig {
            aging_interval: 10_000,
            max_dispatches_per_frame: 10,
            ..WorkQueueConfig::default()
        })
        .unwrap();
        zero.enqueue(
            0,
            JobSpec::new(LANE_A, ScopeId(1), Priority::P2, 0).with_estimate(0),
        )
        .unwrap();
        let empty = BudgetWindow::new(
            50_000,
            0,
            CallbackRole::Tick,
            BudgetPolicy::new(30_000, 20_000),
        );
        assert_eq!(zero.next_due(0, &empty), None);
        assert_eq!(zero.stats().budget_denials, 1);
        let mut roomy = BudgetWindow::new(
            100_000,
            1,
            CallbackRole::Tick,
            BudgetPolicy::new(30_000, 20_000),
        );
        assert!(dispatch_done(&mut zero, &mut roomy, 1).is_some());
        assert_queue_invariants(&zero);
    }

    #[test]
    fn frame_work_unit_limit_bounds_legal_transactions_per_frame() {
        let config = WorkQueueConfig {
            max_dispatches_per_frame: 100,
            max_work_units_per_frame: 100,
            aging_interval: 10_000,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        for index in 0..20u32 {
            let lane = LaneId((index % 3) as u16 + 1);
            queue
                .enqueue(
                    0,
                    JobSpec::new(lane, ScopeId(index as u64), Priority::P1, 0)
                        .with_estimate(10)
                        .with_work_units(10),
                )
                .unwrap();
        }
        let mut window = wide_window(500_000, 0);
        let mut frame0 = 0usize;
        while let Some(job) = dispatch_done(&mut queue, &mut window, 0) {
            assert_eq!(job.work_units, 10);
            frame0 += 1;
        }
        assert_eq!(frame0, 10);
        assert_eq!(queue.frame_work_units(), 100);
        assert_eq!(queue.stats().work_quota_hits, 1);
        assert_eq!(queue.ready_len(), 10);
        assert!(!window.has_violation());
        assert!(window.remaining() >= 50_000);

        let mut window = wide_window(500_000, 1);
        let mut frame1 = 0usize;
        while dispatch_done(&mut queue, &mut window, 1).is_some() {
            frame1 += 1;
        }
        assert_eq!(frame1, 10);
        assert_eq!(queue.frame_work_units(), 100);
        assert_eq!(queue.stats().work_quota_hits, 1);
        assert_eq!(queue.active_len(), 0);
        assert_eq!(queue.stats().completed, 20);

        // One oversized first job still gets its turn, then the frame quota
        // blocks further dispatches instead of deadlocking that job forever.
        let mut limited = WorkQueue::new(WorkQueueConfig {
            max_dispatches_per_frame: 100,
            max_work_units_per_frame: 100,
            aging_interval: 10_000,
            ..WorkQueueConfig::default()
        })
        .unwrap();
        let big = limited
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(1), Priority::P1, 0)
                    .with_estimate(10)
                    .with_work_units(150),
            )
            .unwrap();
        let small = limited
            .enqueue(
                0,
                JobSpec::new(LANE_B, ScopeId(2), Priority::P1, 0)
                    .with_estimate(10)
                    .with_work_units(1),
            )
            .unwrap();
        let mut window = wide_window(500_000, 0);
        let first = dispatch_done(&mut limited, &mut window, 0).unwrap();
        assert_eq!(first.id, big.id);
        assert_eq!(limited.frame_work_units(), 150);
        assert_eq!(limited.next_due(0, &window), None);
        let mut window = wide_window(500_000, 1);
        let second = dispatch_done(&mut limited, &mut window, 1).unwrap();
        assert_eq!(second.id, small.id);
        assert_eq!(limited.active_len(), 0);

        // The limit can be relaxed or disabled dynamically by the host tick.
        let mut dynamic = WorkQueue::new(WorkQueueConfig {
            max_dispatches_per_frame: 100,
            aging_interval: 10_000,
            ..WorkQueueConfig::default()
        })
        .unwrap();
        for index in 0..4u32 {
            dynamic
                .enqueue(
                    0,
                    JobSpec::new(
                        LaneId(index as u16 + 1),
                        ScopeId(index as u64),
                        Priority::P2,
                        0,
                    )
                    .with_estimate(10)
                    .with_work_units(10),
                )
                .unwrap();
        }
        dynamic.set_frame_work_limit(15);
        let mut window = wide_window(500_000, 0);
        assert!(dispatch_done(&mut dynamic, &mut window, 0).is_some());
        assert_eq!(dynamic.next_due(0, &window), None);
        dynamic.set_frame_work_limit(0);
        let rest = dispatch_done(&mut dynamic, &mut window, 0).unwrap();
        assert_eq!(rest.work_units, 10);
        assert_queue_invariants(&dynamic);
    }

    #[test]
    fn event_burst_is_bounded_per_frame_and_respects_priorities() {
        let config = WorkQueueConfig {
            max_jobs: 6000,
            max_lanes: 16,
            lane_quota: 1,
            aging_interval: 1000,
            max_dispatches_per_frame: 32,
            max_stale_cleanup_per_poll: 16,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        let mut p0_left = 5000usize;
        for index in 0..5000usize {
            let lane = LaneId((index % 8) as u16 + 1);
            queue
                .enqueue(
                    0,
                    JobSpec::new(lane, ScopeId((index % 120) as u64), Priority::P0, 0)
                        .with_estimate(10),
                )
                .unwrap();
        }
        for index in 0..300usize {
            let priority = Priority::from_index(1 + index % 3).unwrap();
            queue
                .enqueue(
                    0,
                    JobSpec::new(
                        LaneId((index % 8) as u16 + 1),
                        ScopeId((index % 120) as u64),
                        priority,
                        0,
                    )
                    .with_estimate(10),
                )
                .unwrap();
        }
        let total = 5300usize;
        let mut completed = 0usize;
        let mut frames = 0usize;
        for frame in 0..170u64 {
            let mut window = BudgetWindow::new(
                1_000_000_000,
                frame,
                CallbackRole::Tick,
                BudgetPolicy::unreserved(),
            );
            let mut in_frame = 0usize;
            while let Some(job) = dispatch_done(&mut queue, &mut window, frame) {
                in_frame += 1;
                assert!(in_frame <= 32);
                if p0_left > 0 {
                    assert_eq!(job.priority, Priority::P0);
                    p0_left -= 1;
                }
            }
            assert!(in_frame <= 32);
            completed += in_frame;
            frames += 1;
            if completed == total {
                break;
            }
            assert!(frames < 170);
            assert_queue_invariants(&queue);
        }
        assert_eq!(completed, total);
        assert_eq!(p0_left, 0);
        assert_eq!(frames, 166);
        assert_eq!(queue.active_len(), 0);
        assert_eq!(queue.stats().dispatches, [5000, 100, 100, 100]);
        assert!(queue.stats().dispatch_cap_hits > 0);
        assert_eq!(queue.stats().completed, total as u64);
        assert_queue_invariants(&queue);
    }

    #[test]
    fn twenty_thousand_jobs_progress_deterministically_under_variable_budget() {
        let config = WorkQueueConfig {
            max_jobs: 32_768,
            max_lanes: 128,
            lane_quota: 4,
            aging_interval: 30,
            max_stale_cleanup_per_poll: 16,
            max_dispatches_per_frame: 4096,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        let total = 20_000usize;
        let mut inserted_by_priority = [0usize; 4];
        for index in 0..total {
            let priority = match index % 20 {
                0 => Priority::P0,
                1..=5 => Priority::P1,
                6..=11 => Priority::P2,
                _ => Priority::P3,
            };
            inserted_by_priority[priority.index()] += 1;
            let lane = LaneId((index * 13 % 64) as u16 + 1);
            let scope = ScopeId((index * 7 % 120) as u64 + 1);
            let due = (index * 37 % 60) as u64;
            let estimate = 500 + (index % 7) as u64 * 300;
            let work_units = 1 + (index % 8) as u32;
            let cursor = WorkCursor::new((index % 5) as u32, index as u32, index as u64);
            let spec = JobSpec::new(lane, scope, priority, due)
                .with_epoch(0)
                .with_version(1)
                .with_cursor(cursor)
                .with_estimate(estimate)
                .with_work_units(work_units);
            let job = queue.enqueue(0, spec).unwrap();
            assert_eq!(job.seq, index as u64);
        }
        assert_eq!(queue.ready_len(), total);
        let mut completed = 0usize;
        let mut frame = 0u64;
        let mut last_frame_by_priority = [0u64; 4];
        let mut min_budget_progress = 0usize;
        while queue.ready_len() > 0 {
            let budget = match frame % 4 {
                0 => 500_000u64,
                1 => 100_000,
                2 => 250_000,
                _ => 500_000,
            };
            let mut window = BudgetWindow::new(
                budget,
                frame,
                CallbackRole::Tick,
                BudgetPolicy::new(30_000, 20_000),
            );
            let mut in_frame = 0usize;
            while let Some(job) = dispatch_done(&mut queue, &mut window, frame) {
                in_frame += 1;
                completed += 1;
                last_frame_by_priority[job.priority.index()] = frame;
                assert!(job.estimate >= 500);
                assert!(window.remaining() >= 50_000);
                assert!(!window.has_violation());
                assert!(in_frame <= config.max_dispatches_per_frame as usize);
            }
            assert!(!window.has_violation());
            assert!(window.remaining() >= 50_000);
            assert!(in_frame > 0, "frame {frame} must make bounded progress");
            if budget == 100_000 {
                min_budget_progress = min_budget_progress.max(in_frame);
                assert!(in_frame <= 100);
            }
            frame += 1;
            assert!(frame < 400, "20k jobs must finish in bounded frames");
            if frame % 20 == 0 {
                assert_queue_invariants(&queue);
            }
        }
        assert_eq!(completed, total);
        assert_eq!(queue.active_len(), 0);
        assert_eq!(queue.ready_len(), 0);
        assert_eq!(queue.stats().completed, total as u64);
        assert_eq!(
            queue.stats().dispatches,
            inserted_by_priority.map(|n| n as u64)
        );
        assert!(last_frame_by_priority[0] < last_frame_by_priority[3]);
        assert!(min_budget_progress > 0);
        assert!(frame < 400);
        assert_eq!(queue.purge_stale(64).stale_dropped, 0);
        assert_queue_invariants(&queue);
    }

    #[test]
    fn deterministic_replay_produces_identical_decisions_and_stats() {
        fn run() -> (Vec<(u64, u64, u8, u16, u64, u64, u64, u64)>, WorkQueueStats) {
            let config = WorkQueueConfig {
                max_jobs: 256,
                max_lanes: 16,
                max_scopes: 16,
                lane_quota: 2,
                aging_interval: 7,
                aging_floor: Priority::P1,
                max_stale_cleanup_per_poll: 3,
                max_dispatches_per_frame: 6,
                ..WorkQueueConfig::default()
            };
            let mut queue = WorkQueue::new(config).unwrap();
            let mut trace = Vec::new();
            for frame in 0..25u64 {
                if frame == 9 || frame == 18 {
                    queue.advance_epoch().unwrap();
                }
                if frame == 12 {
                    queue.invalidate_scope(ScopeId(3), 3).unwrap();
                }
                for i in 0..6u64 {
                    let priority = Priority::from_index(((frame + i) % 4) as usize).unwrap();
                    let lane = LaneId(((frame + i * 2) % 5) as u16 + 1);
                    let scope = ScopeId((frame * 3 + i) % 8);
                    let due = frame + (i % 3);
                    let deadline = Some(due + 5 + (i % 2));
                    let estimate = 100 + (i * 37 % 5) * 50;
                    let spec = JobSpec::new(lane, scope, priority, due)
                        .with_epoch(queue.epoch())
                        .with_version(frame / 5)
                        .with_deadline(deadline)
                        .with_cursor(WorkCursor::new(i as u32, frame as u32, (frame + i) * 11))
                        .with_estimate(estimate)
                        .with_work_units(1 + (i % 4) as u32);
                    let _ = queue.enqueue(frame, spec);
                }
                let budget = match frame % 3 {
                    0 => 500_000u64,
                    1 => 100_000,
                    _ => 250_000,
                };
                let mut window = BudgetWindow::new(
                    budget,
                    frame,
                    CallbackRole::Tick,
                    BudgetPolicy::new(30_000, 20_000).with_planning_ceiling(300_000),
                );
                let mut safety = 0usize;
                while let Some(job) = queue.next_due(frame, &window) {
                    assert!(!window.has_violation());
                    charge_step(&mut window, job.estimate);
                    assert!(!window.has_violation());
                    trace.push((
                        frame,
                        job.seq,
                        job.priority.rank(),
                        job.lane.0,
                        job.scope.0,
                        job.due,
                        job.cursor.token,
                        job.age,
                    ));
                    let outcome = (frame + job.seq) % 5;
                    let status = match outcome {
                        0 => queue
                            .finish_step(job.id, StepResult::Done, None, frame)
                            .unwrap(),
                        1 | 2 => queue
                            .finish_step(
                                job.id,
                                StepResult::Progress(WorkCursor::new(
                                    job.cursor.phase,
                                    job.cursor.offset + 1,
                                    job.cursor.token + 1,
                                )),
                                Some(JobResume::new(frame + 1 + (job.seq % 2), job.estimate, 2)),
                                frame,
                            )
                            .unwrap(),
                        3 => queue
                            .finish_step(job.id, StepResult::WaitingFacts, None, frame)
                            .unwrap(),
                        _ => queue
                            .finish_step(
                                job.id,
                                StepResult::Backpressure,
                                Some(JobResume::new(frame + 2, job.estimate, 1)),
                                frame,
                            )
                            .unwrap(),
                    };
                    assert!(matches!(
                        status,
                        FinishStatus::Completed
                            | FinishStatus::Requeued
                            | FinishStatus::Parked
                            | FinishStatus::Retried
                    ));
                    safety += 1;
                    assert!(safety <= 20, "bounded dispatch per frame");
                }
                let _ = queue.wake_scope(ScopeId(frame % 8), frame, 2);
                if frame % 5 == 0 {
                    let report = queue.purge_stale(2);
                    assert!(report.operations <= 2);
                }
                assert_queue_invariants(&queue);
            }
            (trace, *queue.stats())
        }
        let (trace_a, stats_a) = run();
        let (trace_b, stats_b) = run();
        assert!(!trace_a.is_empty());
        assert_eq!(trace_a, trace_b);
        assert_eq!(stats_a, stats_b);
        assert!(stats_a.completed > 0);
        assert!(stats_a.requeued > 0);
        assert!(stats_a.retried > 0);
        assert!(stats_a.woken > 0);
        assert!(stats_a.stale_dropped > 0);
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn range(&mut self, upper: u64) -> u64 {
            if upper == 0 { 0 } else { self.next() % upper }
        }
    }

    fn run_random_stress(seed: u64) -> (Vec<(u64, u64, u8, u16, u64, u64, u64)>, WorkQueueStats) {
        let config = WorkQueueConfig {
            max_jobs: 400,
            max_lanes: 16,
            max_scopes: 32,
            lane_quota: 3,
            aging_interval: 11,
            aging_floor: Priority::P1,
            max_stale_cleanup_per_poll: 6,
            max_dispatches_per_frame: 120,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        let mut rng = Rng(seed);
        let mut seen = Vec::new();
        let mut trace = Vec::new();
        for frame in 0..180u64 {
            if frame % 43 == 42 {
                queue.advance_epoch().unwrap();
            }
            let scope = ScopeId(rng.range(16));
            let version = 1 + rng.range(6);
            let _ = queue.invalidate_scope(scope, version);
            let new_jobs = rng.range(200);
            for _ in 0..new_jobs {
                let lane = LaneId(rng.range(16) as u16);
                let scope = ScopeId(rng.range(16));
                let priority = Priority::from_index(rng.range(4) as usize).unwrap();
                let due = frame + rng.range(4);
                let deadline = if rng.range(3) == 0 {
                    Some(due + rng.range(10))
                } else {
                    None
                };
                let estimate = 500 + rng.range(4000);
                let spec = JobSpec::new(lane, scope, priority, due)
                    .with_epoch(queue.epoch())
                    .with_version(rng.range(8))
                    .with_deadline(deadline)
                    .with_cursor(WorkCursor::new(
                        rng.range(16) as u32,
                        rng.range(10_000) as u32,
                        rng.next(),
                    ))
                    .with_estimate(estimate)
                    .with_work_units(1 + rng.range(4) as u32);
                match queue.enqueue(frame, spec) {
                    Ok(job) => seen.push(job.id),
                    Err(
                        QueueError::CapacityExceeded { .. }
                        | QueueError::LaneCapacityExceeded { .. }
                        | QueueError::StaleEpoch { .. }
                        | QueueError::StaleVersion { .. },
                    ) => {}
                    Err(other) => panic!("unexpected enqueue error: {other:?}"),
                }
            }
            let budget = match frame % 3 {
                0 => 500_000u64,
                1 => 100_000,
                _ => 250_000,
            };
            let mut window = BudgetWindow::new(
                budget,
                frame,
                CallbackRole::Tick,
                BudgetPolicy::new(20_000, 15_000).with_planning_ceiling(350_000),
            );
            let mut in_frame = 0usize;
            let mut safety = 0usize;
            while let Some(job) = queue.next_due(frame, &window) {
                assert!(queue.accepts(job.epoch, job.version, job.scope));
                assert_eq!(job.epoch, queue.epoch());
                charge_step(&mut window, job.estimate);
                assert!(!window.has_violation());
                assert!(window.remaining() >= 35_000);
                trace.push((
                    frame,
                    job.seq,
                    job.priority.rank(),
                    job.lane.0,
                    job.scope.0,
                    job.cursor.token,
                    job.age,
                ));
                in_frame += 1;
                assert!(in_frame <= config.max_dispatches_per_frame as usize);
                let outcome = rng.range(10);
                let status = match outcome {
                    0..=4 => queue
                        .finish_step(job.id, StepResult::Done, None, frame)
                        .unwrap(),
                    5..=6 => queue
                        .finish_step(
                            job.id,
                            StepResult::Progress(WorkCursor::new(
                                job.cursor.phase,
                                job.cursor.offset + 1,
                                job.cursor.token + 1,
                            )),
                            Some(JobResume::new(
                                frame + rng.range(3),
                                500 + rng.range(3000),
                                1 + rng.range(4) as u32,
                            )),
                            frame,
                        )
                        .unwrap(),
                    7 => queue
                        .finish_step(job.id, StepResult::WaitingFacts, None, frame)
                        .unwrap(),
                    8 => queue
                        .finish_step(
                            job.id,
                            StepResult::Backpressure,
                            Some(JobResume::new(
                                frame + 1 + rng.range(2),
                                job.estimate,
                                job.work_units,
                            )),
                            frame,
                        )
                        .unwrap(),
                    _ => queue
                        .finish_step(job.id, StepResult::Cancelled, None, frame)
                        .unwrap(),
                };
                assert!(matches!(
                    status,
                    FinishStatus::Completed
                        | FinishStatus::Requeued
                        | FinishStatus::Parked
                        | FinishStatus::Retried
                        | FinishStatus::Cancelled
                ));
                safety += 1;
                assert!(safety <= 130, "dispatch loop must be bounded");
            }
            if !seen.is_empty() {
                let pick = rng.range(seen.len() as u64) as usize;
                let id = seen[pick];
                let _ = queue.cancel(id);
            }
            let scope = ScopeId(rng.range(16));
            let report = queue.wake_scope(scope, frame, 3);
            assert!(report.woken <= 3);
            assert!(report.stale_dropped <= 3);
            if frame % 3 == 0 {
                let report = queue.purge_stale(5);
                assert!(report.operations <= 5);
                assert!(report.stale_dropped <= report.operations);
            }
            assert_queue_invariants(&queue);
            assert!(queue.stats().active_jobs <= config.max_jobs);
        }
        let _ = queue.purge_stale(10_000);
        assert_queue_invariants(&queue);
        (trace, *queue.stats())
    }

    #[test]
    fn random_stress_is_bounded_deterministic_and_invariant_preserving() {
        let seed = 0x9E37_79B9_7F4A_7C15u64;
        let (trace_a, stats_a) = run_random_stress(seed);
        let (trace_b, stats_b) = run_random_stress(seed);
        assert!(!trace_a.is_empty());
        assert_eq!(trace_a, trace_b);
        assert_eq!(stats_a, stats_b);
        assert!(stats_a.completed > 0);
        assert!(stats_a.requeued > 0);
        assert!(stats_a.retried > 0);
        assert!(stats_a.woken > 0);
        assert!(stats_a.cancelled > 0);
        assert!(stats_a.stale_dropped > 0);
        assert!(stats_a.budget_denials > 0);
        assert!(stats_a.epoch > 0);
    }

    #[test]
    fn set_job_estimate_gates_claim_and_stale_claim_is_reclaimed() {
        let config = WorkQueueConfig {
            aging_interval: 10_000,
            max_dispatches_per_frame: 100,
            ..WorkQueueConfig::default()
        };
        let mut queue = WorkQueue::new(config).unwrap();
        let job = queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(1), Priority::P1, 0).with_estimate(1_000),
            )
            .unwrap();
        // 60k budget with 50k reserves leaves a 10k planning envelope.
        let mut window = wide_window(60_000, 0);
        queue.set_job_estimate(job.id, 50_000, 10).unwrap();
        assert_eq!(queue.job(job.id).unwrap().estimate, 50_000);
        assert_eq!(queue.job(job.id).unwrap().work_units, 10);
        assert!(queue.claim_due(job.id, 0, &window).is_none());
        assert_eq!(queue.stats().budget_denials, 1);
        assert_eq!(queue.job(job.id).unwrap().estimate, 50_000);
        queue.set_job_estimate(job.id, 5_000, 10).unwrap();
        let claimed = queue.claim_due(job.id, 0, &window).unwrap();
        assert_eq!(claimed.estimate, 5_000);
        charge_step(&mut window, claimed.estimate);
        assert_eq!(
            queue.set_job_estimate(job.id, 6_000, 1),
            Err(QueueError::JobNotReady(job.id))
        );
        assert_eq!(
            queue
                .finish_step(job.id, StepResult::Done, None, 0)
                .unwrap(),
            FinishStatus::Completed
        );
        assert_eq!(
            queue.set_job_estimate(job.id, 1, 1),
            Err(QueueError::JobNotFound(job.id))
        );
        assert_queue_invariants(&queue);

        // Stale direct claims are reclaimed and counted, never left blocking.
        let mut queue = WorkQueue::new(WorkQueueConfig {
            aging_interval: 10_000,
            max_dispatches_per_frame: 100,
            ..WorkQueueConfig::default()
        })
        .unwrap();
        let stale = queue
            .enqueue(
                0,
                JobSpec::new(LANE_A, ScopeId(7), Priority::P0, 0).with_estimate(10),
            )
            .unwrap();
        queue.invalidate_scope(ScopeId(7), 3).unwrap();
        let window = wide_window(500_000, 0);
        assert!(queue.claim_due(stale.id, 0, &window).is_none());
        assert_eq!(queue.stats().stale_dropped, 1);
        assert_eq!(queue.stats().active_jobs, 0);
        assert!(queue.job(stale.id).is_none());
        assert_queue_invariants(&queue);
    }
}
