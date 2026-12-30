//! Pure-Rust callback budget primitives for SkyLyn.
//!
//! A callback receives one `BudgetWindow` created from the authoritative meter
//! reading at callback entry. The window partitions that budget into three
//! spend classes:
//!
//! * **Planning** — discretionary incremental work. It may only spend the
//!   budget above the finish and dispatch reserves and below the optional
//!   cumulative planning ceiling.
//! * **Dispatch** — final authority/W15, native dispatch, and receipt work. It
//!   may use the dispatch reserve plus any unspent planning room, but it may
//!   never consume the finish reserve.
//! * **Finish** — callback bookkeeping and safe return. It may draw from the
//!   remaining budget, including the finish reserve.
//!
//! Planning steps reserve their worst-case estimate before they start
//! (`begin_planning`), charge actual work inside the step (`charge_work`),
//! and refund the unused reservation when they settle (`settle_planning`).
//! This keeps the hard invariant that a step is never started unless its whole
//! upper-bound cost fits without touching the protected reserves. The module
//! has no SDK, host, engine, or RA2 dependencies; adapters own the real meter
//! and implement `BudgetMeter` / `MeteredStep`.
//!
//! Time is always the caller-supplied logical callback frame; there is no
//! wall-clock or random state in this module.

use std::fmt;

/// Budget units are guest-meter ops (or adapter-calibrated equivalents).
pub type BudgetUnits = u64;

/// Which host callback owns this budget window.
///
/// Adapters map Bot tick and Copilot sim callbacks to `Tick`, event callbacks
/// to `Event`, render callbacks to `Render`, and explicit background/recovery
/// callbacks to `Maintenance`. Roles share one budget model; they only differ
/// in which spend classes they are allowed to start, never in a virtual budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallbackRole {
    /// Authoritative simulation tick (Bot tick or Copilot sim callback).
    Tick,
    /// Event callback. Only urgent bounded work, no discretionary planning.
    Event,
    /// Render callback. Non-authoritative; no new plans or dispatches.
    Render,
    /// Explicit maintenance/recovery callback that may run background jobs.
    Maintenance,
}

impl CallbackRole {
    /// Whether this role may start discretionary planning jobs or work.
    pub const fn allows_planning(self) -> bool {
        matches!(self, Self::Tick | Self::Maintenance)
    }

    /// Whether this role may perform authoritative dispatches.
    pub const fn allows_dispatch(self) -> bool {
        !matches!(self, Self::Render)
    }

    /// Whether this callback may affect authoritative game state.
    pub const fn is_authoritative(self) -> bool {
        !matches!(self, Self::Render)
    }
}

/// The three budget envelopes tracked by a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpendClass {
    /// Discretionary incremental planning work.
    Planning,
    /// Final authority/W15, native dispatch, and urgent receipt work.
    Dispatch,
    /// Callback bookkeeping and safe return.
    Finish,
}

impl fmt::Display for SpendClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Planning => f.write_str("planning"),
            Self::Dispatch => f.write_str("dispatch"),
            Self::Finish => f.write_str("finish"),
        }
    }
}

/// Details of a budget gate or accounting breach.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BudgetDenied {
    /// Envelope that was requested.
    pub class: SpendClass,
    /// Amount requested by the caller.
    pub requested: u64,
    /// Amount that was legally available in that envelope.
    pub available: u64,
}

impl fmt::Display for BudgetDenied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} budget denied: requested {}, available {}",
            self.class, self.requested, self.available
        )
    }
}

/// Errors returned by budget operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BudgetError {
    /// The requested spend does not fit its envelope. Pre-check methods do not
    /// mutate state; post-charge recording methods still record real spending
    /// and flag the violation.
    Denied(BudgetDenied),
    /// A planning step is already in progress; nested steps are not allowed.
    StepInProgress,
    /// An operation requiring an active metered step was called without one.
    NoActiveStep,
}

impl BudgetError {
    /// Returns the denial details when this is a `Denied` error.
    pub const fn denied(self) -> Option<BudgetDenied> {
        match self {
            Self::Denied(denied) => Some(denied),
            _ => None,
        }
    }
}

impl fmt::Display for BudgetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Denied(denied) => denied.fmt(f),
            Self::StepInProgress => f.write_str("a planning step is already in progress"),
            Self::NoActiveStep => f.write_str("no planning step is in progress"),
        }
    }
}

impl std::error::Error for BudgetError {}

/// Reserve configuration for one callback window.
///
/// Reserves are explicit calibration inputs, not hidden constants. A starting
/// point for a 500,000-op callback is, for example, a finish reserve covering
/// safe return, a dispatch reserve covering final authority/W15/native dispatch
/// and receipts, and a cumulative planning ceiling around the intended active
/// soft target. Lower-budget callbacks or different host modes may use
/// different reserves; the window only enforces the configured invariants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct BudgetPolicy {
    /// Absolute floor withheld from planning and dispatch. Finish work may use
    /// it to close the callback safely.
    pub finish_reserve: u64,
    /// Portion withheld from planning for final dispatch and urgent receipts.
    /// Dispatch may use it; planning may not touch it.
    pub dispatch_reserve: u64,
    /// Optional cumulative cap on planning spend per callback. `None` means
    /// only the reserve floor limits planning.
    pub planning_ceiling: Option<u64>,
}

impl BudgetPolicy {
    /// Creates a reserve policy with no extra planning ceiling.
    pub const fn new(finish_reserve: u64, dispatch_reserve: u64) -> Self {
        Self {
            finish_reserve,
            dispatch_reserve,
            planning_ceiling: None,
        }
    }

    /// Adds an explicit cumulative planning ceiling.
    pub const fn with_planning_ceiling(mut self, planning_ceiling: u64) -> Self {
        self.planning_ceiling = Some(planning_ceiling);
        self
    }

    /// No reserves and no planning ceiling; useful for tests and unreserved
    /// maintenance windows.
    pub const fn unreserved() -> Self {
        Self {
            finish_reserve: 0,
            dispatch_reserve: 0,
            planning_ceiling: None,
        }
    }

    /// Combined planning/dispatch floor withheld from planning.
    pub const fn reserves_total(&self) -> u64 {
        self.finish_reserve.saturating_add(self.dispatch_reserve)
    }
}

/// Minimal read-only view of the host's authoritative guest meter.
///
/// Adapters implement this over the real host budget reading. The window never
/// increases its own remaining budget from a meter observation; within one
/// callback the accounting is monotonic.
pub trait BudgetMeter {
    /// Remaining guest-meter budget reported for the current callback.
    fn budget_left(&self) -> u64;
}

/// Result of one bounded metered step.
///
/// `Progress(cursor)` carries the continuation cursor to persist for the next
/// slice. `Done` and `Cancelled` are terminal; `WaitingFacts` parks the job
/// until its inputs change; `Backpressure` asks the scheduler to retry later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StepResult<C = u64> {
    /// More work remains; resume from this cursor.
    Progress(C),
    /// The job completed successfully.
    Done,
    /// Input facts are missing or stale; suspend until woken.
    WaitingFacts,
    /// The job was cancelled and must not commit partial state.
    Cancelled,
    /// The host or a bounded internal capacity cannot accept work now.
    Backpressure,
}

impl<C> StepResult<C> {
    /// Whether more work remains with a continuation cursor.
    pub const fn is_progress(&self) -> bool {
        matches!(self, Self::Progress(_))
    }

    /// Whether the result ends the job without a continuation.
    pub const fn is_terminal(&self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }

    /// Returns the continuation cursor for `Progress`.
    pub const fn cursor(&self) -> Option<&C> {
        match self {
            Self::Progress(cursor) => Some(cursor),
            _ => None,
        }
    }

    /// Maps the continuation cursor while preserving the variant.
    pub fn map_cursor<D>(self, map: impl FnOnce(C) -> D) -> StepResult<D> {
        match self {
            Self::Progress(cursor) => StepResult::Progress(map(cursor)),
            Self::Done => StepResult::Done,
            Self::WaitingFacts => StepResult::WaitingFacts,
            Self::Cancelled => StepResult::Cancelled,
            Self::Backpressure => StepResult::Backpressure,
        }
    }
}

/// A bounded incremental task that can be executed against a budget window.
///
/// Implementations must be incremental: `step` may process at most one bounded
/// slice, and `estimate_upper` must be a conservative worst-case cost for that
/// slice (never an average). Inside `step`, account actual meter cost with
/// `window.charge_work(amount)`; if the actual cost cannot be measured
/// precisely, charge the full upper-bound estimate with `window.charge_reserved()`.
/// The step must not begin a nested step or settle its own escrow.
pub trait MeteredStep {
    /// Continuation cursor type for this step.
    type Cursor;
    /// Borrowed projection/context passed to the step.
    type Context;

    /// Conservative worst-case meter cost of processing `work_units` units in
    /// a single `step` call.
    fn estimate_upper(&self, work_units: u32) -> u64;

    /// Runs one bounded slice. Returns a `StepResult` describing what remains.
    fn step(
        &mut self,
        window: &mut BudgetWindow,
        context: &mut Self::Context,
    ) -> StepResult<Self::Cursor>;
}

/// Accounting outcome of one settled planning step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StepSettlement {
    /// Worst-case estimate reserved before the step started.
    pub estimate: u64,
    /// Actual cost settled for the step.
    pub actual: u64,
    /// Unused part of the estimate returned to the window.
    pub refunded: u64,
    /// True when the step cost more than its declared upper bound.
    pub estimate_exceeded: bool,
}

/// Output of `run_metered_step`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MeteredStepOutput<C> {
    /// Result returned by the step.
    pub result: StepResult<C>,
    /// Settlement accounting for the reserved estimate.
    pub settlement: StepSettlement,
}

#[derive(Debug, Clone, Copy)]
struct Escrow {
    estimate: u64,
    actual: u64,
    overflow_deducted: u64,
    violation_recorded: bool,
}

/// Per-callback budget accounting with protected finish and dispatch reserves.
#[derive(Debug, Clone)]
pub struct BudgetWindow {
    start_remaining: u64,
    remaining: u64,
    finish_reserve: u64,
    dispatch_reserve: u64,
    frame: u64,
    role: CallbackRole,
    planning_ceiling: Option<u64>,
    planning_spent: u64,
    dispatch_spent: u64,
    finish_spent: u64,
    unaccounted_spent: u64,
    violations: u32,
    escrow: Option<Escrow>,
}

impl BudgetWindow {
    /// Creates a window from the authoritative remaining budget at callback
    /// entry.
    pub fn new(remaining: u64, frame: u64, role: CallbackRole, policy: BudgetPolicy) -> Self {
        Self {
            start_remaining: remaining,
            remaining,
            finish_reserve: policy.finish_reserve,
            dispatch_reserve: policy.dispatch_reserve,
            frame,
            role,
            planning_ceiling: policy.planning_ceiling,
            planning_spent: 0,
            dispatch_spent: 0,
            finish_spent: 0,
            unaccounted_spent: 0,
            violations: 0,
            escrow: None,
        }
    }

    /// Creates a window with no reserves or planning ceiling.
    pub fn unreserved(remaining: u64, frame: u64, role: CallbackRole) -> Self {
        Self::new(remaining, frame, role, BudgetPolicy::unreserved())
    }

    /// Budget left according to this window (after settled and in-step charges,
    /// before any unused escrow refund is settled).
    pub const fn remaining(&self) -> u64 {
        self.remaining
    }

    /// Remaining budget supplied at callback entry.
    pub const fn start_remaining(&self) -> u64 {
        self.start_remaining
    }

    /// Logical callback frame/tick; never a wall-clock value.
    pub const fn frame(&self) -> u64 {
        self.frame
    }

    /// Role of the callback that owns this window.
    pub const fn role(&self) -> CallbackRole {
        self.role
    }

    /// Configured finish reserve.
    pub const fn finish_reserve(&self) -> u64 {
        self.finish_reserve
    }

    /// Configured dispatch reserve.
    pub const fn dispatch_reserve(&self) -> u64 {
        self.dispatch_reserve
    }

    /// Configured cumulative planning ceiling, if any.
    pub const fn planning_ceiling(&self) -> Option<u64> {
        self.planning_ceiling
    }

    /// Combined finish + dispatch floor withheld from planning.
    pub const fn reserves_total(&self) -> u64 {
        self.finish_reserve.saturating_add(self.dispatch_reserve)
    }

    /// Planning budget already settled.
    pub const fn planning_spent(&self) -> u64 {
        self.planning_spent
    }

    /// Dispatch budget already recorded.
    pub const fn dispatch_spent(&self) -> u64 {
        self.dispatch_spent
    }

    /// Finish budget already recorded.
    pub const fn finish_spent(&self) -> u64 {
        self.finish_spent
    }

    /// Downward meter reconciliation that was not attributed to a spend class.
    pub const fn unaccounted_spent(&self) -> u64 {
        self.unaccounted_spent
    }

    /// Total reduction from `start_remaining` to current `remaining`.
    pub const fn total_spent(&self) -> u64 {
        self.start_remaining.saturating_sub(self.remaining)
    }

    /// Number of reserve or estimate breaches observed.
    pub const fn violations(&self) -> u32 {
        self.violations
    }

    /// Whether any accounting violation has been observed.
    pub const fn has_violation(&self) -> bool {
        self.violations > 0
    }

    /// Whether a metered planning step is currently holding an escrow.
    pub const fn is_step_active(&self) -> bool {
        self.escrow.is_some()
    }

    /// Worst-case estimate of the active step, if any.
    pub const fn step_estimate(&self) -> Option<u64> {
        match self.escrow {
            Some(escrow) => Some(escrow.estimate),
            None => None,
        }
    }

    /// Actual cost charged so far inside the active step.
    pub const fn step_charged(&self) -> Option<u64> {
        match self.escrow {
            Some(escrow) => Some(escrow.actual),
            None => None,
        }
    }

    /// Unused estimate still available to charge inside the active step.
    pub const fn step_remaining_estimate(&self) -> Option<u64> {
        match self.escrow {
            Some(escrow) => Some(escrow.estimate.saturating_sub(escrow.actual)),
            None => None,
        }
    }

    /// Budget available to start a new planning step. Returns zero while a step
    /// is in flight, for non-planning roles, or when the reserves/ceiling leave
    /// no room.
    pub fn planning_available(&self) -> u64 {
        if self.escrow.is_some() || !self.role.allows_planning() {
            return 0;
        }
        let by_reserves = self.remaining.saturating_sub(self.reserves_total());
        let by_ceiling = match self.planning_ceiling {
            Some(ceiling) => ceiling.saturating_sub(self.planning_spent),
            None => u64::MAX,
        };
        by_reserves.min(by_ceiling)
    }

    /// Budget available for dispatch: everything above the finish reserve, but
    /// only outside an active planning step and for dispatch-capable roles.
    pub fn dispatch_available(&self) -> u64 {
        if self.escrow.is_some() || !self.role.allows_dispatch() {
            return 0;
        }
        self.remaining.saturating_sub(self.finish_reserve)
    }

    /// Budget available for safe finish work. Finish may use the finish
    /// reserve, so this is the full remaining budget outside a planning step.
    pub fn finish_available(&self) -> u64 {
        if self.escrow.is_some() {
            return 0;
        }
        self.remaining
    }

    /// Whether a planning step with worst-case cost `estimate` may start.
    pub fn can_start_planning(&self, estimate: u64) -> bool {
        let available = self.planning_available();
        self.escrow.is_none()
            && self.role.allows_planning()
            && available > 0
            && estimate <= available
    }

    /// Whether a dispatch with worst-case cost `estimate` may start. It can
    /// use the dispatch reserve and unspent planning room, never the finish
    /// reserve.
    pub fn can_dispatch(&self, estimate: u64) -> bool {
        if self.escrow.is_some() {
            return false;
        }
        if estimate == 0 {
            return true;
        }
        self.role.allows_dispatch() && estimate <= self.dispatch_available()
    }

    /// Whether finish work with worst-case cost `estimate` may start.
    pub fn can_finish(&self, estimate: u64) -> bool {
        self.escrow.is_none() && estimate <= self.finish_available()
    }

    /// Updates the finish reserve. Raising it immediately reduces planning and
    /// dispatch room; lowering it releases room.
    pub fn set_finish_reserve(&mut self, finish_reserve: u64) {
        self.finish_reserve = finish_reserve;
    }

    /// Updates the dispatch reserve. It can never make planning able to spend
    /// into the finish reserve.
    pub fn set_dispatch_reserve(&mut self, dispatch_reserve: u64) {
        self.dispatch_reserve = dispatch_reserve;
    }

    /// Updates or clears the cumulative planning ceiling.
    pub fn set_planning_ceiling(&mut self, planning_ceiling: Option<u64>) {
        self.planning_ceiling = planning_ceiling;
    }

    /// Reserves the worst-case cost of a planning step. The estimate is
    /// debited immediately; unused escrow is refunded on settlement.
    pub fn begin_planning(&mut self, estimate: u64) -> Result<(), BudgetError> {
        if self.escrow.is_some() {
            return Err(BudgetError::StepInProgress);
        }
        if !self.role.allows_planning() {
            return Err(BudgetError::Denied(BudgetDenied {
                class: SpendClass::Planning,
                requested: estimate,
                available: 0,
            }));
        }
        let available = self.planning_available();
        if available == 0 || estimate > available {
            return Err(BudgetError::Denied(BudgetDenied {
                class: SpendClass::Planning,
                requested: estimate,
                available,
            }));
        }
        self.remaining = self.remaining.saturating_sub(estimate);
        self.escrow = Some(Escrow {
            estimate,
            actual: 0,
            overflow_deducted: 0,
            violation_recorded: false,
        });
        Ok(())
    }

    /// Charges actual work inside an active planning step, up to the reserved
    /// upper bound. Charging beyond the estimate still records the real spend
    /// (reducing remaining immediately), flags a violation, and returns
    /// `Denied` with the pre-charge escrow headroom.
    pub fn charge_work(&mut self, amount: u64) -> Result<(), BudgetError> {
        let Some(mut escrow) = self.escrow else {
            return Err(BudgetError::NoActiveStep);
        };
        let covered_before = escrow.estimate.saturating_add(escrow.overflow_deducted);
        let headroom = covered_before.saturating_sub(escrow.actual);
        let new_actual = escrow.actual.saturating_add(amount);
        let needed_beyond_estimate = new_actual
            .saturating_sub(escrow.overflow_deducted)
            .saturating_sub(escrow.estimate);
        let mut violation = false;
        if needed_beyond_estimate > 0 {
            let deduct = needed_beyond_estimate.min(self.remaining);
            self.remaining -= deduct;
            escrow.overflow_deducted = escrow
                .overflow_deducted
                .saturating_add(needed_beyond_estimate);
            if !escrow.violation_recorded {
                escrow.violation_recorded = true;
                self.violations = self.violations.saturating_add(1);
            }
            violation = true;
        }
        escrow.actual = new_actual;
        self.escrow = Some(escrow);
        if violation {
            Err(BudgetError::Denied(BudgetDenied {
                class: SpendClass::Planning,
                requested: amount,
                available: headroom,
            }))
        } else {
            Ok(())
        }
    }

    /// Charges whatever part of the reserved estimate has not been charged yet.
    /// Useful when a step cannot measure actual cost and must conservatively
    /// bill its full upper bound.
    pub fn charge_reserved(&mut self) -> Result<(), BudgetError> {
        let remaining = self
            .step_remaining_estimate()
            .ok_or(BudgetError::NoActiveStep)?;
        self.charge_work(remaining)
    }

    /// Settles the active planning step with its total actual cost, refunding
    /// unused estimate. `actual` may be the measured cost or the amount
    /// already charged; the higher of the two is used. Must be called exactly
    /// once per `begin_planning`.
    pub fn settle_planning(&mut self, actual: u64) -> Result<StepSettlement, BudgetError> {
        let escrow = self.escrow.take().ok_or(BudgetError::NoActiveStep)?;
        let reported = actual.max(escrow.actual);
        let covered = escrow.estimate.saturating_add(escrow.overflow_deducted);
        if reported > covered {
            self.remaining = self.remaining.saturating_sub(reported - covered);
        }
        let refunded = if reported < escrow.estimate {
            let refund = escrow.estimate - reported;
            self.remaining = self.remaining.saturating_add(refund);
            refund
        } else {
            0
        };
        let estimate_exceeded = reported > escrow.estimate;
        if estimate_exceeded && !escrow.violation_recorded {
            self.violations = self.violations.saturating_add(1);
        }
        self.planning_spent = self.planning_spent.saturating_add(reported);
        Ok(StepSettlement {
            estimate: escrow.estimate,
            actual: reported,
            refunded,
            estimate_exceeded,
        })
    }

    /// Aborts the active step, settling only what was already charged.
    pub fn abort_planning(&mut self) -> Result<StepSettlement, BudgetError> {
        let charged = self.step_charged().ok_or(BudgetError::NoActiveStep)?;
        self.settle_planning(charged)
    }

    /// Records planning spend outside a metered step. Callers should gate with
    /// `can_start_planning` first; this method records real spending even if
    /// it breaches the envelope, flags a violation, and returns `Denied`.
    pub fn charge_planning(&mut self, amount: u64) -> Result<(), BudgetError> {
        if self.escrow.is_some() {
            return Err(BudgetError::StepInProgress);
        }
        let available = self.planning_available();
        let actual = amount.min(self.remaining);
        self.remaining -= actual;
        self.planning_spent = self.planning_spent.saturating_add(actual);
        if amount > available || actual < amount {
            self.violations = self.violations.saturating_add(1);
            return Err(BudgetError::Denied(BudgetDenied {
                class: SpendClass::Planning,
                requested: amount,
                available,
            }));
        }
        Ok(())
    }

    /// Records dispatch spend outside a metered step. Dispatch may use the
    /// dispatch reserve and unspent planning room, never the finish reserve.
    /// Callers should gate with `can_dispatch` first.
    pub fn charge_dispatch(&mut self, amount: u64) -> Result<(), BudgetError> {
        if self.escrow.is_some() {
            return Err(BudgetError::StepInProgress);
        }
        let available = self.dispatch_available();
        let actual = amount.min(self.remaining);
        self.remaining -= actual;
        self.dispatch_spent = self.dispatch_spent.saturating_add(actual);
        if amount > available || actual < amount {
            self.violations = self.violations.saturating_add(1);
            return Err(BudgetError::Denied(BudgetDenied {
                class: SpendClass::Dispatch,
                requested: amount,
                available,
            }));
        }
        Ok(())
    }

    /// Records finish/bookkeeping spend. Finish may draw from the finish
    /// reserve. Callers should gate with `can_finish` first.
    pub fn charge_finish(&mut self, amount: u64) -> Result<(), BudgetError> {
        if self.escrow.is_some() {
            return Err(BudgetError::StepInProgress);
        }
        let available = self.remaining;
        let actual = amount.min(available);
        self.remaining -= actual;
        self.finish_spent = self.finish_spent.saturating_add(actual);
        if actual < amount {
            self.violations = self.violations.saturating_add(1);
            return Err(BudgetError::Denied(BudgetDenied {
                class: SpendClass::Finish,
                requested: amount,
                available,
            }));
        }
        Ok(())
    }

    /// Checks then records a planning charge without mutating state on denial.
    pub fn try_charge_planning(&mut self, amount: u64) -> Result<(), BudgetError> {
        if !self.can_start_planning(amount) {
            return Err(BudgetError::Denied(BudgetDenied {
                class: SpendClass::Planning,
                requested: amount,
                available: self.planning_available(),
            }));
        }
        self.charge_planning(amount)
    }

    /// Checks then records a dispatch charge without mutating state on denial.
    pub fn try_charge_dispatch(&mut self, amount: u64) -> Result<(), BudgetError> {
        if !self.can_dispatch(amount) {
            return Err(BudgetError::Denied(BudgetDenied {
                class: SpendClass::Dispatch,
                requested: amount,
                available: self.dispatch_available(),
            }));
        }
        self.charge_dispatch(amount)
    }

    /// Checks then records a finish charge without mutating state on denial.
    pub fn try_charge_finish(&mut self, amount: u64) -> Result<(), BudgetError> {
        if !self.can_finish(amount) {
            return Err(BudgetError::Denied(BudgetDenied {
                class: SpendClass::Finish,
                requested: amount,
                available: self.finish_available(),
            }));
        }
        self.charge_finish(amount)
    }

    /// Reconciles with the authoritative meter reading. The window only moves
    /// downward and returns the unaccounted difference. Must be called outside
    /// an active step; steps account their own spend with `charge_work`.
    pub fn observe_remaining(&mut self, observed: u64) -> Result<u64, BudgetError> {
        if self.escrow.is_some() {
            return Err(BudgetError::StepInProgress);
        }
        if observed < self.remaining {
            let delta = self.remaining - observed;
            self.remaining = observed;
            self.unaccounted_spent = self.unaccounted_spent.saturating_add(delta);
            Ok(delta)
        } else {
            Ok(0)
        }
    }

    /// Convenience wrapper reconciling with a `BudgetMeter`.
    pub fn sync_meter<M: BudgetMeter + ?Sized>(&mut self, meter: &M) -> Result<u64, BudgetError> {
        self.observe_remaining(meter.budget_left())
    }
}

/// Reserves the estimate for `step`, runs one bounded step, and settles it.
///
/// Returns `Err(BudgetDenied)` without calling the step when the worst-case
/// estimate does not fit the planning envelope. Estimate breaches reported by
/// the step are surfaced through `MeteredStepOutput::settlement` and the
/// window's violation counter.
pub fn run_metered_step<S: MeteredStep>(
    step: &mut S,
    window: &mut BudgetWindow,
    context: &mut S::Context,
    work_units: u32,
) -> Result<MeteredStepOutput<S::Cursor>, BudgetError> {
    let estimate = step.estimate_upper(work_units);
    window.begin_planning(estimate)?;
    let result = step.step(window, context);
    let charged = window.step_charged().unwrap_or(0);
    let settlement = window.settle_planning(charged)?;
    Ok(MeteredStepOutput { result, settlement })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn standard_window(remaining: u64) -> BudgetWindow {
        BudgetWindow::new(
            remaining,
            7,
            CallbackRole::Tick,
            BudgetPolicy::new(30_000, 70_000).with_planning_ceiling(400_000),
        )
    }

    #[test]
    fn reserves_partition_a_500k_callback() {
        let mut window = standard_window(500_000);
        assert_eq!(window.frame(), 7);
        assert_eq!(window.role(), CallbackRole::Tick);
        assert_eq!(window.finish_reserve(), 30_000);
        assert_eq!(window.dispatch_reserve(), 70_000);
        assert_eq!(window.reserves_total(), 100_000);
        assert_eq!(window.planning_available(), 400_000);
        assert_eq!(window.dispatch_available(), 470_000);
        assert_eq!(window.finish_available(), 500_000);
        assert!(window.can_start_planning(400_000));
        assert!(!window.can_start_planning(400_001));
        assert!(window.can_dispatch(470_000));
        assert!(!window.can_dispatch(470_001));

        window.begin_planning(400_000).unwrap();
        assert_eq!(window.remaining(), 100_000);
        assert_eq!(window.planning_available(), 0);
        window.charge_work(390_000).unwrap();
        let settlement = window.settle_planning(390_000).unwrap();
        assert_eq!(
            settlement,
            StepSettlement {
                estimate: 400_000,
                actual: 390_000,
                refunded: 10_000,
                estimate_exceeded: false,
            }
        );
        assert_eq!(window.remaining(), 110_000);
        assert_eq!(window.planning_spent(), 390_000);
        assert_eq!(window.planning_available(), 10_000);

        window.try_charge_dispatch(70_000).unwrap();
        assert_eq!(window.remaining(), 40_000);
        window.try_charge_finish(40_000).unwrap();
        assert_eq!(window.remaining(), 0);
        assert_eq!(window.dispatch_spent(), 70_000);
        assert_eq!(window.finish_spent(), 40_000);
        assert_eq!(window.total_spent(), 500_000);
        assert!(!window.has_violation());
    }

    #[test]
    fn low_and_oscillating_budgets_keep_reserves() {
        for remaining in [500_000u64, 250_000, 100_000] {
            let window = standard_window(remaining);
            let expected = remaining.saturating_sub(100_000).min(400_000);
            assert_eq!(window.planning_available(), expected, "budget {remaining}");
            assert_eq!(window.dispatch_available(), remaining - 30_000);
            assert_eq!(window.finish_available(), remaining);
        }

        // With 100,000 remaining, reserves consume the whole budget: planning
        // is denied, while urgent dispatch and finish still have their room.
        let mut low = standard_window(100_000);
        assert_eq!(low.planning_available(), 0);
        assert!(!low.can_start_planning(1));
        assert!(!low.can_start_planning(0));
        assert!(matches!(
            low.begin_planning(1),
            Err(BudgetError::Denied(BudgetDenied {
                class: SpendClass::Planning,
                requested: 1,
                available: 0,
            }))
        ));
        assert_eq!(low.remaining(), 100_000);
        low.try_charge_dispatch(70_000).unwrap();
        assert_eq!(low.remaining(), 30_000);
        assert!(!low.can_dispatch(1));
        low.try_charge_finish(30_000).unwrap();
        assert_eq!(low.remaining(), 0);

        // A fresh window each callback handles oscillating host budgets; the
        // previous callback's window never leaks either way.
        let budgets = [500_000u64, 100_000, 250_000, 500_000, 40_000];
        let mut planned = 0;
        for (offset, budget) in budgets.into_iter().enumerate() {
            let frame = 10 + offset as u64;
            let mut window = BudgetWindow::new(
                budget,
                frame,
                CallbackRole::Tick,
                BudgetPolicy::new(30_000, 70_000).with_planning_ceiling(400_000),
            );
            while window.planning_available() >= 25_000 {
                window.begin_planning(25_000).unwrap();
                window.charge_work(25_000).unwrap();
                window.settle_planning(25_000).unwrap();
                planned += 1;
            }
            assert!(
                window.remaining() >= 100_000 || window.planning_spent() == 0 || budget < 100_000
            );
            assert!(!window.has_violation());
        }
        assert_eq!(planned, 16 + 0 + 6 + 16 + 0);
    }

    #[test]
    fn planning_never_spends_into_reserves_even_after_ceiling_room() {
        let mut window = standard_window(500_000);
        window.begin_planning(400_000).unwrap();
        window.charge_work(400_000).unwrap();
        window.settle_planning(400_000).unwrap();
        assert_eq!(window.remaining(), 100_000);
        assert_eq!(window.planning_available(), 0);
        assert!(matches!(
            window.begin_planning(1),
            Err(BudgetError::Denied(_))
        ));

        // Without a ceiling, reserves still bound planning.
        let mut no_ceiling = BudgetWindow::new(
            500_000,
            0,
            CallbackRole::Tick,
            BudgetPolicy::new(30_000, 70_000),
        );
        assert_eq!(no_ceiling.planning_available(), 400_000);
        no_ceiling.try_charge_planning(400_000).unwrap();
        assert_eq!(no_ceiling.planning_available(), 0);
        no_ceiling.try_charge_dispatch(70_000).unwrap();
        assert_eq!(no_ceiling.remaining(), 30_000);
        assert_eq!(no_ceiling.dispatch_available(), 0);
        no_ceiling.try_charge_finish(30_000).unwrap();
        assert_eq!(no_ceiling.remaining(), 0);
        assert!(!no_ceiling.has_violation());
    }

    #[test]
    fn dispatch_cannot_consume_finish_reserve() {
        let mut window = standard_window(100_000);
        window.try_charge_dispatch(70_000).unwrap();
        assert_eq!(window.remaining(), 30_000);
        assert_eq!(window.dispatch_available(), 0);
        let before = window.remaining();
        let err = window.try_charge_dispatch(1).unwrap_err();
        assert_eq!(
            err.denied().unwrap(),
            BudgetDenied {
                class: SpendClass::Dispatch,
                requested: 1,
                available: 0,
            }
        );
        assert_eq!(window.remaining(), before);

        // Post-charge recording still records the real breach truthfully and
        // flags it, but try_* gating already prevented it in normal use.
        let err = window.charge_dispatch(10).unwrap_err();
        assert!(err.denied().is_some());
        assert_eq!(window.remaining(), 29_990);
        assert_eq!(window.violations(), 1);
    }

    #[test]
    fn overspending_beyond_estimate_is_accounted_and_flagged() {
        let mut window = standard_window(500_000);
        window.begin_planning(100_000).unwrap();
        assert_eq!(window.remaining(), 400_000);
        assert_eq!(window.step_remaining_estimate(), Some(100_000));
        window.charge_work(60_000).unwrap();
        assert_eq!(window.remaining(), 400_000);
        assert_eq!(window.step_charged(), Some(60_000));
        let err = window.charge_work(50_000).unwrap_err();
        assert_eq!(
            err.denied().unwrap(),
            BudgetDenied {
                class: SpendClass::Planning,
                requested: 50_000,
                available: 40_000,
            }
        );
        assert_eq!(window.remaining(), 390_000);
        assert!(window.is_step_active());
        let settlement = window.settle_planning(110_000).unwrap();
        assert_eq!(
            settlement,
            StepSettlement {
                estimate: 100_000,
                actual: 110_000,
                refunded: 0,
                estimate_exceeded: true,
            }
        );
        assert_eq!(window.remaining(), 390_000);
        assert_eq!(window.planning_spent(), 110_000);
        assert_eq!(window.violations(), 1);
        assert!(window.has_violation());
    }

    #[test]
    fn settlement_with_lower_reported_actual_never_undercounts_charges() {
        let mut window = standard_window(500_000);
        window.begin_planning(100_000).unwrap();
        window.charge_work(40_000).unwrap();
        let settlement = window.settle_planning(10_000).unwrap();
        assert_eq!(settlement.actual, 40_000);
        assert_eq!(settlement.refunded, 60_000);
        assert_eq!(window.remaining(), 460_000);
        assert_eq!(window.planning_spent(), 40_000);
        assert!(!settlement.estimate_exceeded);
    }

    #[test]
    fn abort_refunds_unused_escrow() {
        let mut window = standard_window(500_000);
        window.begin_planning(150_000).unwrap();
        window.charge_work(12_000).unwrap();
        let settlement = window.abort_planning().unwrap();
        assert_eq!(settlement.actual, 12_000);
        assert_eq!(settlement.refunded, 138_000);
        assert_eq!(window.remaining(), 488_000);
        assert_eq!(window.planning_spent(), 12_000);
        assert!(matches!(
            window.settle_planning(0),
            Err(BudgetError::NoActiveStep)
        ));
        assert!(matches!(
            window.charge_work(1),
            Err(BudgetError::NoActiveStep)
        ));
    }

    #[test]
    fn roles_restrict_planning_and_dispatch_but_not_safe_finish() {
        let policy = BudgetPolicy::new(10_000, 20_000).with_planning_ceiling(300_000);

        let mut event = BudgetWindow::new(500_000, 1, CallbackRole::Event, policy);
        assert_eq!(event.planning_available(), 0);
        assert!(!event.can_start_planning(1));
        assert_eq!(event.dispatch_available(), 490_000);
        event.try_charge_dispatch(20_000).unwrap();
        event.try_charge_finish(5_000).unwrap();
        assert_eq!(event.remaining(), 475_000);

        let mut render = BudgetWindow::new(500_000, 2, CallbackRole::Render, policy);
        assert_eq!(render.planning_available(), 0);
        assert_eq!(render.dispatch_available(), 0);
        assert!(!render.can_start_planning(1));
        assert!(!render.can_dispatch(1));
        assert!(matches!(
            render.try_charge_dispatch(1),
            Err(BudgetError::Denied(_))
        ));
        assert_eq!(render.remaining(), 500_000);
        render.try_charge_finish(10_000).unwrap();
        assert_eq!(render.remaining(), 490_000);

        let maintenance = BudgetWindow::new(500_000, 3, CallbackRole::Maintenance, policy);
        assert!(maintenance.can_start_planning(1));
        assert!(maintenance.can_dispatch(1));
        assert!(maintenance.can_finish(1));

        let tick = BudgetWindow::new(500_000, 4, CallbackRole::Tick, policy);
        assert!(tick.role().allows_planning());
        assert!(tick.role().allows_dispatch());
        assert!(tick.role().is_authoritative());
        assert!(!CallbackRole::Render.is_authoritative());
    }

    #[test]
    fn dynamic_reserves_and_ceiling_adjustments_apply_immediately() {
        let mut window = standard_window(500_000);
        assert_eq!(window.planning_available(), 400_000);

        window.set_finish_reserve(100_000);
        assert_eq!(window.planning_available(), 330_000);
        window.set_dispatch_reserve(150_000);
        assert_eq!(window.planning_available(), 250_000);
        assert_eq!(window.dispatch_available(), 400_000);
        window.set_planning_ceiling(Some(200_000));
        assert_eq!(window.planning_available(), 200_000);

        window.begin_planning(200_000).unwrap();
        window.charge_work(200_000).unwrap();
        window.settle_planning(200_000).unwrap();
        assert_eq!(window.remaining(), 300_000);
        assert_eq!(window.planning_available(), 0);

        window.set_finish_reserve(30_000);
        window.set_dispatch_reserve(70_000);
        window.set_planning_ceiling(None);
        assert_eq!(window.planning_available(), 200_000);
        window.set_planning_ceiling(Some(200_000));
        assert_eq!(window.planning_available(), 0);
    }

    struct ChargeStep {
        upper: u64,
        actual: u64,
        result: StepResult<u32>,
        calls: u32,
    }

    impl MeteredStep for ChargeStep {
        type Cursor = u32;
        type Context = ();

        fn estimate_upper(&self, _work_units: u32) -> u64 {
            self.upper
        }

        fn step(
            &mut self,
            window: &mut BudgetWindow,
            _context: &mut Self::Context,
        ) -> StepResult<Self::Cursor> {
            self.calls += 1;
            if self.actual > 0 {
                window.charge_work(self.actual).unwrap();
            }
            self.result
        }
    }

    #[test]
    fn metered_step_helper_reserves_charges_and_settles() {
        let mut window = standard_window(500_000);
        let mut context = ();
        let mut step = ChargeStep {
            upper: 120_000,
            actual: 70_000,
            result: StepResult::Progress(9),
            calls: 0,
        };
        let output = run_metered_step(&mut step, &mut window, &mut context, 16).unwrap();
        assert_eq!(output.result, StepResult::Progress(9));
        assert_eq!(output.settlement.actual, 70_000);
        assert_eq!(output.settlement.refunded, 50_000);
        assert_eq!(window.remaining(), 430_000);
        assert_eq!(step.calls, 1);

        let mut too_big = ChargeStep {
            upper: 330_001,
            actual: 0,
            result: StepResult::Done,
            calls: 0,
        };
        let err = run_metered_step(&mut too_big, &mut window, &mut context, 1).unwrap_err();
        assert_eq!(
            err.denied().unwrap(),
            BudgetDenied {
                class: SpendClass::Planning,
                requested: 330_001,
                available: 330_000,
            }
        );
        assert_eq!(too_big.calls, 0);
        assert_eq!(window.remaining(), 430_000);
        assert!(!window.is_step_active());
    }

    #[test]
    fn step_result_helpers_cover_all_variants() {
        assert!(StepResult::<u32>::Progress(3).is_progress());
        assert!(!StepResult::<u32>::Done.is_progress());
        assert!(StepResult::<u32>::Done.is_terminal());
        assert!(StepResult::<u32>::Cancelled.is_terminal());
        assert!(!StepResult::<u32>::WaitingFacts.is_terminal());
        assert!(!StepResult::<u32>::Backpressure.is_terminal());
        assert_eq!(StepResult::Progress(3).cursor(), Some(&3));
        assert_eq!(StepResult::<u32>::Done.cursor(), None);
        assert_eq!(
            StepResult::Progress(4).map_cursor(|c| c * 2),
            StepResult::Progress(8)
        );
        assert_eq!(
            StepResult::<u32>::WaitingFacts.map_cursor(|c| c * 2),
            StepResult::WaitingFacts
        );
    }

    struct StubMeter(u64);
    impl BudgetMeter for StubMeter {
        fn budget_left(&self) -> u64 {
            self.0
        }
    }

    #[test]
    fn meter_observations_only_reduce_and_require_no_active_step() {
        let mut window = standard_window(500_000);
        let meter = StubMeter(470_000);
        assert_eq!(window.sync_meter(&meter).unwrap(), 30_000);
        assert_eq!(window.remaining(), 470_000);
        assert_eq!(window.unaccounted_spent(), 30_000);
        assert_eq!(window.planning_available(), 370_000);
        assert_eq!(window.observe_remaining(600_000).unwrap(), 0);
        assert_eq!(window.remaining(), 470_000);

        window.begin_planning(10_000).unwrap();
        assert!(matches!(
            window.observe_remaining(400_000),
            Err(BudgetError::StepInProgress)
        ));
        assert_eq!(window.remaining(), 460_000);
        assert!(matches!(
            window.charge_dispatch(1),
            Err(BudgetError::StepInProgress)
        ));
        assert!(matches!(
            window.charge_finish(1),
            Err(BudgetError::StepInProgress)
        ));
        assert!(matches!(
            window.charge_planning(1),
            Err(BudgetError::StepInProgress)
        ));
        window.settle_planning(0).unwrap();
        assert_eq!(window.remaining(), 470_000);
    }

    #[test]
    fn direct_planning_charge_gates_and_records_breach() {
        let mut window = standard_window(500_000);
        window.try_charge_planning(100_000).unwrap();
        assert_eq!(window.planning_spent(), 100_000);
        assert_eq!(window.planning_available(), 300_000);
        let before = window.remaining();
        let err = window.try_charge_planning(300_001).unwrap_err();
        assert_eq!(
            err.denied().unwrap(),
            BudgetDenied {
                class: SpendClass::Planning,
                requested: 300_001,
                available: 300_000,
            }
        );
        assert_eq!(window.remaining(), before);
        assert_eq!(window.violations(), 0);

        let err = window.charge_planning(300_001).unwrap_err();
        assert!(err.denied().is_some());
        assert_eq!(window.planning_spent(), 400_001);
        assert_eq!(window.violations(), 1);
        assert_eq!(window.planning_available(), 0);
    }
}
