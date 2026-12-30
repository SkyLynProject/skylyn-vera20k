use super::authority::ActorAuthorityBook;
use super::model::*;
use super::organization::{OrgEvent, OrgEventKind, OrganizationArchive, OrganizationLog};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
pub struct TaskSpec<G> {
    pub actor: ActorId,
    pub domain: Domain,
    pub goal: G,
    pub claims: Vec<Resource>,
    pub deadline: Tick,
    pub no_progress_limit: Tick,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskState {
    Assigned,
    Running,
    Blocked,
    Paused,
    Satisfied,
    Cancelled,
}
impl TaskState {
    pub fn active(self) -> bool {
        matches!(self, Self::Assigned | Self::Running | Self::Blocked)
    }
    pub fn terminal(self) -> bool {
        matches!(self, Self::Satisfied | Self::Cancelled)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    EffectObserved,
    Deadline,
    NoProgress,
    Impossible,
    AuthorityLost,
    Cancelled,
    Reassigned,
}
/// Observed effects, not command acknowledgements. Progress is an observed
/// task-related activity (not proof of completion or causal credit).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    Satisfied,
    Remaining(u64),
    Progress,
    /// Ongoing duty such as standard guard; no finite success condition.
    Maintaining,
    /// Task remains in progress, without evidence of new progress.
    Pending,
    Impossible,
    Unknown,
}

#[derive(Clone, Debug)]
pub struct Task<G> {
    pub id: TaskId,
    pub spec: TaskSpec<G>,
    pub grant_epoch: u64,
    /// A new revision on explicit resume invalidates old execution proposals.
    pub revision: u64,
    pub state: TaskState,
    pub end: Option<EndReason>,
    pub assigned_at: Tick,
    pub resumed_at: Tick,
    pub observed_at: Tick,
    pub last_progress: Tick,
    /// Historical best; retained over pause/resume.
    pub best_remaining: Option<u64>,
    /// Best within the current attempt. A new attempt may start elsewhere.
    attempt_best_remaining: Option<u64>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssignError {
    Unauthorized,
    Conflict(Resource),
    InvalidDeadline,
    InvalidClaim,
    IdExhausted,
    NotPaused,
    InvalidReplacement,
    NotTerminal,
    UnknownTask,
    UnknownReservation,
}

/// Deterministic, non-zero 32-bit namespace for a Runtime incarnation.
/// A rearmed Runtime must not alias an old Gateway attempt by reusing numeric
/// TaskIds; the session/grant/start tick tuple is unique for live incarnations.
pub fn task_namespace(session: u64, grant: u64, started: Tick) -> u32 {
    fn mix(mut x: u64) -> u64 {
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    }
    let seed = mix(session.wrapping_add(0x9e37_79b9_7f4a_7c15))
        ^ mix(grant.wrapping_add(0xd1b5_4a32_d192_ed03)).rotate_left(17)
        ^ mix(started.wrapping_add(0x94d0_49bb_1331_11eb)).rotate_left(31);
    let value = (mix(seed) as u32) & 0x7fff_ffff;
    if value == 0 { 1 } else { value }
}

/// Collect-phase reservation handle. A reservation holds only provisional
/// claims while W15 passes are still collecting; it does not consume a TaskId,
/// insert a task, publish an Oa Assigned event, or command its actor. One-use
/// commit allocates the real TaskId/lease atomically; release/drop never
/// touches active tasks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ReservationId(pub u64);
/// Exact task snapshot for transactional admission rollback (e.g. safety
/// fallback replacing a managed task). Restoring it preserves TaskId,
/// revision, timers, progress history and grant epoch without a Resumed event.
#[derive(Clone, Debug)]
pub struct TaskCheckpoint<G> {
    pub id: TaskId,
    spec: TaskSpec<G>,
    grant_epoch: u64,
    revision: u64,
    state: TaskState,
    end: Option<EndReason>,
    assigned_at: Tick,
    resumed_at: Tick,
    observed_at: Tick,
    last_progress: Tick,
    best_remaining: Option<u64>,
    attempt_best_remaining: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct Reservation<G> {
    pub id: ReservationId,
    pub spec: TaskSpec<G>,
    pub replace: BTreeSet<TaskId>,
    pub created_at: Tick,
}

/// Collect-phase reservation for an atomic multi-TaskSpec admission (e.g.
/// provider + member groups). All specs share one ReservationId and one
/// provisional claim set; nothing is created until commit_batch_reservation.
#[derive(Clone, Debug)]
pub struct BatchReservation<G> {
    pub id: ReservationId,
    pub specs: Vec<TaskSpec<G>>,
    pub replace: BTreeSet<TaskId>,
    pub created_at: Tick,
}

/// Sole writer of task lifecycle and active resource leases. Paused tasks
/// retain identity and observed progress but no longer command their actor.
/// Domain-level in-flight effects (e.g. a production line) can require longer
/// quarantine in addition to these active leases.
///
/// Terminal tasks are retained as stubs (TASK-04) until an authorized caller
/// removes them through `remove_stub`; finish releases execution and leases
/// immediately but never deletes history. `OrganizationLog` is the bounded OA
/// record of lifecycle and progress events; queries never grant control.
pub struct Coordinator<G> {
    namespace: u32,
    next_id: u64,
    tasks: BTreeMap<TaskId, Task<G>>,
    leases: BTreeMap<Resource, TaskId>,
    reservations: BTreeMap<ReservationId, Reservation<G>>,
    batch_reservations: BTreeMap<ReservationId, BatchReservation<G>>,
    reserved_claims: BTreeMap<Resource, ReservationId>,
    /// Old task ids retired by a reservation commit, retained until the host
    /// admission outcome is known so a failed host submit can restore them.
    replacement_history: BTreeMap<TaskId, Vec<TaskId>>,
    /// Original (state, end) of tasks retired by a reservation commit,
    /// keyed by the replacing task (or batch root ids[0]); restored on
    /// Host-admission rollback without changing revision/timers.
    replacement_restore: BTreeMap<TaskId, Vec<(TaskId, TaskState, Option<EndReason>)>>,
    next_reservation: u64,
    org: OrganizationLog,
    last_tick: Option<Tick>,
    /// Optional per-actor authorization epochs synchronized from
    /// ActorAuthorityBook. Empty preserves the legacy single auth.epoch
    /// behavior; when present, each task is bound to its actor's own epoch.
    actor_epochs: BTreeMap<ActorId, u64>,
}
impl<G> Default for Coordinator<G> {
    fn default() -> Self {
        Self::with_namespace(0)
    }
}
impl<G> Coordinator<G> {
    /// Namespace 0 preserves small sequential ids for isolated fixtures and
    /// the in-process bridge. Runtime incarnations use `task_namespace`.
    pub fn with_namespace(namespace: u32) -> Self {
        Self {
            namespace,
            next_id: 1,
            tasks: BTreeMap::new(),
            leases: BTreeMap::new(),
            reservations: BTreeMap::new(),
            batch_reservations: BTreeMap::new(),
            reserved_claims: BTreeMap::new(),
            replacement_history: BTreeMap::new(),
            replacement_restore: BTreeMap::new(),
            next_reservation: 1,
            org: OrganizationLog::default(),
            last_tick: None,
            actor_epochs: BTreeMap::new(),
        }
    }
    pub fn namespace(&self) -> u32 { self.namespace }
    /// Minimal AUTH-04 integration: copy per-actor epochs from the live
    /// authority book. Existing runtime submodules can keep passing the legacy
    /// global Authority; assign/resume/permits/reconcile use the actor's own
    /// epoch for that actor while unrelated actors stay untouched.
    pub fn sync_actor_epochs(&mut self, book: &ActorAuthorityBook) {
        self.actor_epochs = book.epoch_snapshot();
    }
    pub fn actor_epoch(&self, actor: ActorId, fallback: u64) -> u64 {
        self.actor_epochs.get(&actor).copied().unwrap_or(fallback)
    }
    /// Reserve already-issued TaskIds in this namespace so restored pending
    /// attempts/archived stubs can never alias a future task's numeric id.
    pub fn reserve_task_ids(&mut self, ids: impl IntoIterator<Item = TaskId>) {
        for id in ids {
            let seq = if self.namespace == 0 {
                id.0
            } else {
                let ns = (id.0 >> 32) as u32;
                if ns != self.namespace { continue; }
                id.0 & u64::from(u32::MAX)
            };
            if seq >= self.next_id {
                self.next_id = seq.saturating_add(1);
            }
        }
    }
    fn format_id(&self, sequence: u64) -> Result<TaskId, AssignError> {
        if self.namespace == 0 {
            Ok(TaskId(sequence))
        } else {
            let low = u32::try_from(sequence).map_err(|_| AssignError::IdExhausted)?;
            Ok(TaskId((u64::from(self.namespace) << 32) | u64::from(low)))
        }
    }
    pub fn task(&self, id: TaskId) -> Option<&Task<G>> { self.tasks.get(&id) }
    pub fn task_ids(&self) -> Vec<TaskId> { self.tasks.keys().copied().collect() }
    /// Terminal stubs retained for L1/player inspection until explicit removal.
    pub fn terminal_ids(&self) -> Vec<TaskId> {
        self.tasks.values().filter(|t| t.state.terminal()).map(|t| t.id).collect()
    }
    pub fn organization(&self) -> &OrganizationLog { &self.org }
    pub fn lease_count(&self) -> usize { self.leases.len() }
    pub fn lease_holder(&self, resource: &Resource) -> Option<TaskId> { self.leases.get(resource).copied() }
    pub fn reservation(&self, id: ReservationId) -> Option<&Reservation<G>> { self.reservations.get(&id) }
    pub fn batch_reservation(&self, id: ReservationId) -> Option<&BatchReservation<G>> { self.batch_reservations.get(&id) }
    pub fn reservation_count(&self) -> usize { self.reservations.len() + self.batch_reservations.len() }
    pub fn reserved_claim_holder(&self, resource: &Resource) -> Option<ReservationId> {
        self.reserved_claims.get(resource).copied()
    }
    pub fn reserved_claims(&self) -> Vec<(Resource, ReservationId)> {
        self.reserved_claims.iter().map(|(r, id)| (r.clone(), *id)).collect()
    }

    /// Collect-phase reservation. Validates authority/deadline/claims and
    /// provisional conflicts without creating a Task, consuming a TaskId,
    /// retiring replacements or logging an Assigned event. Released by
    /// release_reservation or consumed exactly once by commit_reservation.
    pub fn reserve(&mut self, spec: TaskSpec<G>, auth: &Authority, now: Tick)
        -> Result<ReservationId, AssignError>
    {
        self.reserve_replacing(spec, &BTreeSet::new(), auth, now)
    }

    pub fn reserve_replacing(&mut self, mut spec: TaskSpec<G>, replace: &BTreeSet<TaskId>,
        auth: &Authority, now: Tick) -> Result<ReservationId, AssignError>
    {
        let actors = BTreeSet::from([spec.actor]);
        self.validate_replacements(replace, &actors)?;
        if spec.deadline <= now || spec.no_progress_limit == 0 {
            return Err(AssignError::InvalidDeadline);
        }
        if !auth.permits(spec.actor, spec.domain) {
            return Err(AssignError::Unauthorized);
        }
        spec.claims.push(Resource::Actor(spec.actor));
        spec.claims.sort();
        spec.claims.dedup();
        for r in &spec.claims {
            if matches!(r, Resource::Actor(id) if *id != spec.actor) {
                return Err(AssignError::InvalidClaim);
            }
            if self.holder(r).is_some_and(|id| !replace.contains(&id))
                || self.reserved_claims.contains_key(r)
            {
                return Err(AssignError::Conflict(r.clone()));
            }
        }
        let seq = self.next_reservation;
        self.next_reservation = seq.checked_add(1).ok_or(AssignError::IdExhausted)?;
        let id = ReservationId(seq);
        for r in &spec.claims {
            self.reserved_claims.insert(r.clone(), id);
        }
        self.reservations.insert(id, Reservation {
            id, spec, replace: replace.clone(), created_at: now,
        });
        Ok(id)
    }

    /// Collect-phase reservation for an atomic multi-TaskSpec admission.
    /// Validates the entire batch (authority/deadline/claims/replacements and
    /// duplicate claims across member specs) before reserving any claim; on
    /// error no provisional claim, TaskId or task is consumed. Specs are
    /// normalized with their own Actor claim exactly like assign_batch.
    pub fn reserve_batch_replacing(
        &mut self,
        specs: Vec<TaskSpec<G>>,
        replace: &BTreeSet<TaskId>,
        auth: &Authority,
        now: Tick,
    ) -> Result<ReservationId, AssignError> {
        if specs.is_empty() {
            return Err(AssignError::InvalidClaim);
        }
        let actors: BTreeSet<ActorId> = specs.iter().map(|s| s.actor).collect();
        self.validate_replacements(replace, &actors)?;
        let mut normalized = Vec::with_capacity(specs.len());
        let mut pending = BTreeSet::new();
        for mut spec in specs {
            if spec.deadline <= now || spec.no_progress_limit == 0 {
                return Err(AssignError::InvalidDeadline);
            }
            if !auth.permits(spec.actor, spec.domain) {
                return Err(AssignError::Unauthorized);
            }
            spec.claims.push(Resource::Actor(spec.actor));
            spec.claims.sort();
            spec.claims.dedup();
            for r in &spec.claims {
                if matches!(r, Resource::Actor(id) if *id != spec.actor) {
                    return Err(AssignError::InvalidClaim);
                }
                if self.reserved_claims.contains_key(r)
                    || self.holder(r).is_some_and(|id| !replace.contains(&id))
                    || !pending.insert(r.clone())
                {
                    return Err(AssignError::Conflict(r.clone()));
                }
            }
            normalized.push(spec);
        }
        let seq = self.next_reservation;
        self.next_reservation = seq.checked_add(1).ok_or(AssignError::IdExhausted)?;
        let id = ReservationId(seq);
        for spec in &normalized {
            for r in &spec.claims {
                self.reserved_claims.insert(r.clone(), id);
            }
        }
        self.batch_reservations.insert(id, BatchReservation {
            id, specs: normalized, replace: replace.clone(), created_at: now,
        });
        Ok(id)
    }

    /// Drop provisional claims without touching tasks, leases or OA history.
    pub fn release_reservation(&mut self, id: ReservationId) -> bool {
        if let Some(res) = self.reservations.remove(&id) {
            for r in &res.spec.claims {
                if self.reserved_claims.get(r) == Some(&id) {
                    self.reserved_claims.remove(r);
                }
            }
            return true;
        }
        if let Some(res) = self.batch_reservations.remove(&id) {
            for spec in &res.specs {
                for r in &spec.claims {
                    if self.reserved_claims.get(r) == Some(&id) {
                        self.reserved_claims.remove(r);
                    }
                }
            }
            return true;
        }
        false
    }

    /// Single-use atomic promotion of a reservation into the sole real task
    /// lease. On any error the reservation and its provisional claims are
    /// consumed and no TaskId is allocated, nothing is retired and no lease is
    /// changed. On success the TaskId is allocated only now; replacements are
    /// retired atomically under the same batch and Assigned is recorded once.
    pub fn commit_reservation(&mut self, id: ReservationId, auth: &Authority, now: Tick)
        -> Result<TaskId, AssignError>
    {
        let Some(res) = self.reservations.remove(&id) else {
            return Err(AssignError::UnknownReservation);
        };
        for r in &res.spec.claims {
            if self.reserved_claims.get(r) == Some(&id) {
                self.reserved_claims.remove(r);
            }
        }
        let Reservation { spec, replace, .. } = res;
        if spec.deadline <= now || spec.no_progress_limit == 0 {
            return Err(AssignError::InvalidDeadline);
        }
        if !auth.permits(spec.actor, spec.domain) {
            return Err(AssignError::Unauthorized);
        }
        let actors = BTreeSet::from([spec.actor]);
        self.validate_replacements(&replace, &actors)?;
        for r in &spec.claims {
            if matches!(r, Resource::Actor(a) if *a != spec.actor) {
                return Err(AssignError::InvalidClaim);
            }
            if self.holder(r).is_some_and(|holder| !replace.contains(&holder)) {
                return Err(AssignError::Conflict(r.clone()));
            }
            if self.reserved_claims.contains_key(r) {
                return Err(AssignError::Conflict(r.clone()));
            }
        }
        let next = self.next_id.checked_add(1).ok_or(AssignError::IdExhausted)?;
        if self.namespace != 0 && next.saturating_sub(1) > u64::from(u32::MAX) {
            return Err(AssignError::IdExhausted);
        }
        let task_id = self.format_id(self.next_id)?;
        self.last_tick = Some(now);
        if !replace.is_empty() {
            let restore = self.snapshot_replacements(&replace);
            self.replacement_history.insert(task_id, replace.iter().copied().collect());
            self.replacement_restore.insert(task_id, restore);
        }
        self.retire_replacements(&replace);
        let (actor, domain) = (spec.actor, spec.domain);
        let grant_epoch = self.actor_epoch(actor, auth.epoch);
        for r in &spec.claims {
            self.leases.insert(r.clone(), task_id);
        }
        self.tasks.insert(task_id, Task {
            id: task_id, spec, grant_epoch, revision: 1, state: TaskState::Assigned,
            end: None, assigned_at: now, resumed_at: now, observed_at: now,
            last_progress: now, best_remaining: None, attempt_best_remaining: None,
        });
        self.next_id = next;
        self.record(task_id, 1, actor, domain, OrgEventKind::Assigned,
            TaskState::Assigned, None, now);
        Ok(task_id)
    }

    /// Single-use atomic promotion of a batch reservation. All TaskIds are
    /// allocated and all tasks/leases/Assigned events inserted only after the
    /// entire batch validates; on any error the reservation and provisional
    /// claims are consumed, no TaskId is allocated, nothing is retired and no
    /// lease/task changes. Replacements are retired once under the batch and
    /// recorded for rollback_batch_admission.
    pub fn commit_batch_reservation(
        &mut self,
        id: ReservationId,
        auth: &Authority,
        now: Tick,
    ) -> Result<Vec<TaskId>, AssignError> {
        let Some(res) = self.batch_reservations.remove(&id) else {
            return Err(AssignError::UnknownReservation);
        };
        let BatchReservation { specs, replace, .. } = res;
        for spec in &specs {
            for r in &spec.claims {
                if self.reserved_claims.get(r) == Some(&id) {
                    self.reserved_claims.remove(r);
                }
            }
        }
        if specs.is_empty() {
            return Err(AssignError::InvalidClaim);
        }
        let actors: BTreeSet<ActorId> = specs.iter().map(|s| s.actor).collect();
        self.validate_replacements(&replace, &actors)?;
        let mut pending = BTreeSet::new();
        for spec in &specs {
            if spec.deadline <= now || spec.no_progress_limit == 0 {
                return Err(AssignError::InvalidDeadline);
            }
            if !auth.permits(spec.actor, spec.domain) {
                return Err(AssignError::Unauthorized);
            }
            for r in &spec.claims {
                if matches!(r, Resource::Actor(a) if *a != spec.actor) {
                    return Err(AssignError::InvalidClaim);
                }
                if self.holder(r).is_some_and(|holder| !replace.contains(&holder)) {
                    return Err(AssignError::Conflict(r.clone()));
                }
                if self.reserved_claims.contains_key(r) || !pending.insert(r.clone()) {
                    return Err(AssignError::Conflict(r.clone()));
                }
            }
        }
        let count = u64::try_from(specs.len()).map_err(|_| AssignError::IdExhausted)?;
        let next = self.next_id.checked_add(count).ok_or(AssignError::IdExhausted)?;
        if self.namespace != 0 && next.saturating_sub(1) > u64::from(u32::MAX) {
            return Err(AssignError::IdExhausted);
        }
        let mut ids = Vec::with_capacity(specs.len());
        for offset in 0..specs.len() {
            ids.push(self.format_id(self.next_id + offset as u64)?);
        }
        self.last_tick = Some(now);
        if !replace.is_empty() {
            let restore = self.snapshot_replacements(&replace);
            self.replacement_history.insert(ids[0], replace.iter().copied().collect());
            self.replacement_restore.insert(ids[0], restore);
        }
        self.retire_replacements(&replace);
        for (task_id, spec) in ids.iter().copied().zip(specs.into_iter()) {
            let (actor, domain) = (spec.actor, spec.domain);
            let grant_epoch = self.actor_epoch(actor, auth.epoch);
            for r in &spec.claims {
                self.leases.insert(r.clone(), task_id);
            }
            self.tasks.insert(task_id, Task {
                id: task_id, spec, grant_epoch, revision: 1, state: TaskState::Assigned,
                end: None, assigned_at: now, resumed_at: now, observed_at: now,
                last_progress: now, best_remaining: None, attempt_best_remaining: None,
            });
            self.record(task_id, 1, actor, domain, OrgEventKind::Assigned,
                TaskState::Assigned, None, now);
        }
        self.next_id = next;
        Ok(ids)
    }

    /// Roll back a just-committed reservation when the Host did not accept the
    /// submitted command. The new task becomes a cancelled stub and releases
    /// its leases; every old task retired by this reservation commit is
    /// restored with its exact TaskId, revision, grant epoch and claims when
    /// current authority and leases still permit it. Validation happens before
    /// any mutation; an error leaves the new task active for caller cleanup.
    pub fn rollback_task_admission(&mut self, new_task: TaskId, auth: &Authority, now: Tick)
        -> Result<(), AssignError>
    {
        let Some(new) = self.tasks.get(&new_task) else { return Err(AssignError::UnknownTask); };
        if !new.state.active() { return Err(AssignError::InvalidReplacement); }
        let old_ids = self.replacement_history.get(&new_task).cloned().unwrap_or_default();
        for old in &old_ids {
            let Some(t) = self.tasks.get(old) else { return Err(AssignError::InvalidReplacement); };
            if t.state != TaskState::Cancelled || t.end != Some(EndReason::Reassigned) {
                return Err(AssignError::InvalidReplacement);
            }
            let expected = self.actor_epoch(t.spec.actor, auth.epoch);
            if t.grant_epoch == 0 || t.grant_epoch != expected
                || !auth.permits(t.spec.actor, t.spec.domain)
            {
                return Err(AssignError::Unauthorized);
            }
        }
        let old_set: BTreeSet<TaskId> = old_ids.iter().copied().collect();
        for old in &old_ids {
            let t = &self.tasks[old];
            for r in &t.spec.claims {
                if self.reserved_claims.contains_key(r) {
                    return Err(AssignError::Conflict(r.clone()));
                }
                if let Some(holder) = self.holder(r)
                    && holder != new_task && !old_set.contains(&holder)
                {
                    return Err(AssignError::Conflict(r.clone()));
                }
            }
        }
        self.last_tick = Some(now);
        self.finish_at(new_task, TaskState::Cancelled, EndReason::Cancelled, now);
        self.replacement_history.remove(&new_task);
        let restore: BTreeMap<TaskId, (TaskState, Option<EndReason>)> =
            self.replacement_restore.get(&new_task).cloned().unwrap_or_default()
                .into_iter().map(|(id, state, end)| (id, (state, end))).collect();
        for old in old_ids {
            let (claims, actor, domain, revision) = {
                let t = &self.tasks[&old];
                (t.spec.claims.clone(), t.spec.actor, t.spec.domain, t.revision)
            };
            let (state, end) = restore.get(&old).copied()
                .unwrap_or((TaskState::Assigned, None));
            for r in &claims {
                self.leases.insert(r.clone(), old);
            }
            {
                let t = self.tasks.get_mut(&old).expect("validated replacement");
                t.state = state;
                t.end = end;
            }
            self.record(old, revision, actor, domain, OrgEventKind::StateChanged,
                state, end, now);
        }
        self.replacement_restore.remove(&new_task);
        Ok(())
    }

    /// Atomic rollback of a multi-TaskSpec admission when the Host did not
    /// accept the primary submitted command. Every new task becomes a
    /// cancelled stub and releases its leases; every old task retired by the
    /// batch commit is restored with its exact TaskId, revision, grant epoch,
    /// claims, state, end and timers. Validation of all members/old tasks
    /// happens before any mutation; an error leaves the batch untouched for
    /// caller cleanup. No extra TaskId is allocated and old revisions never
    /// change.
    pub fn rollback_batch_admission(
        &mut self,
        new_tasks: &[TaskId],
        auth: &Authority,
        now: Tick,
    ) -> Result<(), AssignError> {
        if new_tasks.is_empty() {
            return Err(AssignError::InvalidClaim);
        }
        let new_set: BTreeSet<TaskId> = new_tasks.iter().copied().collect();
        if new_set.len() != new_tasks.len() {
            return Err(AssignError::InvalidClaim);
        }
        for id in &new_set {
            let Some(t) = self.tasks.get(id) else {
                return Err(AssignError::UnknownTask);
            };
            if !t.state.active() {
                return Err(AssignError::InvalidReplacement);
            }
        }
        let mut old_ids = BTreeSet::new();
        for id in &new_set {
            if let Some(olds) = self.replacement_history.get(id) {
                old_ids.extend(olds.iter().copied());
            }
        }
        for old in &old_ids {
            let Some(t) = self.tasks.get(old) else {
                return Err(AssignError::InvalidReplacement);
            };
            if t.state != TaskState::Cancelled || t.end != Some(EndReason::Reassigned) {
                return Err(AssignError::InvalidReplacement);
            }
            let expected = self.actor_epoch(t.spec.actor, auth.epoch);
            if t.grant_epoch == 0 || t.grant_epoch != expected
                || !auth.permits(t.spec.actor, t.spec.domain)
            {
                return Err(AssignError::Unauthorized);
            }
        }
        let old_set = old_ids.clone();
        for old in &old_ids {
            let t = &self.tasks[old];
            for r in &t.spec.claims {
                if self.reserved_claims.contains_key(r) {
                    return Err(AssignError::Conflict(r.clone()));
                }
                if let Some(holder) = self.holder(r)
                    && !new_set.contains(&holder) && !old_set.contains(&holder)
                {
                    return Err(AssignError::Conflict(r.clone()));
                }
            }
        }
        self.last_tick = Some(now);
        let mut restore: BTreeMap<TaskId, (TaskState, Option<EndReason>)> = BTreeMap::new();
        for id in &new_set {
            if let Some(rows) = self.replacement_restore.get(id).cloned() {
                for (old, state, end) in rows {
                    restore.insert(old, (state, end));
                }
            }
        }
        for id in &new_set {
            self.finish_at(*id, TaskState::Cancelled, EndReason::Cancelled, now);
            self.replacement_history.remove(id);
            self.replacement_restore.remove(id);
        }
        for old in old_ids {
            let (claims, actor, domain, revision) = {
                let t = &self.tasks[&old];
                (t.spec.claims.clone(), t.spec.actor, t.spec.domain, t.revision)
            };
            let (state, end) = restore.get(&old).copied()
                .unwrap_or((TaskState::Assigned, None));
            for r in &claims {
                self.leases.insert(r.clone(), old);
            }
            {
                let t = self.tasks.get_mut(&old).expect("validated replacement");
                t.state = state;
                t.end = end;
            }
            self.record(old, revision, actor, domain, OrgEventKind::StateChanged,
                state, end, now);
        }
        Ok(())
    }

    fn record(&mut self, task: TaskId, revision: u64, actor: ActorId, domain: Domain,
        kind: OrgEventKind, state: TaskState, end: Option<EndReason>, tick: Tick)
    {
        self.org.record(OrgEvent { tick, task, revision, actor, domain, kind, state, end });
    }

    /// Retained for API compatibility. Terminal task stubs are never deleted
    /// automatically: TASK-04 requires retention until explicit removal.
    pub fn prune_finished(&mut self, _now: Tick) {}

    /// Explicit L1/player removal of a terminal stub. Uses the current grant
    /// epoch and current permitted scope (an older/newer authority cannot clean
    /// another commitment and a narrowed authority cannot clean its own);
    /// active or paused tasks must be cancelled/settled first. A restored
    /// non-terminal historical stub carries grant_epoch == 0 and is neither
    /// resumable nor active, so a currently permitted positive-epoch authority
    /// may explicitly remove it (clearing the orphan) without granting it any
    /// command right. Resources are already released at termination/archive
    /// and are never touched by stub removal.
    pub fn remove_stub(&mut self, id: TaskId, auth: &Authority, now: Tick)
        -> Result<(), AssignError>
    {
        let Some(t) = self.tasks.get(&id) else { return Err(AssignError::UnknownTask); };
        let archived_paused = t.state == TaskState::Paused && t.grant_epoch == 0;
        if !t.state.terminal() && !archived_paused { return Err(AssignError::NotTerminal); }
        let expected_epoch = self.actor_epoch(t.spec.actor, auth.epoch);
        if auth.epoch == 0 || !auth.permits(t.spec.actor, t.spec.domain)
            || (!archived_paused && expected_epoch != t.grant_epoch)
        {
            return Err(AssignError::Unauthorized);
        }
        let (actor, domain, revision, state, end) =
            (t.spec.actor, t.spec.domain, t.revision, t.state, t.end);
        let t = self.tasks.remove(&id).expect("checked task");
        for r in &t.spec.claims {
            if self.leases.get(r) == Some(&id) { self.leases.remove(r); }
        }
        self.last_tick = Some(now);
        self.record(id, revision, actor, domain, OrgEventKind::StubRemoved, state, end, now);
        Ok(())
    }

    /// Current actors in a domain; an idle frame does not release another domain's
    /// actor while it still owes a production, transport or service task.
    pub fn assigned_domain(&self, domain: Domain) -> Vec<(ActorId, Domain)> {
        self.tasks.values().filter(|t| t.state.active() && t.spec.domain == domain)
            .map(|t| (t.spec.actor, domain)).collect()
    }
    pub fn active_ids(&self) -> Vec<TaskId> {
        self.tasks.values().filter(|t| t.state.active()).map(|t| t.id).collect()
    }
    pub fn open_ids(&self) -> Vec<TaskId> {
        self.tasks.values().filter(|t| !t.state.terminal()).map(|t| t.id).collect()
    }
    pub fn holder(&self, resource: &Resource) -> Option<TaskId> { self.leases.get(resource).copied() }
    pub fn assign(&mut self, spec: TaskSpec<G>, auth: &Authority, now: Tick) -> Result<TaskId, AssignError> {
        self.assign_batch(vec![spec], auth, now).map(|ids| ids[0])
    }
    pub fn assign_batch(&mut self, specs: Vec<TaskSpec<G>>, auth: &Authority, now: Tick) -> Result<Vec<TaskId>, AssignError> {
        self.assign_replacing(specs, &BTreeSet::new(), auth, now)
    }
    /// Explicit L2 replacement, e.g. a default guard by a requested task.
    /// Validate the entire reservation before releasing anything.
    pub fn assign_replacing(&mut self, mut specs: Vec<TaskSpec<G>>, replace: &BTreeSet<TaskId>,
        auth: &Authority, now: Tick) -> Result<Vec<TaskId>, AssignError>
    {
        let actors: BTreeSet<_> = specs.iter().map(|s| s.actor).collect();
        self.validate_replacements(replace, &actors)?;
        let mut pending = BTreeSet::new();
        for s in &mut specs {
            if s.deadline <= now || s.no_progress_limit == 0 { return Err(AssignError::InvalidDeadline); }
            if !auth.permits(s.actor, s.domain) { return Err(AssignError::Unauthorized); }
            s.claims.push(Resource::Actor(s.actor));
            s.claims.sort(); s.claims.dedup();
            for r in &s.claims {
                if matches!(r, Resource::Actor(id) if *id != s.actor) { return Err(AssignError::InvalidClaim); }
                if self.reserved_claims.contains_key(r)
                    || self.holder(r).is_some_and(|id| !replace.contains(&id))
                    || !pending.insert(r.clone())
                {
                    return Err(AssignError::Conflict(r.clone()));
                }
            }
        }
        let count = u64::try_from(specs.len()).map_err(|_| AssignError::IdExhausted)?;
        let next = self.next_id.checked_add(count).ok_or(AssignError::IdExhausted)?;
        if self.namespace != 0 && next.saturating_sub(1) > u64::from(u32::MAX) {
            return Err(AssignError::IdExhausted);
        }
        self.last_tick = Some(now);
        self.retire_replacements(replace);
        let mut ids = Vec::with_capacity(specs.len());
        for (offset, spec) in specs.into_iter().enumerate() {
            let id = self.format_id(self.next_id + offset as u64)?;
            let (actor, domain) = (spec.actor, spec.domain);
            for r in &spec.claims { self.leases.insert(r.clone(), id); }
            let grant_epoch = self.actor_epoch(spec.actor, auth.epoch);
            self.tasks.insert(id, Task { id, spec, grant_epoch, revision: 1,
                state: TaskState::Assigned, end: None, assigned_at: now, resumed_at: now,
                observed_at: now, last_progress: now, best_remaining: None, attempt_best_remaining: None });
            self.record(id, 1, actor, domain, OrgEventKind::Assigned, TaskState::Assigned, None, now);
            ids.push(id);
        }
        self.next_id = next;
        Ok(ids)
    }
    fn validate_replacements(&self, replace: &BTreeSet<TaskId>, actors: &BTreeSet<ActorId>) -> Result<(), AssignError> {
        for id in replace {
            if !self.task(*id).is_some_and(|t| t.state.active() && actors.contains(&t.spec.actor)
                && self.holder(&Resource::Actor(t.spec.actor)) == Some(*id)) {
                return Err(AssignError::InvalidReplacement);
            }
        }
        Ok(())
    }
    fn retire_replacements(&mut self, replace: &BTreeSet<TaskId>) {
        let tick = self.last_tick.unwrap_or(0);
        for id in replace { self.finish_at(*id, TaskState::Cancelled, EndReason::Reassigned, tick); }
    }
    /// An explicit renewed L1 time budget, same task and actor, same grant.
    /// A revoked task is cancelled and cannot regain command rights.
    pub fn resume(&mut self, id: TaskId, deadline: Tick, replace: &BTreeSet<TaskId>,
        auth: &Authority, now: Tick) -> Result<u64, AssignError>
    {
        let t = self.task(id).ok_or(AssignError::NotPaused)?;
        if t.state != TaskState::Paused { return Err(AssignError::NotPaused); }
        // An archived Paused stub has grant_epoch == 0 and must never be
        // resumed, even by a crafted epoch-0 or currently permitting authority.
        let expected_epoch = self.actor_epoch(t.spec.actor, auth.epoch);
        if t.grant_epoch == 0 || t.grant_epoch != expected_epoch
            || !auth.permits(t.spec.actor, t.spec.domain)
        {
            return Err(AssignError::Unauthorized);
        }
        if deadline <= now || now < t.observed_at { return Err(AssignError::InvalidDeadline); }
        self.validate_replacements(replace, &BTreeSet::from([t.spec.actor]))?;
        for r in &t.spec.claims {
            if self.reserved_claims.contains_key(r)
                || self.holder(r).is_some_and(|holder| !replace.contains(&holder))
            {
                return Err(AssignError::Conflict(r.clone()));
            }
        }
        let revision = t.revision.checked_add(1).ok_or(AssignError::IdExhausted)?;
        let (actor, domain) = (t.spec.actor, t.spec.domain);
        self.last_tick = Some(now);
        self.retire_replacements(replace);
        let t = self.tasks.get_mut(&id).expect("checked task");
        for r in &t.spec.claims { self.leases.insert(r.clone(), id); }
        t.revision = revision;
        t.spec.deadline = deadline;
        t.state = TaskState::Assigned;
        t.end = None;
        t.resumed_at = now;
        t.observed_at = now;
        t.last_progress = now;
        t.attempt_best_remaining = None;
        self.org.record(OrgEvent { tick: now, task: id, revision, actor, domain,
            kind: OrgEventKind::Resumed, state: TaskState::Assigned, end: None });
        Ok(revision)
    }
    pub fn permits(&self, id: TaskId, actor: ActorId, domain: Domain, auth: &Authority, now: Tick) -> bool {
        let expected_epoch = self.actor_epoch(actor, auth.epoch);
        self.tasks.get(&id).is_some_and(|t| t.state.active() && t.spec.actor == actor && t.spec.domain == domain
            && t.grant_epoch != 0 && t.grant_epoch == expected_epoch && auth.permits(actor, domain)
            && now >= t.resumed_at && now >= t.observed_at && now < t.spec.deadline
            && t.spec.claims.iter().all(|r| self.holder(r) == Some(id)))
    }
    pub fn permits_revision(&self, id: TaskId, revision: u64, actor: ActorId, domain: Domain,
        auth: &Authority, now: Tick) -> bool {
        self.permits(id, actor, domain, auth, now) && self.task(id).is_some_and(|t| t.revision == revision)
    }
    pub fn reconcile_authority(&mut self, auth: &Authority, now: Tick) {
        self.last_tick = Some(now);
        for id in self.open_ids() {
            let (actor, domain, expected_epoch, deadline, active) = {
                let t = &self.tasks[&id];
                (t.spec.actor, t.spec.domain, self.actor_epoch(t.spec.actor, auth.epoch),
                    t.spec.deadline, t.state.active())
            };
            if !auth.permits(actor, domain) || self.tasks[&id].grant_epoch != expected_epoch {
                self.finish_at(id, TaskState::Cancelled, EndReason::AuthorityLost, now);
            } else if active && now >= deadline {
                self.pause_at(id, EndReason::Deadline, now);
            }
        }
    }
    /// Per-actor AUTH-01/04 reconciliation: each task is checked against its
    /// own actor's current authorization epoch; revoking or re-authorizing one
    /// actor cancels only its old-epoch active tasks and never invalidates
    /// unrelated actors' tasks. Paused/terminal history is preserved for
    /// explicit disposition/history.
    pub fn reconcile_actor_authority(&mut self, book: &ActorAuthorityBook, now: Tick) {
        self.last_tick = Some(now);
        for id in self.open_ids() {
            let t = &self.tasks[&id];
            if book.admit(t.spec.actor, t.spec.domain, t.grant_epoch).is_err() {
                self.finish_at(id, TaskState::Cancelled, EndReason::AuthorityLost, now);
            } else if t.state.active() && now >= t.spec.deadline {
                self.pause_at(id, EndReason::Deadline, now);
            }
        }
    }
    /// Per-actor permit gate for submissions/proposals using the exact task
    /// grant epoch compared with the live per-actor authority epoch.
    pub fn permits_actor(&self, id: TaskId, actor: ActorId, domain: Domain,
        book: &ActorAuthorityBook, now: Tick) -> bool {
        let Some(t) = self.tasks.get(&id) else { return false; };
        t.state.active() && t.spec.actor == actor && t.spec.domain == domain
            && book.admit(actor, domain, t.grant_epoch).is_ok()
            && now >= t.resumed_at && now >= t.observed_at && now < t.spec.deadline
            && t.spec.claims.iter().all(|r| self.holder(r) == Some(id))
    }
    /// End-of-frame deadline sweep that needs no census projection. A bounded
    /// or omitted domain observation must not leave an expired lease active.
    pub fn reconcile_deadlines(&mut self, now: Tick) {
        self.last_tick = Some(now);
        for id in self.active_ids() {
            if self.tasks.get(&id).is_some_and(|t| now >= t.spec.deadline) {
                if let Some(t) = self.tasks.get_mut(&id) { t.observed_at = now; }
                self.pause_at(id, EndReason::Deadline, now);
            }
        }
    }
    /// Run after domain-specific observation on a complete current own
    /// census. An omitted actor is not proof of death (e.g. native limbo).
    /// A different observed incarnation of the same handle, however, is
    /// positive evidence that the old command identity no longer exists.
    /// Do not infer revoked authority from a bounded domain projection.
    /// This changes L2 leases only; guarded native obligations remain in
    /// Gateway and in their domain's accounting owner.
    pub fn reconcile_lifetimes(&mut self, own: &BTreeMap<i64, ActorId>, epoch:u64, now:Tick) {
        self.last_tick = Some(now);
        for id in self.open_ids() {
            let t=&self.tasks[&id];
            if now<t.observed_at || now<t.resumed_at {continue;}
            let replaced=own.get(&t.spec.actor.native).is_some_and(|current|
                current.session==t.spec.actor.session && *current!=t.spec.actor);
            let expected_epoch=self.actor_epoch(t.spec.actor,epoch);
            let reason=if t.grant_epoch!=expected_epoch || replaced {
                Some(EndReason::AuthorityLost)
            }else if t.state.active() && now>=t.spec.deadline {
                Some(EndReason::Deadline)
            }else{None};
            if let Some(reason)=reason {
                self.tasks.get_mut(&id).expect("existing task").observed_at=now;
                if reason==EndReason::Deadline {self.pause_at(id,reason,now);}
                else {self.finish_at(id,TaskState::Cancelled,reason,now);}
            }
        }
    }
    /// Only current domain observation should call this convenience method.
    /// Delayed work must supply its original revision via observe_revision.
    pub fn observe(&mut self, id: TaskId, evidence: Evidence, now: Tick) {
        if let Some(t) = self.task(id) { self.observe_revision(id, t.revision, evidence, now); }
    }
    pub fn observe_revision(&mut self, id: TaskId, revision: u64, evidence: Evidence, now: Tick) {
        let Some(t) = self.tasks.get(&id) else { return; };
        if !t.state.active() || revision != t.revision || now < t.resumed_at || now < t.observed_at { return; }
        let (actor, domain) = (t.spec.actor, t.spec.domain);
        if now >= t.spec.deadline {
            self.last_tick = Some(now);
            if let Some(t) = self.tasks.get_mut(&id) { t.observed_at = now; }
            self.pause_at(id, EndReason::Deadline, now);
            return;
        }
        self.last_tick = Some(now);
        match evidence {
            Evidence::Satisfied => {
                if let Some(t) = self.tasks.get_mut(&id) { t.observed_at = now; }
                self.finish_at(id, TaskState::Satisfied, EndReason::EffectObserved, now);
                return;
            }
            Evidence::Impossible => {
                if let Some(t) = self.tasks.get_mut(&id) { t.observed_at = now; }
                self.pause_at(id, EndReason::Impossible, now);
                return;
            }
            _ => {}
        }
        let mut note: Option<(OrgEventKind, TaskState, Option<EndReason>)> = None;
        let pause = {
            let t = self.tasks.get_mut(&id).expect("checked task");
            t.observed_at = now;
            let before = t.state;
            match evidence {
                Evidence::Remaining(r) => {
                    let improved = t.attempt_best_remaining.is_none_or(|b| r < b);
                    t.best_remaining = Some(t.best_remaining.map_or(r, |b| b.min(r)));
                    if t.attempt_best_remaining.is_some_and(|b| r < b) { t.last_progress = now; }
                    t.attempt_best_remaining = Some(t.attempt_best_remaining.map_or(r, |b| b.min(r)));
                    t.state = TaskState::Running;
                    if improved || before != TaskState::Running {
                        note = Some((OrgEventKind::Progress, TaskState::Running, None));
                    }
                }
                Evidence::Progress => {
                    t.last_progress = now;
                    t.state = TaskState::Running;
                    note = Some((OrgEventKind::Progress, TaskState::Running, None));
                }
                Evidence::Maintaining => {
                    t.last_progress = now;
                    t.state = TaskState::Running;
                    if before != TaskState::Running {
                        note = Some((OrgEventKind::StateChanged, TaskState::Running, None));
                    }
                }
                Evidence::Pending => {
                    t.state = TaskState::Running;
                    if before != TaskState::Running {
                        note = Some((OrgEventKind::StateChanged, TaskState::Running, None));
                    }
                }
                Evidence::Unknown => {
                    t.state = TaskState::Blocked;
                    if before != TaskState::Blocked {
                        note = Some((OrgEventKind::StateChanged, TaskState::Blocked, None));
                    }
                }
                Evidence::Satisfied | Evidence::Impossible => unreachable!("terminal evidence handled above"),
            }
            now.saturating_sub(t.last_progress) >= t.spec.no_progress_limit
        };
        self.last_tick = Some(now);
        if let Some((kind, state, end)) = note {
            self.record(id, revision, actor, domain, kind, state, end, now);
        }
        if pause { self.pause_at(id, EndReason::NoProgress, now); }
    }
    pub fn blocked(&mut self, id: TaskId) {
        let tick = self.last_tick.unwrap_or_else(|| self.tasks.get(&id).map_or(0, |t| t.observed_at));
        let changed = self.tasks.get_mut(&id).and_then(|t| {
            if t.state.active() && t.state != TaskState::Blocked {
                t.state = TaskState::Blocked;
                Some((t.revision, t.spec.actor, t.spec.domain))
            } else { None }
        });
        if let Some((revision, actor, domain)) = changed {
            self.record(id, revision, actor, domain, OrgEventKind::StateChanged, TaskState::Blocked, None, tick);
        }
    }
    pub fn pause(&mut self, id: TaskId, why: EndReason) {
        let tick = self.last_tick.unwrap_or_else(|| self.tasks.get(&id).map_or(0, |t| t.observed_at));
        self.pause_at(id, why, tick);
    }
    pub fn pause_at(&mut self, id: TaskId, why: EndReason, now: Tick) {
        if self.task(id).is_some_and(|t| t.state.active()) {
            self.finish_at(id, TaskState::Paused, why, now);
        }
    }
    pub fn cancel(&mut self, id: TaskId) {
        let tick = self.last_tick.unwrap_or_else(|| self.tasks.get(&id).map_or(0, |t| t.observed_at));
        self.finish_at(id, TaskState::Cancelled, EndReason::Cancelled, tick);
    }
    fn snapshot_replacements(&self, replace: &BTreeSet<TaskId>)
        -> Vec<(TaskId, TaskState, Option<EndReason>)>
    {
        replace.iter().filter_map(|id| self.tasks.get(id)
            .map(|t| (*id, t.state, t.end))).collect()
    }
    /// Clear rollback-only replacement bookkeeping after the Host accepted the
    /// promoted task (single new_task or batch root ids[0]). Keeps normal task
    /// and OA retention untouched.
    pub fn finalize_admission(&mut self, new_task: TaskId) {
        self.replacement_history.remove(&new_task);
        self.replacement_restore.remove(&new_task);
    }
    pub fn cancel_at(&mut self, id: TaskId, now: Tick) {
        self.finish_at(id, TaskState::Cancelled, EndReason::Cancelled, now);
    }
    fn finish_at(&mut self, id: TaskId, state: TaskState, why: EndReason, tick: Tick) {
        let Some(t) = self.tasks.get_mut(&id) else { return; };
        if t.state.terminal() { return; }
        t.state = state;
        t.end = Some(why);
        let (revision, actor, domain) = (t.revision, t.spec.actor, t.spec.domain);
        for r in &t.spec.claims {
            if self.leases.get(r) == Some(&id) { self.leases.remove(r); }
        }
        self.org.record(OrgEvent { tick, task: id, revision, actor, domain,
            kind: OrgEventKind::Ended, state, end: Some(why) });
    }
}

impl<G: Clone> Coordinator<G> {
    pub fn checkpoint_task(&self, id: TaskId) -> Option<TaskCheckpoint<G>> {
        let t = self.tasks.get(&id)?;
        Some(TaskCheckpoint {
            id,
            spec: t.spec.clone(),
            grant_epoch: t.grant_epoch,
            revision: t.revision,
            state: t.state,
            end: t.end,
            assigned_at: t.assigned_at,
            resumed_at: t.resumed_at,
            observed_at: t.observed_at,
            last_progress: t.last_progress,
            best_remaining: t.best_remaining,
            attempt_best_remaining: t.attempt_best_remaining,
        })
    }

    /// Restore an exact checkpoint after a failed replacement submission. No
    /// new revision/timer/OA resume is produced; validation happens before
    /// mutation. Claims must be free (or already owned by this task id) and
    /// no other reservation may hold them.
    pub fn restore_task_checkpoint(&mut self, checkpoint: TaskCheckpoint<G>,
        auth: &Authority, now: Tick) -> Result<(), AssignError>
    {
        let id = checkpoint.id;
        let Some(current) = self.tasks.get(&id) else {
            return Err(AssignError::UnknownTask);
        };
        if checkpoint.grant_epoch == 0 { return Err(AssignError::Unauthorized); }
        let expected = self.actor_epoch(checkpoint.spec.actor, auth.epoch);
        if checkpoint.grant_epoch != expected
            || !auth.permits(checkpoint.spec.actor, checkpoint.spec.domain)
        {
            return Err(AssignError::Unauthorized);
        }
        for r in &checkpoint.spec.claims {
            if self.reserved_claims.contains_key(r)
                || self.holder(r).is_some_and(|holder| holder != id)
            {
                return Err(AssignError::Conflict(r.clone()));
            }
        }
        for r in &current.spec.claims {
            if self.leases.get(r) == Some(&id) {
                self.leases.remove(r);
            }
        }
        for r in &checkpoint.spec.claims {
            self.leases.insert(r.clone(), id);
        }
        let TaskCheckpoint {
            id: _, spec, grant_epoch, revision, state, end, assigned_at,
            resumed_at, observed_at, last_progress, best_remaining,
            attempt_best_remaining,
        } = checkpoint;
        self.tasks.insert(id, Task {
            id, spec, grant_epoch, revision, state, end, assigned_at,
            resumed_at, observed_at, last_progress, best_remaining,
            attempt_best_remaining,
        });
        self.last_tick = Some(now);
        Ok(())
    }

    /// Cross-session archive: retain every non-active task (terminal stubs and
    /// paused commitments) plus OA history. Active work, leases and authority
    /// must be rebuilt from current Host facts; they are intentionally not
    /// portable command rights.
    pub fn archive_terminal(&self) -> OrganizationArchive<G> {
        OrganizationArchive {
            stubs: self.tasks.values().filter(|t| !t.state.active()).cloned().collect(),
            events: self.org.events().cloned().collect(),
            dropped: self.org.dropped(),
        }
    }
    /// Restore archived stubs/history into a fresh Coordinator. Never
    /// overwrites a live identity with the same numeric id, and never creates
    /// a lease or command permission. Paused commitments are reattached as
    /// historical stubs with no grant epoch, so no authority can resume them
    /// after a restart; a currently permitted positive-epoch authority may
    /// only explicitly remove them (or current facts may authorize new work).
    pub fn restore_archive(&mut self, archive: OrganizationArchive<G>) {
        for mut stub in archive.stubs {
            if self.tasks.contains_key(&stub.id) { continue; }
            if stub.state.active() { continue; }
            if !stub.state.terminal() { stub.grant_epoch = 0; }
            let id = stub.id;
            self.tasks.insert(id, stub);
            self.reserve_task_ids([id]);
        }
        self.org.merge_archive(archive.events, archive.dropped);
    }
}

#[cfg(test)]
mod round21_lifecycle_tests {
    use super::*;

    fn actor(n: i64) -> ActorId { ActorId { session: 1, native: n, incarnation: 1 } }
    fn auth(a: ActorId) -> Authority {
        Authority { epoch: 1, allowed: [(a, Domain::Forces)].into() }
    }
    fn spec(a: ActorId, deadline: Tick) -> TaskSpec<&'static str> {
        TaskSpec { actor: a, domain: Domain::Forces, goal: "g", claims: vec![],
            deadline, no_progress_limit: 5 }
    }

    #[test]
    fn terminal_stub_survives_prune_until_explicit_remove() {
        let a = actor(1);
        let au = auth(a);
        let mut c = Coordinator::default();
        let id = c.assign(spec(a, 100), &au, 0).unwrap();
        c.observe_revision(id, 1, Evidence::Satisfied, 2);
        assert_eq!(c.task(id).unwrap().state, TaskState::Satisfied);
        assert_eq!(c.holder(&Resource::Actor(a)), None);
        c.prune_finished(10_000);
        assert!(c.task(id).is_some(), "TASK-04 retains terminal stubs");
        assert_eq!(c.terminal_ids(), vec![id]);
        assert_eq!(c.remove_stub(id, &au, 10_001), Ok(()));
        assert!(c.task(id).is_none());
        let kinds: Vec<_> = c.organization().events().map(|e| e.kind).collect();
        assert!(kinds.contains(&OrgEventKind::Assigned));
        assert!(kinds.contains(&OrgEventKind::Ended));
        assert_eq!(kinds.last().copied(), Some(OrgEventKind::StubRemoved));
        // Removed identity is never recycled.
        let next = c.assign(spec(a, 20_000), &au, 10_002).unwrap();
        assert_ne!(next, id);
    }

    #[test]
    fn remove_stub_requires_terminal_and_current_grant_epoch() {
        let a = actor(2);
        let au = auth(a);
        let mut c = Coordinator::default();
        assert_eq!(c.remove_stub(TaskId(999), &au, 0), Err(AssignError::UnknownTask));
        let id = c.assign(spec(a, 100), &au, 0).unwrap();
        assert_eq!(c.remove_stub(id, &au, 1), Err(AssignError::NotTerminal));
        c.observe_revision(id, 1, Evidence::Impossible, 2);
        assert_eq!(c.task(id).unwrap().state, TaskState::Paused);
        assert_eq!(c.remove_stub(id, &au, 3), Err(AssignError::NotTerminal));
        c.cancel_at(id, 4);
        let old = Authority { epoch: 0, allowed: [(a, Domain::Forces)].into() };
        assert_eq!(c.remove_stub(id, &old, 5), Err(AssignError::Unauthorized));
        assert_eq!(c.remove_stub(id, &au, 5), Ok(()));
    }

    #[test]
    fn deadline_sweep_releases_without_census_and_resume_invalidates_old_revision() {
        let a = actor(3);
        let au = auth(a);
        let mut c = Coordinator::default();
        let id = c.assign(spec(a, 10), &au, 0).unwrap();
        c.observe_revision(id, 1, Evidence::Remaining(9), 1);
        c.reconcile_deadlines(9);
        assert_eq!(c.task(id).unwrap().state, TaskState::Running);
        c.reconcile_deadlines(10);
        let t = c.task(id).unwrap();
        assert_eq!(t.state, TaskState::Paused);
        assert_eq!(t.end, Some(EndReason::Deadline));
        assert_eq!(c.holder(&Resource::Actor(a)), None);
        assert!(c.task(id).is_some());
        assert_eq!(c.resume(id, 50, &BTreeSet::new(), &au, 11), Ok(2));
        c.observe_revision(id, 1, Evidence::Satisfied, 12);
        assert_eq!(c.task(id).unwrap().state, TaskState::Assigned,
            "stale revision must not settle the resumed task");
        c.observe_revision(id, 2, Evidence::Satisfied, 13);
        assert_eq!(c.task(id).unwrap().state, TaskState::Satisfied);
        let events: Vec<_> = c.organization().events().collect();
        assert!(events.iter().any(|e| e.kind == OrgEventKind::Resumed && e.revision == 2));
        assert!(events.iter().any(|e| e.kind == OrgEventKind::Ended
            && e.end == Some(EndReason::Deadline)));
    }

    #[test]
    fn namespaces_isolate_equal_local_sequences_and_are_deterministic() {
        let a = actor(4);
        let au = auth(a);
        let ns_a = task_namespace(1, 1, 1);
        let ns_b = task_namespace(2, 1, 1);
        assert_ne!(ns_a, 0);
        assert_eq!(ns_a, task_namespace(1, 1, 1));
        assert_ne!(ns_a, ns_b);
        let mut first = Coordinator::with_namespace(ns_a);
        let mut second = Coordinator::with_namespace(ns_b);
        let id_a = first.assign(spec(a, 100), &au, 0).unwrap();
        let id_b = second.assign(spec(a, 100), &au, 0).unwrap();
        assert_ne!(id_a, id_b);
        assert!(second.task(id_a).is_none());
        assert!(first.task(id_b).is_none());
    }

    #[test]
    fn oa_history_is_bounded_with_explicit_drop() {
        let a = actor(5);
        let au = auth(a);
        let mut c = Coordinator::default();
        for i in 0..2200u64 {
            let id = c.assign(spec(a, i + 100), &au, i).unwrap();
            c.cancel_at(id, i + 1);
        }
        assert_eq!(c.organization().len(), super::super::organization::MAX_OA_EVENTS);
        assert!(c.organization().dropped() > 0);
        assert_eq!(c.organization().len() as u64 + c.organization().dropped(), 4400);
    }

    #[test]
    fn remove_stub_requires_current_epoch_and_current_permitted_scope() {
        let a = actor(6);
        let other = actor(7);
        let au = auth(a);
        let mut c = Coordinator::default();
        let id = c.assign(spec(a, 100), &au, 0).unwrap();
        c.cancel_at(id, 1);
        let narrowed = Authority { epoch: 1, allowed: Default::default() };
        assert_eq!(c.remove_stub(id, &narrowed, 2), Err(AssignError::Unauthorized));
        let foreign = Authority { epoch: 1, allowed: [(other, Domain::Forces)].into() };
        assert_eq!(c.remove_stub(id, &foreign, 2), Err(AssignError::Unauthorized));
        let newer = Authority { epoch: 2, allowed: [(a, Domain::Forces)].into() };
        assert_eq!(c.remove_stub(id, &newer, 2), Err(AssignError::Unauthorized));
        let zero = Authority { epoch: 0, allowed: [(a, Domain::Forces)].into() };
        assert_eq!(c.remove_stub(id, &zero, 2), Err(AssignError::Unauthorized));
        assert!(c.task(id).is_some(), "unauthorized removal must keep the stub");
        assert_eq!(c.remove_stub(id, &au, 2), Ok(()));
        assert!(c.task(id).is_none());
    }

    #[test]
    fn archived_paused_stub_is_currently_removable_but_never_resumable() {
        let a = actor(8);
        let au = auth(a);
        let mut old = Coordinator::default();
        let id = old.assign(spec(a, 100), &au, 0).unwrap();
        old.pause_at(id, EndReason::Deadline, 2);
        let archive = old.archive_terminal();
        let mut fresh = Coordinator::default();
        fresh.restore_archive(archive);
        assert_eq!(fresh.task(id).unwrap().state, TaskState::Paused);
        assert_eq!(fresh.task(id).unwrap().grant_epoch, 0);
        assert_eq!(fresh.holder(&Resource::Actor(a)), None);
        let current = Authority { epoch: 2, allowed: [(a, Domain::Forces)].into() };
        let zero = Authority { epoch: 0, allowed: [(a, Domain::Forces)].into() };
        let narrowed = Authority { epoch: 2, allowed: Default::default() };
        assert!(!fresh.permits(id, a, Domain::Forces, &current, 3));
        assert_eq!(fresh.resume(id, 500, &BTreeSet::new(), &current, 3),
            Err(AssignError::Unauthorized));
        assert_eq!(fresh.resume(id, 500, &BTreeSet::new(), &zero, 3),
            Err(AssignError::Unauthorized));
        assert_eq!(fresh.remove_stub(id, &narrowed, 3), Err(AssignError::Unauthorized));
        assert_eq!(fresh.remove_stub(id, &zero, 3), Err(AssignError::Unauthorized));
        assert!(fresh.task(id).is_some(), "unauthorized removal must keep archived stub");
        assert_eq!(fresh.remove_stub(id, &current, 4), Ok(()));
        assert!(fresh.task(id).is_none());
        assert!(fresh.organization().events().any(|e| e.task == id
            && e.kind == OrgEventKind::StubRemoved));
        assert!(fresh.organization().events().any(|e| e.task == id
            && e.kind == OrgEventKind::Ended));
        assert_eq!(fresh.resume(id, 500, &BTreeSet::new(), &current, 5),
            Err(AssignError::NotPaused));
        let next = fresh.assign(spec(a, 100), &current, 5).unwrap();
        assert_ne!(next, id, "removed archived task id is never recycled");
    }
}

#[cfg(test)]
mod w15_reservation_tests {
    use super::*;

    fn actor(n: i64) -> ActorId { ActorId { session: 1, native: n, incarnation: 1 } }
    fn auth(a: ActorId) -> Authority {
        Authority { epoch: 1, allowed: [(a, Domain::Forces)].into() }
    }
    fn spec(a: ActorId, deadline: Tick, lane: Option<&str>) -> TaskSpec<&'static str> {
        TaskSpec {
            actor: a, domain: Domain::Forces, goal: "g", claims:
                lane.map(|key| vec![Resource::Shared(key.into())]).unwrap_or_default(),
            deadline, no_progress_limit: 5,
        }
    }

    #[test]
    fn reservation_holds_claims_without_task_lease_and_commit_allocates_once() {
        let a = actor(1);
        let b = actor(2);
        let au = auth(a);
        let mut c = Coordinator::default();
        let res = c.reserve(spec(a, 100, Some("lane")), &au, 0).unwrap();
        assert!(c.task_ids().is_empty());
        assert!(c.active_ids().is_empty());
        assert_eq!(c.lease_count(), 0);
        assert_eq!(c.holder(&Resource::Actor(a)), None);
        assert_eq!(c.holder(&Resource::Shared("lane".into())), None);
        assert_eq!(c.reservation_count(), 1);
        assert_eq!(c.reserved_claim_holder(&Resource::Actor(a)), Some(res));
        assert_eq!(c.reserved_claim_holder(&Resource::Shared("lane".into())), Some(res));
        assert_eq!(c.organization().events().count(), 0);
        // Another collect-phase ask cannot take the provisional claim, either
        // for the same actor or for a different actor sharing the lane.
        assert!(matches!(
            c.reserve(spec(a, 100, Some("lane")), &au, 0),
            Err(AssignError::Conflict(_))
        ));
        let bau = auth(b);
        assert_eq!(
            c.reserve(spec(b, 100, Some("lane")), &bau, 0),
            Err(AssignError::Conflict(Resource::Shared("lane".into())))
        );
        let id = c.commit_reservation(res, &au, 0).unwrap();
        assert_eq!(id, TaskId(1));
        assert_eq!(c.reservation_count(), 0);
        assert!(c.reserved_claims().is_empty());
        let task = c.task(id).unwrap();
        assert_eq!(task.state, TaskState::Assigned);
        assert_eq!(task.grant_epoch, 1);
        assert_eq!(task.revision, 1);
        assert_eq!(c.holder(&Resource::Actor(a)), Some(id));
        assert_eq!(c.holder(&Resource::Shared("lane".into())), Some(id));
        assert_eq!(c.organization().events().filter(|e| e.kind == OrgEventKind::Assigned).count(), 1);
        // A cancelled task stub keeps its identity; the next committed
        // reservation gets a fresh TaskId.
        c.cancel_at(id, 1);
        let b_res = c.reserve(spec(b, 100, None), &bau, 1).unwrap();
        let b_id = c.commit_reservation(b_res, &bau, 1).unwrap();
        assert_ne!(b_id, id);
        assert_eq!(c.task(id).unwrap().state, TaskState::Cancelled);
    }

    #[test]
    fn reservation_release_and_failed_commit_leave_no_task_and_do_not_consume_ids() {
        let a = actor(3);
        let au = auth(a);
        let mut c = Coordinator::default();
        let res = c.reserve(spec(a, 100, Some("lane")), &au, 0).unwrap();
        assert!(c.release_reservation(res));
        assert!(!c.release_reservation(res));
        assert_eq!(c.reservation_count(), 0);
        assert!(c.reserved_claims().is_empty());
        assert!(c.task_ids().is_empty());
        assert_eq!(c.lease_count(), 0);

        let res = c.reserve(spec(a, 100, Some("lane")), &au, 0).unwrap();
        let narrowed = Authority { epoch: 1, allowed: BTreeSet::new() };
        assert_eq!(c.commit_reservation(res, &narrowed, 0), Err(AssignError::Unauthorized));
        assert!(c.task_ids().is_empty());
        assert!(c.reserved_claims().is_empty());
        assert_eq!(c.reservation_count(), 0);
        // Failed commit consumes the reservation handle, never a TaskId.
        assert_eq!(c.commit_reservation(res, &au, 0), Err(AssignError::UnknownReservation));

        let expired = c.reserve(spec(a, 100, None), &au, 0).unwrap();
        assert_eq!(c.commit_reservation(expired, &au, 100), Err(AssignError::InvalidDeadline));
        assert!(c.task_ids().is_empty());

        let live = c.reserve(spec(a, 100, None), &au, 0).unwrap();
        let id = c.commit_reservation(live, &au, 0).unwrap();
        assert_eq!(id, TaskId(1), "failed reservations must not consume numeric ids");
    }

    #[test]
    fn reservation_replacement_retires_old_task_only_at_commit() {
        let a = actor(4);
        let au = auth(a);
        let mut c = Coordinator::default();
        let old = c.assign(spec(a, 100, Some("lane")), &au, 0).unwrap();
        let new_spec = spec(a, 200, Some("lane"));
        let replace = BTreeSet::from([old]);
        let res = c.reserve_replacing(new_spec.clone(), &replace, &au, 1).unwrap();
        // Collect never cancels or replaces the active task; its real lease
        // and holder stay intact while provisional claims are held separately.
        assert_eq!(c.task(old).unwrap().state, TaskState::Assigned);
        assert_eq!(c.holder(&Resource::Actor(a)), Some(old));
        assert_eq!(c.holder(&Resource::Shared("lane".into())), Some(old));
        assert_eq!(c.reserved_claim_holder(&Resource::Actor(a)), Some(res));
        assert_eq!(c.task_ids(), vec![old]);
        // Direct assignment cannot steal the replacement's provisional claim.
        let b = actor(5);
        assert_eq!(
            c.assign(spec(b, 100, Some("lane")), &auth(b), 1),
            Err(AssignError::Conflict(Resource::Shared("lane".into())))
        );
        assert!(c.release_reservation(res));
        assert_eq!(c.task(old).unwrap().state, TaskState::Assigned);
        assert_eq!(c.holder(&Resource::Actor(a)), Some(old));

        let res = c.reserve_replacing(new_spec, &replace, &au, 2).unwrap();
        let next = c.commit_reservation(res, &au, 2).unwrap();
        assert_ne!(next, old);
        let old_task = c.task(old).unwrap();
        assert_eq!(old_task.state, TaskState::Cancelled);
        assert_eq!(old_task.end, Some(EndReason::Reassigned));
        assert_eq!(c.task(next).unwrap().state, TaskState::Assigned);
        assert_eq!(c.task(next).unwrap().spec.goal, "g");
        assert_eq!(c.holder(&Resource::Actor(a)), Some(next));
        assert_eq!(c.holder(&Resource::Shared("lane".into())), Some(next));
        assert_eq!(c.open_ids(), vec![next]);
        assert!(c.organization().events().any(|e| e.kind == OrgEventKind::Ended
            && e.task == old && e.end == Some(EndReason::Reassigned)));
        assert!(c.organization().events().any(|e| e.kind == OrgEventKind::Assigned
            && e.task == next));
    }

    #[test]
    fn reservation_commit_revalidates_replacement_and_authority_and_rejects_foreign_actor() {
        let a = actor(6);
        let b = actor(7);
        let au = auth(a);
        let mut c = Coordinator::default();
        let old = c.assign(spec(a, 100, None), &au, 0).unwrap();
        let res = c.reserve_replacing(spec(a, 200, None), &BTreeSet::from([old]), &au, 1).unwrap();
        c.cancel_at(old, 1);
        // Replacement disappeared before commit: no new task/lease is minted.
        assert_eq!(c.commit_reservation(res, &au, 2), Err(AssignError::InvalidReplacement));
        assert!(c.task_ids().iter().all(|id| *id == old));
        assert_eq!(c.lease_count(), 0);

        // Replacing another actor's task is never a valid reservation.
        let b_task = c.assign(spec(b, 100, None), &auth(b), 2).unwrap();
        let before = c.next_id;
        assert_eq!(
            c.reserve_replacing(spec(a, 200, None), &BTreeSet::from([b_task]), &au, 3),
            Err(AssignError::InvalidReplacement)
        );
        assert_eq!(c.next_id, before);
        assert!(c.task_ids().iter().all(|id| *id == old || *id == b_task));
    }

    #[test]
    fn rollback_task_admission_restores_replaced_task_identity_and_releases_new() {
        let a = actor(8);
        let au = auth(a);
        let mut c = Coordinator::default();
        let old = c.assign(spec(a, 100, Some("lane")), &au, 0).unwrap();
        let old_deadline = c.task(old).unwrap().spec.deadline;
        let res = c.reserve_replacing(spec(a, 200, Some("lane")), &BTreeSet::from([old]), &au, 1).unwrap();
        let new = c.commit_reservation(res, &au, 1).unwrap();
        assert_ne!(new, old);
        assert_eq!(c.task(old).unwrap().state, TaskState::Cancelled);
        assert_eq!(c.task(old).unwrap().end, Some(EndReason::Reassigned));
        assert_eq!(c.holder(&Resource::Actor(a)), Some(new));
        // Host submission did not happen: rollback restores exact old identity.
        c.rollback_task_admission(new, &au, 2).unwrap();
        let old_task = c.task(old).unwrap();
        assert_eq!(old_task.state, TaskState::Assigned);
        assert_eq!(old_task.end, None);
        assert_eq!(old_task.revision, 1);
        assert_eq!(old_task.grant_epoch, 1);
        assert_eq!(old_task.spec.deadline, old_deadline);
        assert_eq!(old_task.assigned_at, 0);
        assert_eq!(old_task.resumed_at, 0);
        assert_eq!(c.holder(&Resource::Actor(a)), Some(old));
        assert_eq!(c.holder(&Resource::Shared("lane".into())), Some(old));
        assert!(c.task(new).is_some_and(|t| t.state == TaskState::Cancelled));
        assert!(c.permits(old, a, Domain::Forces, &au, 3));
        // Failed new task id remains a retained stub, never recycled.
        let res2 = c.reserve_replacing(spec(a, 200, Some("lane")), &BTreeSet::from([old]), &au, 4).unwrap();
        let third = c.commit_reservation(res2, &au, 4).unwrap();
        assert_ne!(third, old);
        assert_ne!(third, new);
    }

    #[test]
    fn task_checkpoint_restore_preserves_revision_timers_history_and_progress() {
        let a = actor(9);
        let au = auth(a);
        let mut c = Coordinator::default();
        let old = c.assign(spec(a, 100, None), &au, 0).unwrap();
        c.observe_revision(old, 1, Evidence::Progress, 2);
        assert_eq!(c.task(old).unwrap().state, TaskState::Running);
        let checkpoint = c.checkpoint_task(old).unwrap();
        let events_before = c.organization().events().count();
        c.pause(old, EndReason::Cancelled);
        assert_eq!(c.task(old).unwrap().state, TaskState::Paused);
        let new = c.assign(spec(a, 200, Some("lane")), &au, 3).unwrap();
        c.cancel_at(new, 3);
        let events_before_restore = c.organization().events().count();
        c.restore_task_checkpoint(checkpoint, &au, 4).unwrap();
        let task = c.task(old).unwrap();
        assert_eq!(task.state, TaskState::Running);
        assert_eq!(task.end, None);
        assert_eq!(task.revision, 1, "restore must not create a new revision");
        assert_eq!(task.observed_at, 2);
        assert_eq!(task.last_progress, 2);
        assert_eq!(task.spec.deadline, 100);
        assert_eq!(c.holder(&Resource::Actor(a)), Some(old));
        assert_eq!(c.organization().events().count(), events_before_restore,
            "snapshot restore emits no Resumed/fake progress event");
    }

    #[test]
    fn batch_reservation_commits_and_rolls_back_all_members_and_replacement() {
        let a = actor(10);
        let b = actor(11);
        let au = Authority {
            epoch: 1,
            allowed: [(a, Domain::Forces), (b, Domain::Forces)].into(),
        };
        let mut c = Coordinator::default();
        let old = c.assign(spec(a, 100, Some("lane")), &au, 0).unwrap();
        let old_deadline = c.task(old).unwrap().spec.deadline;
        let specs = vec![spec(a, 200, Some("lane")), spec(b, 200, None)];
        let res = c.reserve_batch_replacing(specs, &BTreeSet::from([old]), &au, 1).unwrap();
        assert_eq!(c.reservation_count(), 1);
        assert!(c.batch_reservation(res).is_some());
        assert_eq!(c.task_ids(), vec![old], "collect creates no member task");
        assert_eq!(c.lease_count(), 2, "no task lease while reserving");
        assert_eq!(c.reserved_claim_holder(&Resource::Actor(a)), Some(res));
        assert_eq!(c.reserved_claim_holder(&Resource::Actor(b)), Some(res));
        assert_eq!(c.holder(&Resource::Actor(a)), Some(old));
        assert_eq!(c.holder(&Resource::Actor(b)), None);

        let ids = c.commit_batch_reservation(res, &au, 1).unwrap();
        assert_eq!(ids.len(), 2);
        assert_eq!(c.reservation_count(), 0);
        assert!(c.reserved_claims().is_empty());
        assert_ne!(ids[0], old);
        assert_ne!(ids[1], old);
        let old_task = c.task(old).unwrap();
        assert_eq!(old_task.state, TaskState::Cancelled);
        assert_eq!(old_task.end, Some(EndReason::Reassigned));
        assert_eq!(old_task.revision, 1);
        for (id, who) in ids.iter().zip([a, b]) {
            let t = c.task(*id).unwrap();
            assert_eq!(t.state, TaskState::Assigned);
            assert_eq!(t.revision, 1);
            assert_eq!(t.spec.actor, who);
            assert_eq!(c.holder(&Resource::Actor(who)), Some(*id));
        }
        assert_eq!(c.holder(&Resource::Shared("lane".into())), Some(ids[0]));

        // Host refused the primary command: every member stub is cancelled
        // and the replaced old task returns with its exact identity/timers.
        c.rollback_batch_admission(&ids, &au, 2).unwrap();
        for id in &ids {
            let t = c.task(*id).unwrap();
            assert_eq!(t.state, TaskState::Cancelled);
            assert_eq!(t.end, Some(EndReason::Cancelled));
        }
        let restored = c.task(old).unwrap();
        assert_eq!(restored.state, TaskState::Assigned);
        assert_eq!(restored.end, None);
        assert_eq!(restored.revision, 1);
        assert_eq!(restored.grant_epoch, 1);
        assert_eq!(restored.spec.deadline, old_deadline);
        assert_eq!(restored.assigned_at, 0);
        assert_eq!(restored.resumed_at, 0);
        assert_eq!(c.holder(&Resource::Actor(a)), Some(old));
        assert_eq!(c.holder(&Resource::Shared("lane".into())), Some(old));
        assert_eq!(c.holder(&Resource::Actor(b)), None);
        assert!(c.permits(old, a, Domain::Forces, &au, 3));
    }

    #[test]
    fn batch_reservation_rejects_partial_conflicts_and_consumes_no_ids() {
        let a = actor(12);
        let b = actor(13);
        let both = Authority {
            epoch: 1,
            allowed: [(a, Domain::Forces), (b, Domain::Forces)].into(),
        };
        let only_a = auth(a);
        let mut c = Coordinator::default();

        // Duplicate member claim: reject the complete batch, reserve nothing.
        assert_eq!(
            c.reserve_batch_replacing(
                vec![spec(a, 100, Some("lane")), spec(b, 100, Some("lane"))],
                &BTreeSet::new(),
                &both,
                0,
            ),
            Err(AssignError::Conflict(Resource::Shared("lane".into())))
        );
        assert_eq!(c.reservation_count(), 0);
        assert!(c.reserved_claims().is_empty());
        assert_eq!(c.next_id, 1);

        // One unauthorized member rejects the complete batch.
        assert_eq!(
            c.reserve_batch_replacing(
                vec![spec(a, 100, None), spec(b, 100, None)],
                &BTreeSet::new(),
                &only_a,
                0,
            ),
            Err(AssignError::Unauthorized)
        );
        assert_eq!(c.reservation_count(), 0);
        assert_eq!(c.next_id, 1);

        // An already held member actor rejects the whole batch (no partial a).
        let held = c.assign(spec(b, 100, None), &both, 0).unwrap();
        assert_eq!(
            c.reserve_batch_replacing(
                vec![spec(a, 100, None), spec(b, 100, None)],
                &BTreeSet::new(),
                &both,
                0,
            ),
            Err(AssignError::Conflict(Resource::Actor(b)))
        );
        assert_eq!(c.reserved_claim_holder(&Resource::Actor(a)), None);
        assert_eq!(c.reservation_count(), 0);
        // Free member b before the valid batch; the cancelled held task keeps
        // its retained stub identity (TASK-04).
        c.cancel_at(held, 0);

        // Commit-time authority loss consumes the reservation but allocates no
        // TaskId, creates no task/lease and leaves existing work intact.
        let res = c.reserve_batch_replacing(
            vec![spec(a, 100, None), spec(b, 100, None)],
            &BTreeSet::new(),
            &both,
            0,
        ).unwrap();
        let next_before = c.next_id;
        let narrowed = Authority { epoch: 1, allowed: [(a, Domain::Forces)].into() };
        assert_eq!(
            c.commit_batch_reservation(res, &narrowed, 0),
            Err(AssignError::Unauthorized)
        );
        assert_eq!(c.next_id, next_before);
        assert_eq!(c.task_ids(), vec![held]);
        assert!(c.reserved_claims().is_empty());
        assert_eq!(c.reservation_count(), 0);
        assert_eq!(c.commit_batch_reservation(res, &both, 0), Err(AssignError::UnknownReservation));

        let ok = c.reserve_batch_replacing(
            vec![spec(a, 100, None), spec(b, 100, None)],
            &BTreeSet::new(),
            &both,
            0,
        ).unwrap();
        let created = c.commit_batch_reservation(ok, &both, 0).unwrap();
        assert_eq!(created, vec![TaskId(next_before), TaskId(next_before + 1)]);
    }

    #[test]
    fn rollback_restores_exact_running_state_and_finalize_clears_history() {
        let a = actor(14);
        let au = auth(a);
        let mut c = Coordinator::default();
        let old = c.assign(spec(a, 100, Some("lane")), &au, 0).unwrap();
        c.observe_revision(old, 1, Evidence::Progress, 2);
        assert_eq!(c.task(old).unwrap().state, TaskState::Running);
        assert_eq!(c.task(old).unwrap().last_progress, 2);
        let res = c.reserve_replacing(spec(a, 200, Some("lane")), &BTreeSet::from([old]), &au, 3).unwrap();
        let new = c.commit_reservation(res, &au, 3).unwrap();
        assert_eq!(c.task(new).unwrap().state, TaskState::Assigned);
        assert_eq!(c.task(old).unwrap().state, TaskState::Cancelled);
        c.rollback_task_admission(new, &au, 4).unwrap();
        let restored = c.task(old).unwrap();
        assert_eq!(restored.state, TaskState::Running, "exact prior Running state restored");
        assert_eq!(restored.end, None);
        assert_eq!(restored.revision, 1);
        assert_eq!(restored.last_progress, 2);
        assert_eq!(restored.observed_at, 2);
        assert_eq!(c.holder(&Resource::Actor(a)), Some(old));
        // Success path clears rollback bookkeeping via finalize_admission.
        let res2 = c.reserve_replacing(spec(a, 300, Some("lane")), &BTreeSet::from([old]), &au, 5).unwrap();
        let ok = c.commit_reservation(res2, &au, 5).unwrap();
        assert!(c.replacement_history.contains_key(&ok));
        c.finalize_admission(ok);
        assert!(!c.replacement_history.contains_key(&ok));
        assert!(!c.replacement_restore.contains_key(&ok));
        assert_eq!(c.task(ok).unwrap().state, TaskState::Assigned);
    }
}
