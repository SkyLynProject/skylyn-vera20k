//! L2 team membership is a coordination relation, never a composite Actor.
use crate::ra2::{guard, l0, production::DecisionId, world::{Goal, World}};
use crate::core::*;
use crate::core::{TeamId as CoreTeamId, TeamOrg};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TeamId(pub u64);

#[derive(Clone, Debug)]
pub struct Team {
    pub id: TeamId,
    pub source: DecisionId,
    pub members: BTreeSet<ActorId>,
    pub assignments: BTreeMap<ActorId, TaskId>,
    goals: BTreeMap<ActorId, Goal>,
    deadline: Tick,
    no_progress_limit: Tick,
    epoch: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TeamError {
    Empty,
    UnknownTeam,
    NotDelivered,
    Unavailable(ActorId),
    MemberConflict(ActorId),
    GoalMismatch,
    NoAssignment,
    Assign(AssignError),
    IdExhausted,
}

pub(crate) struct TeamBook {
    /// Single authoritative organization owner (members/owners/tasks/deadline/
    /// epoch/borrow/pause/OA). Coordinator remains the sole TaskId/lease owner.
    org: TeamOrg,
    /// Read-only projection refreshed from TeamOrg after every mutation so the
    /// existing TeamBook::get() API and its callers keep the same shape.
    teams: BTreeMap<TeamId, Team>,
    /// Last observed world tick for TeamOrg events on detach/clear (whose
    /// legacy TeamBook signatures do not carry a World/Tick argument).
    last_tick: Tick,
}
impl Default for TeamBook {
    fn default() -> Self {
        Self { org: TeamOrg::new(), teams: BTreeMap::new(), last_tick: 0 }
    }
}
impl TeamBook {
    fn core_id(id: TeamId) -> CoreTeamId { CoreTeamId(id.0) }
    fn map_error(error: crate::core::TeamError) -> TeamError {
        use crate::core::TeamError as OrgError;
        match error {
            OrgError::Empty => TeamError::Empty,
            OrgError::UnknownTeam(_) => TeamError::UnknownTeam,
            OrgError::NotDelivered(_) => TeamError::NotDelivered,
            OrgError::Unavailable(actor) => TeamError::Unavailable(actor),
            OrgError::MemberConflict(actor) => TeamError::MemberConflict(actor),
            OrgError::UnknownMember(actor) => TeamError::MemberConflict(actor),
            OrgError::EpochMismatch { .. } => TeamError::GoalMismatch,
            OrgError::InvalidState(_) => TeamError::GoalMismatch,
            OrgError::NoAssignment(_) => TeamError::NoAssignment,
            OrgError::DeadlineExpired | OrgError::InvalidLimit => TeamError::GoalMismatch,
            OrgError::TaskConflict(_) | OrgError::NoTask(_) => TeamError::GoalMismatch,
            OrgError::BorrowConflict(actor) => TeamError::MemberConflict(actor),
            OrgError::NoBorrow(_) => TeamError::NoAssignment,
            OrgError::IdExhausted => TeamError::IdExhausted,
        }
    }
    /// Project TeamOrg's authoritative membership/task/deadline/epoch into the
    /// public Team view. No membership/task state is validated from this copy.
    fn refresh(&mut self, id: TeamId) {
        let core = Self::core_id(id);
        let Some(source) = self.org.get(core).cloned() else { return; };
        if let Some(view) = self.teams.get_mut(&id) {
            view.members = source.members;
            view.assignments = source.assignments;
            view.deadline = source.deadline;
            view.no_progress_limit = source.no_progress_limit;
            view.epoch = source.epoch;
        }
    }
    pub fn get(&self, id: TeamId) -> Option<&Team> { self.teams.get(&id) }
    pub fn owner(&self, actor: ActorId) -> Option<TeamId> {
        self.org.owner(actor).map(|id| TeamId(id.0))
    }
    pub fn assemble(&mut self, source: DecisionId, members: BTreeSet<ActorId>,
        delivered: &BTreeSet<ActorId>, world: &World, l2: &Coordinator<Goal>)
        -> Result<TeamId, TeamError>
    {
        self.last_tick = world.tick;
        if members.is_empty() { return Err(TeamError::Empty); }
        if !members.is_subset(delivered) { return Err(TeamError::NotDelivered); }
        let mut available = BTreeSet::new();
        for &actor in &members {
            if !world.authority.permits(actor, Domain::Forces)
                || !world.production.handoff_ready.contains(&actor)
                || !world.actors.get(&actor).is_some_and(|f| f.position.known().is_some())
            { return Err(TeamError::Unavailable(actor)); }
            if self.org.owner(actor).is_some() || guard::has_non_guard_lease(l2, actor) {
                return Err(TeamError::MemberConflict(actor));
            }
            available.insert(actor);
        }
        // TeamBook assigns deadlines only in assign(); TeamOrg requires a live
        // window at assemble time. Use the neutral upper bound now and renew
        // the exact deadline/npl in assign() before any task is bound.
        let core = self.org.assemble(source.0, &members, delivered, &available,
            world.authority.epoch, world.tick, Tick::MAX, 1).map_err(Self::map_error)?;
        let id = TeamId(core.0);
        let view = {
            let org_team = self.org.get(core).expect("assembled team");
            Team { id, source, members: org_team.members.clone(),
                assignments: org_team.assignments.clone(), goals: BTreeMap::new(),
                deadline: org_team.deadline, no_progress_limit: org_team.no_progress_limit,
                epoch: org_team.epoch }
        };
        self.teams.insert(id, view);
        Ok(id)
    }
    /// The caller explicitly chooses each member's objective. L2 reserves
    /// all-or-none. L3 independently chooses the route of each physical unit.
    /// TeamOrg records the exact Coordinator-issued TaskIds; it never mints or
    /// leases tasks itself.
    pub fn assign(&mut self, id: TeamId, goals: BTreeMap<ActorId, Goal>, deadline: Tick,
        no_progress_limit: Tick, world: &World, l2: &mut Coordinator<Goal>)
        -> Result<Vec<TaskId>, TeamError>
    {
        self.last_tick = world.tick;
        let core = Self::core_id(id);
        let (old_assignments, epoch, old_deadline, old_limit) = {
            let team = self.org.get(core).ok_or(TeamError::UnknownTeam)?;
            if team.epoch != world.authority.epoch || team.members.is_empty()
                || goals.keys().copied().collect::<BTreeSet<_>>() != team.members
            { return Err(TeamError::GoalMismatch); }
            (team.assignments.clone(), team.epoch, team.deadline, team.no_progress_limit)
        };
        if deadline <= world.tick || no_progress_limit == 0 {
            return Err(TeamError::Assign(AssignError::InvalidDeadline));
        }
        let mut specs = Vec::new();
        let mut replacements = BTreeSet::new();
        for (&actor, goal) in &goals {
            if !world.production.handoff_ready.contains(&actor)
                || l0::task_candidates(world, goal, &[actor]).is_empty()
                { return Err(TeamError::Unavailable(actor)); }
            replacements.extend(guard::replacement(l2, actor));
            // A renewed team assignment explicitly replaces this member's
            // previous live team task; otherwise its Actor lease conflicts.
            if let Some(&old) = old_assignments.get(&actor)
                && l2.task(old).is_some_and(|t| t.state.active()
                    && l2.holder(&Resource::Actor(actor)) == Some(old))
            { replacements.insert(old); }
            specs.push(TaskSpec { actor, domain: Domain::Forces, goal: goal.clone(),
                claims: vec![], deadline, no_progress_limit });
        }
        let ids = l2.assign_replacing(specs, &replacements, &world.authority, world.tick)
            .map_err(TeamError::Assign)?;
        // The exact deadline/npl was prevalidated above like Coordinator; renew
        // the TeamOrg slot window before recording the new assignments.
        if let Err(error) = self.org.renew_deadline(core, world.tick, deadline, no_progress_limit) {
            for &new_task in &ids { l2.cancel(new_task); }
            return Err(Self::map_error(error));
        }
        for &old in old_assignments.values() { l2.cancel(old); }
        let new_assignments: BTreeMap<ActorId, TaskId> =
            goals.keys().copied().zip(ids.iter().copied()).collect();
        if let Err(error) = self.org.replace_assignments(core, new_assignments, epoch, world.tick) {
            for &new_task in &ids { l2.cancel(new_task); }
            let _ = self.org.renew_deadline(core, world.tick, old_deadline, old_limit);
            return Err(Self::map_error(error));
        }
        if let Some(view) = self.teams.get_mut(&id) { view.goals = goals; }
        self.refresh(id);
        Ok(ids)
    }
    /// Replenish a lost member with a currently free delivered actor. The new
    /// mission preserves the original member's goal, deadline and progress
    /// limit from the live task (or last explicit assignment), and the old
    /// task is cancelled so two actors never hold the same slot.
    pub fn replace_member(&mut self, id: TeamId, lost: ActorId, replacement: ActorId,
        world: &World, l2: &mut Coordinator<Goal>) -> Result<TaskId, TeamError>
    {
        self.last_tick = world.tick;
        let core = Self::core_id(id);
        let (old_task, goal, deadline, limit) = {
            let team = self.org.get(core).ok_or(TeamError::UnknownTeam)?;
            if team.epoch != world.authority.epoch { return Err(TeamError::GoalMismatch); }
            if lost == replacement || !team.members.contains(&lost)
                || team.members.contains(&replacement)
                || self.org.owner(replacement).is_some()
                || guard::has_non_guard_lease(l2, replacement)
            { return Err(TeamError::MemberConflict(replacement)); }
            let old_task = team.assignments.get(&lost).copied()
                .ok_or(TeamError::NoAssignment)?;
            let saved_goal = self.teams.get(&id).and_then(|view| view.goals.get(&lost)).cloned();
            let (goal, deadline, limit) = l2.task(old_task)
                .filter(|t| t.state.active() && t.spec.actor == lost)
                .map(|t| (t.spec.goal.clone(), t.spec.deadline, t.spec.no_progress_limit))
                .or_else(move || saved_goal.map(|g| (g, team.deadline, team.no_progress_limit)))
                .ok_or(TeamError::NoAssignment)?;
            if !world.authority.permits(replacement, Domain::Forces)
                || !world.production.handoff_ready.contains(&replacement)
                || !world.actors.get(&replacement).is_some_and(|f| f.position.known().is_some())
                || deadline <= world.tick || limit == 0
                || l0::task_candidates(world, &goal, &[replacement]).is_empty()
            { return Err(TeamError::Unavailable(replacement)); }
            (old_task, goal, deadline, limit)
        };
        l2.cancel(old_task);
        let spec = TaskSpec { actor: replacement, domain: Domain::Forces,
            goal: goal.clone(), claims: vec![], deadline, no_progress_limit: limit };
        // Like assign(), an idle default Guard lease on the replacement is
        // retired by the requested mission; other live leases stay conflicts.
        let guards = guard::replacement(l2, replacement);
        let ids = match l2.assign_replacing(vec![spec], &guards, &world.authority, world.tick) {
            Ok(ids) => ids,
            Err(error) => return Err(TeamError::Assign(error)),
        };
        let task = ids[0];
        let validated = BTreeSet::from([replacement]);
        let _transition = self.org.replace_member(core, lost, replacement,
            &validated, &validated, world.authority.epoch, world.tick)
            .map_err(Self::map_error)?;
        if let Err(error) = self.org.bind_task(core, replacement, task, world.tick) {
            // Best-effort exact rollback of the slot if the new task could not
            // be recorded; Coordinator remains the task owner.
            let lost_set = BTreeSet::from([lost]);
            let _ = self.org.replace_member(core, replacement, lost,
                &lost_set, &lost_set, world.authority.epoch, world.tick);
            let _ = self.org.bind_task(core, lost, old_task, world.tick);
            l2.cancel(task);
            return Err(Self::map_error(error));
        }
        if let Some(view) = self.teams.get_mut(&id) {
            view.goals.remove(&lost);
            view.goals.insert(replacement, goal);
        }
        self.refresh(id);
        Ok(task)
    }
    pub fn detach(&mut self, id: TeamId, actor: ActorId, l2: &mut Coordinator<Goal>) {
        let core = Self::core_id(id);
        if self.org.get(core).is_none() { return; }
        let task = match self.org.detach(core, actor, self.last_tick) {
            Ok(task) => task,
            Err(_) => return,
        };
        if let Some(task) = task { l2.cancel(task); }
        if let Some(view) = self.teams.get_mut(&id) { view.goals.remove(&actor); }
        self.refresh(id);
    }
    pub fn reconcile(&mut self, world: &World, l2: &mut Coordinator<Goal>) {
        self.last_tick = world.tick;
        let mut remove = Vec::new();
        for id in self.teams.keys().copied() {
            let Some(team) = self.org.get(Self::core_id(id)) else { continue; };
            for &actor in &team.members {
                if team.epoch != world.authority.epoch
                    || !world.authority.permits(actor, Domain::Forces)
                    || world.actors.keys().any(|current| current.session == actor.session
                        && current.native == actor.native && *current != actor)
                { remove.push((id, actor)); }
            }
        }
        for (id, actor) in remove { self.detach(id, actor, l2); }
    }
    pub fn clear(&mut self, l2: &mut Coordinator<Goal>) {
        let ids: Vec<TeamId> = self.teams.keys().copied().collect();
        for id in ids {
            if let Ok(tasks) = self.org.disband(Self::core_id(id), self.last_tick) {
                for task in tasks { l2.cancel(task); }
            }
        }
        self.teams.clear();
        // TeamOrg never resets its monotonic TeamId next counter here, so a
        // cleared team identity is never recycled during this lifetime.
    }
}

#[cfg(test)]
mod round21_team_tests {
    use super::*;
    use crate::ra2::{CellKey, world::{Mode, UnitFacts}};
    fn actor(n: i64, incarnation: u64) -> ActorId {
        ActorId { session: 1, native: n, incarnation }
    }
    fn unit() -> UnitFacts {
        UnitFacts { position: fact(CellKey(7)), xy: Some((2, 3)),
            movement: fact(BTreeSet::from([Mode::Native])) }
    }
    fn fact<T>(v: T) -> Fact<T> { Fact::Known(v) }
    fn reach(cell: i64) -> Goal { Goal::Reach { cell: CellKey(cell), xy: (4, 5) } }
    fn world(actors: &[ActorId], allowed: &[ActorId]) -> World {
        let mut w = World { tick: 10, ..Default::default() };
        w.authority = Authority { epoch: 1,
            allowed: allowed.iter().map(|&a| (a, Domain::Forces)).collect() };
        for &a in actors {
            w.actors.insert(a, unit());
            w.production.handoff_ready.insert(a);
        }
        w
    }
    #[test]
    fn replacement_preserves_original_goal_and_deadline_and_releases_old_slot() {
        let a = actor(1, 1);
        let b = actor(2, 1);
        let c = actor(3, 1);
        let w = world(&[a, b, c], &[a, b, c]);
        let delivered = BTreeSet::from([a, b, c]);
        let mut l2: Coordinator<Goal> = Coordinator::default();
        let mut book = TeamBook::default();
        let team = book.assemble(DecisionId(1), BTreeSet::from([a, b]), &delivered, &w, &l2).unwrap();
        let goals = BTreeMap::from([(a, reach(9)), (b, reach(10))]);
        let ids = book.assign(team, goals, 1000, 100, &w, &mut l2).unwrap();
        let old_task = ids[0];
        let new_task = book.replace_member(team, a, c, &w, &mut l2).unwrap();
        assert_ne!(old_task, new_task);
        assert_eq!(l2.task(old_task).unwrap().state, TaskState::Cancelled);
        let fresh = l2.task(new_task).unwrap();
        assert!(fresh.state.active());
        assert_eq!(fresh.spec.actor, c);
        assert_eq!(fresh.spec.goal, reach(9));
        assert_eq!(fresh.spec.deadline, 1000);
        assert_eq!(fresh.spec.no_progress_limit, 100);
        let t = book.get(team).unwrap();
        assert_eq!(t.members, BTreeSet::from([b, c]));
        assert_eq!(t.assignments.get(&c), Some(&new_task));
        assert_eq!(book.owner(c), Some(team));
        assert_eq!(book.owner(a), None);
    }
    #[test]
    fn replacement_rejects_busy_or_undelivered_actor_and_reconcile_detaches_replaced_incarnation() {
        let a = actor(1, 1);
        let b = actor(2, 1);
        let busy = actor(3, 1);
        let missing = actor(4, 1);
        let w = world(&[a, b, busy], &[a, b, busy, missing]);
        let delivered = BTreeSet::from([a, b]);
        let mut l2: Coordinator<Goal> = Coordinator::default();
        let mut book = TeamBook::default();
        let team = book.assemble(DecisionId(1), BTreeSet::from([a, b]), &delivered, &w, &l2).unwrap();
        book.assign(team, BTreeMap::from([(a, reach(9)), (b, reach(10))]), 1000, 100, &w, &mut l2).unwrap();
        let occupied = l2.assign(TaskSpec { actor: busy, domain: Domain::Forces, goal: reach(30),
            claims: vec![], deadline: 1000, no_progress_limit: 100 }, &w.authority, w.tick).unwrap();
        assert_eq!(book.replace_member(team, a, busy, &w, &mut l2),
            Err(TeamError::MemberConflict(busy)));
        assert!(l2.task(occupied).unwrap().state.active());
        assert!(book.get(team).unwrap().members.contains(&a));
        assert_eq!(book.replace_member(team, a, missing, &w, &mut l2),
            Err(TeamError::Unavailable(missing)));
        let a_next = actor(1, 2);
        let mut next = world(&[a_next, b], &[a, a_next, b]);
        next.production.handoff_ready.remove(&a);
        book.reconcile(&next, &mut l2);
        assert!(!book.get(team).unwrap().members.contains(&a));
        assert_eq!(book.owner(a), None);
        assert!(book.get(team).unwrap().members.contains(&b));
    }
    #[test]
    fn replacement_retires_idle_guard_lease_and_preserves_goal() {
        let a = actor(1, 1);
        let b = actor(2, 1);
        let c = actor(3, 1);
        let w = world(&[a, b, c], &[a, b, c]);
        let delivered = BTreeSet::from([a, b]);
        let mut l2: Coordinator<Goal> = Coordinator::default();
        let mut book = TeamBook::default();
        let team = book.assemble(DecisionId(1), BTreeSet::from([a, b]), &delivered, &w, &l2).unwrap();
        book.assign(team, BTreeMap::from([(a, reach(9)), (b, reach(10))]), 1000, 100, &w, &mut l2).unwrap();
        let guard = l2.assign(TaskSpec { actor: c, domain: Domain::Forces,
            goal: Goal::Guard { anchor: Some((2, 3)) }, claims: vec![],
            deadline: Tick::MAX, no_progress_limit: 180 }, &w.authority, w.tick).unwrap();
        let task = book.replace_member(team, a, c, &w, &mut l2).unwrap();
        assert_eq!(l2.task(guard).unwrap().state, TaskState::Cancelled);
        assert!(l2.task(task).unwrap().state.active());
        assert_eq!(l2.task(task).unwrap().spec.actor, c);
        assert_eq!(l2.task(task).unwrap().spec.goal, reach(9));
        assert_eq!(book.owner(c), Some(team));
        assert_eq!(book.owner(a), None);
    }
    #[test]
    fn renewed_team_assignment_atomically_replaces_previous_live_team_tasks() {
        let a = actor(1, 1);
        let b = actor(2, 1);
        let w = world(&[a, b], &[a, b]);
        let delivered = BTreeSet::from([a, b]);
        let mut l2: Coordinator<Goal> = Coordinator::default();
        let mut book = TeamBook::default();
        let team = book.assemble(DecisionId(1), BTreeSet::from([a, b]), &delivered, &w, &l2).unwrap();
        let first = book.assign(team, BTreeMap::from([(a, reach(9)), (b, reach(10))]),
            1000, 100, &w, &mut l2).unwrap();
        let second = book.assign(team, BTreeMap::from([(a, reach(19)), (b, reach(20))]),
            2000, 200, &w, &mut l2).unwrap();
        assert_ne!(first, second);
        for old in &first {
            assert_eq!(l2.task(*old).unwrap().state, TaskState::Cancelled);
        }
        assert_eq!(l2.task(second[0]).unwrap().spec.goal, reach(19));
        assert_eq!(l2.task(second[0]).unwrap().spec.deadline, 2000);
        assert_eq!(l2.task(second[1]).unwrap().spec.goal, reach(20));
        assert_eq!(book.get(team).unwrap().assignments.get(&a), Some(&second[0]));
    }
    #[test]
    fn team_book_projects_membership_tasks_deadline_epoch_from_team_org_and_never_recycles_ids() {
        let a = actor(1, 1);
        let b = actor(2, 1);
        let c = actor(3, 1);
        let w = world(&[a, b, c], &[a, b, c]);
        let delivered = BTreeSet::from([a, b, c]);
        let mut l2: Coordinator<Goal> = Coordinator::default();
        let mut book = TeamBook::default();
        let team = book.assemble(DecisionId(7), BTreeSet::from([a, b]), &delivered, &w, &l2).unwrap();
        let core = CoreTeamId(team.0);
        assert_eq!(book.org.get(core).expect("TeamOrg owns membership").members, BTreeSet::from([a, b]));
        assert_eq!(book.org.get(core).unwrap().epoch, 1);
        assert_eq!(book.owner(a), Some(team));
        let goals = BTreeMap::from([(a, reach(9)), (b, reach(10))]);
        let ids = book.assign(team, goals, 1000, 100, &w, &mut l2).unwrap();
        let org_team = book.org.get(core).unwrap();
        assert_eq!(org_team.deadline, 1000);
        assert_eq!(org_team.no_progress_limit, 100);
        assert_eq!(org_team.assignments.get(&a), Some(&ids[0]));
        assert_eq!(org_team.assignments.get(&b), Some(&ids[1]));
        assert!(book.org.events().any(|event| event.kind == crate::core::TeamEventKind::Assembled));
        assert!(book.org.events().any(|event| event.kind == crate::core::TeamEventKind::TaskBound));
        // Renewal replaces task identities in TeamOrg while keeping one owner.
        let second = book.assign(team, BTreeMap::from([(a, reach(19)), (b, reach(20))]),
            2000, 200, &w, &mut l2).unwrap();
        let org_team = book.org.get(core).unwrap();
        assert_eq!(org_team.deadline, 2000);
        assert_eq!(org_team.no_progress_limit, 200);
        assert_eq!(org_team.assignments.get(&a), Some(&second[0]));
        // Detach is written through TeamOrg and cancels the exact old task.
        book.detach(team, b, &mut l2);
        assert_eq!(book.owner(b), None);
        assert_eq!(book.org.get(core).unwrap().members, BTreeSet::from([a]));
        assert_eq!(l2.task(second[1]).unwrap().state, TaskState::Cancelled);
        // Clear disbands via TeamOrg and never recycles a TeamId.
        book.clear(&mut l2);
        assert!(book.get(team).is_none());
        assert_eq!(book.org.get(core).unwrap().state, crate::core::TeamState::Disbanded);
        let next = book.assemble(DecisionId(8), BTreeSet::from([a]), &delivered, &w, &l2).unwrap();
        assert_ne!(next, team);
        assert!(next.0 > team.0);
    }
}

