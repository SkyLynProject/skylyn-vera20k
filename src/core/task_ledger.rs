//! AP-020-P2/P3 core task ledger: exact target reservation index, proposal
//! rollback/terminal release, bounded refusal settlement and the task-bound
//! yard deployment witness. Task/lease ownership remains with Coordinator or
//! the live Board; this is the portable bookkeeping model (see HOOK-12H-08).

use crate::core::{ActorId, TaskId, Tick};
use std::collections::BTreeMap;

pub const TARGET_INDEX_MAX_JOBS: usize = 65_536;
pub const TARGET_INDEX_MIN_JOBS: usize = 32;
/// Native yard result/retry window in frames.
pub const YARD_RETRY_FRAMES: Tick = 150;
/// Native expansion deploy retry interval after an admitted/rejected attempt.
pub const EXPANSION_DEPLOY_RETRY_FRAMES: Tick = 15;
/// Native crate trip ceiling (tasks.rs CRATE_MAX_TRIP_FRAMES).
pub const CRATE_MAX_TRIP_FRAMES: Tick = 1800;

/// Native crate trip duration: 600 + 12 * Chebyshev distance, capped at 1800.
/// Shared by the claim expiry and the task ledger crate_until field.
pub fn crate_trip_frames(from: (u16, u16), to: (u16, u16)) -> Tick {
    let distance = u64::from(from.0.abs_diff(to.0).max(from.1.abs_diff(to.1)));
    600u64.saturating_add(distance.saturating_mul(12)).min(CRATE_MAX_TRIP_FRAMES)
}
/// Native maker journey tuple: (planned destination, actual destination, tick).
pub type MakerJourney = ((u16, u16), (u16, u16), Tick);

/// Native tracked intent kinds (see reference assist/tracked.rs). Used by the
/// TaskLedger::permits gate; tactical Dodge/Avoid and Counter Kite are
/// temporary exceptions rather than job replacements.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TrackedKind {
    Move,
    Attack,
    Engage,
    AttackMove,
    Guard,
    Enter,
    Capture,
    Deploy,
    Dodge,
    Kite,
    Avoid,
    Breach,
    Harvest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum JobKind {
    Crate,
    Engineer,
    Bridge,
    Disarm,
    Spy,
    Garrison,
    Bunker,
    Counter,
    Yard,
    Recycle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Traveling,
    AwaitingResult,
    Interrupted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskEndReason {
    EffectObserved,
    ActorUnavailable,
    ScopeReleased,
    TargetChanged,
    Unconfirmed,
    NoProgress,
    RefusalsExhausted,
    SafetyBlocked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskGoal {
    Move { cell: (u16, u16) },
    AttackMove { cell: (u16, u16) },
    Capture { target: u64 },
    Enter { target: u64 },
    Attack { target: u64 },
    Deploy,
    Grind { target: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Job {
    pub id: TaskId,
    pub kind: JobKind,
    pub target: Option<u64>,
    pub cell: Option<(u16, u16)>,
    pub phase: Phase,
    pub assigned_at: Tick,
    pub last_progress: Tick,
    pub last_cell: (u16, u16),
    pub last_requested: Tick,
    pub refusals: u8,
    pub expected_building: Option<u64>,
    /// Crate jobs expire by distance-derived trip bound (not by visibility).
    pub crate_until: Option<Tick>,
}
impl Job {
    fn same(&self, kind: JobKind, target: Option<u64>, cell: Option<(u16, u16)>) -> bool {
        self.kind == kind && self.target == target && self.cell == cell
    }
    fn squared_to(cell: (u16, u16), at: (u16, u16)) -> i64 {
        let dx = i64::from(cell.0.abs_diff(at.0));
        let dy = i64::from(cell.1.abs_diff(at.1));
        dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
    }
    /// Native observe_progress: movement only counts when the actor moves
    /// strictly closer to its target cell; same-cell oscillation never renews
    /// the crate trip / no-progress clock.
    pub fn observe_progress(&mut self, now: Tick, cell: (u16, u16)) -> bool {
        if cell == self.last_cell { return false; }
        if !self.cell.is_some_and(|at|
            Self::squared_to(cell, at) < Self::squared_to(self.last_cell, at))
        {
            return false;
        }
        self.last_cell = cell;
        self.last_progress = now;
        self.refusals = 0;
        self.phase = Phase::Traveling;
        true
    }
    /// Native stale thresholds; crate jobs also expire at their trip bound.
    pub fn stale(&self, now: Tick) -> bool {
        let no_progress = now.saturating_sub(self.last_progress);
        match self.kind {
            JobKind::Crate => no_progress >= 240
                || self.crate_until.is_none_or(|until| now >= until),
            JobKind::Garrison | JobKind::Bunker => no_progress >= 480,
            JobKind::Engineer | JobKind::Bridge | JobKind::Spy => no_progress >= 450,
            JobKind::Disarm => no_progress >= 240,
            JobKind::Counter => no_progress >= 450,
            JobKind::Yard => no_progress >= 720,
            JobKind::Recycle => no_progress >= 600,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobEnd {
    pub actor: ActorId,
    pub job: Job,
    pub reason: TaskEndReason,
}
impl JobEnd {
    pub fn needs_replan(self) -> bool {
        matches!(
            self.reason,
            TaskEndReason::NoProgress | TaskEndReason::RefusalsExhausted | TaskEndReason::SafetyBlocked
        ) || self.job.kind == JobKind::Counter && self.reason == TaskEndReason::TargetChanged
    }
}

/// Task-bound native deploy request witness. Only queue admission
/// (native conversion lineage) makes it match; a mere L3 proposal does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct YardWitness {
    pub task: TaskId,
    pub queued: bool,
    pub at: Tick,
    pub site: (u16, u16),
    pub expected: u64,
    pub attempt: Option<u64>,
}

/// After a positive native receipt, bind the result/retry journey to the
/// actual submitted plot. Repeated acceptance on the same plot is not
/// additional travel progress and must not advance the bound tick.
pub fn bind_admitted_expansion_plot(journey: &mut MakerJourney,
    site: (u16, u16), now: Tick)
{
    if journey.0 != site {
        *journey = (site, site, now);
    }
}

/// Native short retry cadence for expansion deployment (15 frames); previous
/// timestamp is actor-local and a missing previous attempt is immediately due.
pub fn expansion_retry_due(now: Tick, previous: Option<Tick>) -> bool {
    previous.is_none_or(|at|
        now.saturating_sub(at) >= EXPANSION_DEPLOY_RETRY_FRAMES)
}

pub fn yard_witness_matches(job: &Job, witness: &YardWitness, now: Tick) -> bool {
    witness.queued && witness.task == job.id
        && job.kind == JobKind::Yard && job.phase == Phase::AwaitingResult
        && job.last_requested == witness.at && job.cell == Some(witness.site)
        && job.expected_building == Some(witness.expected)
        && now > witness.at && now.saturating_sub(witness.at) < 150
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct JobProposal {
    at: Tick,
    goal: TaskGoal,
    before: Option<Job>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TargetAudit {
    pub pending_queries: u64,
    pub reserved_queries: u64,
    pub indexed: u64,
    pub scanned: u64,
    pub adds: u64,
    pub removes: u64,
    pub cap_drops: u64,
    pub cap_rearms: u64,
}

type TargetKey = (JobKind, u64);

#[derive(Clone, Debug)]
pub struct TaskLedger {
    jobs: BTreeMap<ActorId, Job>,
    next_task_id: u64,
    proposed: BTreeMap<ActorId, JobProposal>,
    yard_witnesses: BTreeMap<ActorId, YardWitness>,
    target_index_mode: Option<bool>,
    target_counts: Option<BTreeMap<TargetKey, usize>>,
    target_audit: TargetAudit,
}

impl Default for TaskLedger {
    fn default() -> Self { Self::new() }
}

impl TaskLedger {
    pub fn new() -> Self { Self::with_target_index(Some(true)) }

    pub fn with_target_index(mode: Option<bool>) -> Self {
        Self {
            jobs: BTreeMap::new(),
            next_task_id: 1,
            proposed: BTreeMap::new(),
            yard_witnesses: BTreeMap::new(),
            target_index_mode: mode,
            target_counts: (mode == Some(true)).then(BTreeMap::new),
            target_audit: TargetAudit::default(),
        }
    }
    fn key(job: Job) -> Option<TargetKey> {
        job.target.map(|target| (job.kind, target))
    }
    fn update_target_key(&mut self, before: Option<TargetKey>, after: Option<TargetKey>) {
        if before == after {
            return;
        }
        let Some(counts) = self.target_counts.as_mut() else {
            return;
        };
        if let Some(key) = before {
            let count = counts.get_mut(&key).expect("indexed task key");
            *count -= 1;
            if *count == 0 {
                counts.remove(&key);
            }
            self.target_audit.removes = self.target_audit.removes.saturating_add(1);
        }
        if let Some(key) = after {
            *counts.entry(key).or_default() += 1;
            self.target_audit.adds = self.target_audit.adds.saturating_add(1);
        }
    }
    fn insert_job(&mut self, actor: ActorId, job: Job) {
        let old = self.jobs.insert(actor, job).and_then(Self::key);
        if self.target_counts.is_some() && self.jobs.len() > TARGET_INDEX_MAX_JOBS {
            self.target_counts = None;
            self.target_audit.cap_drops = self.target_audit.cap_drops.saturating_add(1);
        } else {
            self.update_target_key(old, Self::key(job));
        }
    }
    fn remove_job(&mut self, actor: ActorId) {
        self.yard_witnesses.remove(&actor);
        let old = self.jobs.remove(&actor).and_then(Self::key);
        self.update_target_key(old, None);
        if self.target_index_mode == Some(true)
            && self.target_counts.is_none()
            && self.jobs.is_empty()
        {
            self.target_counts = Some(BTreeMap::new());
            self.target_audit.cap_rearms = self.target_audit.cap_rearms.saturating_add(1);
        }
    }
    fn indexed_count(&self, kind: JobKind, target: u64) -> Option<usize> {
        if self.jobs.len() < TARGET_INDEX_MIN_JOBS {
            return None;
        }
        self.target_counts.as_ref()
            .map(|counts| counts.get(&(kind, target)).copied().unwrap_or(0))
    }
    pub fn get(&self, actor: ActorId) -> Option<Job> { self.jobs.get(&actor).copied() }
    pub fn entries(&self) -> impl Iterator<Item = (ActorId, Job)> + '_ {
        self.jobs.iter().map(|(&actor, &job)| (actor, job))
    }
    pub fn active(&self, actor: ActorId, kind: JobKind) -> bool {
        self.jobs.get(&actor).is_some_and(|job| job.kind == kind)
    }
    /// Native permit gate for every pass including generic issue: a tactical
    /// dodge/avoid (or Counter kite) is a temporary interruption and always
    /// allowed; otherwise the current durable job must match the goal. No job
    /// means free to issue.
    pub fn permits(&self, actor: ActorId, kind: Option<TrackedKind>, goal: TaskGoal) -> bool {
        let Some(job) = self.jobs.get(&actor) else { return true; };
        if matches!(kind, Some(TrackedKind::Dodge | TrackedKind::Avoid))
            || job.kind == JobKind::Counter && matches!(kind, Some(TrackedKind::Kite))
        {
            return true;
        }
        Self::job_goal(job, goal)
    }
    pub fn pending_at(&self, kind: JobKind, target: u64) -> usize {
        if let Some(count) = self.indexed_count(kind, target) {
            return count;
        }
        self.jobs.values()
            .filter(|job| job.kind == kind && job.target == Some(target))
            .count()
    }
    /// Is any actor other than except holding this exact (kind,target)?
    pub fn reserved(&self, kind: JobKind, target: u64, except: ActorId) -> bool {
        if let Some(count) = self.indexed_count(kind, target) {
            return match count {
                0 => false,
                1 => !self.jobs.get(&except)
                    .is_some_and(|job| Self::key(*job) == Some((kind, target))),
                _ => true,
            };
        }
        self.jobs.iter().any(|(&actor, job)|
            actor != except && job.kind == kind && job.target == Some(target))
    }
    pub fn release(&mut self, actor: ActorId) {
        self.proposed.remove(&actor);
        self.remove_job(actor);
    }
    pub fn begin_request(&mut self, now: Tick, actor: ActorId, goal: TaskGoal) {
        if let Some(proposal) = self.proposed.get(&actor).copied() {
            if proposal.at == now && proposal.goal == goal {
                return;
            }
            self.settle_request(proposal.at, actor, proposal.goal, false);
        }
        self.proposed.insert(actor, JobProposal {
            at: now,
            goal,
            before: self.jobs.get(&actor).copied(),
        });
    }
    /// Settle only the exact proposal. Explicit release already removed its
    /// journal and therefore cannot be resurrected by a late rejection.
    pub fn settle_request(&mut self, now: Tick, actor: ActorId, goal: TaskGoal,
        accepted: bool) -> bool
    {
        let Some(proposal) = self.proposed.get(&actor).copied() else {
            return false;
        };
        if proposal.at != now || proposal.goal != goal {
            return false;
        }
        self.proposed.remove(&actor);
        if !accepted {
            if goal == TaskGoal::Deploy
                && self.yard_witnesses.get(&actor).is_some_and(|w| w.at == now)
            {
                self.yard_witnesses.remove(&actor);
            }
            if let Some(job) = proposal.before {
                self.insert_job(actor, job);
            } else {
                self.remove_job(actor);
            }
        }
        true
    }
    pub fn claim_requested(&mut self, now: Tick, actor: ActorId, kind: JobKind,
        target: Option<u64>, cell: Option<(u16, u16)>, from: (u16, u16), goal: TaskGoal)
    {
        self.begin_request(now, actor, goal);
        self.claim(now, actor, kind, target, cell, from);
    }
    /// Transfer only an existing same-target engineering job, provisionally.
    /// The exact normal Enter receipt settles (accepted) or restores the
    /// original job (rejected); an explicit release/safety scope clear drops
    /// the journal and can never resurrect it. Returns false for wrong
    /// kind/target or when another proposal is already pending for the actor.
    pub fn yield_engineer_to_ferry(&mut self, now: Tick, actor: ActorId,
        target: u64, carrier: u64) -> bool
    {
        if self.proposed.contains_key(&actor)
            || !self.jobs.get(&actor).is_some_and(|job|
                job.kind == JobKind::Engineer && job.target == Some(target))
        {
            return false;
        }
        self.begin_request(now, actor, TaskGoal::Enter { target: carrier });
        self.remove_job(actor);
        true
    }
    pub fn claim(&mut self, now: Tick, actor: ActorId, kind: JobKind,
        target: Option<u64>, cell: Option<(u16, u16)>, from: (u16, u16))
    {
        if self.jobs.get(&actor).is_some_and(|job| job.same(kind, target, cell)) {
            if let Some(job) = self.jobs.get_mut(&actor) {
                job.last_requested = now;
            }
            return;
        }
        let id = TaskId(self.next_task_id);
        let Some(next) = self.next_task_id.checked_add(1) else {
            return;
        };
        self.next_task_id = next;
        self.insert_job(actor, Job {
            id,
            kind,
            target,
            cell,
            phase: Phase::Traveling,
            assigned_at: now,
            last_progress: now,
            last_cell: from,
            last_requested: now,
            refusals: 0,
            expected_building: None,
            crate_until: if kind == JobKind::Crate {
                cell.map(|at| now.saturating_add(crate_trip_frames(from, at)))
            } else {
                None
            },
        });
    }
    pub fn yard_site(&mut self, now: Tick, actor: ActorId,
        cell: (u16, u16), from: (u16, u16))
    {
        if let Some(job) = self.jobs.get(&actor).copied()
            && job.kind == JobKind::Yard
        {
            if job.cell != Some(cell) {
                self.proposed.remove(&actor);
                self.yard_witnesses.remove(&actor);
                if let Some(job) = self.jobs.get_mut(&actor) {
                    job.cell = Some(cell);
                    job.last_cell = from;
                    job.last_progress = now;
                    job.phase = Phase::Traveling;
                    job.refusals = 0;
                }
            }
        } else {
            self.claim(now, actor, JobKind::Yard, None, Some(cell), from);
        }
    }
    pub fn yard_type(&mut self, actor: ActorId, ty: u64) {
        if let Some(job) = self.jobs.get_mut(&actor)
            && job.kind == JobKind::Yard
        {
            job.expected_building = Some(ty);
        }
    }
    pub fn yard_requested(&mut self, now: Tick, actor: ActorId) {
        self.begin_request(now, actor, TaskGoal::Deploy);
        if let Some(job) = self.jobs.get_mut(&actor)
            && job.kind == JobKind::Yard
        {
            job.last_requested = now;
            job.phase = Phase::AwaitingResult;
        }
    }
    /// Snapshot only on a real L3 Deploy proposal. Rejection or final
    /// cancellation clears this witness through the proposal journal.
    /// True while the exact submitted Deploy receipt is still inside the
    /// native 150-frame result window (not merely an arrival/submission).
    pub fn yard_result_pending(&self, now: Tick, actor: ActorId,
        submitted_at: Option<Tick>) -> bool
    {
        self.jobs.get(&actor).is_some_and(|job|
            job.kind == JobKind::Yard && job.phase == Phase::AwaitingResult
                && Some(job.last_requested) == submitted_at
                && now.saturating_sub(job.last_requested) < YARD_RETRY_FRAMES)
    }
    /// True once the admitted Deploy result window elapsed so the yard may
    /// retry; a same-site receipt is not new travel progress.
    pub fn yard_retry_due(&self, now: Tick, actor: ActorId) -> bool {
        self.jobs.get(&actor).is_some_and(|job|
            job.kind == JobKind::Yard && job.phase == Phase::AwaitingResult
                && now.saturating_sub(job.last_requested) >= YARD_RETRY_FRAMES)
    }
    pub fn yard_requested_observed(&mut self, now: Tick, actor: ActorId) {
        self.yard_requested(now, actor);
        self.yard_witnesses.remove(&actor);
        let Some(job) = self.jobs.get(&actor).copied() else {
            return;
        };
        if job.kind != JobKind::Yard || job.phase != Phase::AwaitingResult {
            return;
        }
        let (Some(site), Some(expected)) = (job.cell, job.expected_building) else {
            return;
        };
        self.yard_witnesses.insert(actor, YardWitness {
            task: job.id,
            queued: false,
            at: now,
            site,
            expected,
            attempt: None,
        });
    }
    /// Only a native queued conversion admission for this exact proposal and
    /// task makes the witness matchable.
    pub fn yard_queue_admitted(&mut self, now: Tick, actor: ActorId) {
        if !self.proposed.get(&actor).is_some_and(|p|
            p.at == now && p.goal == TaskGoal::Deploy)
        {
            return;
        }
        let job_id = self.jobs.get(&actor).map(|job| job.id);
        if let Some(witness) = self.yard_witnesses.get_mut(&actor)
            && witness.at == now
            && job_id == Some(witness.task)
        {
            witness.queued = true;
        }
    }
    pub fn yard_witness(&self, actor: ActorId) -> Option<YardWitness> {
        self.yard_witnesses.get(&actor).copied()
    }
    pub fn yard_witness_matches(&self, actor: ActorId, now: Tick) -> bool {
        self.witness_matches(actor, now)
    }
    pub fn witness_matches(&self, actor: ActorId, now: Tick) -> bool {
        let Some(job) = self.jobs.get(&actor) else {
            return false;
        };
        let Some(witness) = self.yard_witnesses.get(&actor) else {
            return false;
        };
        yard_witness_matches(job, witness, now)
    }
    pub fn refused(&mut self, actor: ActorId, goal: TaskGoal) -> Option<JobEnd> {
        let job = self.jobs.get_mut(&actor)?;
        if !Self::job_goal(job, goal) {
            return None;
        }
        job.refusals = job.refusals.saturating_add(1);
        job.phase = Phase::Interrupted;
        let job_copy = *job;
        if job_copy.refusals < 3 {
            return None;
        }
        let end = JobEnd { actor, job: job_copy, reason: TaskEndReason::RefusalsExhausted };
        self.release(actor);
        Some(end)
    }
    fn job_goal(job: &Job, goal: TaskGoal) -> bool {
        match job.kind {
            JobKind::Crate => matches!(goal, TaskGoal::Move { cell } if Some(cell) == job.cell),
            JobKind::Engineer | JobKind::Bridge | JobKind::Spy | JobKind::Garrison =>
                matches!(goal, TaskGoal::Capture { target } if Some(target) == job.target),
            JobKind::Bunker => matches!(goal, TaskGoal::Enter { target } if Some(target) == job.target),
            JobKind::Disarm => matches!(goal, TaskGoal::Attack { target } if Some(target) == job.target),
            JobKind::Counter => matches!(goal, TaskGoal::Attack { target } if Some(target) == job.target)
                || matches!(goal, TaskGoal::Move { cell } if Some(cell) == job.cell),
            JobKind::Yard => matches!(goal, TaskGoal::Move { .. } | TaskGoal::Deploy),
            JobKind::Recycle => matches!(goal, TaskGoal::Grind { target } if Some(target) == job.target),
        }
    }
    pub fn target_index_counts(&self) -> Option<&BTreeMap<(JobKind, u64), usize>> {
        self.target_counts.as_ref()
    }
    pub fn target_audit(&self) -> &TargetAudit { &self.target_audit }
    pub fn target_index_enabled(&self) -> Option<bool> { self.target_index_mode }
}

#[cfg(test)]
mod task_ledger_tests {
    use super::*;

    fn actor(n: i64) -> ActorId {
        ActorId { session: 1, native: n, incarnation: 1 }
    }
    fn assert_target_projection(ledger: &TaskLedger) {
        let mut expected = BTreeMap::<(JobKind, u64), usize>::new();
        for job in ledger.jobs.values() {
            if let Some(key) = TaskLedger::key(*job) {
                *expected.entry(key).or_default() += 1;
            }
        }
        assert_eq!(ledger.target_counts.as_ref(), Some(&expected));
    }

    #[test]
    fn task_target_index_follows_proposal_rollback_and_terminal_release() {
        let mut l = TaskLedger::with_target_index(Some(true));
        let a1 = actor(1);
        let a100 = actor(100);
        for n in 1..=40 {
            l.claim(1, actor(n), JobKind::Crate, None, Some((1, 1)), (0, 0));
        }
        l.claim(2, a1, JobKind::Engineer, Some(80), None, (0, 0));
        let g = TaskGoal::Capture { target: 81 };
        l.claim_requested(3, a1, JobKind::Engineer, Some(81), None, (0, 0), g);
        assert_eq!(l.pending_at(JobKind::Engineer, 80), 0);
        assert_eq!(l.pending_at(JobKind::Engineer, 81), 1);
        assert!(!l.settle_request(4, a1, g, false));
        assert!(l.settle_request(3, a1, g, false));
        assert_eq!(l.pending_at(JobKind::Engineer, 80), 1);
        assert_eq!(l.pending_at(JobKind::Engineer, 81), 0);
        assert_target_projection(&l);
        l.claim_requested(4, a1, JobKind::Engineer, Some(81), None, (0, 0), g);
        assert!(l.settle_request(4, a1, g, true));
        assert!(l.refused(a1, g).is_none());
        assert!(l.refused(a1, g).is_none());
        assert!(l.refused(a1, g).is_some());
        assert_eq!(l.pending_at(JobKind::Engineer, 81), 0);
        assert_target_projection(&l);
        l.claim_requested(5, a100, JobKind::Engineer, Some(81), None, (0, 0), g);
        assert!(l.settle_request(5, a100, g, false));
        assert!(l.get(a100).is_none());
        l.claim_requested(6, a100, JobKind::Engineer, Some(81), None, (0, 0), g);
        l.release(a100);
        assert!(!l.settle_request(6, a100, g, false));
        assert_target_projection(&l);
    }

    #[test]
    fn task_target_index_preserves_exclusion_and_key_replacements() {
        let mut l = TaskLedger::with_target_index(Some(true));
        let a1 = actor(1);
        let a2 = actor(2);
        for n in 1..=40 {
            l.claim(1, actor(n), JobKind::Crate, None, Some((1, 1)), (0, 0));
        }
        l.claim(2, a1, JobKind::Engineer, Some(80), None, (0, 0));
        assert_eq!(l.pending_at(JobKind::Engineer, 80), 1);
        assert!(!l.reserved(JobKind::Engineer, 80, a1));
        assert!(l.reserved(JobKind::Engineer, 80, a2));
        l.claim(3, a2, JobKind::Engineer, Some(80), None, (0, 0));
        assert!(l.reserved(JobKind::Engineer, 80, a1));
        assert_eq!(l.pending_at(JobKind::Engineer, 80), 2);
        l.claim(4, a2, JobKind::Bridge, Some(80), None, (0, 0));
        assert_eq!(l.pending_at(JobKind::Engineer, 80), 1);
        assert_eq!(l.pending_at(JobKind::Bridge, 80), 1);
        l.claim(5, a2, JobKind::Bridge, Some(80), Some((2, 2)), (0, 0));
        assert_eq!(l.pending_at(JobKind::Bridge, 80), 1);
        assert_eq!(l.pending_at(JobKind::Engineer, 81), 0);
        assert_target_projection(&l);
        l.release(a1);
        assert_eq!(l.pending_at(JobKind::Engineer, 80), 0);
        assert_target_projection(&l);
        assert!(l.target_audit().indexed > 0 || l.target_audit().adds > 0);
    }

    #[test]
    fn yard_witness_matches_exact_request_and_expires() {
        let mut l = TaskLedger::new();
        let ty = 1u64;
        let a = actor(17);
        l.yard_site(10, a, (30, 30), (30, 30));
        l.yard_type(a, ty);
        l.yard_requested_observed(20, a);
        let matches = |l: &TaskLedger, now: Tick| -> bool {
            let job = l.jobs.get(&a).expect("yard job");
            let witness = l.yard_witnesses.get(&a).expect("yard witness");
            yard_witness_matches(job, witness, now)
        };
        assert!(!matches(&l, 20));
        assert!(!matches(&l, 21), "a proposed deployment is not a queued witness");
        l.yard_queue_admitted(20, a);
        assert!(matches(&l, 21));
        assert!(matches(&l, 169));
        assert!(!matches(&l, 170));
        assert!(l.settle_request(20, a, TaskGoal::Deploy, false));
        assert!(!l.yard_witnesses.contains_key(&a));
        l.yard_requested_observed(25, a);
        l.yard_queue_admitted(25, a);
        assert!(l.settle_request(25, a, TaskGoal::Deploy, true));
        assert!(matches(&l, 26));
        l.yard_site(30, a, (40, 40), (31, 31));
        assert!(!l.yard_witnesses.contains_key(&a));
        assert!(!l.witness_matches(a, 26));
    }

    #[test]
    fn ferry_transfer_rolls_back_exact_engineer_job() {
        let mut l = TaskLedger::with_target_index(Some(true));
        let a = actor(7);
        l.claim(10, a, JobKind::Engineer, Some(80), Some((30, 30)), (2, 2));
        let original = l.get(a).unwrap();
        assert!(!l.yield_engineer_to_ferry(20, a, 81, 9));
        assert!(l.yield_engineer_to_ferry(20, a, 80, 9));
        assert!(l.get(a).is_none());
        assert!(!l.yield_engineer_to_ferry(20, a, 80, 10));
        assert!(!l.settle_request(19, a, TaskGoal::Enter { target: 9 }, true));
        assert!(!l.settle_request(20, a, TaskGoal::Enter { target: 10 }, true));
        assert!(l.settle_request(20, a, TaskGoal::Enter { target: 9 }, false));
        let restored = l.get(a).unwrap();
        assert_eq!(restored.kind, original.kind);
        assert_eq!(restored.target, original.target);
        assert_eq!(restored.assigned_at, original.assigned_at);
        assert_eq!(restored.last_progress, original.last_progress);
        assert_eq!(restored.phase, original.phase);
        assert_target_projection(&l);
        assert!(l.yield_engineer_to_ferry(30, a, 80, 9));
        assert!(l.settle_request(30, a, TaskGoal::Enter { target: 9 }, true));
        assert!(l.get(a).is_none());
        assert_target_projection(&l);
    }

    #[test]
    fn ferry_scope_release_cannot_restore_old_job() {
        let mut l = TaskLedger::new();
        let a = actor(7);
        l.claim(10, a, JobKind::Engineer, Some(80), Some((30, 30)), (2, 2));
        assert!(l.yield_engineer_to_ferry(20, a, 80, 9));
        l.release(a);
        assert!(!l.settle_request(20, a, TaskGoal::Enter { target: 9 }, false));
        assert!(l.get(a).is_none());
        l.claim(30, a, JobKind::Bridge, Some(80), Some((30, 30)), (2, 2));
        assert!(!l.yield_engineer_to_ferry(40, a, 80, 9));
    }

    #[test]
    fn observed_delivery_job_survives_unqueued_first_click_with_permits() {
        let mut l = TaskLedger::new();
        let a = actor(7);
        let goal = TaskGoal::Capture { target: 42 };
        l.claim(10, a, JobKind::Engineer, Some(42), Some((20, 20)), (14, 20));
        l.claim_requested(10, a, JobKind::Engineer, Some(42), Some((20, 20)), (14, 20), goal);
        assert!(l.settle_request(10, a, goal, false));
        assert_eq!(l.get(a).unwrap().target, Some(42));
        assert!(l.permits(a, Some(TrackedKind::Capture), goal));
        assert!(!l.permits(a, Some(TrackedKind::Capture), TaskGoal::Capture { target: 43 }));
        assert!(!l.permits(a, None, TaskGoal::Capture { target: 43 }));
        // Native temporary-interruption exceptions stay permitted.
        assert!(l.permits(a, Some(TrackedKind::Dodge), TaskGoal::Capture { target: 43 }));
        assert!(l.permits(a, Some(TrackedKind::Avoid), TaskGoal::Capture { target: 43 }));
        // No durable job means free to issue.
        assert!(l.permits(actor(8), Some(TrackedKind::Capture),
            TaskGoal::Capture { target: 43 }));
        // Counter accepts only Kite as a temporary exception.
        let counter = actor(9);
        l.claim(20, counter, JobKind::Counter, Some(50), Some((5, 5)), (1, 1));
        assert!(l.permits(counter, Some(TrackedKind::Kite),
            TaskGoal::Capture { target: 43 }));
        assert!(!l.permits(counter, Some(TrackedKind::Capture),
            TaskGoal::Capture { target: 43 }));
        assert!(l.permits(counter, Some(TrackedKind::Attack),
            TaskGoal::Attack { target: 50 }));
    }

    #[test]
    fn preflight_admitted_plot_preserves_yard_retry_and_binding() {
        let mut l = TaskLedger::new();
        let mut journey: MakerJourney = ((80, 80), (79, 80), 10);
        let a = actor(17);
        let actual = (79, 80);
        l.yard_site(10, a, journey.0, actual);
        l.yard_site(20, a, actual, actual);
        l.yard_requested(20, a);
        assert!(l.yard_result_pending(21, a, Some(20)));
        assert!(!l.yard_result_pending(21, a, None));
        assert!(!l.yard_result_pending(170, a, Some(20)));
        assert!(l.settle_request(20, a, TaskGoal::Deploy, true));
        bind_admitted_expansion_plot(&mut journey, actual, 20);
        assert_eq!(journey, (actual, actual, 20));
        assert!(!l.yard_retry_due(169, a));
        l.yard_site(170, a, journey.0, actual);
        assert!(l.yard_retry_due(170, a));
        bind_admitted_expansion_plot(&mut journey, actual, 170);
        assert_eq!(journey.2, 20, "same-site receipt is not travel progress");
    }

    #[test]
    fn expansion_retry_is_short_and_actor_local() {
        assert!(!expansion_retry_due(100, Some(100)));
        assert!(!expansion_retry_due(114, Some(100)));
        assert!(expansion_retry_due(115, Some(100)));
        assert!(expansion_retry_due(100, None));
    }

    #[test]
    fn crate_trip_does_not_expire_at_six_hundred_or_renew_on_oscillation() {
        let mut tasks = TaskLedger::new();
        let actor = actor(8);
        tasks.claim(0, actor, JobKind::Crate, None, Some((100, 20)), (10, 20));
        let expected_trip = crate_trip_frames((10, 20), (100, 20));
        assert_eq!(expected_trip, 1680);
        {
            let job = tasks.jobs.get_mut(&actor).unwrap();
            assert_eq!(job.crate_until, Some(expected_trip));
            assert!(job.observe_progress(500, (30, 20)));
            assert!(!job.observe_progress(590, (29, 20)));
            assert!(!job.observe_progress(600, (30, 20)));
            assert!(!job.stale(600));
            assert!(job.stale(740));
            assert!(job.observe_progress(1679, (99, 20)));
            assert!(job.stale(1680));
        }
        assert_eq!(crate_trip_frames((0, 0), (200, 200)), CRATE_MAX_TRIP_FRAMES);
    }

    #[test]
    fn crate_goal_is_exclusive_except_for_a_short_emergency_step() {
        let mut tasks = TaskLedger::new();
        let actor = actor(8);
        tasks.claim(20, actor, JobKind::Crate, None, Some((40, 40)), (8, 8));
        assert!(tasks.permits(actor, Some(TrackedKind::Move),
            TaskGoal::Move { cell: (40, 40) }));
        assert!(!tasks.permits(actor, Some(TrackedKind::AttackMove),
            TaskGoal::AttackMove { cell: (45, 45) }));
        assert!(!tasks.permits(actor, Some(TrackedKind::Move),
            TaskGoal::Move { cell: (5, 5) }));
        assert!(tasks.permits(actor, Some(TrackedKind::Dodge),
            TaskGoal::Move { cell: (9, 9) }));
        tasks.release(actor);
        assert!(tasks.permits(actor, Some(TrackedKind::AttackMove),
            TaskGoal::AttackMove { cell: (45, 45) }));
    }
}
