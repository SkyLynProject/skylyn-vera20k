//! W07 core single organization-membership contract. This is the one
//! ActorId-exact membership/borrow/lifecycle owner shared by the Controller
//! TeamBook path and the Bot live Board path. It does NOT own Coordinator
//! task leases, native command submission or shared-resource leases: callers
//! cancel/bind TaskIds through the existing single task owner and query
//! Coordinator for Resource::Shared; replacement/borrow transitions return the
//! exact old TaskId to retire. See HOOK-12H-09 for the minimal adapters.

use crate::core::{ActorId, Resource, TaskId, Tick};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub const MAX_TEAM_EVENTS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TeamId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeamState {
    Active,
    Paused,
    Disbanded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeamEventKind {
    Assembled,
    MemberReplaced,
    MemberAdded,
    MemberDetached,
    TaskBound,
    TaskReleased,
    DeadlineChanged,
    Paused,
    Resumed,
    BorrowedOut,
    Returned,
    Disbanded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TeamEvent {
    pub tick: Tick,
    pub team: TeamId,
    pub actor: Option<ActorId>,
    pub related_team: Option<TeamId>,
    pub task: Option<TaskId>,
    pub kind: TeamEventKind,
    pub epoch: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Team {
    pub id: TeamId,
    pub source: u64,
    pub state: TeamState,
    pub members: BTreeSet<ActorId>,
    pub assignments: BTreeMap<ActorId, TaskId>,
    pub deadline: Tick,
    pub no_progress_limit: Tick,
    pub epoch: u64,
    pub created_at: Tick,
    pub paused_at: Option<Tick>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemberTransition {
    pub team: TeamId,
    pub lost: ActorId,
    pub replacement: ActorId,
    /// Exact old TaskId the caller must cancel in the single task owner, if
    /// the lost member had a bound task (Board membership-only slots may be None).
    pub old_task: Option<TaskId>,
    pub deadline: Tick,
    pub no_progress_limit: Tick,
    pub epoch: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BorrowTransition {
    pub home: TeamId,
    pub host: TeamId,
    pub actor: ActorId,
    /// Exact home TaskId the caller must cancel before issuing the host slot.
    pub home_task: Option<TaskId>,
    pub due: Option<Tick>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReturnTransition {
    /// None when the home team was paused/disbanded; the actor is then unowned.
    pub home: Option<TeamId>,
    pub host: TeamId,
    pub actor: ActorId,
    /// Exact host TaskId the caller must cancel before reissuing home work.
    pub host_task: Option<TaskId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TeamBorrow {
    pub actor: ActorId,
    pub home: TeamId,
    pub host: TeamId,
    pub since: Tick,
    pub due: Option<Tick>,
    pub home_task: Option<TaskId>,
    pub host_task: Option<TaskId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TeamError {
    Empty,
    UnknownTeam(TeamId),
    NotDelivered(ActorId),
    Unavailable(ActorId),
    MemberConflict(ActorId),
    UnknownMember(ActorId),
    EpochMismatch { expected: u64, found: u64 },
    InvalidState(TeamState),
    NoAssignment(ActorId),
    DeadlineExpired,
    InvalidLimit,
    TaskConflict(TaskId),
    NoTask(ActorId),
    BorrowConflict(ActorId),
    NoBorrow(ActorId),
    IdExhausted,
}

#[derive(Clone, Debug)]
pub struct TeamOrg {
    next: u64,
    teams: BTreeMap<TeamId, Team>,
    owners: BTreeMap<ActorId, TeamId>,
    borrows: BTreeMap<ActorId, TeamBorrow>,
    events: VecDeque<TeamEvent>,
    dropped: u64,
}
/// Canonical W07 membership-owner name used by TeamBook/Board adapters.
pub type TeamMembership = TeamOrg;
impl Default for TeamOrg {
    fn default() -> Self { Self::new() }
}

impl TeamOrg {
    pub fn new() -> Self {
        Self {
            next: 1,
            teams: BTreeMap::new(),
            owners: BTreeMap::new(),
            borrows: BTreeMap::new(),
            events: VecDeque::new(),
            dropped: 0,
        }
    }
    pub fn get(&self, id: TeamId) -> Option<&Team> { self.teams.get(&id) }
    pub fn owner(&self, actor: ActorId) -> Option<TeamId> {
        self.owners.get(&actor).copied()
    }
    pub fn borrow_of(&self, actor: ActorId) -> Option<TeamBorrow> {
        self.borrows.get(&actor).copied()
    }
    pub fn events(&self) -> impl Iterator<Item = &TeamEvent> { self.events.iter() }
    pub fn events_dropped(&self) -> u64 { self.dropped }
    pub fn events_len(&self) -> usize { self.events.len() }
    pub fn active_teams(&self) -> usize {
        self.teams.values().filter(|team| team.state == TeamState::Active).count()
    }
    fn record(&mut self, event: TeamEvent) {
        if self.events.len() >= MAX_TEAM_EVENTS {
            self.events.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.events.push_back(event);
    }
    /// Assemble one team from currently free, delivered and available exact
    /// ActorIds. Membership ownership is exclusive and checked atomically.
    pub fn assemble(&mut self, source: u64, members: &BTreeSet<ActorId>,
        delivered: &BTreeSet<ActorId>, available: &BTreeSet<ActorId>,
        epoch: u64, tick: Tick, deadline: Tick, no_progress_limit: Tick)
        -> Result<TeamId, TeamError>
    {
        if members.is_empty() { return Err(TeamError::Empty); }
        if deadline <= tick { return Err(TeamError::DeadlineExpired); }
        if no_progress_limit == 0 { return Err(TeamError::InvalidLimit); }
        for &actor in members {
            if !delivered.contains(&actor) { return Err(TeamError::NotDelivered(actor)); }
            if !available.contains(&actor) { return Err(TeamError::Unavailable(actor)); }
            if self.owners.contains_key(&actor) || self.borrows.contains_key(&actor) {
                return Err(TeamError::MemberConflict(actor));
            }
        }
        let id = TeamId(self.next);
        self.next = self.next.checked_add(1).ok_or(TeamError::IdExhausted)?;
        for &actor in members { self.owners.insert(actor, id); }
        self.teams.insert(id, Team {
            id,
            source,
            state: TeamState::Active,
            members: members.clone(),
            assignments: BTreeMap::new(),
            deadline,
            no_progress_limit,
            epoch,
            created_at: tick,
            paused_at: None,
        });
        self.record(TeamEvent { tick, team: id, actor: None, related_team: None,
            task: None, kind: TeamEventKind::Assembled, epoch });
        Ok(id)
    }
    /// Bind one externally owned TaskId to an exact member slot. TeamOrg
    /// never invents a TaskId; Coordinator/Board remains the single task owner.
    pub fn bind_task(&mut self, id: TeamId, actor: ActorId, task: TaskId, tick: Tick)
        -> Result<(), TeamError>
    {
        let (epoch, host_task) = {
            let team = self.teams.get(&id).ok_or(TeamError::UnknownTeam(id))?;
            if team.state != TeamState::Active { return Err(TeamError::InvalidState(team.state)); }
            if !team.members.contains(&actor) { return Err(TeamError::UnknownMember(actor)); }
            if let Some(existing) = team.assignments.get(&actor) {
                if *existing == task { return Ok(()); }
                return Err(TeamError::TaskConflict(*existing));
            }
            if self.teams.values().any(|team| team.assignments.values().any(|bound| *bound == task)) {
                return Err(TeamError::TaskConflict(task));
            }
            (team.epoch, self.borrows.get(&actor).is_some_and(|b| b.host == id))
        };
        if let Some(team) = self.teams.get_mut(&id) {
            team.assignments.insert(actor, task);
        }
        if host_task {
            if let Some(borrow) = self.borrows.get_mut(&actor) {
                borrow.host_task = Some(task);
            }
        }
        self.record(TeamEvent { tick, team: id, actor: Some(actor), related_team: None,
            task: Some(task), kind: TeamEventKind::TaskBound, epoch });
        Ok(())
    }
    pub fn release_task(&mut self, id: TeamId, actor: ActorId, tick: Tick)
        -> Result<TaskId, TeamError>
    {
        let (epoch, task) = {
            let team = self.teams.get(&id).ok_or(TeamError::UnknownTeam(id))?;
            if !team.members.contains(&actor) { return Err(TeamError::UnknownMember(actor)); }
            let task = team.assignments.get(&actor).copied().ok_or(TeamError::NoTask(actor))?;
            (team.epoch, task)
        };
        {
            let team = self.teams.get_mut(&id).expect("checked team");
            team.assignments.remove(&actor);
        }
        if let Some(borrow) = self.borrows.get_mut(&actor) {
            if borrow.host == id { borrow.host_task = None; }
        }
        self.record(TeamEvent { tick, team: id, actor: Some(actor), related_team: None,
            task: Some(task), kind: TeamEventKind::TaskReleased, epoch });
        Ok(task)
    }
    /// Validate a replacement atomically and swap membership. The old TaskId
    /// is returned (not silently reused); caller cancels it and binds a new
    /// TaskId issued by the single task owner with the preserved deadline.
    pub fn replace_member(&mut self, id: TeamId, lost: ActorId, replacement: ActorId,
        delivered: &BTreeSet<ActorId>, available: &BTreeSet<ActorId>,
        epoch: u64, tick: Tick) -> Result<MemberTransition, TeamError>
    {
        let (old_task, deadline, no_progress_limit, team_epoch) = {
            let team = self.teams.get(&id).ok_or(TeamError::UnknownTeam(id))?;
            if team.state != TeamState::Active {
                return Err(TeamError::InvalidState(team.state));
            }
            if team.epoch != epoch {
                return Err(TeamError::EpochMismatch { expected: team.epoch, found: epoch });
            }
            if lost == replacement || !team.members.contains(&lost)
                || team.members.contains(&replacement)
            {
                return Err(TeamError::MemberConflict(replacement));
            }
            if self.owners.contains_key(&replacement) || self.borrows.contains_key(&replacement) {
                return Err(TeamError::MemberConflict(replacement));
            }
            if !delivered.contains(&replacement) {
                return Err(TeamError::NotDelivered(replacement));
            }
            if !available.contains(&replacement) {
                return Err(TeamError::Unavailable(replacement));
            }
            if team.deadline <= tick { return Err(TeamError::DeadlineExpired); }
            let old_task = team.assignments.get(&lost).copied();
            (old_task, team.deadline, team.no_progress_limit, team.epoch)
        };
        {
            let team = self.teams.get_mut(&id).expect("checked team");
            team.members.remove(&lost);
            team.assignments.remove(&lost);
            team.members.insert(replacement);
        }
        self.owners.remove(&lost);
        self.owners.insert(replacement, id);
        self.record(TeamEvent { tick, team: id, actor: Some(replacement), related_team: None,
            task: old_task, kind: TeamEventKind::MemberReplaced, epoch: team_epoch });
        Ok(MemberTransition { team: id, lost, replacement, old_task,
            deadline, no_progress_limit, epoch: team_epoch })
    }
    /// Add one verified replacement to an existing vacancy (Board Muster
    /// replenishment after a confirmed loss already detached the old slot).
    /// Enforces the same exact ownership/material-delivery/deadline checks as
    /// replace_member without weakening actor exclusivity.
    pub fn fill_vacancy(&mut self, id: TeamId, replacement: ActorId,
        delivered: &BTreeSet<ActorId>, available: &BTreeSet<ActorId>,
        epoch: u64, tick: Tick) -> Result<(), TeamError>
    {
        let team_epoch = {
            let team = self.teams.get(&id).ok_or(TeamError::UnknownTeam(id))?;
            if team.state != TeamState::Active {
                return Err(TeamError::InvalidState(team.state));
            }
            if team.epoch != epoch {
                return Err(TeamError::EpochMismatch { expected: team.epoch, found: epoch });
            }
            if team.members.contains(&replacement) || self.owners.contains_key(&replacement)
                || self.borrows.contains_key(&replacement)
            {
                return Err(TeamError::MemberConflict(replacement));
            }
            if !delivered.contains(&replacement) {
                return Err(TeamError::NotDelivered(replacement));
            }
            if !available.contains(&replacement) {
                return Err(TeamError::Unavailable(replacement));
            }
            if team.deadline <= tick { return Err(TeamError::DeadlineExpired); }
            team.epoch
        };
        if let Some(team) = self.teams.get_mut(&id) {
            team.members.insert(replacement);
        }
        self.owners.insert(replacement, id);
        self.record(TeamEvent { tick, team: id, actor: Some(replacement), related_team: None,
            task: None, kind: TeamEventKind::MemberAdded, epoch: team_epoch });
        Ok(())
    }
    /// Atomic task-slot rebind used by TeamBook renewals: keys must exactly
    /// match active members, tasks must be unique across all teams, and no
    /// partial assignment is written on any failure. Coordinator remains the
    /// only TaskId/lease owner; this only records the issued identities.
    pub fn replace_assignments(&mut self, id: TeamId,
        assignments: BTreeMap<ActorId, TaskId>, epoch: u64, tick: Tick)
        -> Result<(), TeamError>
    {
        let (team_epoch, old) = {
            let team = self.teams.get(&id).ok_or(TeamError::UnknownTeam(id))?;
            if team.state != TeamState::Active {
                return Err(TeamError::InvalidState(team.state));
            }
            if team.epoch != epoch {
                return Err(TeamError::EpochMismatch { expected: team.epoch, found: epoch });
            }
            for &member in &team.members {
                if !assignments.contains_key(&member) {
                    return Err(TeamError::NoAssignment(member));
                }
            }
            for &actor in assignments.keys() {
                if !team.members.contains(&actor) {
                    return Err(TeamError::UnknownMember(actor));
                }
            }
            let mut seen = BTreeSet::new();
            for &task in assignments.values() {
                if !seen.insert(task) { return Err(TeamError::TaskConflict(task)); }
                if self.teams.iter().any(|(other, team)| *other != id
                    && team.assignments.values().any(|bound| *bound == task))
                {
                    return Err(TeamError::TaskConflict(task));
                }
            }
            (team.epoch, team.assignments.clone())
        };
        {
            let team = self.teams.get_mut(&id).expect("checked team");
            team.assignments = assignments.clone();
        }
        for (&actor, &task) in &assignments {
            if let Some(borrow) = self.borrows.get_mut(&actor)
                && borrow.host == id
            {
                borrow.host_task = Some(task);
            }
        }
        for (&actor, old_task) in &old {
            if assignments.get(&actor) != Some(old_task) {
                self.record(TeamEvent { tick, team: id, actor: Some(actor), related_team: None,
                    task: Some(*old_task), kind: TeamEventKind::TaskReleased, epoch: team_epoch });
            }
        }
        for (&actor, task) in &assignments {
            if old.get(&actor) != Some(task) {
                self.record(TeamEvent { tick, team: id, actor: Some(actor), related_team: None,
                    task: Some(*task), kind: TeamEventKind::TaskBound, epoch: team_epoch });
            }
        }
        Ok(())
    }
    pub fn detach(&mut self, id: TeamId, actor: ActorId, tick: Tick)
        -> Result<Option<TaskId>, TeamError>
    {
        let (task, epoch) = {
            let team = self.teams.get_mut(&id).ok_or(TeamError::UnknownTeam(id))?;
            if !team.members.remove(&actor) {
                return Err(TeamError::UnknownMember(actor));
            }
            (team.assignments.remove(&actor), team.epoch)
        };
        if self.owners.get(&actor) == Some(&id) { self.owners.remove(&actor); }
        self.record(TeamEvent { tick, team: id, actor: Some(actor), related_team: None,
            task, kind: TeamEventKind::MemberDetached, epoch });
        Ok(task)
    }
    pub fn pause(&mut self, id: TeamId, tick: Tick) -> Result<(), TeamError> {
        let epoch = {
            let team = self.teams.get_mut(&id).ok_or(TeamError::UnknownTeam(id))?;
            if team.state != TeamState::Active {
                return Err(TeamError::InvalidState(team.state));
            }
            team.state = TeamState::Paused;
            team.paused_at = Some(tick);
            team.epoch
        };
        self.record(TeamEvent { tick, team: id, actor: None, related_team: None,
            task: None, kind: TeamEventKind::Paused, epoch });
        Ok(())
    }
    pub fn resume(&mut self, id: TeamId, tick: Tick) -> Result<(), TeamError> {
        let epoch = {
            let team = self.teams.get_mut(&id).ok_or(TeamError::UnknownTeam(id))?;
            if team.state != TeamState::Paused {
                return Err(TeamError::InvalidState(team.state));
            }
            team.state = TeamState::Active;
            team.paused_at = None;
            team.epoch
        };
        self.record(TeamEvent { tick, team: id, actor: None, related_team: None,
            task: None, kind: TeamEventKind::Resumed, epoch });
        Ok(())
    }
    /// Renew a live team's bounded slot window. Paused/expired teams reject.
    pub fn renew_deadline(&mut self, id: TeamId, tick: Tick, deadline: Tick,
        no_progress_limit: Tick) -> Result<(), TeamError>
    {
        if deadline <= tick { return Err(TeamError::DeadlineExpired); }
        if no_progress_limit == 0 { return Err(TeamError::InvalidLimit); }
        let epoch = {
            let team = self.teams.get_mut(&id).ok_or(TeamError::UnknownTeam(id))?;
            if team.state != TeamState::Active {
                return Err(TeamError::InvalidState(team.state));
            }
            team.deadline = deadline;
            team.no_progress_limit = no_progress_limit;
            team.epoch
        };
        self.record(TeamEvent { tick, team: id, actor: None, related_team: None,
            task: None, kind: TeamEventKind::DeadlineChanged, epoch });
        Ok(())
    }
    pub fn is_expired(&self, id: TeamId, now: Tick) -> bool {
        self.teams.get(&id).is_none_or(|team| team.deadline <= now)
    }
    /// Temporarily lend one exact member to another team. Returns the home
    /// TaskId that the single task owner must cancel; the host slot is bound
    /// later through bind_task after the owner issues its TaskId.
    pub fn borrow_member(&mut self, home: TeamId, host: TeamId, actor: ActorId,
        tick: Tick, due: Option<Tick>) -> Result<BorrowTransition, TeamError>
    {
        if home == host { return Err(TeamError::BorrowConflict(actor)); }
        let home_task;
        let home_epoch;
        {
            let home_team = self.teams.get(&home).ok_or(TeamError::UnknownTeam(home))?;
            let host_team = self.teams.get(&host).ok_or(TeamError::UnknownTeam(host))?;
            if home_team.state != TeamState::Active {
                return Err(TeamError::InvalidState(home_team.state));
            }
            if host_team.state != TeamState::Active {
                return Err(TeamError::InvalidState(host_team.state));
            }
            if home_team.epoch != host_team.epoch {
                return Err(TeamError::EpochMismatch {
                    expected: home_team.epoch,
                    found: host_team.epoch,
                });
            }
            if self.borrows.contains_key(&actor) || !home_team.members.contains(&actor)
                || host_team.members.contains(&actor) || self.owner(actor) != Some(home)
            {
                return Err(TeamError::BorrowConflict(actor));
            }
            if due.is_some_and(|due| due <= tick) { return Err(TeamError::DeadlineExpired); }
            home_task = home_team.assignments.get(&actor).copied();
            home_epoch = home_team.epoch;
        }
        {
            let home_team = self.teams.get_mut(&home).expect("checked home");
            home_team.members.remove(&actor);
            home_team.assignments.remove(&actor);
        }
        if let Some(host_team) = self.teams.get_mut(&host) {
            host_team.members.insert(actor);
        }
        self.owners.insert(actor, host);
        self.borrows.insert(actor, TeamBorrow {
            actor,
            home,
            host,
            since: tick,
            due,
            home_task,
            host_task: None,
        });
        self.record(TeamEvent { tick, team: home, actor: Some(actor), related_team: Some(host),
            task: home_task, kind: TeamEventKind::BorrowedOut, epoch: home_epoch });
        Ok(BorrowTransition { home, host, actor, home_task, due })
    }
    /// Return a borrowed actor to the home team if it is still Active and
    /// free; otherwise the actor becomes unowned. The host TaskId is returned
    /// for the single task owner to cancel/reissue against the home team.
    pub fn return_member(&mut self, actor: ActorId, tick: Tick)
        -> Result<ReturnTransition, TeamError>
    {
        let borrow = self.borrows.get(&actor).copied().ok_or(TeamError::NoBorrow(actor))?;
        let host_task = self.borrows.get(&actor).and_then(|b| b.host_task)
            .or_else(|| self.teams.get(&borrow.host)
                .and_then(|team| team.assignments.get(&actor).copied()));
        self.borrows.remove(&actor);
        if let Some(host_team) = self.teams.get_mut(&borrow.host) {
            host_team.members.remove(&actor);
            host_team.assignments.remove(&actor);
        }
        if self.owners.get(&actor) == Some(&borrow.host) {
            self.owners.remove(&actor);
        }
        let home = self.teams.get(&borrow.home)
            .filter(|team| team.state == TeamState::Active)
            .map(|team| team.id);
        if let Some(home_id) = home {
            if let Some(home_team) = self.teams.get_mut(&home_id) {
                home_team.members.insert(actor);
            }
            self.owners.insert(actor, home_id);
        }
        let event_team = home.unwrap_or(borrow.host);
        let event_epoch = self.teams.get(&event_team).map_or(0, |team| team.epoch);
        self.record(TeamEvent { tick, team: event_team, actor: Some(actor),
            related_team: Some(borrow.host), task: host_task,
            kind: TeamEventKind::Returned, epoch: event_epoch });
        Ok(ReturnTransition { home, host: borrow.host, actor, host_task })
    }
    pub fn overdue_borrows(&self, now: Tick) -> Vec<ActorId> {
        self.borrows.values()
            .filter(|borrow| borrow.due.is_some_and(|due| due <= now))
            .map(|borrow| borrow.actor)
            .collect()
    }
    /// Actor resources are exclusively owned by one team here. Shared
    /// resources are NOT tracked by TeamOrg; Coordinator::holder remains the
    /// sole lease owner and callers must consult it before Shared claims.
    pub fn resource_conflict(&self, resource: &Resource, team: TeamId) -> bool {
        match resource {
            Resource::Actor(actor) => self.owner(*actor) != Some(team),
            Resource::Shared(_) => false,
        }
    }
    pub fn disband(&mut self, id: TeamId, tick: Tick) -> Result<Vec<TaskId>, TeamError> {
        let (tasks, members, epoch) = {
            let team = self.teams.get_mut(&id).ok_or(TeamError::UnknownTeam(id))?;
            if team.state == TeamState::Disbanded {
                return Err(TeamError::InvalidState(team.state));
            }
            team.state = TeamState::Disbanded;
            team.paused_at = None;
            let tasks: Vec<TaskId> = team.assignments.values().copied().collect();
            let members: Vec<ActorId> = team.members.iter().copied().collect();
            team.members.clear();
            team.assignments.clear();
            (tasks, members, team.epoch)
        };
        for actor in members {
            if self.owners.get(&actor) == Some(&id) { self.owners.remove(&actor); }
        }
        self.record(TeamEvent { tick, team: id, actor: None, related_team: None,
            task: None, kind: TeamEventKind::Disbanded, epoch });
        Ok(tasks)
    }
}

#[cfg(test)]
mod team_org_tests {
    use super::*;

    fn actor(n: i64, incarnation: u64) -> ActorId {
        ActorId { session: 1, native: n, incarnation }
    }
    fn set(actors: &[ActorId]) -> BTreeSet<ActorId> { actors.iter().copied().collect() }

    #[test]
    fn team_org_assembles_exact_actor_members_and_enforces_ownership_and_deadline() {
        let a = actor(1, 1);
        let b = actor(2, 1);
        let c = actor(3, 1);
        let delivered = set(&[a, b, c]);
        let mut org = TeamOrg::new();
        let members = set(&[a, b]);
        let id = org.assemble(11, &members, &delivered, &delivered, 1, 10, 100, 20).unwrap();
        assert_eq!(org.owner(a), Some(id));
        assert_eq!(org.owner(b), Some(id));
        assert_eq!(org.owner(c), None);
        assert_eq!(org.get(id).unwrap().epoch, 1);
        assert_eq!(org.get(id).unwrap().deadline, 100);
        // Exact ActorId identity: same native with another incarnation is free.
        let a2 = actor(1, 2);
        assert_eq!(org.owner(a2), None);
        // Reusing an owned actor conflicts; missing delivery/unavailable/empty/bounds fail.
        let member_with_a = set(&[a]);
        assert_eq!(org.assemble(12, &member_with_a, &delivered, &delivered, 1, 10, 100, 20),
            Err(TeamError::MemberConflict(a)));
        let member_with_c = set(&[c]);
        assert_eq!(org.assemble(12, &member_with_c, &set(&[a, b]), &delivered, 1, 10, 100, 20),
            Err(TeamError::NotDelivered(c)));
        assert_eq!(org.assemble(12, &member_with_c, &delivered, &set(&[a, b]), 1, 10, 100, 20),
            Err(TeamError::Unavailable(c)));
        assert_eq!(org.assemble(12, &BTreeSet::new(), &delivered, &delivered, 1, 10, 100, 20),
            Err(TeamError::Empty));
        assert_eq!(org.assemble(12, &member_with_c, &delivered, &delivered, 1, 10, 10, 20),
            Err(TeamError::DeadlineExpired));
        assert_eq!(org.assemble(12, &member_with_c, &delivered, &delivered, 1, 10, 100, 0),
            Err(TeamError::InvalidLimit));
        // TaskIds are bound only after the single task owner issues them.
        org.bind_task(id, a, TaskId(1), 10).unwrap();
        assert_eq!(org.bind_task(id, a, TaskId(2), 10), Err(TeamError::TaskConflict(TaskId(1))));
        assert_eq!(org.bind_task(id, b, TaskId(1), 10), Err(TeamError::TaskConflict(TaskId(1))));
        org.bind_task(id, b, TaskId(2), 10).unwrap();
        let kinds: Vec<_> = org.events().map(|event| event.kind).collect();
        assert!(kinds.contains(&TeamEventKind::Assembled));
        assert_eq!(kinds.iter().filter(|kind| **kind == TeamEventKind::TaskBound).count(), 2);
    }

    #[test]
    fn replace_member_and_borrow_return_preserve_epoch_deadline_and_tasks() {
        let a = actor(1, 1);
        let b = actor(2, 1);
        let c = actor(3, 1);
        let d = actor(4, 1);
        let e = actor(5, 1);
        let delivered = set(&[a, b, c, d, e]);
        let mut org = TeamOrg::new();
        let t1 = org.assemble(1, &set(&[a, b]), &delivered, &delivered, 1, 10, 1000, 100).unwrap();
        let t2 = org.assemble(2, &set(&[c]), &delivered, &delivered, 1, 10, 1000, 100).unwrap();
        org.bind_task(t1, a, TaskId(1), 10).unwrap();
        org.bind_task(t1, b, TaskId(2), 10).unwrap();
        // Replacement returns exact old task and preserves deadline/npl/epoch.
        let transition = org.replace_member(t1, a, d, &delivered, &delivered, 1, 20).unwrap();
        assert_eq!(transition.old_task, Some(TaskId(1)));
        assert_eq!(transition.deadline, 1000);
        assert_eq!(transition.no_progress_limit, 100);
        assert_eq!(transition.epoch, 1);
        assert_eq!(org.owner(a), None);
        assert_eq!(org.owner(d), Some(t1));
        assert_eq!(org.get(t1).unwrap().members, set(&[b, d]));
        assert!(org.get(t1).unwrap().assignments.get(&d).is_none());
        org.bind_task(t1, d, TaskId(3), 20).unwrap();
        // Stale epoch / paused team cannot replace.
        assert_eq!(org.replace_member(t1, d, a, &delivered, &delivered, 9, 21),
            Err(TeamError::EpochMismatch { expected: 1, found: 9 }));
        org.pause(t1, 21).unwrap();
        assert_eq!(org.get(t1).unwrap().state, TeamState::Paused);
        assert_eq!(org.replace_member(t1, d, a, &delivered, &delivered, 1, 22),
            Err(TeamError::InvalidState(TeamState::Paused)));
        org.resume(t1, 23).unwrap();
        // Borrow d from t1 to t2; home task is returned to the caller.
        let borrow = org.borrow_member(t1, t2, d, 30, Some(60)).unwrap();
        assert_eq!(borrow.home_task, Some(TaskId(3)));
        assert_eq!(org.owner(d), Some(t2));
        assert_eq!(org.get(t1).unwrap().members, set(&[b]));
        assert_eq!(org.get(t2).unwrap().members, set(&[c, d]));
        org.bind_task(t2, d, TaskId(4), 30).unwrap();
        assert_eq!(org.overdue_borrows(59), Vec::<ActorId>::new());
        assert_eq!(org.overdue_borrows(60), vec![d]);
        let returned = org.return_member(d, 40).unwrap();
        assert_eq!(returned.home, Some(t1));
        assert_eq!(returned.host_task, Some(TaskId(4)));
        assert_eq!(org.owner(d), Some(t1));
        assert_eq!(org.get(t1).unwrap().members, set(&[b, d]));
        assert_eq!(org.get(t2).unwrap().members, set(&[c]));
        assert!(org.borrow_of(d).is_none());
        let kinds: Vec<_> = org.events().map(|event| event.kind).collect();
        for kind in [TeamEventKind::MemberReplaced, TeamEventKind::Paused,
            TeamEventKind::Resumed, TeamEventKind::BorrowedOut, TeamEventKind::Returned]
        {
            assert!(kinds.contains(&kind), "missing event {kind:?}");
        }
    }

    #[test]
    fn fill_vacancy_and_replace_assignments_preserve_exclusivity_and_record_history() {
        let a = actor(1, 1);
        let b = actor(2, 1);
        let c = actor(3, 1);
        let d = actor(4, 1);
        let e = actor(5, 1);
        let delivered = set(&[a, b, c, d, e]);
        let mut org = TeamOrg::new();
        let t1 = org.assemble(1, &set(&[a, b]), &delivered, &delivered, 1, 10, 1000, 100).unwrap();
        let t2 = org.assemble(2, &set(&[c]), &delivered, &delivered, 1, 10, 1000, 100).unwrap();
        org.bind_task(t1, a, TaskId(1), 10).unwrap();
        org.bind_task(t2, c, TaskId(9), 10).unwrap();
        // Atomic team assignment renewal replaces both slot bindings and records OA.
        org.replace_assignments(t1, BTreeMap::from([
            (a, TaskId(10)), (b, TaskId(11)),
        ]), 1, 11).unwrap();
        assert_eq!(org.get(t1).unwrap().assignments.get(&a), Some(&TaskId(10)));
        assert_eq!(org.get(t1).unwrap().assignments.get(&b), Some(&TaskId(11)));
        // Duplicate task or task already bound on another team rejects atomically.
        assert_eq!(org.replace_assignments(t1, BTreeMap::from([
            (a, TaskId(12)), (b, TaskId(12)),
        ]), 1, 12), Err(TeamError::TaskConflict(TaskId(12))));
        assert_eq!(org.replace_assignments(t1, BTreeMap::from([
            (a, TaskId(12)), (b, TaskId(9)),
        ]), 1, 12), Err(TeamError::TaskConflict(TaskId(9))));
        assert_eq!(org.get(t1).unwrap().assignments.get(&a), Some(&TaskId(10)));
        // Vacancy fill after loss (Board Muster path) rejects owned/undelivered.
        assert_eq!(org.fill_vacancy(t1, c, &delivered, &delivered, 1, 12),
            Err(TeamError::MemberConflict(c)));
        assert_eq!(org.fill_vacancy(t1, d, &set(&[a, b, c, e]), &delivered, 1, 12),
            Err(TeamError::NotDelivered(d)));
        assert_eq!(org.fill_vacancy(t1, d, &delivered, &set(&[a, b, c, e]), 1, 12),
            Err(TeamError::Unavailable(d)));
        org.fill_vacancy(t1, d, &delivered, &delivered, 1, 12).unwrap();
        assert!(org.get(t1).unwrap().members.contains(&d));
        assert_eq!(org.owner(d), Some(t1));
        assert!(org.events().any(|event| event.kind == TeamEventKind::MemberAdded
            && event.actor == Some(d)));
        assert!(org.events().any(|event| event.kind == TeamEventKind::TaskBound
            && event.task == Some(TaskId(11))));
        assert!(org.events().any(|event| event.kind == TeamEventKind::TaskReleased
            && event.task == Some(TaskId(1))));
        org.pause(t1, 13).unwrap();
        assert_eq!(org.fill_vacancy(t1, e, &delivered, &delivered, 1, 13),
            Err(TeamError::InvalidState(TeamState::Paused)));
        org.resume(t1, 14).unwrap();
        org.fill_vacancy(t1, e, &delivered, &delivered, 1, 14).unwrap();
        assert_eq!(org.owner(e), Some(t1));
    }

    #[test]
    fn resource_exclusivity_deadline_renewal_and_oa_history_are_bounded() {
        let a = actor(7, 1);
        let b = actor(7, 2);
        let delivered = set(&[a, b]);
        let mut org = TeamOrg::new();
        let t = org.assemble(1, &set(&[a]), &delivered, &delivered, 1, 1, 100, 10).unwrap();
        // Actor resource is exclusively owned by its exact owning team.
        assert!(!org.resource_conflict(&Resource::Actor(a), t));
        assert!(org.resource_conflict(&Resource::Actor(b), t));
        // Shared resources are owned by Coordinator/Board, never duplicated here.
        assert!(!org.resource_conflict(&Resource::Shared("yard:1".to_string()), t));
        // Paused/expired deadlines reject renewal; valid renewal records event.
        assert_eq!(org.renew_deadline(t, 100, 100, 10), Err(TeamError::DeadlineExpired));
        assert_eq!(org.renew_deadline(t, 10, 200, 0), Err(TeamError::InvalidLimit));
        org.renew_deadline(t, 10, 200, 20).unwrap();
        assert!(!org.is_expired(t, 199));
        assert!(org.is_expired(t, 200));
        org.pause(t, 11).unwrap();
        assert_eq!(org.renew_deadline(t, 12, 300, 20), Err(TeamError::InvalidState(TeamState::Paused)));
        org.resume(t, 12).unwrap();
        // OA history is bounded and reports drops explicitly.
        org.bind_task(t, a, TaskId(1), 12).unwrap();
        for index in 0..MAX_TEAM_EVENTS + 5 {
            org.release_task(t, a, 13 + index as Tick).unwrap();
            org.bind_task(t, a, TaskId(100 + index as u64), 13 + index as Tick).unwrap();
        }
        assert_eq!(org.events_len(), MAX_TEAM_EVENTS);
        assert!(org.events_dropped() > 0);
        assert_eq!(org.events().count(), MAX_TEAM_EVENTS);
        let tasks = org.disband(t, 999).unwrap();
        assert!(tasks.contains(&TaskId(100 + MAX_TEAM_EVENTS as u64 + 4)));
        assert_eq!(org.owner(a), None);
        assert_eq!(org.get(t).unwrap().state, TeamState::Disbanded);
    }
}
