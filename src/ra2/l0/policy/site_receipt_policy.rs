//! Native typed placement-receipt state machine, ported from
//! `assist/build.rs` (`SitePhase`, `SiteJob`) and `control/intent.rs`
//! (`IntentReceipt`, `AdmissionStatus`). This is a paid/ready structure
//! placement lifecycle keyed by an exact proposal tick, distinct from the
//! paid-placement world contract in `shared::placement_job`.
//!
//! A receipt is not execution: only matching `PlacementProposed { cell, tick }`
//! accepts admission. Stale or late receipts never overwrite a newer phase.
use std::collections::BTreeMap;

/// Native `build.rs`: retry after two seconds of movement/search time.
pub const SITE_RETRY_FRAMES: u64 = 30;
/// Native `control/board.rs::INTENT_ISSUE_COOLDOWN`.
pub const INTENT_ISSUE_COOLDOWN: u64 = 15;
/// Native `SITE_PLACEMENT_SETTLE_FRAMES = INTENT_ISSUE_COOLDOWN + 1` (=16).
pub const SITE_PLACEMENT_SETTLE_FRAMES: u64 = INTENT_ISSUE_COOLDOWN + 1;
pub const SITE_CLEAR_RETRY_FRAMES: u64 = 30;
pub const SITE_CLEAR_TIMEOUT_FRAMES: u64 = 180;
pub const SITE_CLEAR_RANK: u8 = 5;
pub const SITE_PREFLIGHT_RETRY_FRAMES: u64 = 150;
/// Native `control/placement.rs::PLACEMENT_ATTEMPTS`.
pub const PLACEMENT_ATTEMPTS: u32 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionDelay { ManualPriority, BoardBudget, NativeCapacity, Cooldown }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionRefusal { ControlGate, NativeQueue }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionStatus {
    Queued,
    Deferred(AdmissionDelay),
    Refused(AdmissionRefusal),
    SuppressedByGroup,
}

/// The intent subset needed to correlate a typed placement receipt. Native
/// `intent.rs` covers every house intent; only `PlaceBuilding` drives a
/// placement job, other variants are retained for receipt parsing parity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    QueueProduction { type_id: i64 },
    CancelProduction { type_id: i64, all: bool },
    SuspendProduction { category: i64 },
    TakeProduct { category: i64 },
    PlaceBuilding { type_id: i64, cell: (u16, u16) },
    SellBuilding { entity_id: u64 },
    UndeployBuilding { entity_id: u64 },
    LaunchSuperWeapon { sw_type_id: i64, cell: (u16, u16) },
}

/// One surviving house-intent proposal in a board step. Tick + intent are
/// correlation hints, not a unique persistent native attempt ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntentReceipt {
    pub tick: u64,
    pub intent: Intent,
    pub status: AdmissionStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SitePhase {
    #[default]
    Search,
    Clearing { cell: (u16, u16), since: u64 },
    PlacementProposed { cell: (u16, u16), tick: u64 },
    AwaitingPlacement { cell: (u16, u16) },
    WaitingForSpace,
}

/// Native command-feedback attempt identity for placement execution binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AttemptId(pub u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attempt { pub id: AttemptId, pub issued_at: u64 }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionStatus { Applied, Refused }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Execution {
    pub attempt: Attempt,
    pub tick: u64,
    pub product: Option<u64>,
    pub status: ExecutionStatus,
}

/// The lifecycle of a paid-for, ready building. Fields are public for
/// diagnostics/tests; production state transitions go through methods.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SiteJob {
    pub attempt: u32,
    pub retry_at: u64,
    pub phase: SitePhase,
    pub exit_page: usize,
    pub exit_next: Option<usize>,
    pub exhausted_since: Option<u64>,
    pub product_entity: Option<u64>,
    pub attempt_id: Option<AttemptId>,
}

impl SiteJob {
    pub fn ready(&self, now: u64) -> bool {
        now >= self.retry_at
    }
    pub fn propose_placement(&mut self, cell: (u16, u16), now: u64) {
        self.attempt_id = None;
        self.phase = SitePhase::PlacementProposed { cell, tick: now };
        self.retry_at = now.saturating_add(SITE_PLACEMENT_SETTLE_FRAMES);
    }
    /// Match both the cell and the proposal tick. A late or unrelated
    /// admission must not change a newer placement job.
    pub fn placement_admission(&mut self, cell: (u16, u16), tick: u64, status: AdmissionStatus) {
        if self.phase != (SitePhase::PlacementProposed { cell, tick }) {
            return;
        }
        self.phase = if status == AdmissionStatus::Queued {
            SitePhase::AwaitingPlacement { cell }
        } else {
            SitePhase::Search
        };
        self.retry_at = tick.saturating_add(SITE_PLACEMENT_SETTLE_FRAMES);
    }
    /// Apply one typed receipt; returns true only when it matched this
    /// proposal's cell and tick and therefore changed job state.
    pub fn apply_receipt(&mut self, receipt: &IntentReceipt) -> bool {
        let Intent::PlaceBuilding { cell, .. } = receipt.intent else {
            return false;
        };
        if self.phase != (SitePhase::PlacementProposed { cell, tick: receipt.tick }) {
            return false;
        }
        self.placement_admission(cell, receipt.tick, receipt.status);
        true
    }
    pub fn bind_attempt(&mut self, cell: (u16, u16), attempt: Attempt) {
        if self.phase == (SitePhase::AwaitingPlacement { cell })
            && self.retry_at == attempt.issued_at.saturating_add(SITE_PLACEMENT_SETTLE_FRAMES)
        {
            self.attempt_id = Some(attempt.id);
        }
    }
    pub fn native_execution(&mut self, receipt: &Execution) {
        if self.attempt_id != Some(receipt.attempt.id) {
            return;
        }
        self.attempt_id = None;
        if receipt.status == ExecutionStatus::Refused {
            self.phase = SitePhase::Search;
        }
    }
    pub fn advance(&mut self, now: u64) {
        self.attempt_id = None;
        self.attempt = (self.attempt + 1) % PLACEMENT_ATTEMPTS;
        self.phase = SitePhase::Search;
        self.retry_at = if self.attempt == 0 {
            self.exit_page = self.exit_next.take().unwrap_or(0);
            now.saturating_add(SITE_RETRY_FRAMES)
        } else {
            now
        };
    }
    pub fn clear(&mut self, cell: (u16, u16), now: u64) {
        self.phase = SitePhase::Clearing { cell, since: now };
        self.retry_at = now.saturating_add(SITE_CLEAR_RETRY_FRAMES);
    }
    pub fn retried_clear(&mut self, now: u64) {
        self.retry_at = now.saturating_add(SITE_CLEAR_RETRY_FRAMES);
    }
    pub fn no_space(&mut self, now: u64) {
        self.attempt = 0;
        self.exit_page = 0;
        self.exit_next = None;
        self.exhausted_since.get_or_insert(now);
        self.phase = SitePhase::WaitingForSpace;
        self.retry_at = now.saturating_add(SITE_PREFLIGHT_RETRY_FRAMES);
    }
    pub fn continue_exit_scan(&mut self, next: usize, now: u64) {
        self.attempt = 0;
        self.exit_page = next;
        self.exit_next = None;
        // A page without a site is not a globally exhausted survey.
        self.phase = SitePhase::WaitingForSpace;
        self.retry_at = now.saturating_add(SITE_PREFLIGHT_RETRY_FRAMES);
    }
}

/// Per-building-type jobs, mirroring `AssistBrain::site_jobs` routing for
/// typed `IntentReceipt`s. Receipts for other intents/types do not mutate.
#[derive(Debug, Default)]
pub struct SiteJobs {
    jobs: BTreeMap<i64, SiteJob>,
}
impl SiteJobs {
    pub fn new() -> Self { Self::default() }
    pub fn get(&self, type_id: i64) -> Option<&SiteJob> { self.jobs.get(&type_id) }
    pub fn get_mut(&mut self, type_id: i64) -> Option<&mut SiteJob> { self.jobs.get_mut(&type_id) }
    pub fn insert(&mut self, type_id: i64, job: SiteJob) -> Option<SiteJob> {
        self.jobs.insert(type_id, job)
    }
    pub fn intent_receipts(&mut self, receipts: &[IntentReceipt]) -> usize {
        let mut applied = 0;
        for receipt in receipts {
            if let Intent::PlaceBuilding { type_id, .. } = receipt.intent
                && let Some(job) = self.jobs.get_mut(&type_id)
                && job.apply_receipt(receipt)
            {
                applied += 1;
            }
        }
        applied
    }
}

#[cfg(test)]
mod site_receipt_tests {
    use super::*;

    #[test]
    fn typed_placement_receipts_preserve_candidate_and_reject_stale_evidence() {
        let ty = 22i64;
        let cell = (18u16, 22u16);
        let mut jobs = SiteJobs::new();
        let mut job = SiteJob::default();
        job.propose_placement(cell, 100);
        jobs.insert(ty, job);
        let receipt = |tick, status| IntentReceipt {
            tick,
            intent: Intent::PlaceBuilding { type_id: ty, cell },
            status,
        };
        // Stale tick 99 is ignored even with a matching cell.
        assert_eq!(jobs.intent_receipts(&[receipt(99, AdmissionStatus::Queued)]), 0);
        assert!(matches!(jobs.get(ty).unwrap().phase,
            SitePhase::PlacementProposed { cell: (18, 22), tick: 100 }));
        assert_eq!(jobs.intent_receipts(&[receipt(100,
            AdmissionStatus::Deferred(AdmissionDelay::BoardBudget))]), 1);
        let job = jobs.get_mut(ty).unwrap();
        assert_eq!(job.phase, SitePhase::Search);
        assert_eq!(job.attempt, 0);
        assert!(!job.ready(115));
        assert!(job.ready(116));
        job.propose_placement(cell, 116);
        assert_eq!(*job, SiteJob { phase: SitePhase::PlacementProposed { cell, tick: 116 },
            retry_at: 132, ..SiteJob::default() });
        // A queued receipt enters AwaitingPlacement; late Cooldown cannot erase it.
        assert_eq!(jobs.intent_receipts(&[receipt(116, AdmissionStatus::Queued)]), 1);
        assert_eq!(jobs.get(ty).unwrap().phase, SitePhase::AwaitingPlacement { cell });
        assert_eq!(jobs.intent_receipts(&[receipt(116,
            AdmissionStatus::Deferred(AdmissionDelay::Cooldown))]), 0);
        assert_eq!(jobs.get(ty).unwrap().phase, SitePhase::AwaitingPlacement { cell });
        // Non-place intent is never applied.
        let mut solo = SiteJob::default();
        solo.propose_placement(cell, 116);
        assert!(!solo.apply_receipt(&IntentReceipt { tick: 116,
            intent: Intent::CancelProduction { type_id: 22, all: false },
            status: AdmissionStatus::Queued }));
    }

    #[test]
    fn site_job_waits_for_place_feedback_before_advancing() {
        let mut job = SiteJob::default();
        job.propose_placement((18, 22), 100);
        assert!(matches!(job.phase, SitePhase::PlacementProposed { cell: (18, 22), tick: 100 }));
        job.placement_admission((18, 22), 100, AdmissionStatus::Queued);
        assert!(matches!(job.phase, SitePhase::AwaitingPlacement { cell: (18, 22) }));
        assert!(!job.ready(115));
        assert_eq!(job.attempt, 0, "no candidate is skipped by a new frame");
        assert!(job.ready(116));
        job.advance(116);
        assert_eq!(job.attempt, 1);
        assert_eq!(job.phase, SitePhase::Search);
    }

    #[test]
    fn site_job_clearing_has_a_bound_and_preserves_the_ready_product() {
        let mut job = SiteJob::default();
        job.clear((21, 24), 100);
        assert!(!job.ready(129));
        assert!(job.ready(130));
        job.retried_clear(130);
        assert!(matches!(job.phase, SitePhase::Clearing { cell: (21, 24), since: 100 }));
        assert!(!job.ready(159));
        job.advance(280);
        assert_eq!(job.attempt, 1);
        assert_eq!(job.phase, SitePhase::Search);
        job.no_space(300);
        assert_eq!(job.phase, SitePhase::WaitingForSpace);
        assert!(!job.ready(449));
        assert!(job.ready(450));
    }

    #[test]
    fn site_pages_do_not_mark_partial_search_exhausted() {
        let mut job = SiteJob::default();
        job.continue_exit_scan(128, 100);
        assert_eq!(job.exit_page, 128);
        assert!(job.exhausted_since.is_none());
        assert!(!job.ready(249));
        assert!(job.ready(250));
        job.continue_exit_scan(256, 250);
        assert_eq!(job.exit_page, 256);
        assert!(job.exhausted_since.is_none());
        job.no_space(400);
        assert_eq!(job.exit_page, 0);
        assert_eq!(job.exhausted_since, Some(400));
        job.propose_placement((11, 12), 600);
        assert_eq!(job.exhausted_since, Some(400), "proposal is not a receipt");
        job.no_space(900);
        assert_eq!(job.exhausted_since, Some(400));
        job.exit_next = Some(128);
        job.attempt = PLACEMENT_ATTEMPTS - 1;
        job.advance(1000);
        assert_eq!(job.attempt, 0);
        assert_eq!(job.exit_page, 128);
        assert_eq!(job.retry_at, 1030);
    }

    #[test]
    fn bound_attempt_and_refused_native_execution_return_to_search() {
        let mut job = SiteJob::default();
        job.propose_placement((5, 6), 10);
        job.placement_admission((5, 6), 10, AdmissionStatus::Queued);
        let attempt = Attempt { id: AttemptId(7), issued_at: 10 };
        job.bind_attempt((5, 6), attempt);
        assert_eq!(job.attempt_id, Some(AttemptId(7)));
        // Wrong attempt is ignored.
        job.native_execution(&Execution { attempt: Attempt { id: AttemptId(8), issued_at: 10 },
            tick: 20, product: None, status: ExecutionStatus::Refused });
        assert_eq!(job.phase, SitePhase::AwaitingPlacement { cell: (5, 6) });
        job.native_execution(&Execution { attempt, tick: 20, product: None,
            status: ExecutionStatus::Refused });
        assert_eq!(job.phase, SitePhase::Search);
        assert_eq!(job.attempt_id, None);
    }
}
