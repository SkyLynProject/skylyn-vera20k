//! Adapter-side frame scheduler bridge for shared host tick.
//!
//! `FrameScheduler` owns the pure-Rust `WorkQueue` and one `BudgetWindow` per
//! host callback. It reads the real host meter through `HostBudgetMeter`
//! (`client::budget_left`), partitions the callback budget into finish,
//! dispatch and planning reserves proportional to the actual budget, and runs
//! a small fixed set of recurring phase jobs with deterministic seat/frame
//! stagger. Heavy phases are due only every few sim frames; P0 receipt,
//! revocation and safety phases are due every sim frame.
//!
//! The scheduler never invokes host work itself: callers obtain a bounded
//! `FrameSlice` containing the phase, continuation cursor, work-unit
//! allowance and worst-case estimate, execute one bounded slice of existing
//! host logic, and report the `StepResult`, decision count and actual meter
//! cost. `WorkQueue` guarantees the worst-case estimate fits the planning
//! envelope before a slice is handed out, and caps dispatches and work units
//! per sim frame. Fixed phases are recurring: `Done` closes the current cycle
//! and requeues the phase for its next staggered due frame with cursor
//! `START`; `Progress(cursor)` persists the continuation cursor and requeues
//! for the next due frame (or uses an explicit `JobResume` override);
//! `WaitingFacts` parks until `wake_phase`; `Backpressure` retries on a later
//! frame. External per-actor/per-group jobs can be enqueued through
//! `enqueue_work`/`enqueue_job` and share the same fair queue and limits.
//!
//! `host_begin_tick`, `host_next_slice`, `host_finish_slice` and
//! `host_end_callback` expose the scheduler to `shared/host.rs` without
//! changing `Session`/`State`; `HostTickGuard` ends the callback on every
//! early return. All tests use a fake meter and never execute wasm imports.

#![allow(dead_code)]

use super::*;
use skylyn::core::budget::{
    BudgetError, BudgetMeter, BudgetPolicy, BudgetWindow, CallbackRole, StepResult,
};
use skylyn::core::work_queue::{
    FinishStatus, Job, JobId, JobResume, JobSpec, LaneId, Priority, QueueError, ScopeId,
    WakeReport, WorkCursor, WorkQueue, WorkQueueConfig, WorkQueueStats,
};
use std::cell::{Cell, RefCell};
use std::fmt;

/// Default target work units (legal unit transactions) per sim-frame callback.
pub(super) const DEFAULT_WORK_UNITS_TARGET: u64 = 100;
/// Minimum dynamic work-unit target so all P0 phases (10 units total) plus at
/// least one other slice can run under a lower but viable budget.
pub(super) const DEFAULT_MIN_WORK_UNITS_TARGET: u64 = 20;
/// Budget units per dynamically scaled work-unit target unit (500k -> 100).
pub(super) const DEFAULT_WORK_UNITS_BUDGET_DIVISOR: u64 = 5_000;
/// 500k callback -> 30k finish reserve.
pub(super) const DEFAULT_FINISH_RESERVE_PERMILLE: u64 = 60;
/// 500k callback -> 70k dispatch reserve.
pub(super) const DEFAULT_DISPATCH_RESERVE_PERMILLE: u64 = 140;
/// 500k callback -> 400k cumulative planning ceiling.
pub(super) const DEFAULT_PLANNING_CEILING_PERMILLE: u64 = 800;
/// Conservative default per-work-unit cost estimate (host reads/writes + guest
/// decode), calibratable via `FrameSchedulerConfig`.
pub(super) const DEFAULT_UNIT_COST_ESTIMATE: u64 = 2_000;
/// Conservative per-slice fixed overhead estimate.
pub(super) const DEFAULT_BASE_STEP_COST: u64 = 1_000;
/// Default dispatch-count ceiling per sim frame.
pub(super) const DEFAULT_MAX_DISPATCHES_PER_FRAME: u32 = 256;
/// Default stale root cleanup budget per poll.
pub(super) const DEFAULT_MAX_STALE_CLEANUP: u32 = 16;

/// Real adapter budget meter over the SDK host reading.
///
/// Reads `client::budget_left()` once at callback entry. Negative readings are
/// clamped to zero (exhausted callback); the scheduler then runs no slices and
/// records a budget denial without touching reserved envelopes.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct HostBudgetMeter;

impl HostBudgetMeter {
    /// Creates the production meter.
    pub(super) const fn new() -> Self {
        Self
    }
}

impl BudgetMeter for HostBudgetMeter {
    fn budget_left(&self) -> u64 {
        normalize_budget_left(client::budget_left())
    }
}

/// Clamps a raw host budget reading into budget units.
pub(super) fn normalize_budget_left(raw: i32) -> u64 {
    raw.max(0) as u64
}

/// Fixed recurring host phases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub(super) enum Phase {
    /// P0 native dispatch/effect receipts, recovery journals, refunds.
    Receipts = 0,
    /// P0 authority/ownership/manual-hold revocation checks.
    Revocation = 1,
    /// P0 urgent visible-danger / final-safety preparation.
    Safety = 2,
    /// P1 own roster / legal visible projection refresh slice.
    Projection = 3,
    /// P1 economy slice (cash, power, offers, construction planning).
    Economy = 4,
    /// P1 production/delivery slice.
    Production = 5,
    /// P1 active-front combat slice.
    ActiveFront = 6,
    /// P2 specialist/ability/hospital slice.
    Specialist = 7,
    /// P2 group/team assignment slice.
    Group = 8,
    /// P2 service/repair/transport slice.
    Service = 9,
    /// P3 long-term strategy/expansion slice.
    Strategy = 10,
    /// P3 cold-roster/backfill slice.
    Backfill = 11,
    /// P3 background reconcile/match-state cleanup slice.
    Reconcile = 12,
}

impl Phase {
    /// Number of fixed phases.
    pub(super) const COUNT: usize = 13;
    /// All phases in deterministic order.
    pub(super) const ALL: [Self; Self::COUNT] = [
        Self::Receipts,
        Self::Revocation,
        Self::Safety,
        Self::Projection,
        Self::Economy,
        Self::Production,
        Self::ActiveFront,
        Self::Specialist,
        Self::Group,
        Self::Service,
        Self::Strategy,
        Self::Backfill,
        Self::Reconcile,
    ];

    /// Dense index for metric arrays.
    pub(super) const fn index(self) -> usize {
        self as usize
    }

    /// Stable lane identifier (unique per phase so lane fairness rotates).
    pub(super) const fn lane(self) -> LaneId {
        match self {
            Self::Receipts => LaneId(1),
            Self::Revocation => LaneId(2),
            Self::Safety => LaneId(3),
            Self::Projection => LaneId(10),
            Self::Economy => LaneId(11),
            Self::Production => LaneId(12),
            Self::ActiveFront => LaneId(13),
            Self::Specialist => LaneId(20),
            Self::Group => LaneId(21),
            Self::Service => LaneId(22),
            Self::Strategy => LaneId(30),
            Self::Backfill => LaneId(31),
            Self::Reconcile => LaneId(32),
        }
    }

    /// Scheduling priority bucket for this phase.
    pub(super) const fn priority(self) -> Priority {
        match self {
            Self::Receipts | Self::Revocation | Self::Safety => Priority::P0,
            Self::Projection | Self::Economy | Self::Production | Self::ActiveFront => Priority::P1,
            Self::Specialist | Self::Group | Self::Service => Priority::P2,
            Self::Strategy | Self::Backfill | Self::Reconcile => Priority::P3,
        }
    }

    /// Due period in sim frames. P0 runs every sim frame; heavy thinking
    /// phases run every 2-20 frames so they do not run every tick.
    pub(super) const fn period(self) -> u64 {
        match self {
            Self::Receipts | Self::Revocation | Self::Safety | Self::Projection => 1,
            Self::ActiveFront => 2,
            Self::Economy | Self::Production => 3,
            Self::Group => 4,
            Self::Specialist => 5,
            Self::Service => 6,
            Self::Backfill => 10,
            Self::Strategy => 15,
            Self::Reconcile => 20,
        }
    }

    /// Bounded work-unit (legal unit transaction) allowance for one slice.
    /// Total if every phase were due on one frame is 76 units, below the
    /// default 100-unit sim-frame target; P0 totals 10 units so lower-budget
    /// dynamic targets retain room for P1-P3 fairness.
    pub(super) const fn slice_units(self) -> u32 {
        match self {
            Self::Receipts => 4,
            Self::Revocation => 2,
            Self::Safety => 4,
            Self::Projection => 10,
            Self::Economy => 8,
            Self::Production => 8,
            Self::ActiveFront => 10,
            Self::Specialist => 6,
            Self::Group => 6,
            Self::Service => 4,
            Self::Strategy => 6,
            Self::Backfill => 4,
            Self::Reconcile => 4,
        }
    }

    /// Human-readable phase name for deterministic diagnostics.
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Receipts => "receipts",
            Self::Revocation => "revocation",
            Self::Safety => "safety",
            Self::Projection => "projection",
            Self::Economy => "economy",
            Self::Production => "production",
            Self::ActiveFront => "active_front",
            Self::Specialist => "specialist",
            Self::Group => "group",
            Self::Service => "service",
            Self::Strategy => "strategy",
            Self::Backfill => "backfill",
            Self::Reconcile => "reconcile",
        }
    }

    /// Deterministic seat/phase stagger offset in `0..period`. Stable integer
    /// mixing, never wall clock or random state. P0 (period 1) has offset 0.
    pub(super) fn stagger(self, seat_id: i64) -> u64 {
        let period = self.period();
        if period <= 1 {
            return 0;
        }
        let mut x = (seat_id as u64) ^ ((self as u64) + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        x ^= x >> 30;
        x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x ^= x >> 27;
        x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^= x >> 31;
        x % period
    }

    /// First due frame at or after `frame` aligned with the seat stagger.
    pub(super) fn due_at_or_after(self, frame: u64, seat_id: i64) -> u64 {
        let period = self.period();
        if period <= 1 {
            return frame;
        }
        let offset = self.stagger(seat_id);
        let remainder = frame % period;
        frame.saturating_add((offset + period - remainder) % period)
    }

    /// Next staggered due frame strictly after `frame`.
    pub(super) fn next_due_after(self, frame: u64, seat_id: i64) -> u64 {
        self.due_at_or_after(frame.saturating_add(1), seat_id)
    }

    /// Stable scope token for this phase under `seat_id` (wake/version scope).
    pub(super) const fn scope(self, seat_id: i64) -> ScopeId {
        let phase_bits = (self as u64) + 1;
        ScopeId((phase_bits.wrapping_shl(56)) ^ ((seat_id as u64) & 0x00FF_FFFF_FFFF_FFFF))
    }
}

/// Configuration for `FrameScheduler`. All reserves/ceilings are permille of
/// the actual callback budget so 250k/100k/500k callbacks scale safely.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FrameSchedulerConfig {
    /// Active job capacity (default supports 20,000 dynamic jobs + phases).
    pub(super) max_jobs: usize,
    /// Maximum distinct lanes (default 256; 13 phases + dynamic unit lanes).
    pub(super) max_lanes: usize,
    /// Maximum scope-version invalidation entries.
    pub(super) max_scopes: usize,
    /// Consecutive dispatches per lane within a priority before round-robin.
    pub(super) lane_quota: u16,
    /// Logical frame aging interval for P1-P3 starvation prevention.
    pub(super) aging_interval: u64,
    /// Maximum jobs dispatched per sim frame.
    pub(super) max_dispatches_per_frame: u32,
    /// Target work-unit (legal unit transaction) ceiling per sim frame.
    pub(super) work_units_target: u64,
    /// Budget units per dynamic work-unit target unit; 0 disables scaling.
    pub(super) work_units_budget_divisor: u64,
    /// Floor for the dynamically scaled work-unit target.
    pub(super) min_work_units_target: u64,
    /// Finish reserve in permille of callback budget.
    pub(super) finish_reserve_permille: u64,
    /// Dispatch reserve in permille of callback budget.
    pub(super) dispatch_reserve_permille: u64,
    /// Cumulative planning ceiling in permille of callback budget.
    pub(super) planning_ceiling_permille: u64,
    /// Per-work-unit worst-case estimate (calibrate from profiler).
    pub(super) unit_cost_estimate: u64,
    /// Per-slice fixed overhead estimate.
    pub(super) base_step_cost: u64,
    /// Whether to seed the 13 fixed recurring phase jobs.
    pub(super) seed_fixed_phases: bool,
    /// Production host mode: seed only the heavy Strategy phase eagerly; any
    /// other fixed phase is seeded lazily on its first direct
    /// `next_phase_slice` request. Full tests/default keep all 13 seeded.
    pub(super) seed_strategy_only: bool,
    /// Bound on stale-root cleanup per poll in the underlying queue.
    pub(super) max_stale_cleanup_per_poll: u32,
}

impl Default for FrameSchedulerConfig {
    fn default() -> Self {
        Self {
            max_jobs: 32_768,
            max_lanes: 256,
            max_scopes: 65_536,
            lane_quota: 1,
            aging_interval: 30,
            max_dispatches_per_frame: DEFAULT_MAX_DISPATCHES_PER_FRAME,
            work_units_target: DEFAULT_WORK_UNITS_TARGET,
            work_units_budget_divisor: DEFAULT_WORK_UNITS_BUDGET_DIVISOR,
            min_work_units_target: DEFAULT_MIN_WORK_UNITS_TARGET,
            finish_reserve_permille: DEFAULT_FINISH_RESERVE_PERMILLE,
            dispatch_reserve_permille: DEFAULT_DISPATCH_RESERVE_PERMILLE,
            planning_ceiling_permille: DEFAULT_PLANNING_CEILING_PERMILLE,
            unit_cost_estimate: DEFAULT_UNIT_COST_ESTIMATE,
            base_step_cost: DEFAULT_BASE_STEP_COST,
            seed_fixed_phases: true,
            seed_strategy_only: false,
            max_stale_cleanup_per_poll: DEFAULT_MAX_STALE_CLEANUP,
        }
    }
}

impl FrameSchedulerConfig {
    /// Production host configuration: Strategy is eagerly seeded; other
    /// phases are seeded lazily only when the host explicitly requests them.
    pub(super) fn host_default() -> Self {
        Self {
            seed_strategy_only: true,
            ..Self::default()
        }
    }

    /// Validates configuration and builds the underlying queue config.
    pub(super) fn validate(&self) -> Result<(), FrameSchedulerError> {
        if self.seed_fixed_phases && !self.seed_strategy_only && self.max_jobs < Phase::COUNT {
            return Err(FrameSchedulerError::InvalidConfig(
                "max_jobs must fit all fixed phases",
            ));
        }
        if self.seed_fixed_phases && self.max_jobs == 0 {
            return Err(FrameSchedulerError::InvalidConfig("max_jobs must be > 0"));
        }
        if self.work_units_target == 0 {
            return Err(FrameSchedulerError::InvalidConfig(
                "work_units_target must be > 0",
            ));
        }
        if self
            .finish_reserve_permille
            .saturating_add(self.dispatch_reserve_permille)
            > 1000
        {
            return Err(FrameSchedulerError::InvalidConfig(
                "finish + dispatch reserves must be <= 1000 permille",
            ));
        }
        if self.planning_ceiling_permille > 1000 {
            return Err(FrameSchedulerError::InvalidConfig(
                "planning ceiling must be <= 1000 permille",
            ));
        }
        self.queue_config()
            .validate()
            .map_err(FrameSchedulerError::Queue)
    }

    /// Budget policy for a callback with `remaining` budget units.
    pub(super) fn policy_for(&self, remaining: u64) -> BudgetPolicy {
        let finish = remaining.saturating_mul(self.finish_reserve_permille) / 1000;
        let dispatch = remaining.saturating_mul(self.dispatch_reserve_permille) / 1000;
        let ceiling = remaining.saturating_mul(self.planning_ceiling_permille) / 1000;
        BudgetPolicy::new(finish, dispatch).with_planning_ceiling(ceiling)
    }

    fn queue_config(&self) -> WorkQueueConfig {
        WorkQueueConfig {
            max_jobs: self.max_jobs,
            max_lanes: self.max_lanes,
            max_scopes: self.max_scopes,
            lane_quota: self.lane_quota,
            aging_interval: self.aging_interval,
            aging_floor: Priority::P1,
            max_stale_cleanup_per_poll: self.max_stale_cleanup_per_poll,
            max_dispatches_per_frame: self.max_dispatches_per_frame,
            max_work_units_per_frame: self.work_units_target,
        }
    }
}

/// Errors returned by the frame scheduler bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FrameSchedulerError {
    /// Underlying queue error (capacity/validation/state).
    Queue(QueueError),
    /// Underlying budget error (escrow/reservation).
    Budget(BudgetError),
    /// Invalid scheduler configuration.
    InvalidConfig(&'static str),
    /// A callback is already active; begin/end are strictly nested one at a time.
    CallbackAlreadyActive,
    /// No callback is active.
    NoActiveCallback,
    /// A slice is already in flight; finish it before dispatching another.
    SliceAlreadyActive,
    /// No slice is in flight.
    NoActiveSlice,
    /// External job `Progress` requires explicit resume parameters.
    ResumeRequired(JobId),
}

impl From<QueueError> for FrameSchedulerError {
    fn from(error: QueueError) -> Self {
        Self::Queue(error)
    }
}

impl From<BudgetError> for FrameSchedulerError {
    fn from(error: BudgetError) -> Self {
        Self::Budget(error)
    }
}

impl fmt::Display for FrameSchedulerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Queue(error) => write!(f, "queue error: {error}"),
            Self::Budget(error) => write!(f, "budget error: {error}"),
            Self::InvalidConfig(reason) => write!(f, "invalid frame scheduler config: {reason}"),
            Self::CallbackAlreadyActive => {
                f.write_str("a frame scheduler callback is already active")
            }
            Self::NoActiveCallback => f.write_str("no frame scheduler callback is active"),
            Self::SliceAlreadyActive => f.write_str("a frame scheduler slice is already in flight"),
            Self::NoActiveSlice => f.write_str("no frame scheduler slice is in flight"),
            Self::ResumeRequired(id) => {
                write!(f, "progress result requires resume parameters: {id:?}")
            }
        }
    }
}

impl std::error::Error for FrameSchedulerError {}

/// Per-callback budget summary returned by `begin_callback`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CallbackStart {
    /// Logical callback frame.
    pub(super) frame: u64,
    /// Seat/house id bound to the scheduler.
    pub(super) seat_id: i64,
    /// Host callback role.
    pub(super) role: CallbackRole,
    /// Authoritative meter reading at callback entry.
    pub(super) budget_left: u64,
    /// Effective work-unit limit for this callback (0 for Event/Render/empty).
    pub(super) work_unit_limit: u64,
    /// Planning budget available above reserves/ceiling.
    pub(super) planning_available: u64,
    /// Dispatch envelope available above finish reserve.
    pub(super) dispatch_available: u64,
    /// Finish/safe-return envelope available.
    pub(super) finish_available: u64,
    /// Active queue depth (ready + parked + in-flight) after fixed phase seeding.
    pub(super) queue_depth: usize,
}

/// Bounded slice handed to the host executor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FrameSlice {
    /// Underlying job snapshot (lane, scope, priority, due, version, cursor,
    /// estimate, work_units, age, ...).
    pub(super) job: Job,
    /// Fixed phase, or `None` for an external dynamic job.
    pub(super) phase: Option<Phase>,
    /// Seat bound for this callback.
    pub(super) seat_id: i64,
    /// Logical callback frame.
    pub(super) frame: u64,
}

impl FrameSlice {
    /// Whether this slice belongs to a fixed recurring phase.
    pub(super) const fn is_fixed_phase(&self) -> bool {
        self.phase.is_some()
    }
}

/// Host executor result for one `FrameSlice`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SliceDecision {
    /// Step outcome and continuation cursor.
    pub(super) result: StepResult<WorkCursor>,
    /// Optional explicit resume override (due/estimate/work_units).
    pub(super) resume: Option<JobResume>,
    /// Authoritative decisions/legal unit transactions produced by this slice.
    pub(super) decisions: u64,
    /// Actual metered cost; `None` charges the slice's reserved estimate.
    pub(super) actual_cost: Option<u64>,
}

impl SliceDecision {
    /// Slice progressed with a continuation cursor.
    pub(super) const fn progress(cursor: WorkCursor, decisions: u64) -> Self {
        Self {
            result: StepResult::Progress(cursor),
            resume: None,
            decisions,
            actual_cost: None,
        }
    }

    /// Slice completed its current cycle (fixed phases requeue next cadence).
    pub(super) const fn done(decisions: u64) -> Self {
        Self {
            result: StepResult::Done,
            resume: None,
            decisions,
            actual_cost: None,
        }
    }

    /// Slice parked waiting for facts.
    pub(super) const fn waiting(decisions: u64) -> Self {
        Self {
            result: StepResult::WaitingFacts,
            resume: None,
            decisions,
            actual_cost: None,
        }
    }

    /// Slice cancelled (not committed).
    pub(super) const fn cancelled(decisions: u64) -> Self {
        Self {
            result: StepResult::Cancelled,
            resume: None,
            decisions,
            actual_cost: None,
        }
    }

    /// Slice asks for a later retry with no continuation.
    pub(super) const fn backpressure(decisions: u64) -> Self {
        Self {
            result: StepResult::Backpressure,
            resume: None,
            decisions,
            actual_cost: None,
        }
    }

    /// Adds an explicit resume override.
    pub(super) const fn with_resume(mut self, resume: JobResume) -> Self {
        self.resume = Some(resume);
        self
    }

    /// Records measured actual cost instead of charging the estimate.
    pub(super) const fn with_actual_cost(mut self, actual_cost: u64) -> Self {
        self.actual_cost = Some(actual_cost);
        self
    }
}

/// Metrics for one finished callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CallbackMetrics {
    /// Logical frame.
    pub(super) frame: u64,
    /// Seat/house bound to the callback.
    pub(super) seat_id: i64,
    /// Role of this callback.
    pub(super) role: CallbackRole,
    /// Meter reading at callback entry.
    pub(super) budget_left: u64,
    /// Unspent budget at callback end.
    pub(super) budget_remaining: u64,
    /// Dynamic work-unit limit applied for this callback.
    pub(super) work_unit_limit: u64,
    /// Bounded slices finished in this callback.
    pub(super) slices: u64,
    /// Work units (legal unit transactions) accounted for slices.
    pub(super) processed_units: u64,
    /// Decisions reported by the executor.
    pub(super) decisions: u64,
    /// Budget denials recorded by the queue during this callback.
    pub(super) budget_denials: u64,
    /// Work-quota stops recorded by the queue during this callback.
    pub(super) work_quota_hits: u64,
    /// Dispatch-cap stops recorded by the queue during this callback.
    pub(super) dispatch_cap_hits: u64,
    /// Late dispatches during this callback.
    pub(super) deadline_misses: u64,
    /// Completed jobs during this callback.
    pub(super) completed: u64,
    /// Requeued jobs during this callback.
    pub(super) requeued: u64,
    /// Parked jobs during this callback.
    pub(super) parked: u64,
    /// Retried jobs during this callback.
    pub(super) retried: u64,
    /// Cancelled jobs during this callback.
    pub(super) cancelled: u64,
    /// Stale jobs dropped during this callback.
    pub(super) stale_dropped: u64,
    /// Slices left in flight and auto-requeued at callback end.
    pub(super) unfinished_slices: u64,
    /// Planning spend settled in this callback.
    pub(super) planning_spent: u64,
    /// Dispatch spend recorded through the window in this callback.
    pub(super) dispatch_spent: u64,
    /// Finish spend recorded through the window in this callback.
    pub(super) finish_spent: u64,
    /// Budget accounting violations observed.
    pub(super) violations: u32,
    /// Queue depth after callback end.
    pub(super) queue_depth_after: usize,
    /// Ready jobs after callback end.
    pub(super) ready_after: usize,
    /// Parked jobs after callback end.
    pub(super) parked_after: usize,
}

/// Cumulative scheduler metrics across callbacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct FrameSchedulerMetrics {
    /// Total callbacks begun/finished.
    pub(super) callbacks: u64,
    /// Callbacks by role.
    pub(super) tick_callbacks: u64,
    /// Event callbacks.
    pub(super) event_callbacks: u64,
    /// Render callbacks.
    pub(super) render_callbacks: u64,
    /// Maintenance callbacks.
    pub(super) maintenance_callbacks: u64,
    /// Host tick permits explicitly completed after successful advance.
    pub(super) ticks_completed: u64,
    /// Host tick permits explicitly deferred (budget/survey deferral).
    pub(super) ticks_deferred: u64,
    /// Host tick permits dropped without an explicit complete/defer call.
    pub(super) ticks_abandoned: u64,
    /// Bounded slices finished.
    pub(super) slices: u64,
    /// Work units accounted for finished slices.
    pub(super) processed_units: u64,
    /// Decisions reported by executors.
    pub(super) decisions: u64,
    /// Cumulative queue budget denials.
    pub(super) budget_denials: u64,
    /// Cumulative work-quota stops.
    pub(super) work_quota_hits: u64,
    /// Cumulative dispatch-cap stops.
    pub(super) dispatch_cap_hits: u64,
    /// Cumulative late dispatches.
    pub(super) deadline_misses: u64,
    /// Cumulative completed jobs.
    pub(super) completed: u64,
    /// Cumulative requeued jobs.
    pub(super) requeued: u64,
    /// Cumulative parked jobs.
    pub(super) parked: u64,
    /// Cumulative retried jobs.
    pub(super) retried: u64,
    /// Cumulative cancelled jobs.
    pub(super) cancelled: u64,
    /// Cumulative stale jobs dropped.
    pub(super) stale_dropped: u64,
    /// Cumulative woken parked jobs.
    pub(super) woken: u64,
    /// Cumulative jobs enqueued through scheduler APIs.
    pub(super) enqueued: u64,
    /// Cumulative unfinished slices auto-requeued by callback guards.
    pub(super) unfinished_slices: u64,
    /// Fixed phase seed failures due to capacity (should remain 0).
    pub(super) fixed_phase_enqueue_failures: u64,
    /// Maximum observed active queue depth.
    pub(super) max_queue_depth: usize,
    /// Total meter budget supplied across callbacks.
    pub(super) budget_left_total: u64,
    /// Total unspent budget at callback ends.
    pub(super) budget_remaining_total: u64,
    /// Total planning spend settled.
    pub(super) planning_spent_total: u64,
    /// Total dispatch spend recorded through the window.
    pub(super) dispatch_spent_total: u64,
    /// Total finish spend recorded through the window.
    pub(super) finish_spent_total: u64,
    /// Total budget accounting violations.
    pub(super) budget_violations: u64,
    /// Dispatches per fixed phase.
    pub(super) phase_dispatches: [u64; Phase::COUNT],
    /// Processed work units per fixed phase.
    pub(super) phase_processed_units: [u64; Phase::COUNT],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ActiveSlice {
    job: Job,
    phase: Option<Phase>,
}

#[derive(Debug, Clone, Copy, Default)]
struct CallbackAccounting {
    slices: u64,
    processed_units: u64,
    decisions: u64,
    parked: u64,
    unfinished_slices: u64,
}

/// Adapter-side frame scheduler owning the work queue and current callback
/// budget window.
#[derive(Debug)]
pub(super) struct FrameScheduler {
    seat_id: i64,
    config: FrameSchedulerConfig,
    queue: WorkQueue,
    window: Option<BudgetWindow>,
    callback_role: CallbackRole,
    callback_frame: u64,
    callback_start: Option<CallbackStart>,
    callback_stats_baseline: Option<WorkQueueStats>,
    callback_accounting: CallbackAccounting,
    active: Option<ActiveSlice>,
    fixed_phase_ids: [Option<JobId>; Phase::COUNT],
    fixed_phase_due: [u64; Phase::COUNT],
    fixed_seed_dirty: bool,
    fixed_seed_epoch: u64,
    fixed_seed_seat: i64,
    metrics: FrameSchedulerMetrics,
    metrics_baseline_stats: WorkQueueStats,
    last_callback: Option<CallbackMetrics>,
    last_frame: Option<u64>,
}

impl FrameScheduler {
    /// Creates a scheduler bound to `seat_id` with `config`.
    pub(super) fn new(
        seat_id: i64,
        config: FrameSchedulerConfig,
    ) -> Result<Self, FrameSchedulerError> {
        config.validate()?;
        let queue = WorkQueue::new(config.queue_config())?;
        let metrics_baseline_stats = *queue.stats();
        Ok(Self {
            seat_id,
            config,
            queue,
            window: None,
            callback_role: CallbackRole::Tick,
            callback_frame: 0,
            callback_start: None,
            callback_stats_baseline: None,
            callback_accounting: CallbackAccounting::default(),
            active: None,
            fixed_phase_ids: [None; Phase::COUNT],
            fixed_phase_due: [0; Phase::COUNT],
            fixed_seed_dirty: true,
            fixed_seed_epoch: 0,
            fixed_seed_seat: seat_id,
            metrics: FrameSchedulerMetrics::default(),
            metrics_baseline_stats,
            last_callback: None,
            last_frame: None,
        })
    }

    /// Creates a scheduler with default configuration.
    pub(super) fn with_defaults(seat_id: i64) -> Result<Self, FrameSchedulerError> {
        Self::new(seat_id, FrameSchedulerConfig::default())
    }

    /// Creates a lightweight production host scheduler (Strategy seeded
    /// eagerly, other phases lazily seeded only when explicitly requested).
    pub(super) fn host_default(seat_id: i64) -> Result<Self, FrameSchedulerError> {
        Self::new(seat_id, FrameSchedulerConfig::host_default())
    }

    /// Effective configuration.
    pub(super) const fn config(&self) -> &FrameSchedulerConfig {
        &self.config
    }

    /// Current seat/house id bound to this scheduler.
    pub(super) const fn seat_id(&self) -> i64 {
        self.seat_id
    }

    /// Queue epoch for external job specs.
    pub(super) fn epoch(&self) -> u64 {
        self.queue.epoch()
    }

    /// Last finished callback frame, if any.
    pub(super) const fn last_frame(&self) -> Option<u64> {
        self.last_frame
    }

    /// Cumulative metrics snapshot.
    pub(super) const fn metrics(&self) -> &FrameSchedulerMetrics {
        &self.metrics
    }

    /// Metrics of the most recently finished callback.
    pub(super) const fn last_callback(&self) -> Option<CallbackMetrics> {
        self.last_callback
    }

    /// Underlying queue statistics snapshot.
    pub(super) fn queue_stats(&self) -> WorkQueueStats {
        *self.queue.stats()
    }

    /// Current active queue depth (ready + parked + in-flight).
    pub(super) fn queue_depth(&self) -> usize {
        self.queue.active_len()
    }

    /// Current ready job count.
    pub(super) fn ready_len(&self) -> usize {
        self.queue.ready_len()
    }

    /// Current parked job count.
    pub(super) fn parked_len(&self) -> usize {
        self.queue.parked_len()
    }

    /// Current callback budget window, if a callback is active.
    pub(super) fn window(&self) -> Option<&BudgetWindow> {
        self.window.as_ref()
    }

    /// Mutable access to the callback window for dispatch/finish reserve
    /// accounting (gateway final admission hooks).
    pub(super) fn window_mut(&mut self) -> Option<&mut BudgetWindow> {
        self.window.as_mut()
    }

    /// Worst-case estimate for a slice with `work_units`.
    pub(super) fn estimate_for_units(&self, work_units: u32) -> u64 {
        self.config
            .base_step_cost
            .saturating_add((work_units as u64).saturating_mul(self.config.unit_cost_estimate))
    }

    /// Worst-case estimate for one slice of fixed `phase`.
    pub(super) fn phase_estimate(&self, phase: Phase) -> u64 {
        self.estimate_for_units(phase.slice_units())
    }

    /// Dynamic work-unit limit for a callback role and remaining budget.
    pub(super) fn work_limit_for(&self, role: CallbackRole, remaining: u64) -> u64 {
        if !role.allows_planning() || remaining == 0 {
            return 0;
        }
        let target = self.config.work_units_target;
        if self.config.work_units_budget_divisor == 0 {
            return target;
        }
        let scaled = (remaining / self.config.work_units_budget_divisor)
            .max(self.config.min_work_units_target);
        scaled.min(target)
    }

    /// Enqueues an external job spec (its epoch must equal `self.epoch()`).
    pub(super) fn enqueue_job(&mut self, now: u64, spec: JobSpec) -> Result<Job, QueueError> {
        let job = self.queue.enqueue(now, spec)?;
        self.metrics.enqueued = self.metrics.enqueued.saturating_add(1);
        self.note_queue_depth();
        Ok(job)
    }

    /// Convenience external job enqueue using the current epoch and estimated
    /// cost (`None` derives the conservative estimate from `work_units`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn enqueue_work(
        &mut self,
        now: u64,
        lane: LaneId,
        scope: ScopeId,
        priority: Priority,
        due: u64,
        work_units: u32,
        estimate: Option<u64>,
        version: u64,
    ) -> Result<Job, QueueError> {
        let estimate = estimate.unwrap_or_else(|| self.estimate_for_units(work_units));
        let spec = JobSpec::new(lane, scope, priority, due)
            .with_epoch(self.queue.epoch())
            .with_version(version)
            .with_cursor(WorkCursor::START)
            .with_estimate(estimate)
            .with_work_units(work_units);
        self.enqueue_job(now, spec)
    }

    /// Reads the real host meter and begins a callback window.
    pub(super) fn begin_host_callback(
        &mut self,
        role: CallbackRole,
        frame: u64,
        seat_id: i64,
    ) -> Result<CallbackStart, FrameSchedulerError> {
        let meter = HostBudgetMeter::new();
        self.begin_callback(role, frame, seat_id, &meter)
    }

    /// Begins a callback using any `BudgetMeter` (production host meter or a
    /// fake meter/budget callback in tests). Only one callback may be active.
    pub(super) fn begin_callback<M: BudgetMeter + ?Sized>(
        &mut self,
        role: CallbackRole,
        frame: u64,
        seat_id: i64,
        meter: &M,
    ) -> Result<CallbackStart, FrameSchedulerError> {
        if self.window.is_some() {
            return Err(FrameSchedulerError::CallbackAlreadyActive);
        }
        if self.active.is_some() {
            return Err(FrameSchedulerError::SliceAlreadyActive);
        }
        if seat_id != self.seat_id {
            self.rebind_seat(seat_id)?;
        }
        if self.last_frame.is_some_and(|last| frame < last) {
            self.rewind_to(frame)?;
        }
        let remaining = meter.budget_left();
        let policy = self.config.policy_for(remaining);
        let window = BudgetWindow::new(remaining, frame, role, policy);
        let limit = self.work_limit_for(role, remaining);
        self.queue
            .set_frame_dispatch_limit(self.config.max_dispatches_per_frame);
        self.queue.set_frame_work_limit(limit);
        self.window = Some(window);
        self.callback_role = role;
        self.callback_frame = frame;
        self.callback_accounting = CallbackAccounting::default();
        if self.config.seed_fixed_phases
            && (self.fixed_seed_dirty
                || self.fixed_seed_epoch != self.queue.epoch()
                || self.fixed_seed_seat != self.seat_id)
        {
            self.ensure_fixed_phases(frame);
        }
        self.callback_stats_baseline = Some(*self.queue.stats());
        let start = {
            let window = self
                .window
                .as_ref()
                .ok_or(FrameSchedulerError::NoActiveCallback)?;
            CallbackStart {
                frame,
                seat_id,
                role,
                budget_left: window.start_remaining(),
                work_unit_limit: limit,
                planning_available: window.planning_available(),
                dispatch_available: window.dispatch_available(),
                finish_available: window.finish_available(),
                queue_depth: self.queue.active_len(),
            }
        };
        self.callback_start = Some(start);
        self.metrics.callbacks = self.metrics.callbacks.saturating_add(1);
        match role {
            CallbackRole::Tick => {
                self.metrics.tick_callbacks = self.metrics.tick_callbacks.saturating_add(1)
            }
            CallbackRole::Event => {
                self.metrics.event_callbacks = self.metrics.event_callbacks.saturating_add(1)
            }
            CallbackRole::Render => {
                self.metrics.render_callbacks = self.metrics.render_callbacks.saturating_add(1)
            }
            CallbackRole::Maintenance => {
                self.metrics.maintenance_callbacks =
                    self.metrics.maintenance_callbacks.saturating_add(1)
            }
        }
        Ok(start)
    }

    /// Dispatches the next affordable due slice, or returns `None` when no
    /// slice is eligible, the budget/role denies it, or a frame limit binds.
    /// The worst-case estimate is reserved before returning the slice.
    pub(super) fn next_slice(&mut self) -> Option<FrameSlice> {
        if self.active.is_some() {
            return None;
        }
        let frame = self.callback_frame;
        let job = {
            let window = self.window.as_ref()?;
            self.queue.next_due(frame, window)?
        };
        let phase = self.phase_of_job_id(job.id);
        let begun = {
            let window = self.window.as_mut()?;
            window.begin_planning(job.estimate)
        };
        if begun.is_err() {
            let _ = self.queue.finish_step(
                job.id,
                StepResult::Backpressure,
                Some(JobResume::new(
                    frame.saturating_add(1),
                    job.estimate,
                    job.work_units,
                )),
                frame,
            );
            return None;
        }
        self.active = Some(ActiveSlice { job, phase });
        Some(FrameSlice {
            job,
            phase,
            seat_id: self.seat_id,
            frame,
        })
    }

    /// Cheap production path: dispatches only `phase`'s due fixed job without
    /// scanning or rotating other priorities/lanes. Returns `None` immediately
    /// when the cached due frame is in the future, a previous slice is still
    /// active, or the job is unaffordable/not due. If the phase has not been
    /// seeded yet (host lightweight mode), it is seeded lazily on first call.
    pub(super) fn next_phase_slice(&mut self, phase: Phase) -> Option<FrameSlice> {
        if self.active.is_some() || self.window.is_none() {
            return None;
        }
        let index = phase.index();
        if self.fixed_phase_ids[index].is_none() {
            if !self.config.seed_fixed_phases {
                return None;
            }
            self.seed_phase_if_missing(phase, self.callback_frame);
        }
        let job_id = self.fixed_phase_ids[index]?;
        let frame = self.callback_frame;
        if self.fixed_phase_due[index] > frame {
            return None;
        }
        let job = {
            let window = self.window.as_ref()?;
            self.queue.claim_due(job_id, frame, window)?
        };
        let begun = {
            let window = self.window.as_mut()?;
            window.begin_planning(job.estimate)
        };
        if begun.is_err() {
            let retry_due = frame.saturating_add(1);
            let _ = self.queue.finish_step(
                job.id,
                StepResult::Backpressure,
                Some(JobResume::new(retry_due, job.estimate, job.work_units)),
                frame,
            );
            self.fixed_phase_due[index] = retry_due;
            return None;
        }
        self.active = Some(ActiveSlice {
            job,
            phase: Some(phase),
        });
        Some(FrameSlice {
            job,
            phase: Some(phase),
            seat_id: self.seat_id,
            frame,
        })
    }

    /// Currently in-flight slice, if any.
    pub(super) fn active_slice(&self) -> Option<FrameSlice> {
        let active = self.active?;
        Some(FrameSlice {
            job: active.job,
            phase: active.phase,
            seat_id: self.seat_id,
            frame: self.callback_frame,
        })
    }

    /// Finishes the active slice using automatic fixed-phase resumption.
    /// External `Progress` requires `finish_slice_with_resume`.
    pub(super) fn finish_slice(
        &mut self,
        result: StepResult<WorkCursor>,
        decisions: u64,
        actual_cost: u64,
    ) -> Result<FinishStatus, FrameSchedulerError> {
        self.finish_slice_with_resume(result, None, decisions, actual_cost)
    }

    /// Finishes the active slice charging its reserved estimate.
    pub(super) fn finish_slice_estimate(
        &mut self,
        result: StepResult<WorkCursor>,
        decisions: u64,
    ) -> Result<FinishStatus, FrameSchedulerError> {
        let estimate = self
            .active
            .ok_or(FrameSchedulerError::NoActiveSlice)?
            .job
            .estimate;
        self.finish_slice(result, decisions, estimate)
    }

    /// Finishes the active slice with optional explicit resume parameters.
    ///
    /// Fixed phase behavior:
    /// * `Progress(cursor)` — requeues for the next staggered due frame,
    ///   persisting `cursor`; an explicit resume overrides due/estimate/units.
    /// * `Done` — closes the current cycle, requeues for the next staggered
    ///   due frame with cursor `START`.
    /// * `WaitingFacts` — parks until `wake_phase` for this phase/seat.
    /// * `Backpressure` — retries next frame (or explicit resume).
    /// * `Cancelled` — removes the phase job; it is reseeded next callback.
    ///
    /// External job behavior is the core `WorkQueue` contract; `Progress`
    /// without resume returns `ResumeRequired` and keeps the slice active so
    /// the caller may retry with resume.
    pub(super) fn finish_slice_with_resume(
        &mut self,
        result: StepResult<WorkCursor>,
        resume: Option<JobResume>,
        decisions: u64,
        actual_cost: u64,
    ) -> Result<FinishStatus, FrameSchedulerError> {
        let active = self.active.ok_or(FrameSchedulerError::NoActiveSlice)?;
        let frame = self.callback_frame;
        let seat = self.seat_id;
        let job = active.job;
        let phase = active.phase;
        if phase.is_none() && result.is_progress() && resume.is_none() {
            return Err(FrameSchedulerError::ResumeRequired(job.id));
        }
        {
            let window = self
                .window
                .as_mut()
                .ok_or(FrameSchedulerError::NoActiveCallback)?;
            window.settle_planning(actual_cost)?;
        }
        let (effective_result, effective_resume) = match (phase, result, resume) {
            (Some(phase), StepResult::Done, _) => (
                StepResult::Progress(WorkCursor::START),
                Some(JobResume::new(
                    phase.next_due_after(frame, seat),
                    self.phase_estimate(phase),
                    phase.slice_units(),
                )),
            ),
            (Some(phase), StepResult::Progress(cursor), None) => (
                StepResult::Progress(cursor),
                Some(JobResume::new(
                    phase.next_due_after(frame, seat),
                    self.phase_estimate(phase),
                    phase.slice_units(),
                )),
            ),
            (Some(_), StepResult::Backpressure, None) => (
                StepResult::Backpressure,
                Some(JobResume::new(
                    frame.saturating_add(1),
                    job.estimate,
                    job.work_units,
                )),
            ),
            (_, result, resume) => (result, resume),
        };
        let next_due = effective_resume.map(|resume| resume.due);
        let status = match self
            .queue
            .finish_step(job.id, effective_result, effective_resume, frame)
        {
            Ok(status) => status,
            Err(error) => {
                self.active = None;
                return Err(FrameSchedulerError::Queue(error));
            }
        };
        self.active = None;
        if let Some(phase) = phase {
            let index = phase.index();
            match status {
                FinishStatus::Requeued | FinishStatus::Retried => {
                    if let Some(due) = next_due {
                        self.fixed_phase_due[index] = due;
                    }
                }
                FinishStatus::Parked => {}
                FinishStatus::Completed | FinishStatus::Cancelled | FinishStatus::StaleDropped => {
                    if self.fixed_phase_ids[index] == Some(job.id) {
                        self.fixed_phase_ids[index] = None;
                        self.fixed_phase_due[index] = 0;
                        self.fixed_seed_dirty = true;
                    }
                }
            }
        }
        let units = job.work_units as u64;
        self.callback_accounting.slices = self.callback_accounting.slices.saturating_add(1);
        self.callback_accounting.processed_units = self
            .callback_accounting
            .processed_units
            .saturating_add(units);
        self.callback_accounting.decisions =
            self.callback_accounting.decisions.saturating_add(decisions);
        if status == FinishStatus::Parked {
            self.callback_accounting.parked = self.callback_accounting.parked.saturating_add(1);
            self.metrics.parked = self.metrics.parked.saturating_add(1);
        }
        self.metrics.slices = self.metrics.slices.saturating_add(1);
        self.metrics.processed_units = self.metrics.processed_units.saturating_add(units);
        self.metrics.decisions = self.metrics.decisions.saturating_add(decisions);
        if let Some(phase) = phase {
            let index = phase.index();
            self.metrics.phase_dispatches[index] =
                self.metrics.phase_dispatches[index].saturating_add(1);
            self.metrics.phase_processed_units[index] =
                self.metrics.phase_processed_units[index].saturating_add(units);
        }
        Ok(status)
    }

    /// Records decisions reported outside a slice (diagnostics only).
    pub(super) fn note_decisions(&mut self, decisions: u64) {
        self.callback_accounting.decisions =
            self.callback_accounting.decisions.saturating_add(decisions);
        self.metrics.decisions = self.metrics.decisions.saturating_add(decisions);
    }

    /// Ends the active callback and returns its metrics.
    ///
    /// An unfinished in-flight slice (for example an early return in the host
    /// tick) is safely auto-requeued as `Backpressure` next frame and the
    /// planning escrow is aborted; the job/capacity is never leaked.
    pub(super) fn end_callback(&mut self) -> Result<CallbackMetrics, FrameSchedulerError> {
        if self.window.is_none() {
            return Err(FrameSchedulerError::NoActiveCallback);
        }
        let frame = self.callback_frame;
        let seat_id = self.seat_id;
        let role = self.callback_role;
        if let Some(active) = self.active.take() {
            if let Some(window) = self.window.as_mut() {
                let _ = window.abort_planning();
            }
            let _ = self.queue.finish_step(
                active.job.id,
                StepResult::Backpressure,
                Some(JobResume::new(
                    frame.saturating_add(1),
                    active.job.estimate,
                    active.job.work_units,
                )),
                frame,
            );
            self.callback_accounting.unfinished_slices =
                self.callback_accounting.unfinished_slices.saturating_add(1);
            self.metrics.unfinished_slices = self.metrics.unfinished_slices.saturating_add(1);
        }
        let window = self
            .window
            .take()
            .ok_or(FrameSchedulerError::NoActiveCallback)?;
        let baseline = self.callback_stats_baseline.take().unwrap_or_default();
        let current = *self.queue.stats();
        let delta = |old: u64, new: u64| new.saturating_sub(old);
        let accounting = self.callback_accounting;
        let work_unit_limit = self.callback_start.map_or(0, |start| start.work_unit_limit);
        let metrics = CallbackMetrics {
            frame,
            seat_id,
            role,
            budget_left: window.start_remaining(),
            budget_remaining: window.remaining(),
            work_unit_limit,
            slices: accounting.slices,
            processed_units: accounting.processed_units,
            decisions: accounting.decisions,
            budget_denials: delta(baseline.budget_denials, current.budget_denials),
            work_quota_hits: delta(baseline.work_quota_hits, current.work_quota_hits),
            dispatch_cap_hits: delta(baseline.dispatch_cap_hits, current.dispatch_cap_hits),
            deadline_misses: delta(baseline.deadline_misses, current.deadline_misses),
            completed: delta(baseline.completed, current.completed),
            requeued: delta(baseline.requeued, current.requeued),
            parked: accounting.parked,
            retried: delta(baseline.retried, current.retried),
            cancelled: delta(baseline.cancelled, current.cancelled),
            stale_dropped: delta(baseline.stale_dropped, current.stale_dropped),
            unfinished_slices: accounting.unfinished_slices,
            planning_spent: window.planning_spent(),
            dispatch_spent: window.dispatch_spent(),
            finish_spent: window.finish_spent(),
            violations: window.violations(),
            queue_depth_after: self.queue.active_len(),
            ready_after: self.queue.ready_len(),
            parked_after: self.queue.parked_len(),
        };
        self.metrics.budget_left_total = self
            .metrics
            .budget_left_total
            .saturating_add(metrics.budget_left);
        self.metrics.budget_remaining_total = self
            .metrics
            .budget_remaining_total
            .saturating_add(metrics.budget_remaining);
        self.metrics.planning_spent_total = self
            .metrics
            .planning_spent_total
            .saturating_add(metrics.planning_spent);
        self.metrics.dispatch_spent_total = self
            .metrics
            .dispatch_spent_total
            .saturating_add(metrics.dispatch_spent);
        self.metrics.finish_spent_total = self
            .metrics
            .finish_spent_total
            .saturating_add(metrics.finish_spent);
        self.metrics.budget_violations = self
            .metrics
            .budget_violations
            .saturating_add(metrics.violations as u64);
        self.sync_queue_metrics();
        self.callback_accounting = CallbackAccounting::default();
        self.callback_start = None;
        self.last_frame = Some(frame);
        self.last_callback = Some(metrics);
        Ok(metrics)
    }

    /// Parks/waits a job until `wake_phase` is called for its scope.
    pub(super) fn wake_phase(&mut self, phase: Phase, frame: u64, max_wake: usize) -> WakeReport {
        self.queue
            .wake_scope(phase.scope(self.seat_id), frame, max_wake)
    }

    /// Wakes external jobs parked under `scope`.
    pub(super) fn wake_scope(&mut self, scope: ScopeId, frame: u64, max_wake: usize) -> WakeReport {
        self.queue.wake_scope(scope, frame, max_wake)
    }

    /// Returns the live fixed phase job snapshot, if present.
    pub(super) fn phase_job(&self, phase: Phase) -> Option<Job> {
        let id = self.fixed_phase_ids[phase.index()]?;
        self.queue.job(id)
    }

    /// Returns the persisted continuation cursor for a fixed phase.
    pub(super) fn phase_cursor(&self, phase: Phase) -> Option<WorkCursor> {
        self.phase_job(phase).map(|job| job.cursor)
    }

    /// Invalidates one phase scope to `min_version`, cancels its old job, and
    /// re-enqueues the phase at its next staggered due frame with a fresh
    /// cursor and the new version.
    pub(super) fn invalidate_phase(
        &mut self,
        phase: Phase,
        min_version: u64,
        frame: u64,
    ) -> Result<Job, FrameSchedulerError> {
        let scope = phase.scope(self.seat_id);
        self.queue.invalidate_scope(scope, min_version)?;
        let index = phase.index();
        if let Some(old) = self.fixed_phase_ids[index].take() {
            self.fixed_phase_due[index] = 0;
            let _ = self.queue.cancel(old);
        }
        let version = self.queue.scope_min_version(scope);
        match self.enqueue_phase_job(phase, frame, version) {
            Ok(job) => {
                self.sync_queue_metrics();
                Ok(job)
            }
            Err(error) => {
                self.fixed_seed_dirty = true;
                Err(FrameSchedulerError::Queue(error))
            }
        }
    }

    /// Advances the global epoch barrier, cancels/reseeds fixed phases, and
    /// returns the new epoch. Old external jobs become stale and are never
    /// dispatched; capacity is reclaimed lazily/with bounded purge.
    pub(super) fn bump_epoch(&mut self, frame: u64) -> Result<u64, QueueError> {
        for phase in Phase::ALL {
            let index = phase.index();
            if let Some(id) = self.fixed_phase_ids[index].take() {
                let _ = self.queue.cancel(id);
            }
            self.fixed_phase_due[index] = 0;
        }
        self.fixed_seed_dirty = true;
        let epoch = self.queue.advance_epoch()?;
        let _ = self.queue.purge_stale(64);
        if self.config.seed_fixed_phases {
            self.ensure_fixed_phases(frame);
        }
        self.sync_queue_metrics();
        Ok(epoch)
    }

    /// Records a host tick permit outcome for cumulative metrics.
    pub(super) fn record_permit_outcome(&mut self, outcome: PermitOutcome) {
        match outcome {
            PermitOutcome::Completed => {
                self.metrics.ticks_completed = self.metrics.ticks_completed.saturating_add(1)
            }
            PermitOutcome::Deferred => {
                self.metrics.ticks_deferred = self.metrics.ticks_deferred.saturating_add(1)
            }
            PermitOutcome::Pending | PermitOutcome::Abandoned => {
                self.metrics.ticks_abandoned = self.metrics.ticks_abandoned.saturating_add(1)
            }
        }
    }

    // ---- internals -------------------------------------------------------

    fn note_queue_depth(&mut self) {
        self.metrics.max_queue_depth = self.metrics.max_queue_depth.max(self.queue.active_len());
    }

    fn sync_queue_metrics(&mut self) {
        let current = *self.queue.stats();
        let baseline = self.metrics_baseline_stats;
        self.metrics.budget_denials = self.metrics.budget_denials.saturating_add(
            current
                .budget_denials
                .saturating_sub(baseline.budget_denials),
        );
        self.metrics.work_quota_hits = self.metrics.work_quota_hits.saturating_add(
            current
                .work_quota_hits
                .saturating_sub(baseline.work_quota_hits),
        );
        self.metrics.dispatch_cap_hits = self.metrics.dispatch_cap_hits.saturating_add(
            current
                .dispatch_cap_hits
                .saturating_sub(baseline.dispatch_cap_hits),
        );
        self.metrics.deadline_misses = self.metrics.deadline_misses.saturating_add(
            current
                .deadline_misses
                .saturating_sub(baseline.deadline_misses),
        );
        self.metrics.completed = self
            .metrics
            .completed
            .saturating_add(current.completed.saturating_sub(baseline.completed));
        self.metrics.requeued = self
            .metrics
            .requeued
            .saturating_add(current.requeued.saturating_sub(baseline.requeued));
        self.metrics.retried = self
            .metrics
            .retried
            .saturating_add(current.retried.saturating_sub(baseline.retried));
        self.metrics.woken = self
            .metrics
            .woken
            .saturating_add(current.woken.saturating_sub(baseline.woken));
        self.metrics.cancelled = self
            .metrics
            .cancelled
            .saturating_add(current.cancelled.saturating_sub(baseline.cancelled));
        self.metrics.stale_dropped = self
            .metrics
            .stale_dropped
            .saturating_add(current.stale_dropped.saturating_sub(baseline.stale_dropped));
        self.metrics.max_queue_depth = self.metrics.max_queue_depth.max(self.queue.active_len());
        self.metrics_baseline_stats = current;
    }

    fn rebind_seat(&mut self, seat_id: i64) -> Result<(), FrameSchedulerError> {
        self.sync_queue_metrics();
        self.seat_id = seat_id;
        self.queue = WorkQueue::new(self.config.queue_config())?;
        self.window = None;
        self.active = None;
        self.callback_start = None;
        self.callback_stats_baseline = None;
        self.callback_accounting = CallbackAccounting::default();
        self.fixed_phase_ids = [None; Phase::COUNT];
        self.fixed_phase_due = [0; Phase::COUNT];
        self.fixed_seed_dirty = true;
        self.fixed_seed_epoch = 0;
        self.fixed_seed_seat = seat_id;
        self.last_frame = None;
        self.last_callback = None;
        self.metrics_baseline_stats = *self.queue.stats();
        Ok(())
    }

    fn rewind_to(&mut self, _frame: u64) -> Result<(), FrameSchedulerError> {
        for phase in Phase::ALL {
            let index = phase.index();
            if let Some(id) = self.fixed_phase_ids[index].take() {
                let _ = self.queue.cancel(id);
            }
            self.fixed_phase_due[index] = 0;
        }
        self.fixed_seed_dirty = true;
        self.queue.advance_epoch()?;
        let _ = self.queue.purge_stale(64);
        self.sync_queue_metrics();
        Ok(())
    }

    fn ensure_fixed_phases(&mut self, frame: u64) {
        if !self.config.seed_fixed_phases {
            return;
        }
        let mut failed = false;
        if self.config.seed_strategy_only {
            let phase = Phase::Strategy;
            if self.fixed_phase_ids[phase.index()].is_none() {
                let scope = phase.scope(self.seat_id);
                let version = self.queue.scope_min_version(scope);
                if self.enqueue_phase_job(phase, frame, version).is_err() {
                    failed = true;
                    self.metrics.fixed_phase_enqueue_failures =
                        self.metrics.fixed_phase_enqueue_failures.saturating_add(1);
                }
            }
        } else {
            for phase in Phase::ALL {
                if self.fixed_phase_ids[phase.index()].is_some() {
                    continue;
                }
                let scope = phase.scope(self.seat_id);
                let version = self.queue.scope_min_version(scope);
                if self.enqueue_phase_job(phase, frame, version).is_err() {
                    failed = true;
                    self.metrics.fixed_phase_enqueue_failures =
                        self.metrics.fixed_phase_enqueue_failures.saturating_add(1);
                }
            }
        }
        if !failed {
            self.fixed_seed_dirty = false;
            self.fixed_seed_epoch = self.queue.epoch();
            self.fixed_seed_seat = self.seat_id;
        }
    }

    fn phase_of_job_id(&self, job_id: JobId) -> Option<Phase> {
        for phase in Phase::ALL {
            if self.fixed_phase_ids[phase.index()] == Some(job_id) {
                return Some(phase);
            }
        }
        None
    }

    fn seed_phase_if_missing(&mut self, phase: Phase, frame: u64) {
        let index = phase.index();
        if self.fixed_phase_ids[index].is_some() {
            return;
        }
        let scope = phase.scope(self.seat_id);
        let version = self.queue.scope_min_version(scope);
        if self.enqueue_phase_job(phase, frame, version).is_err() {
            self.metrics.fixed_phase_enqueue_failures =
                self.metrics.fixed_phase_enqueue_failures.saturating_add(1);
        }
    }

    fn enqueue_phase_job(
        &mut self,
        phase: Phase,
        frame: u64,
        version: u64,
    ) -> Result<Job, QueueError> {
        let scope = phase.scope(self.seat_id);
        let due = phase.due_at_or_after(frame, self.seat_id);
        let spec = JobSpec::new(phase.lane(), scope, phase.priority(), due)
            .with_epoch(self.queue.epoch())
            .with_version(version)
            .with_cursor(WorkCursor::START)
            .with_estimate(self.phase_estimate(phase))
            .with_work_units(phase.slice_units());
        let job = self.queue.enqueue(frame, spec)?;
        let index = phase.index();
        self.fixed_phase_ids[index] = Some(job.id);
        self.fixed_phase_due[index] = job.due;
        self.metrics.enqueued = self.metrics.enqueued.saturating_add(1);
        self.note_queue_depth();
        Ok(job)
    }
}

// ---- host.rs thread-local bridge ------------------------------------------

thread_local! {
    static HOST_SCHEDULER: RefCell<Option<FrameScheduler>> = RefCell::new(None);
    static HOST_SESSION: Cell<u64> = const { Cell::new(0) };
}

/// Outcome recorded by a `Permit` returned from `begin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PermitOutcome {
    /// Permit dropped without explicit completion/deferral.
    Pending,
    /// Host completed its advance/write path.
    Completed,
    /// Host deferred due to budget/survey starvation; no writer ran.
    Deferred,
    /// Permit was abandoned and recorded at drop.
    Abandoned,
}

/// RAII host-tick permit returned by `begin`.
///
/// The permit owns the per-callback `BudgetWindow` lifecycle: `begin` opens a
/// real-meter Tick callback, `defer`/`complete` record the host tick outcome,
/// and `Drop` ends the callback (auto-requeueing any unfinished slice).
pub(super) struct Permit {
    frame: u64,
    seat_id: i64,
    #[allow(dead_code)]
    session: u64,
    outcome: Cell<PermitOutcome>,
}

impl Permit {
    /// Marks this tick as explicitly deferred (budget/survey starvation).
    pub(super) fn defer(&self) {
        self.outcome.set(PermitOutcome::Deferred);
    }

    /// Marks this tick as explicitly completed after its write/advance path.
    pub(super) fn complete(&self) {
        self.outcome.set(PermitOutcome::Completed);
    }

    /// Current permit outcome.
    pub(super) fn outcome(&self) -> PermitOutcome {
        self.outcome.get()
    }

    /// Frame of the permit callback.
    pub(super) const fn frame(&self) -> u64 {
        self.frame
    }

    /// Seat bound to the permit callback.
    pub(super) const fn seat_id(&self) -> i64 {
        self.seat_id
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let outcome = match self.outcome.get() {
            PermitOutcome::Pending => PermitOutcome::Abandoned,
            other => other,
        };
        let _ = HOST_SCHEDULER.try_with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(scheduler) = guard.as_mut() {
                    let _ = scheduler.end_callback();
                    scheduler.record_permit_outcome(outcome);
                }
            }
        });
    }
}

/// Host tick entry used by `shared/host.rs::tick`.
///
/// Begins a Tick callback with the real `HostBudgetMeter`, creates the
/// thread-local scheduler with lightweight host configuration on first use, and
/// resets it when the host session id changes (new session/save-load). A seat
/// change is handled by `FrameScheduler::begin_callback` (fresh queue/epoch).
/// Returns `None` only if the scheduler cannot be initialized/opened; the
/// caller should then defer the tick safely.
pub(super) fn begin(seat_id: i64, session: u64, now: u64) -> Option<Permit> {
    HOST_SCHEDULER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let session_changed = HOST_SESSION.get() != session;
        if guard.is_none() || session_changed {
            *guard = Some(FrameScheduler::host_default(seat_id).ok()?);
            HOST_SESSION.set(session);
        }
        let scheduler = guard.as_mut()?;
        if scheduler
            .begin_host_callback(CallbackRole::Tick, now, seat_id)
            .is_err()
        {
            // Recover from any leaked prior permit without skipping the tick.
            let _ = scheduler.end_callback();
            if scheduler
                .begin_host_callback(CallbackRole::Tick, now, seat_id)
                .is_err()
            {
                return None;
            }
        }
        Some(Permit {
            frame: now,
            seat_id,
            session,
            outcome: Cell::new(PermitOutcome::Pending),
        })
    })
}

/// Called by `shared/host.rs::invalidate` when rules/session caches change.
///
/// If a callback is active, advances the queue epoch and reseeds fixed phase
/// jobs in place (keeping the callback window alive). Between callbacks it
/// drops the scheduler so the next tick starts from a clean state.
pub(super) fn invalidate() {
    HOST_SCHEDULER.with(|cell| {
        let Ok(mut guard) = cell.try_borrow_mut() else {
            return;
        };
        let active_frame = guard
            .as_ref()
            .and_then(|scheduler| scheduler.window().map(|_| scheduler.callback_frame));
        match (guard.as_mut(), active_frame) {
            (Some(scheduler), Some(frame)) => {
                let _ = scheduler.bump_epoch(frame);
            }
            _ => {
                *guard = None;
            }
        }
    });
}

/// Guard returned by `host_begin_tick`; ends the callback on every early return.
pub(super) struct HostTickGuard {
    ended: bool,
}

impl Drop for HostTickGuard {
    fn drop(&mut self) {
        if !self.ended {
            self.ended = true;
            let _ = host_end_callback();
        }
    }
}

/// Starts a Tick callback using the real `HostBudgetMeter`, creating the
/// thread-local scheduler with lightweight host configuration on first use
/// (Strategy eagerly seeded; other phases lazily seeded on direct request).
pub(super) fn host_begin_callback(
    frame: u64,
    seat_id: i64,
    role: CallbackRole,
) -> Result<CallbackStart, FrameSchedulerError> {
    HOST_SCHEDULER.with(|cell| {
        let mut guard = cell.borrow_mut();
        if guard.is_none() {
            *guard = Some(FrameScheduler::host_default(seat_id)?);
        }
        let Some(scheduler) = guard.as_mut() else {
            return Err(FrameSchedulerError::NoActiveCallback);
        };
        scheduler.begin_host_callback(role, frame, seat_id)
    })
}

/// Host tick entry hook: starts a Tick callback and returns an RAII guard that
/// ends it on drop (including every early return in `host::tick`).
pub(super) fn host_begin_tick(frame: u64, seat_id: i64) -> Option<HostTickGuard> {
    match host_begin_callback(frame, seat_id, CallbackRole::Tick) {
        Ok(_) => Some(HostTickGuard { ended: false }),
        Err(_) => None,
    }
}

/// Runs specific due phases through `executor`, charging estimated or reported
/// actual cost, and returns the number of slices finished. The executor must
/// not call back into the host scheduler thread-local (borrow is held).
pub(super) fn host_next_slice() -> Option<FrameSlice> {
    HOST_SCHEDULER.with(|cell| {
        cell.borrow_mut()
            .as_mut()
            .and_then(FrameScheduler::next_slice)
    })
}

/// Cheap production path: dispatches only `phase`'s due fixed job directly
/// from its cached fixed-phase handle and lane heap, without scanning other
/// priorities/lanes or draining marker phases. Returns `None` in O(1) when the
/// cached due frame is in the future. In host lightweight mode, a phase not
/// yet seeded is seeded lazily on its first request.
pub(super) fn host_next_phase_slice(phase: Phase) -> Option<FrameSlice> {
    HOST_SCHEDULER
        .try_with(|cell| {
            let mut guard = cell.try_borrow_mut().ok()?;
            guard.as_mut()?.next_phase_slice(phase)
        })
        .ok()
        .flatten()
}

/// Convenience wrapper for the heavy Strategy phase.
pub(super) fn host_next_strategy_slice() -> Option<FrameSlice> {
    host_next_phase_slice(Phase::Strategy)
}

/// Finishes the active host scheduler slice with automatic fixed-phase
/// resumption.
pub(super) fn host_finish_slice(
    result: StepResult<WorkCursor>,
    decisions: u64,
    actual_cost: u64,
) -> Result<FinishStatus, FrameSchedulerError> {
    HOST_SCHEDULER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let scheduler = guard
            .as_mut()
            .ok_or(FrameSchedulerError::NoActiveCallback)?;
        scheduler.finish_slice(result, decisions, actual_cost)
    })
}

/// Finishes the active host scheduler slice with optional explicit resume.
pub(super) fn host_finish_slice_with_resume(
    result: StepResult<WorkCursor>,
    resume: Option<JobResume>,
    decisions: u64,
    actual_cost: u64,
) -> Result<FinishStatus, FrameSchedulerError> {
    HOST_SCHEDULER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let scheduler = guard
            .as_mut()
            .ok_or(FrameSchedulerError::NoActiveCallback)?;
        scheduler.finish_slice_with_resume(result, resume, decisions, actual_cost)
    })
}

/// Ends the active host scheduler callback and returns its metrics.
pub(super) fn host_end_callback() -> Result<CallbackMetrics, FrameSchedulerError> {
    HOST_SCHEDULER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let scheduler = guard
            .as_mut()
            .ok_or(FrameSchedulerError::NoActiveCallback)?;
        scheduler.end_callback()
    })
}

/// Runs all due slices through `executor`, charging estimated or reported
/// actual cost, and returns the number of slices finished. The executor must
/// not call back into the host scheduler thread-local (borrow is held).
pub(super) fn host_run_due_slices<F>(mut executor: F) -> Result<u32, FrameSchedulerError>
where
    F: FnMut(FrameSlice) -> SliceDecision,
{
    HOST_SCHEDULER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let scheduler = guard
            .as_mut()
            .ok_or(FrameSchedulerError::NoActiveCallback)?;
        let cap = scheduler.config.max_dispatches_per_frame.saturating_add(1) as usize;
        let mut finished = 0usize;
        while let Some(slice) = scheduler.next_slice() {
            let decision = executor(slice);
            let actual_cost = decision.actual_cost.unwrap_or(slice.job.estimate);
            scheduler.finish_slice_with_resume(
                decision.result,
                decision.resume,
                decision.decisions,
                actual_cost,
            )?;
            finished += 1;
            if finished >= cap {
                break;
            }
        }
        Ok(finished as u32)
    })
}

/// Dispatch/budget availability for the active callback window.
pub(super) fn host_planning_available() -> Option<u64> {
    HOST_SCHEDULER.with(|cell| {
        cell.borrow()
            .as_ref()
            .and_then(|scheduler| scheduler.window().map(BudgetWindow::planning_available))
    })
}

/// Dispatch envelope currently available for final authority/W15/native
/// dispatch work in the active callback.
pub(super) fn host_dispatch_available() -> Option<u64> {
    HOST_SCHEDULER.with(|cell| {
        cell.borrow()
            .as_ref()
            .and_then(|scheduler| scheduler.window().map(BudgetWindow::dispatch_available))
    })
}

/// Finish/safe-return envelope currently available.
pub(super) fn host_finish_available() -> Option<u64> {
    HOST_SCHEDULER.with(|cell| {
        cell.borrow()
            .as_ref()
            .and_then(|scheduler| scheduler.window().map(BudgetWindow::finish_available))
    })
}

/// Records a dispatch charge against the active callback window's dispatch
/// envelope (dispatch reserve + leftover planning room, never finish reserve).
pub(super) fn host_try_charge_dispatch(amount: u64) -> Result<(), FrameSchedulerError> {
    HOST_SCHEDULER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let scheduler = guard
            .as_mut()
            .ok_or(FrameSchedulerError::NoActiveCallback)?;
        let window = scheduler
            .window_mut()
            .ok_or(FrameSchedulerError::NoActiveCallback)?;
        window
            .try_charge_dispatch(amount)
            .map_err(FrameSchedulerError::Budget)
    })
}

/// Records a finish/bookkeeping charge against the active callback window.
pub(super) fn host_try_charge_finish(amount: u64) -> Result<(), FrameSchedulerError> {
    HOST_SCHEDULER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let scheduler = guard
            .as_mut()
            .ok_or(FrameSchedulerError::NoActiveCallback)?;
        let window = scheduler
            .window_mut()
            .ok_or(FrameSchedulerError::NoActiveCallback)?;
        window
            .try_charge_finish(amount)
            .map_err(FrameSchedulerError::Budget)
    })
}

/// Wakes parked jobs of a fixed phase (call on dirty receipts/revocation/
/// projection/contact facts).
pub(super) fn host_wake_phase(phase: Phase, frame: u64, max_wake: usize) -> Option<WakeReport> {
    HOST_SCHEDULER.with(|cell| {
        let mut guard = cell.borrow_mut();
        guard
            .as_mut()
            .map(|scheduler| scheduler.wake_phase(phase, frame, max_wake))
    })
}

/// Persisted cursor of a fixed phase in the host scheduler.
pub(super) fn host_phase_cursor(phase: Phase) -> Option<WorkCursor> {
    HOST_SCHEDULER.with(|cell| {
        cell.borrow()
            .as_ref()
            .and_then(|scheduler| scheduler.phase_cursor(phase))
    })
}

/// Queue statistics of the host scheduler, if initialized.
pub(super) fn host_queue_stats() -> Option<WorkQueueStats> {
    HOST_SCHEDULER.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|scheduler| scheduler.queue_stats())
    })
}

/// Cumulative metrics snapshot of the host scheduler, if initialized.
pub(super) fn host_metrics() -> Option<FrameSchedulerMetrics> {
    HOST_SCHEDULER.with(|cell| cell.borrow().as_ref().map(|scheduler| *scheduler.metrics()))
}

/// Last callback metrics of the host scheduler, if initialized.
pub(super) fn host_last_callback() -> Option<CallbackMetrics> {
    HOST_SCHEDULER.with(|cell| {
        cell.borrow()
            .as_ref()
            .and_then(|scheduler| scheduler.last_callback())
    })
}

/// Drops the thread-local host scheduler (next tick recreates it fresh).
pub(super) fn host_reset() {
    HOST_SCHEDULER.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell as TestCell;

    struct FakeMeter(u64);
    impl BudgetMeter for FakeMeter {
        fn budget_left(&self) -> u64 {
            self.0
        }
    }

    struct CallbackBudget {
        budget: TestCell<u64>,
    }
    impl CallbackBudget {
        fn new(initial: u64) -> Self {
            Self {
                budget: TestCell::new(initial),
            }
        }
        fn set(&self, value: u64) {
            self.budget.set(value);
        }
    }
    impl BudgetMeter for CallbackBudget {
        fn budget_left(&self) -> u64 {
            self.budget.get()
        }
    }

    fn default_scheduler(seat_id: i64) -> FrameScheduler {
        FrameScheduler::new(seat_id, FrameSchedulerConfig::default()).unwrap()
    }

    fn external_scheduler(seat_id: i64) -> FrameScheduler {
        FrameScheduler::new(
            seat_id,
            FrameSchedulerConfig {
                seed_fixed_phases: false,
                ..FrameSchedulerConfig::default()
            },
        )
        .unwrap()
    }

    #[test]
    fn phase_table_matches_priority_cadence_and_stagger() {
        assert_eq!(Phase::ALL.len(), Phase::COUNT);
        let p0_units: u32 = [Phase::Receipts, Phase::Revocation, Phase::Safety]
            .into_iter()
            .map(Phase::slice_units)
            .sum();
        assert_eq!(p0_units, 10);
        assert_eq!(
            Phase::ALL.into_iter().map(Phase::slice_units).sum::<u32>(),
            76
        );
        for phase in [Phase::Receipts, Phase::Revocation, Phase::Safety] {
            assert_eq!(phase.priority(), Priority::P0);
            assert_eq!(phase.period(), 1);
            assert_eq!(phase.stagger(42), 0);
            for frame in [0u64, 1, 7, 100] {
                assert_eq!(phase.due_at_or_after(frame, 42), frame);
                assert_eq!(phase.next_due_after(frame, 42), frame + 1);
            }
        }
        for phase in [
            Phase::Projection,
            Phase::Economy,
            Phase::Production,
            Phase::ActiveFront,
        ] {
            assert_eq!(phase.priority(), Priority::P1);
        }
        assert_eq!(Phase::Projection.period(), 1);
        for phase in [Phase::Economy, Phase::Production, Phase::ActiveFront] {
            assert!(phase.period() > 1);
        }
        for phase in [Phase::Specialist, Phase::Group, Phase::Service] {
            assert_eq!(phase.priority(), Priority::P2);
            assert!(phase.period() > 1);
        }
        for phase in [Phase::Strategy, Phase::Backfill, Phase::Reconcile] {
            assert_eq!(phase.priority(), Priority::P3);
            assert!(phase.period() > 1);
        }

        let mut lanes = std::collections::BTreeSet::new();
        let mut scopes = std::collections::BTreeSet::new();
        for phase in Phase::ALL {
            assert!(lanes.insert(phase.lane()));
            assert!(scopes.insert(phase.scope(7)));
            assert_ne!(phase.scope(7), phase.scope(8));
            let period = phase.period();
            let offset = phase.stagger(7);
            assert!(offset < period);
            assert_eq!(phase.stagger(7), offset);
            for frame in [0u64, 1, 2, 5, 17, 100] {
                let due = phase.due_at_or_after(frame, 7);
                assert!(due >= frame);
                assert!(due - frame < period);
                assert_eq!(due % period, offset);
                let next = phase.next_due_after(frame, 7);
                assert!(next > frame);
                assert_eq!(next % period, offset);
            }
        }
        assert!(
            Phase::ALL
                .into_iter()
                .any(|phase| phase.stagger(1) != phase.stagger(119)),
            "seat stagger must spread heavy phases across seats"
        );
        assert_eq!(normalize_budget_left(-1), 0);
        assert_eq!(normalize_budget_left(0), 0);
        assert_eq!(normalize_budget_left(500_000), 500_000);
        let _ = HostBudgetMeter::new();
    }

    #[test]
    fn scaled_policy_reserves_work_limit_and_window_access() {
        let cases = [
            (
                500_000u64, 30_000u64, 70_000u64, 400_000u64, 400_000u64, 100u64,
            ),
            (250_000, 15_000, 35_000, 200_000, 200_000, 50),
            (100_000, 6_000, 14_000, 80_000, 80_000, 20),
            (10_000, 600, 1_400, 8_000, 8_000, 20),
            (0, 0, 0, 0, 0, 0),
        ];
        for (frame, (budget, finish, dispatch, ceiling, planning, limit)) in
            cases.into_iter().enumerate()
        {
            let frame = frame as u64;
            let mut scheduler = default_scheduler(7);
            let start = scheduler
                .begin_callback(CallbackRole::Tick, frame, 7, &FakeMeter(budget))
                .unwrap();
            assert_eq!(start.budget_left, budget);
            assert_eq!(start.work_unit_limit, limit);
            let window = scheduler.window().unwrap();
            assert_eq!(window.finish_reserve(), finish);
            assert_eq!(window.dispatch_reserve(), dispatch);
            assert_eq!(window.planning_ceiling(), Some(ceiling));
            assert_eq!(window.planning_available(), planning);
            assert_eq!(window.dispatch_available(), budget.saturating_sub(finish));
            assert_eq!(window.finish_available(), budget);
            if budget == 0 {
                assert!(scheduler.next_slice().is_none());
            }
            let callback = scheduler.end_callback().unwrap();
            assert_eq!(callback.budget_left, budget);
            assert_eq!(callback.work_unit_limit, limit);
            assert_eq!(callback.violations, 0);
            assert!(scheduler.window().is_none());
        }
    }

    #[test]
    fn roles_event_render_maintenance_and_reserve_envelopes() {
        let mut scheduler = default_scheduler(7);

        let event = scheduler
            .begin_callback(CallbackRole::Event, 0, 7, &FakeMeter(500_000))
            .unwrap();
        assert_eq!(event.work_unit_limit, 0);
        assert_eq!(event.planning_available, 0);
        assert_eq!(event.dispatch_available, 470_000);
        assert!(scheduler.next_slice().is_none());
        scheduler
            .window_mut()
            .unwrap()
            .try_charge_dispatch(50_000)
            .unwrap();
        assert!(
            scheduler
                .window_mut()
                .unwrap()
                .try_charge_dispatch(420_001)
                .is_err()
        );
        let event_metrics = scheduler.end_callback().unwrap();
        assert_eq!(event_metrics.dispatch_spent, 50_000);
        assert_eq!(event_metrics.budget_remaining, 450_000);
        assert_eq!(event_metrics.violations, 0);

        let render = scheduler
            .begin_callback(CallbackRole::Render, 1, 7, &FakeMeter(500_000))
            .unwrap();
        assert_eq!(render.work_unit_limit, 0);
        assert_eq!(render.planning_available, 0);
        assert_eq!(render.dispatch_available, 0);
        assert!(scheduler.next_slice().is_none());
        assert!(
            scheduler
                .window_mut()
                .unwrap()
                .try_charge_dispatch(1)
                .is_err()
        );
        scheduler
            .window_mut()
            .unwrap()
            .try_charge_finish(10_000)
            .unwrap();
        let render_metrics = scheduler.end_callback().unwrap();
        assert_eq!(render_metrics.dispatch_spent, 0);
        assert_eq!(render_metrics.finish_spent, 10_000);
        assert_eq!(render_metrics.budget_remaining, 490_000);

        let maintenance = scheduler
            .begin_callback(CallbackRole::Maintenance, 2, 7, &FakeMeter(500_000))
            .unwrap();
        assert_eq!(maintenance.planning_available, 400_000);
        assert_eq!(maintenance.work_unit_limit, 100);
        let slice = scheduler.next_slice().unwrap();
        assert_eq!(slice.phase, Some(Phase::Receipts));
        assert_eq!(
            scheduler
                .finish_slice(
                    StepResult::Progress(WorkCursor::START),
                    1,
                    slice.job.estimate
                )
                .unwrap(),
            FinishStatus::Requeued
        );
        let maintenance_metrics = scheduler.end_callback().unwrap();
        assert_eq!(maintenance_metrics.processed_units, 4);
        assert_eq!(maintenance_metrics.decisions, 1);
        assert_eq!(maintenance_metrics.requeued, 1);

        let tick = scheduler
            .begin_callback(CallbackRole::Tick, 3, 7, &FakeMeter(500_000))
            .unwrap();
        assert_eq!(tick.planning_available, 400_000);
        assert!(scheduler.next_slice().is_some());
        let tick_metrics = scheduler.end_callback().unwrap();
        assert_eq!(tick_metrics.unfinished_slices, 1);
        assert_eq!(tick_metrics.retried, 1);

        let metrics = *scheduler.metrics();
        assert_eq!(metrics.callbacks, 4);
        assert_eq!(metrics.tick_callbacks, 1);
        assert_eq!(metrics.event_callbacks, 1);
        assert_eq!(metrics.render_callbacks, 1);
        assert_eq!(metrics.maintenance_callbacks, 1);
    }

    #[test]
    fn fixed_phase_cadence_runs_p0_every_frame_and_heavy_phases_periodically() {
        const FRAMES: u64 = 60;
        let mut scheduler = default_scheduler(42);
        let meter = FakeMeter(500_000);
        let mut counts = [0u64; Phase::COUNT];
        let mut total_estimates = 0u64;

        for frame in 0..FRAMES {
            let start = scheduler
                .begin_callback(CallbackRole::Tick, frame, 42, &meter)
                .unwrap();
            assert_eq!(start.work_unit_limit, 100);
            assert_eq!(start.queue_depth, Phase::COUNT);
            let mut slices = 0u64;
            let mut units = 0u64;
            let mut seen_phases = Vec::new();
            while let Some(slice) = scheduler.next_slice() {
                let phase = slice.phase.expect("fixed phases enabled");
                assert_eq!(slice.job.lane, phase.lane());
                assert_eq!(slice.job.priority, phase.priority());
                assert_eq!(slice.job.work_units, phase.slice_units());
                counts[phase.index()] += 1;
                seen_phases.push(phase);
                slices += 1;
                units += slice.job.work_units as u64;
                total_estimates += slice.job.estimate;
                let cursor = WorkCursor::new(1, counts[phase.index()] as u32, frame);
                let status = scheduler
                    .finish_slice(StepResult::Progress(cursor), 1, slice.job.estimate)
                    .unwrap();
                assert_eq!(status, FinishStatus::Requeued);
            }
            assert!(slices > 0);
            assert!(units <= 100);
            for phase in [Phase::Receipts, Phase::Revocation, Phase::Safety] {
                assert!(
                    seen_phases.contains(&phase),
                    "frame {frame} missing P0 phase {phase:?}"
                );
            }
            let callback = scheduler.end_callback().unwrap();
            assert_eq!(callback.slices, slices);
            assert_eq!(callback.processed_units, units);
            assert_eq!(callback.decisions, slices);
            assert_eq!(callback.budget_denials, 0);
            assert_eq!(callback.work_quota_hits, 0);
            assert_eq!(callback.violations, 0);
            assert_eq!(callback.completed, 0);
            assert_eq!(callback.requeued, slices);
            assert!(callback.budget_remaining >= 100_000);
            assert_eq!(callback.queue_depth_after, Phase::COUNT);
        }

        for phase in [
            Phase::Receipts,
            Phase::Revocation,
            Phase::Safety,
            Phase::Projection,
        ] {
            assert_eq!(counts[phase.index()], FRAMES, "{phase:?}");
        }
        for phase in [
            Phase::Economy,
            Phase::Production,
            Phase::ActiveFront,
            Phase::Specialist,
            Phase::Group,
            Phase::Service,
            Phase::Strategy,
            Phase::Backfill,
            Phase::Reconcile,
        ] {
            assert!(counts[phase.index()] > 0, "{phase:?} must run");
            assert!(
                counts[phase.index()] < FRAMES,
                "{phase:?} heavy phase must not run every frame"
            );
            assert_eq!(counts[phase.index()], {
                let offset = phase.stagger(42);
                if offset < FRAMES {
                    (FRAMES - 1 - offset) / phase.period() + 1
                } else {
                    0
                }
            });
        }
        let metrics = *scheduler.metrics();
        assert_eq!(metrics.callbacks, FRAMES);
        assert_eq!(metrics.tick_callbacks, FRAMES);
        assert_eq!(metrics.max_queue_depth, Phase::COUNT);
        assert_eq!(metrics.work_quota_hits, 0);
        assert_eq!(metrics.dispatch_cap_hits, 0);
        assert_eq!(metrics.budget_denials, 0);
        assert_eq!(metrics.phase_dispatches, counts);
        let expected_units: u64 = Phase::ALL
            .into_iter()
            .map(|phase| counts[phase.index()] * phase.slice_units() as u64)
            .sum();
        assert_eq!(metrics.processed_units, expected_units);
        assert_eq!(metrics.decisions, counts.iter().copied().sum::<u64>());
        assert_eq!(
            metrics.phase_processed_units.iter().sum::<u64>(),
            expected_units
        );
        assert_eq!(metrics.planning_spent_total, total_estimates);
        assert_eq!(metrics.completed, 0);
        assert_eq!(metrics.unfinished_slices, 0);
    }

    #[test]
    fn continuation_cursor_persists_and_fixed_done_resets_cycle() {
        let mut scheduler = default_scheduler(3);
        let meter = FakeMeter(500_000);
        scheduler
            .begin_callback(CallbackRole::Tick, 0, 3, &meter)
            .unwrap();
        let cursor = WorkCursor::new(2, 17, 88);
        let mut found = false;
        let mut decisions = 0u64;
        while let Some(slice) = scheduler.next_slice() {
            if slice.phase == Some(Phase::Projection) {
                assert_eq!(slice.job.cursor, WorkCursor::START);
                let status = scheduler
                    .finish_slice(StepResult::Progress(cursor), 3, slice.job.estimate)
                    .unwrap();
                assert_eq!(status, FinishStatus::Requeued);
                found = true;
                decisions += 3;
                break;
            }
            let status = scheduler
                .finish_slice(StepResult::Done, 1, slice.job.estimate)
                .unwrap();
            assert_eq!(status, FinishStatus::Requeued);
            decisions += 1;
        }
        assert!(found);
        assert_eq!(scheduler.phase_cursor(Phase::Projection), Some(cursor));
        let stored = scheduler.phase_job(Phase::Projection).unwrap();
        assert_eq!(stored.due, 1);
        let callback = scheduler.end_callback().unwrap();
        assert_eq!(callback.decisions, decisions);
        assert_eq!(callback.parked, 0);

        scheduler
            .begin_callback(CallbackRole::Tick, 1, 3, &meter)
            .unwrap();
        let mut resumed = false;
        while let Some(slice) = scheduler.next_slice() {
            if slice.phase == Some(Phase::Projection) {
                assert_eq!(slice.job.cursor, cursor);
                let status = scheduler
                    .finish_slice(StepResult::Done, 2, slice.job.estimate)
                    .unwrap();
                assert_eq!(status, FinishStatus::Requeued);
                resumed = true;
                break;
            }
            scheduler
                .finish_slice(StepResult::Done, 0, slice.job.estimate)
                .unwrap();
        }
        assert!(resumed);
        assert_eq!(
            scheduler.phase_cursor(Phase::Projection),
            Some(WorkCursor::START)
        );
        assert_eq!(scheduler.phase_job(Phase::Projection).unwrap().due, 2);
        scheduler.end_callback().unwrap();

        scheduler
            .begin_callback(CallbackRole::Tick, 2, 3, &meter)
            .unwrap();
        let mut overridden = false;
        while let Some(slice) = scheduler.next_slice() {
            if slice.phase == Some(Phase::Projection) {
                let explicit = WorkCursor::new(9, 9, 9);
                let status = scheduler
                    .finish_slice_with_resume(
                        StepResult::Progress(explicit),
                        Some(JobResume::new(5, 12_345, 7)),
                        4,
                        slice.job.estimate,
                    )
                    .unwrap();
                assert_eq!(status, FinishStatus::Requeued);
                overridden = true;
                break;
            }
            scheduler
                .finish_slice(StepResult::Done, 0, slice.job.estimate)
                .unwrap();
        }
        assert!(overridden);
        let stored = scheduler.phase_job(Phase::Projection).unwrap();
        assert_eq!(stored.due, 5);
        assert_eq!(stored.estimate, 12_345);
        assert_eq!(stored.work_units, 7);
        assert_eq!(stored.cursor, WorkCursor::new(9, 9, 9));
        scheduler.end_callback().unwrap();

        scheduler
            .begin_callback(CallbackRole::Tick, 3, 3, &meter)
            .unwrap();
        let mut saw_projection = false;
        while let Some(slice) = scheduler.next_slice() {
            if slice.phase == Some(Phase::Projection) {
                saw_projection = true;
            }
            scheduler
                .finish_slice(StepResult::Done, 0, slice.job.estimate)
                .unwrap();
        }
        assert!(
            !saw_projection,
            "explicit resume due=5 must defer to frame 5"
        );
        scheduler.end_callback().unwrap();
    }

    #[test]
    fn fixed_phase_waiting_facts_and_backpressure_are_preserved() {
        let mut scheduler = default_scheduler(3);
        let meter = FakeMeter(500_000);
        scheduler
            .begin_callback(CallbackRole::Tick, 0, 3, &meter)
            .unwrap();
        let mut parked = false;
        while let Some(slice) = scheduler.next_slice() {
            if slice.phase == Some(Phase::Safety) {
                let status = scheduler
                    .finish_slice(StepResult::WaitingFacts, 0, slice.job.estimate)
                    .unwrap();
                assert_eq!(status, FinishStatus::Parked);
                parked = true;
                break;
            }
            scheduler
                .finish_slice(StepResult::Done, 0, slice.job.estimate)
                .unwrap();
        }
        assert!(parked);
        assert_eq!(scheduler.parked_len(), 1);
        let callback = scheduler.end_callback().unwrap();
        assert_eq!(callback.parked, 1);
        assert_eq!(callback.parked_after, 1);

        scheduler
            .begin_callback(CallbackRole::Tick, 1, 3, &meter)
            .unwrap();
        let mut saw_safety = false;
        while let Some(slice) = scheduler.next_slice() {
            if slice.phase == Some(Phase::Safety) {
                saw_safety = true;
            }
            scheduler
                .finish_slice(StepResult::Done, 0, slice.job.estimate)
                .unwrap();
        }
        assert!(!saw_safety, "parked safety job must not dispatch");
        let report = scheduler.wake_phase(Phase::Safety, 1, 1);
        assert_eq!(report.woken, 1);
        assert_eq!(report.remaining, 0);
        let slice = scheduler.next_slice().unwrap();
        assert_eq!(slice.phase, Some(Phase::Safety));
        let status = scheduler
            .finish_slice(StepResult::Backpressure, 0, slice.job.estimate)
            .unwrap();
        assert_eq!(status, FinishStatus::Retried);
        let stored = scheduler.phase_job(Phase::Safety).unwrap();
        assert_eq!(stored.due, 2);
        assert_eq!(stored.cursor, WorkCursor::START);
        scheduler.end_callback().unwrap();

        scheduler
            .begin_callback(CallbackRole::Tick, 2, 3, &meter)
            .unwrap();
        let mut resumed = false;
        while let Some(slice) = scheduler.next_slice() {
            if slice.phase == Some(Phase::Safety) {
                let cursor = WorkCursor::new(7, 1, 2);
                let status = scheduler
                    .finish_slice(StepResult::Progress(cursor), 1, slice.job.estimate)
                    .unwrap();
                assert_eq!(status, FinishStatus::Requeued);
                resumed = true;
                break;
            }
            scheduler
                .finish_slice(StepResult::Done, 0, slice.job.estimate)
                .unwrap();
        }
        assert!(resumed);
        assert_eq!(scheduler.phase_job(Phase::Safety).unwrap().due, 3);
        scheduler.end_callback().unwrap();
    }

    #[test]
    fn external_jobs_support_waiting_progress_backpressure_and_done() {
        let mut scheduler = external_scheduler(2);
        let meter = FakeMeter(500_000);
        let job = scheduler
            .enqueue_work(0, LaneId(5), ScopeId(77), Priority::P2, 0, 3, None, 0)
            .unwrap();
        let estimate = job.estimate;
        assert_eq!(estimate, 7_000);

        scheduler
            .begin_callback(CallbackRole::Tick, 0, 2, &meter)
            .unwrap();
        let slice = scheduler.next_slice().unwrap();
        assert_eq!(slice.phase, None);
        assert_eq!(slice.job.id, job.id);
        assert_eq!(
            scheduler
                .finish_slice(StepResult::WaitingFacts, 1, estimate)
                .unwrap(),
            FinishStatus::Parked
        );
        assert!(scheduler.next_slice().is_none());
        let cb = scheduler.end_callback().unwrap();
        assert_eq!(cb.parked, 1);
        assert_eq!(cb.ready_after, 0);
        assert_eq!(cb.parked_after, 1);

        scheduler
            .begin_callback(CallbackRole::Tick, 1, 2, &meter)
            .unwrap();
        assert!(scheduler.next_slice().is_none());
        let report = scheduler.wake_scope(ScopeId(77), 1, 4);
        assert_eq!(report.woken, 1);
        assert!(scheduler.next_slice().is_some());
        let cursor = WorkCursor::new(1, 2, 3);
        assert_eq!(
            scheduler
                .finish_slice(StepResult::Progress(cursor), 2, estimate)
                .unwrap_err(),
            FrameSchedulerError::ResumeRequired(job.id)
        );
        assert!(scheduler.active_slice().is_some());
        let status = scheduler
            .finish_slice_with_resume(
                StepResult::Progress(cursor),
                Some(JobResume::new(3, 777, 2)),
                2,
                estimate,
            )
            .unwrap();
        assert_eq!(status, FinishStatus::Requeued);
        let stored = scheduler.phase_cursor(Phase::Receipts);
        assert_eq!(stored, None);
        let cb = scheduler.end_callback().unwrap();
        assert_eq!(cb.slices, 1);
        assert_eq!(cb.processed_units, 3);
        assert_eq!(cb.decisions, 2);
        assert_eq!(cb.requeued, 1);

        scheduler
            .begin_callback(CallbackRole::Tick, 2, 2, &meter)
            .unwrap();
        assert!(scheduler.next_slice().is_none());
        scheduler.end_callback().unwrap();

        scheduler
            .begin_callback(CallbackRole::Tick, 3, 2, &meter)
            .unwrap();
        let slice = scheduler.next_slice().unwrap();
        let stored = slice.job;
        assert_eq!(stored.id, job.id);
        assert_eq!(stored.due, 3);
        assert_eq!(stored.estimate, 777);
        assert_eq!(stored.work_units, 2);
        assert_eq!(stored.cursor, cursor);
        assert_eq!(
            scheduler
                .finish_slice(StepResult::Backpressure, 0, 777)
                .unwrap(),
            FinishStatus::Retried
        );
        let cb = scheduler.end_callback().unwrap();
        assert_eq!(cb.retried, 1);

        scheduler
            .begin_callback(CallbackRole::Tick, 4, 2, &meter)
            .unwrap();
        let slice = scheduler.next_slice().unwrap();
        assert_eq!(slice.job.due, 4);
        assert_eq!(slice.job.cursor, cursor);
        assert_eq!(
            scheduler.finish_slice(StepResult::Done, 5, 777).unwrap(),
            FinishStatus::Completed
        );
        let cb = scheduler.end_callback().unwrap();
        assert_eq!(cb.completed, 1);
        assert_eq!(cb.queue_depth_after, 0);
        assert_eq!(scheduler.queue_stats().active_jobs, 0);
        assert_eq!(scheduler.metrics().processed_units, 10);
        assert_eq!(scheduler.metrics().decisions, 8);
    }

    #[test]
    fn oscillating_budget_callback_preserves_reserves_and_dynamic_limits() {
        let mut scheduler = default_scheduler(7);
        let meter = CallbackBudget::new(500_000);
        let budgets = [500_000u64, 100_000, 250_000, 0, 500_000];
        for (index, budget) in budgets.into_iter().enumerate() {
            let frame = index as u64;
            meter.set(budget);
            let start = scheduler
                .begin_callback(CallbackRole::Tick, frame, 7, &meter)
                .unwrap();
            let expected_limit = match budget {
                500_000 => 100,
                250_000 => 50,
                100_000 => 20,
                0 => 0,
                _ => unreachable!(),
            };
            assert_eq!(start.work_unit_limit, expected_limit, "budget {budget}");
            let mut slices = 0u64;
            let mut units = 0u64;
            while let Some(slice) = scheduler.next_slice() {
                slices += 1;
                units += slice.job.work_units as u64;
                let status = scheduler
                    .finish_slice(
                        StepResult::Progress(WorkCursor::START),
                        1,
                        slice.job.estimate,
                    )
                    .unwrap();
                assert_eq!(status, FinishStatus::Requeued);
            }
            let cb = scheduler.end_callback().unwrap();
            assert_eq!(cb.slices, slices);
            assert_eq!(cb.processed_units, units);
            assert!(units <= expected_limit);
            assert_eq!(cb.violations, 0);
            let reserve_floor = budget.saturating_mul(200) / 1000;
            assert!(
                cb.budget_remaining >= reserve_floor,
                "budget {budget} remaining {} below reserve floor {reserve_floor}",
                cb.budget_remaining
            );
            match budget {
                0 => {
                    assert_eq!(slices, 0);
                    assert!(cb.budget_denials > 0);
                }
                100_000 => {
                    assert_eq!(units, 20);
                    assert!(slices > 0);
                }
                250_000 => {
                    assert!(units > 20);
                    assert!(units <= 50);
                }
                500_000 => {
                    assert!(units > 20);
                    assert!(units <= 100);
                }
                _ => unreachable!(),
            }
        }
        let metrics = *scheduler.metrics();
        assert_eq!(metrics.callbacks, 5);
        assert_eq!(metrics.budget_left_total, 1_350_000);
        assert_eq!(metrics.budget_denials > 0, true);
        assert_eq!(metrics.budget_violations, 0);
    }

    #[test]
    fn budget_denials_and_work_quota_hits_are_explicit() {
        let mut scheduler = external_scheduler(1);
        for index in 0..40u32 {
            scheduler
                .enqueue_work(
                    0,
                    LaneId((index % 4) as u16 + 1),
                    ScopeId(index as u64 + 1),
                    Priority::P2,
                    0,
                    3,
                    Some(3_000),
                    0,
                )
                .unwrap();
        }
        let meter = FakeMeter(500_000);
        scheduler
            .begin_callback(CallbackRole::Tick, 0, 1, &meter)
            .unwrap();
        let mut completed = 0u64;
        while let Some(_slice) = scheduler.next_slice() {
            assert_eq!(
                scheduler.finish_slice(StepResult::Done, 1, 3_000).unwrap(),
                FinishStatus::Completed
            );
            completed += 1;
        }
        assert_eq!(completed, 33);
        let cb = scheduler.end_callback().unwrap();
        assert_eq!(cb.slices, 33);
        assert_eq!(cb.processed_units, 99);
        assert_eq!(cb.decisions, 33);
        assert_eq!(cb.completed, 33);
        assert_eq!(cb.work_quota_hits, 1);
        assert_eq!(cb.queue_depth_after, 7);
        assert_eq!(cb.budget_denials, 0);

        scheduler
            .begin_callback(CallbackRole::Tick, 1, 1, &meter)
            .unwrap();
        let mut completed_more = 0u64;
        while let Some(_slice) = scheduler.next_slice() {
            scheduler.finish_slice(StepResult::Done, 1, 3_000).unwrap();
            completed_more += 1;
        }
        assert_eq!(completed_more, 7);
        let cb = scheduler.end_callback().unwrap();
        assert_eq!(cb.work_quota_hits, 0);
        assert_eq!(cb.queue_depth_after, 0);
        assert_eq!(scheduler.metrics().work_quota_hits, 1);
        assert_eq!(scheduler.metrics().completed, 40);
        assert_eq!(scheduler.metrics().processed_units, 120);

        let mut denied = external_scheduler(2);
        for _ in 0..3 {
            denied
                .enqueue_work(
                    0,
                    LaneId(5),
                    ScopeId(1),
                    Priority::P1,
                    0,
                    10,
                    Some(50_000),
                    0,
                )
                .unwrap();
        }
        denied
            .begin_callback(CallbackRole::Tick, 0, 2, &FakeMeter(100_000))
            .unwrap();
        let slice = denied.next_slice().unwrap();
        assert_eq!(
            denied.finish_slice(StepResult::Done, 1, 50_000).unwrap(),
            FinishStatus::Completed
        );
        assert_eq!(slice.job.estimate, 50_000);
        assert!(denied.next_slice().is_none());
        let cb = denied.end_callback().unwrap();
        assert_eq!(cb.slices, 1);
        assert_eq!(cb.processed_units, 10);
        assert_eq!(cb.completed, 1);
        assert_eq!(cb.budget_denials, 1);
        assert_eq!(cb.budget_remaining, 50_000);
        assert!(cb.budget_remaining >= 20_000);
        assert_eq!(cb.violations, 0);
        assert_eq!(cb.queue_depth_after, 2);

        denied
            .begin_callback(CallbackRole::Tick, 1, 2, &FakeMeter(250_000))
            .unwrap();
        let mut more = 0u64;
        while let Some(_slice) = denied.next_slice() {
            denied.finish_slice(StepResult::Done, 1, 50_000).unwrap();
            more += 1;
        }
        assert_eq!(more, 2);
        let cb = denied.end_callback().unwrap();
        assert_eq!(cb.completed, 2);
        assert_eq!(cb.queue_depth_after, 0);
        assert_eq!(denied.metrics().budget_denials, 1);
        assert_eq!(denied.metrics().completed, 3);
    }

    #[test]
    fn external_job_counts_17_100_1000_and_20000_are_bounded_and_deterministic() {
        for count in [17usize, 100, 1_000, 20_000] {
            let mut scheduler = external_scheduler(5);
            for index in 0..count {
                scheduler
                    .enqueue_work(
                        0,
                        LaneId((index % 16) as u16 + 1),
                        ScopeId(index as u64 + 1),
                        Priority::from_index(index % 4).unwrap(),
                        0,
                        1,
                        None,
                        0,
                    )
                    .unwrap();
            }
            assert_eq!(scheduler.queue_depth(), count);
            let meter = FakeMeter(500_000);
            let mut frame = 0u64;
            let mut total_slices = 0usize;
            let mut total_units = 0u64;
            let mut total_decisions = 0u64;
            let expected_frames = (count + 99) / 100;
            while scheduler.queue_depth() > 0 {
                let start = scheduler
                    .begin_callback(CallbackRole::Tick, frame, 5, &meter)
                    .unwrap();
                assert_eq!(start.work_unit_limit, 100);
                let mut frame_slices = 0usize;
                while let Some(slice) = scheduler.next_slice() {
                    assert_eq!(slice.phase, None);
                    assert_eq!(
                        scheduler
                            .finish_slice(StepResult::Done, 1, slice.job.estimate)
                            .unwrap(),
                        FinishStatus::Completed
                    );
                    frame_slices += 1;
                    assert!(frame_slices <= 100);
                }
                let expected_this = (count - total_slices).min(100);
                assert_eq!(frame_slices, expected_this, "count {count} frame {frame}");
                let cb = scheduler.end_callback().unwrap();
                assert_eq!(cb.slices as usize, frame_slices);
                assert_eq!(cb.processed_units as usize, frame_slices);
                assert_eq!(cb.decisions as usize, frame_slices);
                assert_eq!(cb.budget_denials, 0);
                assert_eq!(cb.violations, 0);
                assert!(cb.budget_remaining >= 100_000);
                total_slices += frame_slices;
                total_units += cb.processed_units;
                total_decisions += cb.decisions;
                frame += 1;
                assert!(frame <= expected_frames as u64);
            }
            assert_eq!(frame as usize, expected_frames);
            assert_eq!(total_slices, count);
            assert_eq!(total_units, count as u64);
            assert_eq!(total_decisions, count as u64);
            let metrics = *scheduler.metrics();
            assert_eq!(metrics.callbacks, expected_frames as u64);
            assert_eq!(metrics.processed_units, count as u64);
            assert_eq!(metrics.decisions, count as u64);
            assert_eq!(metrics.completed, count as u64);
            assert_eq!(metrics.max_queue_depth, count);
            assert_eq!(metrics.budget_denials, 0);
            assert_eq!(
                metrics.work_quota_hits,
                expected_frames.saturating_sub(1) as u64
            );
            assert_eq!(metrics.dispatch_cap_hits, 0);
            assert_eq!(scheduler.queue_stats().active_jobs, 0);
            assert_eq!(scheduler.queue_stats().ready_jobs, 0);
        }
    }

    #[test]
    fn twenty_thousand_jobs_make_progress_under_oscillating_budgets() {
        let count = 20_000usize;
        let mut scheduler = external_scheduler(9);
        for index in 0..count {
            scheduler
                .enqueue_work(
                    0,
                    LaneId((index % 16) as u16 + 1),
                    ScopeId(index as u64 + 1),
                    Priority::from_index(index % 4).unwrap(),
                    0,
                    1,
                    None,
                    0,
                )
                .unwrap();
        }
        let meter = CallbackBudget::new(500_000);
        let budgets = [500_000u64, 100_000, 250_000];
        let limits = [100usize, 20, 50];
        let mut frame = 0u64;
        let mut total = 0usize;
        while scheduler.queue_depth() > 0 {
            let slot = (frame as usize) % budgets.len();
            let budget = budgets[slot];
            let limit = limits[slot];
            meter.set(budget);
            scheduler
                .begin_callback(CallbackRole::Tick, frame, 9, &meter)
                .unwrap();
            let mut frame_slices = 0usize;
            while let Some(slice) = scheduler.next_slice() {
                scheduler
                    .finish_slice(StepResult::Done, 1, slice.job.estimate)
                    .unwrap();
                frame_slices += 1;
            }
            let expected_this = (count - total).min(limit);
            assert_eq!(frame_slices, expected_this, "frame {frame} budget {budget}");
            let cb = scheduler.end_callback().unwrap();
            assert_eq!(cb.work_unit_limit as usize, limit);
            assert_eq!(cb.processed_units as usize, frame_slices);
            assert_eq!(cb.decisions as usize, frame_slices);
            assert_eq!(cb.budget_denials, 0);
            assert_eq!(cb.violations, 0);
            assert!(cb.budget_remaining >= budget * 200 / 1000);
            total += frame_slices;
            frame += 1;
            assert!(frame < 500, "20k jobs must finish in bounded frames");
        }
        assert_eq!(total, count);
        assert_eq!(scheduler.metrics().completed, count as u64);
        assert_eq!(scheduler.metrics().processed_units, count as u64);
        assert_eq!(scheduler.metrics().decisions, count as u64);
        assert_eq!(scheduler.metrics().budget_denials, 0);
        assert_eq!(scheduler.metrics().budget_violations, 0);
        assert_eq!(scheduler.queue_stats().active_jobs, 0);
        assert!(scheduler.queue_depth() == 0);
    }

    #[test]
    fn window_dispatch_finish_charges_and_errors() {
        let mut scheduler = default_scheduler(9);
        let meter = FakeMeter(500_000);
        assert_eq!(
            scheduler.end_callback(),
            Err(FrameSchedulerError::NoActiveCallback)
        );
        assert_eq!(
            scheduler.finish_slice(StepResult::Done, 0, 0),
            Err(FrameSchedulerError::NoActiveSlice)
        );
        scheduler
            .begin_callback(CallbackRole::Tick, 0, 9, &meter)
            .unwrap();
        assert_eq!(
            scheduler.begin_callback(CallbackRole::Tick, 0, 9, &meter),
            Err(FrameSchedulerError::CallbackAlreadyActive)
        );
        scheduler
            .window_mut()
            .unwrap()
            .try_charge_dispatch(50_000)
            .unwrap();
        scheduler
            .window_mut()
            .unwrap()
            .try_charge_finish(10_000)
            .unwrap();
        let window_before = scheduler
            .window()
            .map(|window| (window.dispatch_available(), window.remaining()));
        assert_eq!(window_before, Some((410_000, 440_000)));
        assert_eq!(
            scheduler
                .window_mut()
                .unwrap()
                .try_charge_dispatch(500_000)
                .unwrap_err()
                .denied()
                .unwrap()
                .available,
            410_000
        );
        assert_eq!(
            scheduler
                .window()
                .map(|window| (window.dispatch_available(), window.remaining())),
            Some((410_000, 440_000))
        );
        let slice = scheduler.next_slice().unwrap();
        assert!(scheduler.next_slice().is_none(), "one slice at a time");
        let estimate = slice.job.estimate;
        assert_eq!(
            scheduler
                .finish_slice(StepResult::Progress(WorkCursor::START), 1, estimate)
                .unwrap(),
            FinishStatus::Requeued
        );
        let cb = scheduler.end_callback().unwrap();
        assert_eq!(cb.dispatch_spent, 50_000);
        assert_eq!(cb.finish_spent, 10_000);
        assert_eq!(cb.planning_spent, estimate);
        assert_eq!(cb.budget_remaining, 500_000 - 50_000 - 10_000 - estimate);
        assert_eq!(cb.violations, 0);
        assert_eq!(cb.processed_units, 4);
        assert_eq!(cb.decisions, 1);
        let metrics = *scheduler.metrics();
        assert_eq!(metrics.dispatch_spent_total, 50_000);
        assert_eq!(metrics.finish_spent_total, 10_000);
        assert_eq!(metrics.planning_spent_total, estimate);
        assert_eq!(metrics.budget_violations, 0);
    }

    #[test]
    fn unfinished_slice_auto_requeues_and_capacity_is_not_leaked() {
        let mut scheduler = external_scheduler(2);
        let meter = FakeMeter(500_000);
        scheduler
            .enqueue_work(
                0,
                LaneId(5),
                ScopeId(77),
                Priority::P2,
                0,
                2,
                Some(5_000),
                0,
            )
            .unwrap();
        scheduler
            .begin_callback(CallbackRole::Tick, 0, 2, &meter)
            .unwrap();
        assert!(scheduler.next_slice().is_some());
        assert!(scheduler.active_slice().is_some());
        assert_eq!(
            scheduler.begin_callback(CallbackRole::Tick, 0, 2, &meter),
            Err(FrameSchedulerError::CallbackAlreadyActive)
        );
        let cb = scheduler.end_callback().unwrap();
        assert_eq!(cb.unfinished_slices, 1);
        assert_eq!(cb.retried, 1);
        assert_eq!(cb.processed_units, 0);
        assert_eq!(cb.planning_spent, 0);
        assert_eq!(cb.ready_after, 1);
        assert_eq!(cb.queue_depth_after, 1);
        assert_eq!(scheduler.active_slice(), None);
        assert_eq!(scheduler.queue_stats().in_flight_jobs, 0);

        scheduler
            .begin_callback(CallbackRole::Tick, 1, 2, &meter)
            .unwrap();
        let slice = scheduler.next_slice().unwrap();
        assert_eq!(slice.job.id, slice.job.id);
        assert_eq!(slice.job.due, 1);
        assert_eq!(slice.job.cursor, WorkCursor::START);
        scheduler.finish_slice(StepResult::Done, 3, 5_000).unwrap();
        let cb = scheduler.end_callback().unwrap();
        assert_eq!(cb.completed, 1);
        assert_eq!(cb.queue_depth_after, 0);
        assert_eq!(scheduler.metrics().unfinished_slices, 1);
    }

    #[test]
    fn seat_change_rewind_epoch_and_phase_invalidation_are_safe() {
        let mut scheduler = default_scheduler(5);
        let meter = FakeMeter(500_000);
        scheduler
            .begin_callback(CallbackRole::Tick, 10, 5, &meter)
            .unwrap();
        while let Some(slice) = scheduler.next_slice() {
            scheduler
                .finish_slice(StepResult::Done, 0, slice.job.estimate)
                .unwrap();
        }
        scheduler.end_callback().unwrap();
        scheduler
            .enqueue_work(
                10,
                LaneId(50),
                ScopeId(999),
                Priority::P2,
                10,
                1,
                Some(3_000),
                0,
            )
            .unwrap();
        assert_eq!(scheduler.queue_depth(), Phase::COUNT + 1);

        let start = scheduler
            .begin_callback(CallbackRole::Tick, 11, 6, &meter)
            .unwrap();
        assert_eq!(start.seat_id, 6);
        assert_eq!(start.queue_depth, Phase::COUNT);
        assert_eq!(scheduler.metrics().callbacks, 2);
        let receipt = scheduler.phase_job(Phase::Receipts).unwrap();
        assert_eq!(receipt.due, 11);
        assert_eq!(receipt.epoch, 0);
        while let Some(slice) = scheduler.next_slice() {
            assert!(
                slice.phase.is_some(),
                "old external job was dropped on seat change"
            );
            assert_ne!(slice.job.scope, ScopeId(999));
            scheduler
                .finish_slice(
                    StepResult::Progress(WorkCursor::START),
                    0,
                    slice.job.estimate,
                )
                .unwrap();
        }
        scheduler.end_callback().unwrap();

        // External job in the seat-6 queue, then a frame rewind invalidates it.
        scheduler
            .begin_callback(CallbackRole::Tick, 20, 6, &meter)
            .unwrap();
        while let Some(slice) = scheduler.next_slice() {
            scheduler
                .finish_slice(
                    StepResult::Progress(WorkCursor::START),
                    0,
                    slice.job.estimate,
                )
                .unwrap();
        }
        scheduler.end_callback().unwrap();
        let stale = scheduler
            .enqueue_work(
                20,
                LaneId(60),
                ScopeId(500),
                Priority::P2,
                20,
                1,
                Some(3_000),
                scheduler.epoch(),
            )
            .unwrap();
        let epoch_before = scheduler.epoch();
        scheduler
            .begin_callback(CallbackRole::Tick, 5, 6, &meter)
            .unwrap();
        assert_eq!(scheduler.epoch(), epoch_before + 1);
        let mut saw_external = false;
        let mut receipt_due = None;
        while let Some(slice) = scheduler.next_slice() {
            if slice.job.id == stale.id || slice.job.scope == ScopeId(500) {
                saw_external = true;
            }
            assert_eq!(slice.job.epoch, scheduler.epoch());
            if slice.phase == Some(Phase::Receipts) {
                receipt_due = Some(slice.job.due);
            }
            scheduler
                .finish_slice(
                    StepResult::Progress(WorkCursor::START),
                    0,
                    slice.job.estimate,
                )
                .unwrap();
        }
        assert!(
            !saw_external,
            "rewind must not dispatch stale external jobs"
        );
        assert_eq!(receipt_due, Some(5));
        let receipt = scheduler.phase_job(Phase::Receipts).unwrap();
        assert_eq!(receipt.due, 6);
        assert_eq!(receipt.epoch, scheduler.epoch());
        scheduler.end_callback().unwrap();
        assert!(scheduler.metrics().stale_dropped >= 1);

        // Explicit epoch bump invalidates external jobs and reseeds phases.
        let mut epoch_scheduler = default_scheduler(1);
        epoch_scheduler
            .begin_callback(CallbackRole::Tick, 0, 1, &meter)
            .unwrap();
        let old = epoch_scheduler
            .enqueue_work(
                0,
                LaneId(70),
                ScopeId(700),
                Priority::P3,
                0,
                1,
                Some(3_000),
                0,
            )
            .unwrap();
        let new_epoch = epoch_scheduler.bump_epoch(0).unwrap();
        assert_eq!(new_epoch, 1);
        let mut saw_old = false;
        while let Some(slice) = epoch_scheduler.next_slice() {
            if slice.job.id == old.id {
                saw_old = true;
            }
            assert_eq!(slice.job.epoch, 1);
            assert!(slice.phase.is_some());
            epoch_scheduler
                .finish_slice(StepResult::Done, 0, slice.job.estimate)
                .unwrap();
        }
        assert!(!saw_old);
        epoch_scheduler.end_callback().unwrap();
        assert!(epoch_scheduler.metrics().stale_dropped >= 1);

        // Scope invalidation of one phase cancels and re-enqueues it with a
        // new version and reset cursor.
        let mut phase_scheduler = default_scheduler(3);
        phase_scheduler
            .begin_callback(CallbackRole::Tick, 0, 3, &meter)
            .unwrap();
        while let Some(slice) = phase_scheduler.next_slice() {
            if slice.phase == Some(Phase::Projection) {
                phase_scheduler
                    .finish_slice(
                        StepResult::Progress(WorkCursor::new(5, 5, 5)),
                        0,
                        slice.job.estimate,
                    )
                    .unwrap();
            } else {
                phase_scheduler
                    .finish_slice(StepResult::Done, 0, slice.job.estimate)
                    .unwrap();
            }
        }
        phase_scheduler.end_callback().unwrap();
        assert_eq!(
            phase_scheduler.phase_cursor(Phase::Projection),
            Some(WorkCursor::new(5, 5, 5))
        );
        let refreshed = phase_scheduler
            .invalidate_phase(Phase::Projection, 7, 0)
            .unwrap();
        assert_eq!(refreshed.version, 7);
        assert_eq!(refreshed.cursor, WorkCursor::START);
        assert_eq!(
            phase_scheduler
                .enqueue_work(
                    0,
                    LaneId(80),
                    Phase::Projection.scope(3),
                    Priority::P2,
                    0,
                    1,
                    Some(3_000),
                    6,
                )
                .unwrap_err(),
            QueueError::StaleVersion {
                scope: Phase::Projection.scope(3),
                minimum: 7,
                actual: 6
            }
        );
    }

    #[test]
    fn host_thread_local_helpers_and_permit_outcomes() {
        host_reset();
        let meter = FakeMeter(500_000);
        let mut scheduler = default_scheduler(11);
        scheduler
            .begin_callback(CallbackRole::Tick, 0, 11, &meter)
            .unwrap();
        HOST_SCHEDULER.with(|cell| {
            *cell.borrow_mut() = Some(scheduler);
        });
        assert_eq!(host_planning_available(), Some(400_000));
        assert_eq!(host_dispatch_available(), Some(470_000));
        assert_eq!(host_finish_available(), Some(500_000));
        host_try_charge_dispatch(1_000).unwrap();
        host_try_charge_finish(2_000).unwrap();
        assert_eq!(host_dispatch_available(), Some(467_000));
        assert_eq!(host_finish_available(), Some(497_000));

        let slice = host_next_slice().unwrap();
        assert_eq!(slice.phase, Some(Phase::Receipts));
        let status = host_finish_slice(
            StepResult::Progress(WorkCursor::new(1, 0, 7)),
            2,
            slice.job.estimate,
        )
        .unwrap();
        assert_eq!(status, FinishStatus::Requeued);
        assert_eq!(
            host_phase_cursor(Phase::Receipts),
            Some(WorkCursor::new(1, 0, 7))
        );
        let finished = host_run_due_slices(|slice| {
            assert!(slice.phase.is_some());
            SliceDecision::progress(WorkCursor::START, 1)
        })
        .unwrap();
        assert!(finished > 0);
        let cb = host_end_callback().unwrap();
        assert_eq!(cb.frame, 0);
        assert_eq!(cb.dispatch_spent, 1_000);
        assert_eq!(cb.finish_spent, 2_000);
        assert!(cb.slices >= 1 + finished as u64);
        assert!(host_planning_available().is_none());
        assert!(host_queue_stats().is_some());
        assert!(host_metrics().is_some());
        assert_eq!(host_last_callback().unwrap().frame, 0);
        let wake = host_wake_phase(Phase::Projection, 1, 2).unwrap();
        assert_eq!(wake.woken, 0);
        host_reset();
        assert!(host_metrics().is_none());

        // Permit drop closes the callback and records defer/complete/abandoned.
        let mut scheduler = default_scheduler(3);
        scheduler
            .begin_callback(CallbackRole::Tick, 0, 3, &meter)
            .unwrap();
        HOST_SCHEDULER.with(|cell| {
            *cell.borrow_mut() = Some(scheduler);
        });
        let permit = Permit {
            frame: 0,
            seat_id: 3,
            session: 9,
            outcome: Cell::new(PermitOutcome::Pending),
        };
        permit.defer();
        assert_eq!(permit.outcome(), PermitOutcome::Deferred);
        assert_eq!(permit.frame(), 0);
        assert_eq!(permit.seat_id(), 3);
        drop(permit);
        let metrics = host_metrics().unwrap();
        assert_eq!(metrics.ticks_deferred, 1);
        assert!(host_planning_available().is_none());
        assert_eq!(host_last_callback().unwrap().frame, 0);

        let mut scheduler = default_scheduler(3);
        scheduler
            .begin_callback(CallbackRole::Tick, 1, 3, &meter)
            .unwrap();
        HOST_SCHEDULER.with(|cell| {
            *cell.borrow_mut() = Some(scheduler);
        });
        let permit = Permit {
            frame: 1,
            seat_id: 3,
            session: 9,
            outcome: Cell::new(PermitOutcome::Pending),
        };
        permit.complete();
        assert_eq!(permit.outcome(), PermitOutcome::Completed);
        drop(permit);
        assert_eq!(host_metrics().unwrap().ticks_completed, 1);
        HOST_SCHEDULER.with(|cell| {
            cell.borrow_mut()
                .as_mut()
                .unwrap()
                .begin_callback(CallbackRole::Tick, 2, 3, &meter)
                .unwrap();
        });
        let permit = Permit {
            frame: 2,
            seat_id: 3,
            session: 9,
            outcome: Cell::new(PermitOutcome::Pending),
        };
        drop(permit);
        let metrics = host_metrics().unwrap();
        assert_eq!(metrics.ticks_completed, 1);
        assert_eq!(metrics.ticks_abandoned, 1);
        host_reset();

        // invalidate() bumps epoch while a callback is active, drops otherwise.
        let mut scheduler = default_scheduler(4);
        scheduler
            .begin_callback(CallbackRole::Tick, 0, 4, &meter)
            .unwrap();
        HOST_SCHEDULER.with(|cell| {
            *cell.borrow_mut() = Some(scheduler);
        });
        invalidate();
        assert_eq!(
            HOST_SCHEDULER.with(|cell| cell.borrow().as_ref().unwrap().epoch()),
            1
        );
        assert!(host_planning_available().is_some());
        assert!(host_end_callback().is_ok());
        invalidate();
        assert!(host_metrics().is_none());
    }

    #[test]
    fn direct_phase_slice_skips_marker_jobs_and_respects_due_cache() {
        let mut seat = 1i64;
        while Phase::Strategy.stagger(seat) == 0 {
            seat += 1;
        }
        let offset = Phase::Strategy.stagger(seat);
        assert!(offset > 0 && offset < Phase::Strategy.period());
        let strategy_due = Phase::Strategy.due_at_or_after(0, seat);
        assert_eq!(strategy_due, offset);

        let mut scheduler = default_scheduler(seat);
        let meter = FakeMeter(500_000);
        scheduler
            .begin_callback(CallbackRole::Tick, 0, seat, &meter)
            .unwrap();
        assert_eq!(scheduler.ready_len(), Phase::COUNT);
        let before = scheduler.queue_stats();
        assert!(scheduler.next_phase_slice(Phase::Strategy).is_none());
        let after = scheduler.queue_stats();
        assert_eq!(after.ready_jobs, before.ready_jobs);
        assert_eq!(after.in_flight_jobs, 0);
        assert_eq!(after.dispatches, before.dispatches);
        assert_eq!(after.budget_denials, before.budget_denials);
        assert_eq!(after.work_quota_hits, before.work_quota_hits);
        assert_eq!(after.dispatch_cap_hits, before.dispatch_cap_hits);
        scheduler.end_callback().unwrap();

        // At the Strategy due frame P0/markers are also due; the direct API
        // must dispatch only Strategy and leave all other ready markers intact.
        scheduler
            .begin_callback(CallbackRole::Tick, strategy_due, seat, &meter)
            .unwrap();
        assert_eq!(scheduler.ready_len(), Phase::COUNT);
        let slice = scheduler.next_phase_slice(Phase::Strategy).unwrap();
        assert_eq!(slice.phase, Some(Phase::Strategy));
        assert_eq!(slice.job.priority, Priority::P3);
        assert_eq!(slice.job.due, strategy_due);
        assert_eq!(scheduler.ready_len(), Phase::COUNT - 1);
        assert_eq!(scheduler.queue_stats().dispatches, [0, 0, 0, 1]);
        let estimate = slice.job.estimate;
        assert_eq!(
            scheduler
                .finish_slice(StepResult::Done, 2, estimate)
                .unwrap(),
            FinishStatus::Requeued
        );
        assert_eq!(
            scheduler.phase_job(Phase::Strategy).unwrap().due,
            strategy_due + Phase::Strategy.period()
        );
        assert!(scheduler.next_phase_slice(Phase::Strategy).is_none());
        let cb = scheduler.end_callback().unwrap();
        assert_eq!(cb.slices, 1);
        assert_eq!(cb.processed_units, 6);
        assert_eq!(cb.decisions, 2);
        assert_eq!(cb.ready_after, Phase::COUNT);
    }

    #[test]
    fn host_lightweight_mode_seeds_strategy_only_and_lazily_seeds_direct_phases() {
        let seat = 7i64;
        let first_due = Phase::Strategy.due_at_or_after(0, seat);
        let mut scheduler = FrameScheduler::host_default(seat).unwrap();
        assert!(scheduler.config().seed_strategy_only);
        let meter = FakeMeter(500_000);
        scheduler
            .begin_callback(CallbackRole::Tick, first_due, seat, &meter)
            .unwrap();
        assert_eq!(scheduler.ready_len(), 1);
        assert_eq!(scheduler.queue_depth(), 1);
        assert!(scheduler.phase_job(Phase::Strategy).is_some());
        assert!(scheduler.phase_job(Phase::Receipts).is_none());

        // A direct non-Strategy request lazily seeds just that phase and
        // dispatches it without scanning Strategy or other phases.
        let receipt = scheduler.next_phase_slice(Phase::Receipts).unwrap();
        assert_eq!(receipt.phase, Some(Phase::Receipts));
        assert_eq!(receipt.job.cursor, WorkCursor::START);
        assert_eq!(scheduler.ready_len(), 1);
        assert_eq!(scheduler.queue_depth(), 2);
        let cursor = WorkCursor::new(1, 3, 9);
        let receipt_estimate = receipt.job.estimate;
        assert_eq!(
            scheduler
                .finish_slice(StepResult::Progress(cursor), 2, receipt_estimate)
                .unwrap(),
            FinishStatus::Requeued
        );
        assert_eq!(scheduler.phase_cursor(Phase::Receipts), Some(cursor));
        assert_eq!(
            scheduler.phase_job(Phase::Receipts).unwrap().due,
            first_due + 1
        );
        assert!(scheduler.next_phase_slice(Phase::Receipts).is_none());
        assert_eq!(scheduler.queue_stats().budget_denials, 0);

        let strategy = scheduler.next_phase_slice(Phase::Strategy).unwrap();
        assert_eq!(strategy.phase, Some(Phase::Strategy));
        let strategy_estimate = strategy.job.estimate;
        assert_eq!(
            scheduler
                .finish_slice(StepResult::Done, 3, strategy_estimate)
                .unwrap(),
            FinishStatus::Requeued
        );
        assert!(scheduler.next_phase_slice(Phase::Strategy).is_none());
        let cb = scheduler.end_callback().unwrap();
        assert_eq!(cb.slices, 2);
        assert_eq!(cb.processed_units, 10);
        assert_eq!(cb.decisions, 5);
        assert_eq!(cb.requeued, 2);
        assert_eq!(cb.ready_after, 2);

        // Next callback reuses cached seeding (no re-seed of missing phases).
        scheduler
            .begin_callback(CallbackRole::Tick, first_due + 1, seat, &meter)
            .unwrap();
        assert_eq!(scheduler.ready_len(), 2);
        assert!(scheduler.phase_job(Phase::Safety).is_none());
        let safety = scheduler.next_phase_slice(Phase::Safety).unwrap();
        assert_eq!(safety.phase, Some(Phase::Safety));
        assert_eq!(
            scheduler.phase_job(Phase::Safety).unwrap().due,
            first_due + 1
        );
        let cb = scheduler.end_callback().unwrap();
        assert_eq!(cb.unfinished_slices, 1);
        assert_eq!(cb.retried, 1);
        assert_eq!(cb.parked_after, 0);

        // Bumping epoch clears lazily seeded phases and re-seeds Strategy only.
        let new_epoch = scheduler.bump_epoch(first_due + 2).unwrap();
        assert_eq!(new_epoch, 1);
        assert!(scheduler.phase_job(Phase::Strategy).is_some());
        assert_eq!(
            scheduler.phase_job(Phase::Strategy).unwrap().epoch,
            new_epoch
        );
        assert!(scheduler.phase_job(Phase::Receipts).is_none());
        assert!(scheduler.phase_job(Phase::Safety).is_none());
        assert_eq!(scheduler.queue_depth(), 1);
        host_reset();
    }

    #[test]
    fn host_next_phase_slice_and_strategy_alias_use_thread_local_scheduler() {
        host_reset();
        let seat = 12i64;
        let meter = FakeMeter(500_000);
        let mut scheduler = FrameScheduler::host_default(seat).unwrap();
        scheduler
            .begin_callback(CallbackRole::Tick, 0, seat, &meter)
            .unwrap();
        HOST_SCHEDULER.with(|cell| {
            *cell.borrow_mut() = Some(scheduler);
        });
        let receipt = host_next_phase_slice(Phase::Receipts).unwrap();
        assert_eq!(receipt.phase, Some(Phase::Receipts));
        host_finish_slice(StepResult::Done, 1, receipt.job.estimate).unwrap();
        assert!(host_next_strategy_slice().is_none() || Phase::Strategy.stagger(seat) == 0);
        let cb = host_end_callback().unwrap();
        assert_eq!(cb.slices, 1);
        host_reset();
    }

    #[test]
    fn config_validation_and_errors_are_explicit() {
        for bad in [
            FrameSchedulerConfig {
                seed_fixed_phases: true,
                max_jobs: 5,
                ..FrameSchedulerConfig::default()
            },
            FrameSchedulerConfig {
                work_units_target: 0,
                ..FrameSchedulerConfig::default()
            },
            FrameSchedulerConfig {
                finish_reserve_permille: 600,
                dispatch_reserve_permille: 500,
                ..FrameSchedulerConfig::default()
            },
            FrameSchedulerConfig {
                planning_ceiling_permille: 1001,
                ..FrameSchedulerConfig::default()
            },
            FrameSchedulerConfig {
                max_dispatches_per_frame: 0,
                ..FrameSchedulerConfig::default()
            },
            FrameSchedulerConfig {
                lane_quota: 0,
                ..FrameSchedulerConfig::default()
            },
        ] {
            assert!(matches!(
                FrameScheduler::new(1, bad),
                Err(FrameSchedulerError::InvalidConfig(_))
                    | Err(FrameSchedulerError::Queue(QueueError::InvalidConfig(_)))
            ));
        }
        let mut scheduler = external_scheduler(1);
        let bad_epoch = JobSpec::new(LaneId(1), ScopeId(1), Priority::P2, 0).with_epoch(99);
        assert_eq!(
            scheduler.enqueue_job(0, bad_epoch),
            Err(QueueError::StaleEpoch {
                expected: 0,
                actual: 99
            })
        );
        let bad_version = JobSpec::new(LaneId(1), ScopeId(5), Priority::P2, 0).with_version(1);
        scheduler.enqueue_job(0, bad_version).unwrap();
        let invalidation = scheduler.invalidate_phase(Phase::Reconcile, 2, 0).unwrap();
        assert_eq!(invalidation.version, 2);
        assert_eq!(
            scheduler
                .enqueue_job(
                    0,
                    JobSpec::new(LaneId(1), ScopeId(5), Priority::P2, 0).with_version(2)
                )
                .is_ok(),
            true
        );
    }
}
