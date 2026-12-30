//! F16-SCREEN: persistent site/asset screen duty planner (legacy
//! `operations/screen.rs` concept migrated into the Runtime mainline).
//!
//! Pure state machine: no world/client/hidden reads. Host supplies legal
//! own/visible facts through `ScreenInput`; Runtime overlays L2 holders and
//! exclusions through `ScreenRuntimeView`. Outputs bounded W15 proposals for
//! existing Orders (`FallBack` relocation, `GuardGround` quiet hold,
//! `Engage` visible attackable threat) and exact release/cancel events.
//! Unknown sites/actors/posts/threats/targets never authorize a duty.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use crate::core::{ActorId, Fact, TaskId, Tick};
use crate::ra2::CellKey;
use crate::ra2::l0::policy::advance_policy::{
    screen_actor_key, screen_health_lost, screen_post_admissible, screen_post_key,
    screen_rotate_due,
};
use crate::ra2::runtime::front::rotation::Post;
use crate::ra2::runtime::front::tactical::Victim;

pub use crate::ra2::l0::policy::advance_policy::{
    SCREEN_FAIL_COOLDOWN, SCREEN_GUARD_RADIUS, SCREEN_HARD_MIN_HP, SCREEN_MAX_ACTIVE,
    SCREEN_MAX_PER_SITE, SCREEN_MAX_PROPOSALS_PER_FRAME, SCREEN_MAX_SITES, SCREEN_MIN_HP,
    SCREEN_POST_MAX_RADIUS, SCREEN_POST_MIN_RADIUS, SCREEN_RESPONSE_RADIUS,
    SCREEN_ROTATE_COOLDOWN, SCREEN_ROTATE_TICKS, SCREEN_TASK_TICKS, SCREEN_THREAT_RADIUS,
};

pub type Point = (u16, u16);

pub fn chebyshev(a: Point, b: Point) -> u16 {
    a.0.abs_diff(b.0).max(a.1.abs_diff(b.1))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ScreenSiteKind {
    Core,
    Captured,
    Key,
    Other,
}
impl ScreenSiteKind {
    pub fn priority(self) -> u8 {
        match self {
            Self::Core => 0,
            Self::Captured => 1,
            Self::Key => 2,
            Self::Other => 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenSite {
    pub id: ActorId,
    pub ty: i64,
    pub at: Post,
    pub hp: u16,
    pub kind: ScreenSiteKind,
    pub owned: Fact<bool>,
    pub active: Fact<bool>,
    pub threatened: Fact<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenMission {
    Guard,
    Sleep,
    Move,
    AttackMove,
    Attack,
    Transition,
    Other,
    Unknown,
}
impl ScreenMission {
    pub fn is_guard(self) -> bool {
        matches!(self, Self::Guard)
    }
    /// Matches Host `ground_ops::Actor::guardable` mission set.
    pub fn guardable_mission(self) -> bool {
        matches!(self, Self::Sleep | Self::Move | Self::AttackMove | Self::Attack)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenActor {
    pub id: ActorId,
    pub ty: i64,
    pub cell: CellKey,
    pub xy: Point,
    pub hp: u16,
    pub controllable: Fact<bool>,
    pub combat: Fact<bool>,
    pub can_screen: Fact<bool>,
    pub authorized: Fact<bool>,
    pub in_service: Fact<bool>,
    pub guardable: Fact<bool>,
    pub quiet: Fact<bool>,
    pub mission: ScreenMission,
    pub target: Fact<i64>,
    pub destination: Fact<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenThreat {
    pub victim: Victim,
    pub visible: Fact<bool>,
    pub hostile: Fact<bool>,
    pub invulnerable: Fact<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenPost {
    pub cell: CellKey,
    pub xy: Point,
    pub reachable: Fact<bool>,
    pub safe: Fact<bool>,
    pub covered: Fact<bool>,
}

/// Legal current-frame projection supplied by Host (`host::intel::screen_ops`).
/// Per-(actor, threat) facts are positive-only legal witnesses; missing
/// entries or Unknown never authorize Engage.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScreenInput {
    pub at: Tick,
    pub complete: bool,
    pub sites: Vec<ScreenSite>,
    pub actors: Vec<ScreenActor>,
    pub threats: Vec<ScreenThreat>,
    pub posts: BTreeMap<(ActorId, ActorId), Vec<ScreenPost>>,
    pub can_hurt: BTreeMap<(ActorId, i64), Fact<bool>>,
    pub engageable: BTreeMap<(ActorId, i64), Fact<bool>>,
}

/// Runtime-owned exclusions and current L2 holder ids. The planner is the
/// only owner of its own screen leases; any other holder blocks an actor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScreenRuntimeView {
    pub holders: BTreeMap<ActorId, TaskId>,
    pub excluded: BTreeSet<ActorId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenCommand {
    Move {
        site: ActorId,
        site_ty: i64,
        post: Post,
    },
    Guard {
        site: ActorId,
        site_ty: i64,
        at: CellKey,
        post: Post,
        mission: ScreenMission,
        target: i64,
        destination: i64,
    },
    Engage {
        site: ActorId,
        site_ty: i64,
        post: Post,
        victim: Victim,
    },
}
impl ScreenCommand {
    pub fn post(self) -> Post {
        match self {
            Self::Move { post, .. } | Self::Guard { post, .. } | Self::Engage { post, .. } => post,
        }
    }
    pub fn site(self) -> ActorId {
        match self {
            Self::Move { site, .. } | Self::Guard { site, .. } | Self::Engage { site, .. } => site,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenProposal {
    pub actor: ActorId,
    pub ty: i64,
    pub command: ScreenCommand,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenReleaseReason {
    SiteLost,
    AuthorityRevoked,
    ActorLost,
    Ineligible,
    Rotated,
    PostInvalid,
    TargetLost,
    TaskEnded,
    HolderChanged,
    StalePending,
    CommandSwitch,
    Arrived,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenRelease {
    pub actor: ActorId,
    pub site: ActorId,
    pub task: Option<TaskId>,
    pub cancel: bool,
    pub reason: ScreenReleaseReason,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScreenPlan {
    pub proposals: Vec<ScreenProposal>,
    pub releases: Vec<ScreenRelease>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenDecision {
    Submitted(TaskId),
    Dropped,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Moving,
    Holding,
    Engaging,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Desired {
    None,
    Move(Post),
    Guard(ScreenMission, i64, i64),
    Engage(Victim),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    ty: i64,
    site: ActorId,
    site_ty: i64,
    site_at: Post,
    post: Post,
    phase: Phase,
    target: Option<i64>,
    task: Option<TaskId>,
    pending: Option<(Tick, ScreenCommand)>,
    new: bool,
    since: Tick,
}

#[derive(Clone, Debug, Default)]
pub struct ScreenPlanner {
    entries: BTreeMap<ActorId, Entry>,
    cooldowns: BTreeMap<ActorId, Tick>,
    frame_tick: Option<Tick>,
    issued_this_frame: BTreeSet<ActorId>,
    last_tick: Option<Tick>,
    /// Cancel-required releases deferred until the unified W15 commit/abort
    /// has completed; the Runtime flush is the only caller that touches L2.
    deferred_releases: Vec<ScreenRelease>,
}

fn site_valid(site: &ScreenSite) -> bool {
    site.owned.known() == Some(&true) && site.active.known() == Some(&true) && site.hp > 0
}
fn actor_basic_valid(actor: &ScreenActor) -> bool {
    actor.controllable.known() == Some(&true)
        && actor.combat.known() == Some(&true)
        && actor.can_screen.known() == Some(&true)
        && actor.in_service.known() == Some(&false)
        && actor.hp > 0
}
fn actor_new_eligible(actor: &ScreenActor) -> bool {
    actor.authorized.known() == Some(&true) && actor_basic_valid(actor) && actor.hp >= SCREEN_MIN_HP
}
fn post_admissible_for(actor: &ScreenActor, post: &ScreenPost) -> bool {
    screen_post_admissible(
        post.cell == actor.cell,
        &post.reachable,
        &post.safe,
        &post.covered,
    )
}
fn post_in_frame<'a>(
    input: &'a ScreenInput,
    actor: ActorId,
    site: ActorId,
    post: Post,
) -> Option<&'a ScreenPost> {
    input
        .posts
        .get(&(actor, site))?
        .iter()
        .find(|p| p.cell == post.cell && p.xy == post.xy)
}
fn choose_post(
    input: &ScreenInput,
    actor: &ScreenActor,
    site: &ScreenSite,
    used: &BTreeSet<CellKey>,
) -> Option<ScreenPost> {
    input
        .posts
        .get(&(actor.id, site.id))?
        .iter()
        .filter(|post| post_admissible_for(actor, post) && !used.contains(&post.cell))
        .min_by_key(|post| {
            screen_post_key(
                post.cell == actor.cell,
                actor.xy,
                post.xy,
                post.cell.0,
            )
        })
        .cloned()
}
fn fact_true(map: &BTreeMap<(ActorId, i64), Fact<bool>>, actor: ActorId, target: i64) -> bool {
    map.get(&(actor, target))
        .is_some_and(|fact| fact.known() == Some(&true))
}
fn threat_visible_enemy(threat: &ScreenThreat) -> bool {
    threat.visible.known() == Some(&true)
        && threat.hostile.known() == Some(&true)
        && threat.victim.contact.target > 0
        && threat.victim.ty > 0
        && threat.victim.contact.hp > 0
}
fn threat_targetable(
    input: &ScreenInput,
    actor: &ScreenActor,
    target: i64,
    site: ActorId,
    site_at: Post,
    post: Post,
) -> bool {
    let Some(threat) = input
        .threats
        .iter()
        .find(|t| t.victim.contact.target == target)
    else {
        return false;
    };
    if !threat_visible_enemy(threat)
        || target == site.native
        || threat.invulnerable.known() != Some(&false)
        || !fact_true(&input.can_hurt, actor.id, target)
        || !fact_true(&input.engageable, actor.id, target)
    {
        return false;
    }
    let xy = threat.victim.contact.xy;
    chebyshev(xy, site_at.xy) <= SCREEN_RESPONSE_RADIUS
        || chebyshev(xy, post.xy) <= SCREEN_RESPONSE_RADIUS
}
fn best_engage(input: &ScreenInput, actor: &ScreenActor, entry: &Entry) -> Option<Victim> {
    input
        .threats
        .iter()
        .filter(|threat| {
            threat_targetable(
                input,
                actor,
                threat.victim.contact.target,
                entry.site,
                entry.site_at,
                entry.post,
            )
        })
        .min_by_key(|threat| {
            (
                chebyshev(threat.victim.contact.xy, entry.site_at.xy),
                chebyshev(threat.victim.contact.xy, entry.post.xy),
                threat.victim.contact.target,
            )
        })
        .map(|threat| threat.victim)
}
fn desired_for(input: &ScreenInput, actor: &ScreenActor, entry: &Entry) -> Desired {
    let at_post = actor.cell == entry.post.cell && actor.xy == entry.post.xy;
    if !at_post {
        return Desired::Move(entry.post);
    }
    if let Some(victim) = best_engage(input, actor, entry) {
        return Desired::Engage(victim);
    }
    if actor.guardable.known() == Some(&true)
        && actor.quiet.known() == Some(&true)
        && !actor.mission.is_guard()
        && actor.mission.guardable_mission()
        && actor.target.known() == Some(&0)
        && actor.destination.known() == Some(&0)
    {
        return Desired::Guard(actor.mission, 0, 0);
    }
    Desired::None
}
fn desired_command(
    entry: &Entry,
    actor: &ScreenActor,
    desired: Desired,
) -> Option<(ScreenCommand, Phase, Option<i64>)> {
    match desired {
        Desired::None => None,
        Desired::Move(post) => Some((
            ScreenCommand::Move {
                site: entry.site,
                site_ty: entry.site_ty,
                post,
            },
            Phase::Moving,
            None,
        )),
        Desired::Guard(mission, target, destination) => Some((
            ScreenCommand::Guard {
                site: entry.site,
                site_ty: entry.site_ty,
                at: actor.cell,
                post: entry.post,
                mission,
                target,
                destination,
            },
            Phase::Holding,
            None,
        )),
        Desired::Engage(victim) => Some((
            ScreenCommand::Engage {
                site: entry.site,
                site_ty: entry.site_ty,
                post: entry.post,
                victim,
            },
            Phase::Engaging,
            Some(victim.contact.target),
        )),
    }
}
fn task_matches_desired(entry: &Entry, desired: Desired) -> bool {
    match desired {
        Desired::None => entry.phase == Phase::Holding && entry.target.is_none(),
        Desired::Move(post) => entry.phase == Phase::Moving && entry.post == post,
        Desired::Guard(..) => entry.phase == Phase::Holding && entry.target.is_none(),
        Desired::Engage(victim) => {
            entry.phase == Phase::Engaging && entry.target == Some(victim.contact.target)
        }
    }
}
fn site_rank(site: &ScreenSite) -> (u8, u8, u16, ActorId, i64) {
    let threatened = match site.threatened.known() {
        Some(true) => 0,
        Some(false) => 2,
        None => 1,
    };
    (site.kind.priority(), threatened, site.hp, site.id, site.ty)
}

impl ScreenPlanner {
    pub fn step(
        &mut self,
        now: Tick,
        input: &ScreenInput,
        runtime: &ScreenRuntimeView,
    ) -> ScreenPlan {
        let mut plan = ScreenPlan::default();
        if input.at != now || !input.complete {
            return plan;
        }
        if self.last_tick.is_some_and(|prior| now < prior) {
            return plan;
        }
        self.last_tick = Some(now);
        if self.frame_tick != Some(now) {
            self.frame_tick = Some(now);
            self.issued_this_frame.clear();
        }
        self.cooldowns.retain(|_, until| now < *until);
        let actors: BTreeMap<ActorId, &ScreenActor> =
            input.actors.iter().map(|actor| (actor.id, actor)).collect();
        let sites: BTreeMap<ActorId, &ScreenSite> = input
            .sites
            .iter()
            .filter(|site| site_valid(site))
            .map(|site| (site.id, site))
            .collect();
        let mut blocked = BTreeSet::new();
        let ids: Vec<ActorId> = self.entries.keys().copied().collect();
        for actor_id in ids {
            let Some(entry) = self.entries.get(&actor_id).copied() else {
                continue;
            };
            let Some(actor) = actors.get(&actor_id).copied().filter(|a| a.ty == entry.ty) else {
                self.remove_entry(
                    actor_id,
                    true,
                    ScreenReleaseReason::ActorLost,
                    Some(SCREEN_FAIL_COOLDOWN),
                    now,
                    &mut plan,
                );
                blocked.insert(actor_id);
                continue;
            };
            if actor.authorized.known() != Some(&true) {
                self.remove_entry(
                    actor_id,
                    true,
                    ScreenReleaseReason::AuthorityRevoked,
                    Some(SCREEN_FAIL_COOLDOWN),
                    now,
                    &mut plan,
                );
                blocked.insert(actor_id);
                continue;
            }
            if !actor_basic_valid(actor) || screen_health_lost(actor.hp) {
                self.remove_entry(
                    actor_id,
                    true,
                    ScreenReleaseReason::Ineligible,
                    Some(SCREEN_FAIL_COOLDOWN),
                    now,
                    &mut plan,
                );
                blocked.insert(actor_id);
                continue;
            }
            let Some(site) = sites
                .get(&entry.site)
                .copied()
                .filter(|site| site.ty == entry.site_ty && site.at == entry.site_at)
            else {
                self.remove_entry(
                    actor_id,
                    true,
                    ScreenReleaseReason::SiteLost,
                    Some(SCREEN_FAIL_COOLDOWN),
                    now,
                    &mut plan,
                );
                blocked.insert(actor_id);
                continue;
            };
            if let Some((at, _)) = entry.pending {
                if at != now {
                    self.remove_entry(
                        actor_id,
                        false,
                        ScreenReleaseReason::StalePending,
                        Some(SCREEN_FAIL_COOLDOWN),
                        now,
                        &mut plan,
                    );
                    blocked.insert(actor_id);
                    continue;
                }
                blocked.insert(actor_id);
                continue;
            }
            if let Some(task) = entry.task {
                match runtime.holders.get(&actor_id).copied() {
                    Some(holder) if holder == task => {}
                    Some(_) => {
                        self.remove_entry(
                            actor_id,
                            false,
                            ScreenReleaseReason::HolderChanged,
                            Some(SCREEN_FAIL_COOLDOWN),
                            now,
                            &mut plan,
                        );
                        blocked.insert(actor_id);
                        continue;
                    }
                    None => {
                        let e = self.entries.get_mut(&actor_id).unwrap();
                        e.task = None;
                        e.target = None;
                        e.phase = Phase::Holding;
                        e.new = false;
                        plan.releases.push(ScreenRelease {
                            actor: actor_id,
                            site: e.site,
                            task: Some(task),
                            cancel: false,
                            reason: ScreenReleaseReason::TaskEnded,
                        });
                        blocked.insert(actor_id);
                        continue;
                    }
                }
            } else if runtime.holders.contains_key(&actor_id) {
                self.remove_entry(
                    actor_id,
                    false,
                    ScreenReleaseReason::HolderChanged,
                    Some(SCREEN_FAIL_COOLDOWN),
                    now,
                    &mut plan,
                );
                blocked.insert(actor_id);
                continue;
            }
            let post_ok = post_in_frame(input, actor_id, entry.site, entry.post)
                .is_some_and(|post| post_admissible_for(actor, post));
            if !post_ok {
                self.remove_entry(
                    actor_id,
                    true,
                    ScreenReleaseReason::PostInvalid,
                    Some(SCREEN_ROTATE_COOLDOWN),
                    now,
                    &mut plan,
                );
                blocked.insert(actor_id);
                continue;
            }
            if let Some(target) = entry.target {
                let targetable = threat_targetable(
                    input,
                    actor,
                    target,
                    site.id,
                    entry.site_at,
                    entry.post,
                );
                if !targetable {
                    if let Some(task) = entry.task {
                        let e = self.entries.get_mut(&actor_id).unwrap();
                        e.task = None;
                        e.target = None;
                        e.phase = Phase::Holding;
                        e.new = false;
                        plan.releases.push(ScreenRelease {
                            actor: actor_id,
                            site: e.site,
                            task: Some(task),
                            cancel: true,
                            reason: ScreenReleaseReason::TargetLost,
                        });
                        blocked.insert(actor_id);
                        continue;
                    } else {
                        let e = self.entries.get_mut(&actor_id).unwrap();
                        e.target = None;
                        e.phase = Phase::Holding;
                    }
                }
            }
            if entry.task.is_some()
                && entry.phase == Phase::Moving
                && actor.cell == entry.post.cell
                && actor.xy == entry.post.xy
            {
                let task = entry.task;
                let e = self.entries.get_mut(&actor_id).unwrap();
                e.task = None;
                e.target = None;
                e.phase = Phase::Holding;
                e.new = false;
                plan.releases.push(ScreenRelease {
                    actor: actor_id,
                    site: e.site,
                    task,
                    cancel: true,
                    reason: ScreenReleaseReason::Arrived,
                });
                blocked.insert(actor_id);
                continue;
            }
            let age = now.saturating_sub(entry.since);
            if screen_rotate_due(age, actor.hp) {
                if screen_health_lost(actor.hp) {
                    self.remove_entry(
                        actor_id,
                        true,
                        ScreenReleaseReason::Ineligible,
                        Some(SCREEN_FAIL_COOLDOWN),
                        now,
                        &mut plan,
                    );
                    blocked.insert(actor_id);
                    continue;
                }
                let used_without_self: BTreeSet<CellKey> = self
                    .entries
                    .iter()
                    .filter(|(id, _)| **id != actor_id)
                    .map(|(_, e)| e.post.cell)
                    .collect();
                if self.replacement_exists(
                    input,
                    runtime,
                    site,
                    &used_without_self,
                    now,
                ) {
                    self.remove_entry(
                        actor_id,
                        true,
                        ScreenReleaseReason::Rotated,
                        Some(SCREEN_ROTATE_COOLDOWN),
                        now,
                        &mut plan,
                    );
                    blocked.insert(actor_id);
                    continue;
                }
            }
        }
        self.entries.retain(|actor, entry| {
            let _ = (actor, entry);
            true
        });
        let mut processed = BTreeSet::new();
        let entry_ids: Vec<ActorId> = self.entries.keys().copied().collect();
        for actor_id in entry_ids {
            if blocked.contains(&actor_id) || processed.contains(&actor_id) {
                continue;
            }
            let Some(entry) = self.entries.get(&actor_id).copied() else {
                continue;
            };
            let Some(actor) = actors.get(&actor_id).copied() else {
                continue;
            };
            if entry.pending.is_some() {
                processed.insert(actor_id);
                continue;
            }
            let desired = desired_for(input, actor, &entry);
            if let Some(task) = entry.task {
                if task_matches_desired(&entry, desired) {
                    processed.insert(actor_id);
                    continue;
                }
                let e = self.entries.get_mut(&actor_id).unwrap();
                e.task = None;
                e.target = None;
                e.phase = Phase::Holding;
                e.new = false;
                plan.releases.push(ScreenRelease {
                    actor: actor_id,
                    site: e.site,
                    task: Some(task),
                    cancel: true,
                    reason: ScreenReleaseReason::CommandSwitch,
                });
                blocked.insert(actor_id);
                processed.insert(actor_id);
                continue;
            }
            if let Some((command, phase, target)) = desired_command(&entry, actor, desired) {
                if self.issued_this_frame.len() >= SCREEN_MAX_PROPOSALS_PER_FRAME {
                    processed.insert(actor_id);
                    continue;
                }
                let e = self.entries.get_mut(&actor_id).unwrap();
                e.pending = Some((now, command));
                e.phase = phase;
                e.target = target;
                self.issued_this_frame.insert(actor_id);
                plan.proposals.push(ScreenProposal {
                    actor: actor_id,
                    ty: actor.ty,
                    command,
                });
            }
            processed.insert(actor_id);
        }
        let mut selected: Vec<&ScreenSite> = sites.values().copied().collect();
        selected.sort_by_key(|site| site_rank(site));
        let mut site_count: BTreeMap<ActorId, usize> = BTreeMap::new();
        for entry in self.entries.values() {
            *site_count.entry(entry.site).or_default() += 1;
        }
        'new_assignments: for site in selected {
            if self.entries.len() >= SCREEN_MAX_ACTIVE {
                break;
            }
            let existing = *site_count.get(&site.id).unwrap_or(&0);
            for _ in existing..SCREEN_MAX_PER_SITE {
                if self.entries.len() >= SCREEN_MAX_ACTIVE {
                    break 'new_assignments;
                }
                let used_posts: BTreeSet<CellKey> =
                    self.entries.values().map(|e| e.post.cell).collect();
                let mut best: Option<(
                    (u16, Reverse<u16>, i64, ActorId),
                    ScreenActor,
                    ScreenPost,
                )> = None;
                for actor in &input.actors {
                    if self.entries.contains_key(&actor.id)
                        || self.cooldowns.contains_key(&actor.id)
                        || runtime.excluded.contains(&actor.id)
                        || runtime.holders.contains_key(&actor.id)
                        || !actor_new_eligible(actor)
                    {
                        continue;
                    }
                    let Some(post) = choose_post(input, actor, site, &used_posts) else {
                        continue;
                    };
                    let key = screen_actor_key(
                        chebyshev(actor.xy, site.at.xy),
                        actor.hp,
                        actor.id.native,
                    );
                    let sort_key = (key.0, key.1, key.2, actor.id);
                    if best.as_ref().is_none_or(|(old, _, _)| sort_key < *old) {
                        best = Some((sort_key, actor.clone(), post));
                    }
                }
                let Some((_, actor, screen_post)) = best else {
                    break;
                };
                let post = Post { cell: screen_post.cell, xy: screen_post.xy };
                let mut entry = Entry {
                    ty: actor.ty,
                    site: site.id,
                    site_ty: site.ty,
                    site_at: site.at,
                    post,
                    phase: Phase::Holding,
                    target: None,
                    task: None,
                    pending: None,
                    new: true,
                    since: now,
                };
                let desired = desired_for(input, &actor, &entry);
                if !matches!(desired, Desired::None)
                    && self.issued_this_frame.len() >= SCREEN_MAX_PROPOSALS_PER_FRAME
                {
                    break 'new_assignments;
                }
                if let Some((command, phase, target)) =
                    desired_command(&entry, &actor, desired)
                {
                    entry.phase = phase;
                    entry.target = target;
                    entry.pending = Some((now, command));
                    self.issued_this_frame.insert(actor.id);
                    plan.proposals.push(ScreenProposal {
                        actor: actor.id,
                        ty: actor.ty,
                        command,
                    });
                }
                let actor_id = actor.id;
                self.entries.insert(actor_id, entry);
                *site_count.entry(site.id).or_default() += 1;
            }
        }
        plan
    }

    fn replacement_exists(
        &self,
        input: &ScreenInput,
        runtime: &ScreenRuntimeView,
        site: &ScreenSite,
        used: &BTreeSet<CellKey>,
        now: Tick,
    ) -> bool {
        input.actors.iter().any(|actor| {
            !self.entries.contains_key(&actor.id)
                && !self
                    .cooldowns
                    .get(&actor.id)
                    .is_some_and(|until| now < *until)
                && !runtime.excluded.contains(&actor.id)
                && !runtime.holders.contains_key(&actor.id)
                && actor_new_eligible(actor)
                && choose_post(input, actor, site, used).is_some()
        })
    }

    fn remove_entry(
        &mut self,
        actor: ActorId,
        cancel: bool,
        reason: ScreenReleaseReason,
        cooldown: Option<Tick>,
        now: Tick,
        plan: &mut ScreenPlan,
    ) -> Option<TaskId> {
        let entry = self.entries.remove(&actor)?;
        if let Some(secs) = cooldown {
            self.cooldowns.insert(actor, now.saturating_add(secs));
        }
        plan.releases.push(ScreenRelease {
            actor,
            site: entry.site,
            task: entry.task,
            cancel: cancel && entry.task.is_some(),
            reason,
        });
        entry.task
    }

    pub fn on_submitted(&mut self, actor: ActorId, task: TaskId, _now: Tick) -> bool {
        let Some(entry) = self.entries.get_mut(&actor) else {
            return false;
        };
        if entry.pending.take().is_some() {
            entry.task = Some(task);
            entry.new = false;
            true
        } else {
            entry.task.is_some()
        }
    }

    pub fn on_failed(&mut self, actor: ActorId, now: Tick) {
        self.entries.remove(&actor);
        self.cooldowns
            .insert(actor, now.saturating_add(SCREEN_FAIL_COOLDOWN));
    }

    pub fn on_dropped(&mut self, actor: ActorId, _now: Tick) {
        let Some(entry) = self.entries.get(&actor).copied() else {
            return;
        };
        if entry.pending.is_none() {
            return;
        }
        if entry.new {
            self.entries.remove(&actor);
        } else if let Some(current) = self.entries.get_mut(&actor) {
            current.pending = None;
            current.task = None;
            current.target = None;
            current.phase = Phase::Holding;
        }
    }

    pub fn on_outcome(&mut self, actor: ActorId, now: Tick, decision: ScreenDecision) -> bool {
        match decision {
            ScreenDecision::Submitted(task) => self.on_submitted(actor, task, now),
            ScreenDecision::Dropped => {
                self.on_dropped(actor, now);
                true
            }
            ScreenDecision::Failed => {
                self.on_failed(actor, now);
                true
            }
        }
    }

    pub fn assignment(
        &self,
        actor: ActorId,
    ) -> Option<(ActorId, Post, Option<TaskId>, Option<i64>)> {
        self.entries.get(&actor).map(|entry| {
            (entry.site, entry.post, entry.task, entry.target)
        })
    }

    pub fn pending_command(&self, actor: ActorId) -> Option<ScreenCommand> {
        self.entries
            .get(&actor)
            .and_then(|entry| entry.pending.map(|(_, command)| command))
    }

    pub fn cooldown_until(&self, actor: ActorId) -> Option<Tick> {
        self.cooldowns.get(&actor).copied()
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// Queue cancel-required releases without cancelling any L2 task here.
    /// Non-cancel releases (e.g. TaskEnded) have no owned task to retire.
    pub fn defer_releases(&mut self, releases: &[ScreenRelease]) {
        for release in releases {
            if release.cancel && release.task.is_some() {
                self.deferred_releases.push(*release);
            }
        }
    }

    /// Drain the deferred queue. Runtime calls this only after the unified
    /// W15 commit/abort; an empty/repeated drain is an idempotent no-op.
    pub fn take_deferred_releases(&mut self) -> Vec<ScreenRelease> {
        std::mem::take(&mut self.deferred_releases)
    }

    pub fn deferred_release_count(&self) -> usize {
        self.deferred_releases.len()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ra2::runtime::front::Contact;

    fn aid(native: i64) -> ActorId {
        ActorId { session: 1, native, incarnation: 1 }
    }
    fn known(value: bool) -> Fact<bool> { Fact::Known(value) }
    fn p(x: u16, y: u16) -> Post {
        Post { cell: CellKey(1 + i64::from(x) + 512 * i64::from(y)), xy: (x, y) }
    }
    fn site(id: i64, kind: ScreenSiteKind, xy: (u16, u16)) -> ScreenSite {
        ScreenSite {
            id: aid(id), ty: 36, at: p(xy.0, xy.1), hp: 1000, kind,
            owned: known(true), active: known(true), threatened: known(false),
        }
    }
    fn actor(native: i64, xy: (u16, u16)) -> ScreenActor {
        let cell = p(xy.0, xy.1).cell;
        ScreenActor {
            id: aid(native), ty: 70, cell, xy, hp: 1000,
            controllable: known(true), combat: known(true), can_screen: known(true),
            authorized: known(true), in_service: known(false), guardable: known(true),
            quiet: known(true), mission: ScreenMission::Sleep, target: Fact::Known(0),
            destination: Fact::Known(0),
        }
    }
    fn post(xy: (u16, u16)) -> ScreenPost {
        ScreenPost {
            cell: p(xy.0, xy.1).cell, xy,
            reachable: known(true), safe: known(true), covered: known(true),
        }
    }
    fn threat(handle: i64, xy: (u16, u16)) -> ScreenThreat {
        let cell = p(xy.0, xy.1).cell;
        let contact = Contact {
            target: handle, ty: 80, hp: 500, cell, xy, building: false,
        };
        ScreenThreat {
            victim: Victim { contact, ty: 80 },
            visible: known(true), hostile: known(true), invulnerable: known(false),
        }
    }
    fn set_post(input: &mut ScreenInput, actor: ActorId, site: ActorId, values: Vec<ScreenPost>) {
        input.posts.insert((actor, site), values);
    }
    fn allow_target(input: &mut ScreenInput, actor: ActorId, target: i64) {
        input.can_hurt.insert((actor, target), known(true));
        input.engageable.insert((actor, target), known(true));
    }
    fn input(
        now: Tick,
        sites: Vec<ScreenSite>,
        actors: Vec<ScreenActor>,
        posts: Vec<(ActorId, ActorId, Vec<ScreenPost>)>,
    ) -> ScreenInput {
        let mut out = ScreenInput {
            at: now, complete: true, sites, actors, threats: vec![],
            posts: BTreeMap::new(), can_hurt: BTreeMap::new(), engageable: BTreeMap::new(),
        };
        for (actor, site, values) in posts {
            set_post(&mut out, actor, site, values);
        }
        out
    }
    fn runtime() -> ScreenRuntimeView { ScreenRuntimeView::default() }

    #[test]
    fn selects_core_captured_key_priority_and_caps_sites_and_screeners() {
        let sites = vec![
            site(1, ScreenSiteKind::Other, (5, 5)),
            site(2, ScreenSiteKind::Key, (10, 10)),
            site(3, ScreenSiteKind::Captured, (15, 15)),
            site(4, ScreenSiteKind::Core, (20, 20)),
        ];
        let actors: Vec<_> = (10..=19).map(|id| actor(id, (20, 20))).collect();
        let mut posts = Vec::new();
        for id in 10..=19 {
            let (dx, dy) = if id % 2 == 0 { (0u16, 1u16) } else { (1, 0) };
            for (site_id, (sx, sy)) in [(1, (5, 5)), (2, (10, 10)), (3, (15, 15)), (4, (20, 20))] {
                posts.push((aid(id), aid(site_id), vec![post((sx + dx, sy + dy))]));
            }
        }
        let input = input(100, sites, actors, posts);
        let mut planner = ScreenPlanner::default();
        let plan = planner.step(100, &input, &runtime());
        assert_eq!(plan.proposals.len(), 4);
        let mut per_site: BTreeMap<ActorId, usize> = BTreeMap::new();
        for proposal in &plan.proposals {
            *per_site.entry(proposal.command.site()).or_default() += 1;
        }
        assert_eq!(per_site.get(&aid(4)), Some(&2));
        assert_eq!(per_site.get(&aid(3)), Some(&2));
        assert_eq!(per_site.get(&aid(2)), None);
        assert_eq!(per_site.get(&aid(1)), None);
        assert_eq!(planner.entry_count(), 4);
        let again = planner.step(100, &input, &runtime());
        assert!(again.proposals.is_empty());
    }

    #[test]
    fn threatened_site_wins_tie_break_and_hp_breaks_actor_tie() {
        let mut a = site(1, ScreenSiteKind::Key, (10, 10));
        let b = site(2, ScreenSiteKind::Key, (20, 10));
        let mut c = site(3, ScreenSiteKind::Key, (30, 10));
        a.threatened = known(true);
        c.hp = 400;
        let actors = vec![
            { let mut u = actor(1, (10, 12)); u.hp = 1000; u },
            { let mut u = actor(2, (10, 12)); u.hp = 800; u },
        ];
        let mut input = input(
            100,
            vec![b, a, c],
            actors,
            vec![
                (aid(1), aid(1), vec![post((10, 11))]),
                (aid(2), aid(1), vec![post((10, 13))]),
            ],
        );
        let mut planner = ScreenPlanner::default();
        let plan = planner.step(100, &input, &runtime());
        assert_eq!(plan.proposals.len(), 2);
        assert!(plan.proposals.iter().all(|p| p.command.site() == aid(1)));
        assert_eq!(plan.proposals[0].actor, aid(1));
        input.at = 130;
        let _ = planner.step(130, &input, &runtime());
    }

    #[test]
    fn prefers_current_covered_post_and_otherwise_nearest_post() {
        let core = site(4, ScreenSiteKind::Core, (20, 20));
        let at_post = actor(1, (18, 20));
        let mut input = input(
            100,
            vec![core.clone()],
            vec![at_post],
            vec![(aid(1), aid(4), vec![post((18, 20)), post((17, 20))])],
        );
        let mut planner = ScreenPlanner::default();
        let plan = planner.step(100, &input, &runtime());
        assert_eq!(plan.proposals.len(), 1);
        assert_eq!(plan.proposals[0].command.post(), p(18, 20));
        assert!(matches!(plan.proposals[0].command, ScreenCommand::Guard { .. }));
        // A moving actor prefers the nearest legal post by (distance, cell).
        let moving = actor(2, (30, 30));
        input.actors = vec![moving];
        input.posts.clear();
        input.posts.insert(
            (aid(2), aid(4)),
            vec![post((17, 20)), post((18, 20)), post((16, 20))],
        );
        let mut planner2 = ScreenPlanner::default();
        let plan = planner2.step(100, &input, &runtime());
        assert!(matches!(plan.proposals[0].command, ScreenCommand::Move { post, .. } if post == p(18, 20)));
    }

    #[test]
    fn positive_move_arrival_switch_and_guard_are_not_duplicated() {
        let core = site(4, ScreenSiteKind::Core, (20, 20));
        let mut input = input(
            100,
            vec![core.clone()],
            vec![actor(1, (30, 30))],
            vec![(aid(1), aid(4), vec![post((18, 20))])],
        );
        let mut planner = ScreenPlanner::default();
        let plan = planner.step(100, &input, &runtime());
        assert_eq!(plan.proposals.len(), 1);
        assert!(matches!(plan.proposals[0].command, ScreenCommand::Move { post, .. } if post == p(18, 20)));
        assert!(planner.on_submitted(aid(1), TaskId(7), 100));
        let mut holders = ScreenRuntimeView::default();
        holders.holders.insert(aid(1), TaskId(7));
        input.at = 101;
        let plan = planner.step(101, &input, &holders);
        assert!(plan.proposals.is_empty());
        // Arrive at post while the move task is still held: cancel it, keep duty.
        input.actors[0] = actor(1, (18, 20));
        input.at = 102;
        let plan = planner.step(102, &input, &holders);
        assert!(plan.proposals.is_empty());
        assert_eq!(plan.releases.len(), 1);
        assert_eq!(plan.releases[0].reason, ScreenReleaseReason::Arrived);
        assert!(plan.releases[0].cancel);
        assert_eq!(plan.releases[0].task, Some(TaskId(7)));
        // Hook cancels old task; next frame proposes GuardGround exactly once.
        input.at = 103;
        let plan = planner.step(103, &input, &runtime());
        assert_eq!(plan.proposals.len(), 1);
        assert!(matches!(plan.proposals[0].command, ScreenCommand::Guard { .. }));
        assert!(planner.on_submitted(aid(1), TaskId(8), 103));
        holders.holders.insert(aid(1), TaskId(8));
        input.at = 104;
        let plan = planner.step(104, &input, &holders);
        assert!(plan.proposals.is_empty());
        // A ready threat while Guard task is held switches on a later frame.
        input.threats = vec![threat(90, (20, 22))];
        allow_target(&mut input, aid(1), 90);
        input.at = 105;
        let plan = planner.step(105, &input, &holders);
        assert_eq!(plan.releases.len(), 1);
        assert_eq!(plan.releases[0].reason, ScreenReleaseReason::CommandSwitch);
        assert!(plan.releases[0].cancel);
        assert!(plan.proposals.is_empty());
        input.at = 106;
        let plan = planner.step(106, &input, &runtime());
        assert!(matches!(plan.proposals[0].command, ScreenCommand::Engage { .. }));
    }

    #[test]
    fn quiet_unknown_or_not_guardable_never_invents_guard_order() {
        let core = site(4, ScreenSiteKind::Core, (20, 20));
        let mut input = input(
            100,
            vec![core],
            vec![actor(1, (18, 20))],
            vec![(aid(1), aid(4), vec![post((18, 20))])],
        );
        input.actors[0].quiet = Fact::Unknown;
        let mut planner = ScreenPlanner::default();
        assert!(planner.step(100, &input, &runtime()).proposals.is_empty());
        assert_eq!(planner.entry_count(), 1);
        planner.clear();
        input.actors[0].quiet = known(false);
        assert!(planner.step(100, &input, &runtime()).proposals.is_empty());
        planner.clear();
        input.actors[0].quiet = known(true);
        input.actors[0].guardable = Fact::Unknown;
        assert!(planner.step(100, &input, &runtime()).proposals.is_empty());
        planner.clear();
        input.actors[0].guardable = known(true);
        input.actors[0].target = Fact::Known(55);
        assert!(planner.step(100, &input, &runtime()).proposals.is_empty());
        planner.clear();
        input.actors[0].target = Fact::Known(0);
        let plan = planner.step(100, &input, &runtime());
        assert!(matches!(plan.proposals[0].command, ScreenCommand::Guard { .. }));
    }

    #[test]
    fn at_post_guard_mission_holds_without_duplicate_order() {
        let core = site(4, ScreenSiteKind::Core, (20, 20));
        let mut at_post = actor(1, (18, 20));
        at_post.mission = ScreenMission::Guard;
        let input = input(
            100,
            vec![core],
            vec![at_post],
            vec![(aid(1), aid(4), vec![post((18, 20))])],
        );
        let mut planner = ScreenPlanner::default();
        let plan = planner.step(100, &input, &runtime());
        assert!(plan.proposals.is_empty());
        assert_eq!(planner.entry_count(), 1);
        assert_eq!(planner.assignment(aid(1)).map(|a| a.1), Some(p(18, 20)));
        assert!(planner.step(100, &input, &runtime()).proposals.is_empty());
    }

    #[test]
    fn threat_response_requires_visible_hostile_vulnerable_hurtable_engageable_target() {
        let core = site(4, ScreenSiteKind::Core, (20, 20));
        let base_posts = vec![(aid(1), aid(4), vec![post((18, 20))])];
        let mut input = input(
            100,
            vec![core.clone()],
            vec![actor(1, (18, 20))],
            base_posts.clone(),
        );
        input.threats = vec![threat(90, (22, 20))];
        allow_target(&mut input, aid(1), 90);
        let mut planner = ScreenPlanner::default();
        let plan = planner.step(100, &input, &runtime());
        assert_eq!(plan.proposals.len(), 1);
        match plan.proposals[0].command {
            ScreenCommand::Engage { victim, .. } => {
                assert_eq!(victim.contact.target, 90);
                assert_eq!(victim.contact.xy, (22, 20));
            }
            other => panic!("expected Engage, got {other:?}"),
        }
        // Hidden / non-hostile / invulnerable / unknown invulnerability never engage.
        let variants: Vec<ScreenThreat> = vec![
            ScreenThreat { visible: Fact::Unknown, ..threat(91, (22, 20)) },
            ScreenThreat { visible: known(false), ..threat(92, (22, 20)) },
            ScreenThreat { hostile: known(false), ..threat(93, (22, 20)) },
            ScreenThreat { invulnerable: known(true), ..threat(94, (22, 20)) },
            ScreenThreat { invulnerable: Fact::Unknown, ..threat(95, (22, 20)) },
        ];
        for bad in variants {
            let mut planner = ScreenPlanner::default();
            let mut bad_input = input.clone();
            bad_input.threats = vec![bad.clone()];
            allow_target(&mut bad_input, aid(1), bad.victim.contact.target);
            let plan = planner.step(100, &bad_input, &runtime());
            assert!(plan.proposals.iter().all(|p| !matches!(p.command, ScreenCommand::Engage { .. })));
        }
        // Missing / false / unknown can_hurt or engageable never engages.
        for (can_hurt, engageable) in [
            (Fact::Unknown, known(true)),
            (known(false), known(true)),
            (known(true), Fact::Unknown),
            (known(true), known(false)),
        ] {
            let mut planner = ScreenPlanner::default();
            let mut bad = input.clone();
            bad.can_hurt.insert((aid(1), 90), can_hurt);
            bad.engageable.insert((aid(1), 90), engageable);
            let plan = planner.step(100, &bad, &runtime());
            assert!(plan.proposals.iter().all(|p| !matches!(p.command, ScreenCommand::Engage { .. })));
        }
        // Out of response radius never engages.
        let mut planner = ScreenPlanner::default();
        let mut far = input.clone();
        far.threats = vec![threat(96, (80, 80))];
        allow_target(&mut far, aid(1), 96);
        assert!(planner.step(100, &far, &runtime()).proposals.iter().all(|p| !matches!(p.command, ScreenCommand::Engage { .. })));
    }

    #[test]
    fn target_loss_cancels_engage_and_returns_to_hold_then_guard_reissue() {
        let core = site(4, ScreenSiteKind::Core, (20, 20));
        let mut input = input(
            100,
            vec![core],
            vec![actor(1, (18, 20))],
            vec![(aid(1), aid(4), vec![post((18, 20))])],
        );
        input.threats = vec![threat(90, (22, 20))];
        allow_target(&mut input, aid(1), 90);
        let mut planner = ScreenPlanner::default();
        let plan = planner.step(100, &input, &runtime());
        assert!(matches!(plan.proposals[0].command, ScreenCommand::Engage { .. }));
        assert!(planner.on_submitted(aid(1), TaskId(9), 100));
        let mut holders = ScreenRuntimeView::default();
        holders.holders.insert(aid(1), TaskId(9));
        input.threats.clear();
        input.at = 101;
        let plan = planner.step(101, &input, &holders);
        assert!(plan.proposals.is_empty());
        assert_eq!(plan.releases.len(), 1);
        assert_eq!(plan.releases[0].reason, ScreenReleaseReason::TargetLost);
        assert!(plan.releases[0].cancel);
        assert_eq!(plan.releases[0].task, Some(TaskId(9)));
        assert!(planner.assignment(aid(1)).and_then(|a| a.3).is_none());
        input.at = 102;
        let plan = planner.step(102, &input, &runtime());
        assert!(matches!(plan.proposals[0].command, ScreenCommand::Guard { .. }));
    }

    #[test]
    fn revocation_site_loss_actor_loss_and_ineligible_release_and_recover() {
        let core = site(4, ScreenSiteKind::Core, (20, 20));
        let base_posts = vec![(aid(1), aid(4), vec![post((18, 20))])];
        let inputs = input(100, vec![core.clone()], vec![actor(1, (18, 20))], base_posts.clone());
        // Revocation cancels active screen task, cooldowns actor, frees site.
        let mut planner = ScreenPlanner::default();
        planner.step(100, &inputs, &runtime());
        assert!(planner.on_submitted(aid(1), TaskId(11), 100));
        let mut holders = ScreenRuntimeView::default();
        holders.holders.insert(aid(1), TaskId(11));
        let mut revoked = inputs.clone();
        revoked.at = 101;
        revoked.actors[0].authorized = known(false);
        let plan = planner.step(101, &revoked, &holders);
        assert_eq!(plan.releases.len(), 1);
        assert_eq!(plan.releases[0].reason, ScreenReleaseReason::AuthorityRevoked);
        assert!(plan.releases[0].cancel);
        assert_eq!(plan.releases[0].task, Some(TaskId(11)));
        assert_eq!(planner.cooldown_until(aid(1)), Some(191));
        // Site loss.
        let mut planner2 = ScreenPlanner::default();
        planner2.step(100, &inputs, &runtime());
        planner2.on_submitted(aid(1), TaskId(12), 100);
        let mut holders2 = ScreenRuntimeView::default();
        holders2.holders.insert(aid(1), TaskId(12));
        let mut lost_site = inputs.clone();
        lost_site.at = 101;
        lost_site.sites[0].owned = known(false);
        let plan = planner2.step(101, &lost_site, &holders2);
        assert_eq!(plan.releases[0].reason, ScreenReleaseReason::SiteLost);
        assert!(plan.releases[0].cancel);
        // Actor loss / ineligible.
        let mut planner3 = ScreenPlanner::default();
        planner3.step(100, &inputs, &runtime());
        let mut gone = inputs.clone();
        gone.at = 101;
        gone.actors.clear();
        let plan = planner3.step(101, &gone, &runtime());
        assert_eq!(plan.releases[0].reason, ScreenReleaseReason::ActorLost);
        let mut planner4 = ScreenPlanner::default();
        planner4.step(100, &inputs, &runtime());
        let mut in_service = inputs.clone();
        in_service.at = 101;
        in_service.actors[0].in_service = known(true);
        let plan = planner4.step(101, &in_service, &runtime());
        assert_eq!(plan.releases[0].reason, ScreenReleaseReason::Ineligible);
    }

    #[test]
    fn rotation_releases_only_with_replacement_and_health_floor_releases() {
        let core = site(4, ScreenSiteKind::Core, (20, 20));
        let mut input = input(
            100,
            vec![core],
            vec![actor(1, (18, 20)), actor(2, (17, 20))],
            vec![
                (aid(1), aid(4), vec![post((18, 20))]),
                (aid(2), aid(4), vec![post((17, 20))]),
            ],
        );
        let mut planner = ScreenPlanner::default();
        let plan = planner.step(100, &input, &runtime());
        assert_eq!(plan.proposals.len(), 2);
        assert!(planner.on_submitted(aid(1), TaskId(21), 100));
        assert!(planner.on_submitted(aid(2), TaskId(22), 100));
        let mut holders = ScreenRuntimeView::default();
        holders.holders.insert(aid(1), TaskId(21));
        holders.holders.insert(aid(2), TaskId(22));
        // Actor 1 falls below rotation threshold (500) while actor 3 exists.
        input.at = SCREEN_ROTATE_TICKS + 100;
        input.actors[0].hp = 500;
        input.actors.push(actor(3, (16, 20)));
        input
            .posts
            .insert((aid(3), aid(4)), vec![post((16, 20))]);
        let plan = planner.step(SCREEN_ROTATE_TICKS + 100, &input, &holders);
        assert!(plan.releases.iter().any(|r| r.actor == aid(1) && r.reason == ScreenReleaseReason::Rotated && r.cancel));
        assert!(plan.proposals.iter().any(|p| p.actor == aid(3)));
        // Hard health floor releases without any replacement.
        let mut planner2 = ScreenPlanner::default();
        let mut solo = input.clone();
        solo.actors = vec![actor(1, (18, 20))];
        solo.posts.clear();
        solo.posts.insert((aid(1), aid(4)), vec![post((18, 20))]);
        solo.at = 100;
        planner2.step(100, &solo, &runtime());
        solo.at = 101;
        solo.actors[0].hp = SCREEN_HARD_MIN_HP - 1;
        let plan = planner2.step(101, &solo, &runtime());
        assert!(plan.releases.iter().any(|r| r.reason == ScreenReleaseReason::Ineligible));
    }

    #[test]
    fn failure_cooldown_dropped_retry_and_stale_pending_never_duplicate() {
        let core = site(4, ScreenSiteKind::Core, (20, 20));
        let mut input = input(
            100,
            vec![core],
            vec![actor(1, (30, 30))],
            vec![(aid(1), aid(4), vec![post((18, 20))])],
        );
        let mut planner = ScreenPlanner::default();
        assert_eq!(planner.step(100, &input, &runtime()).proposals.len(), 1);
        planner.on_outcome(aid(1), 100, ScreenDecision::Failed);
        assert_eq!(planner.cooldown_until(aid(1)), Some(190));
        input.at = 101;
        assert!(planner.step(101, &input, &runtime()).proposals.is_empty());
        input.at = 190;
        assert_eq!(planner.step(190, &input, &runtime()).proposals.len(), 1);
        // Dropped fresh assignment: removed with no cooldown, retries next tick.
        let mut planner2 = ScreenPlanner::default();
        input.at = 100;
        assert_eq!(planner2.step(100, &input, &runtime()).proposals.len(), 1);
        planner2.on_outcome(aid(1), 100, ScreenDecision::Dropped);
        assert_eq!(planner2.entry_count(), 0);
        assert_eq!(planner2.cooldown_until(aid(1)), None);
        input.at = 200;
        assert_eq!(planner2.step(200, &input, &runtime()).proposals.len(), 1);
        planner2.on_outcome(aid(1), 200, ScreenDecision::Dropped);
        assert_eq!(planner2.entry_count(), 0);
        assert_eq!(planner2.cooldown_until(aid(1)), None);
        // Pending from an old tick with no callback fails closed with cooldown.
        let mut planner3 = ScreenPlanner::default();
        input.at = 300;
        assert_eq!(planner3.step(300, &input, &runtime()).proposals.len(), 1);
        input.at = 301;
        let plan = planner3.step(301, &input, &runtime());
        assert!(plan.proposals.is_empty());
        assert_eq!(plan.releases[0].reason, ScreenReleaseReason::StalePending);
        assert_eq!(planner3.cooldown_until(aid(1)), Some(391));
    }

    #[test]
    fn resource_holder_and_exclusion_block_new_orders_and_conflicts_release() {
        let core = site(4, ScreenSiteKind::Core, (20, 20));
        let mut input = input(
            100,
            vec![core],
            vec![actor(1, (30, 30))],
            vec![(aid(1), aid(4), vec![post((18, 20))])],
        );
        let mut busy = ScreenRuntimeView::default();
        busy.holders.insert(aid(1), TaskId(1));
        let mut planner = ScreenPlanner::default();
        assert!(planner.step(100, &input, &busy).proposals.is_empty());
        let mut excluded = ScreenRuntimeView::default();
        excluded.excluded.insert(aid(1));
        assert!(planner.step(100, &input, &excluded).proposals.is_empty());
        // Own screen task retained; different holder releases without canceling it.
        let mut planner2 = ScreenPlanner::default();
        planner2.step(100, &input, &runtime());
        planner2.on_submitted(aid(1), TaskId(31), 100);
        let mut own = ScreenRuntimeView::default();
        own.holders.insert(aid(1), TaskId(31));
        input.at = 101;
        assert!(planner2.step(101, &input, &own).proposals.is_empty());
        let mut changed = ScreenRuntimeView::default();
        changed.holders.insert(aid(1), TaskId(32));
        input.at = 102;
        let plan = planner2.step(102, &input, &changed);
        assert_eq!(plan.releases[0].reason, ScreenReleaseReason::HolderChanged);
        assert!(!plan.releases[0].cancel);
        assert_eq!(planner2.entry_count(), 0);
        assert_eq!(planner2.cooldown_until(aid(1)), Some(192));
    }

    #[test]
    fn incomplete_stale_hidden_and_unknown_posts_never_issue_or_mark_safe() {
        let core = site(4, ScreenSiteKind::Core, (20, 20));
        let base = input(
            100,
            vec![core],
            vec![actor(1, (30, 30))],
            vec![(aid(1), aid(4), vec![post((18, 20))])],
        );
        let mut planner = ScreenPlanner::default();
        let mut incomplete = base.clone();
        incomplete.complete = false;
        assert!(planner.step(100, &incomplete, &runtime()).proposals.is_empty());
        assert!(planner.step(101, &base, &runtime()).proposals.is_empty());
        for mutate in [0usize, 1, 2, 3] {
            let mut bad = base.clone();
            match mutate {
                0 => bad.posts.get_mut(&(aid(1), aid(4))).unwrap()[0].safe = Fact::Unknown,
                1 => bad.posts.get_mut(&(aid(1), aid(4))).unwrap()[0].covered = Fact::Unknown,
                2 => bad.posts.get_mut(&(aid(1), aid(4))).unwrap()[0].reachable = Fact::Unknown,
                3 => bad.posts.get_mut(&(aid(1), aid(4))).unwrap()[0].safe = known(false),
                _ => unreachable!(),
            }
            let mut planner = ScreenPlanner::default();
            assert!(planner.step(100, &bad, &runtime()).proposals.is_empty());
            assert_eq!(planner.entry_count(), 0);
        }
        // At-post eligibility requires safe+covered Known(true), not reachable.
        let mut at_post = base.clone();
        at_post.actors[0] = actor(1, (18, 20));
        at_post.posts.get_mut(&(aid(1), aid(4))).unwrap()[0].reachable = Fact::Unknown;
        let mut planner2 = ScreenPlanner::default();
        let plan = planner2.step(100, &at_post, &runtime());
        assert!(matches!(plan.proposals[0].command, ScreenCommand::Guard { .. }));
        // Old-host complete=false never marks anything safe or issues.
        let mut old = base.clone();
        old.complete = false;
        old.posts.clear();
        assert!(ScreenPlanner::default().step(100, &old, &runtime()).proposals.is_empty());
    }

    #[test]
    fn post_invalid_releases_with_cooldown_and_no_same_frame_reissue() {
        let core = site(4, ScreenSiteKind::Core, (20, 20));
        let input = input(
            100,
            vec![core],
            vec![actor(1, (18, 20))],
            vec![(aid(1), aid(4), vec![post((18, 20))])],
        );
        let mut planner = ScreenPlanner::default();
        planner.step(100, &input, &runtime());
        planner.on_submitted(aid(1), TaskId(41), 100);
        let mut holders = ScreenRuntimeView::default();
        holders.holders.insert(aid(1), TaskId(41));
        let mut invalid = input.clone();
        invalid.at = 101;
        invalid.posts.clear();
        let plan = planner.step(101, &invalid, &holders);
        assert_eq!(plan.releases.len(), 1);
        assert_eq!(plan.releases[0].reason, ScreenReleaseReason::PostInvalid);
        assert!(plan.releases[0].cancel);
        assert!(plan.proposals.is_empty());
        assert_eq!(planner.cooldown_until(aid(1)), Some(101 + SCREEN_ROTATE_COOLDOWN));
    }
    #[test]
    fn deferred_releases_queue_drain_once_and_no_same_actor_reissue(){
        let core=site(4,ScreenSiteKind::Core,(20,20));
        let mut input=input(100,vec![core],vec![actor(1,(30,30))],
            vec![(aid(1),aid(4),vec![post((18,20))])]);
        let mut planner=ScreenPlanner::default();
        let plan=planner.step(100,&input,&runtime());
        assert_eq!(plan.proposals.len(),1);
        assert!(planner.on_submitted(aid(1),TaskId(7),100));
        assert_eq!(planner.deferred_release_count(),0);
        let mut holders=ScreenRuntimeView::default();
        holders.holders.insert(aid(1),TaskId(7));
        let mut revoked=input.clone();revoked.at=101;revoked.actors[0].authorized=known(false);
        let plan=planner.step(101,&revoked,&holders);
        assert_eq!(plan.releases.len(),1);
        assert!(plan.releases[0].cancel);
        assert_eq!(plan.releases[0].task,Some(TaskId(7)));
        let mut non_cancel=plan.releases[0];non_cancel.cancel=false;
        planner.defer_releases(&[non_cancel]);
        assert_eq!(planner.deferred_release_count(),0,"non-cancel release is not queued");
        planner.defer_releases(&plan.releases);
        assert_eq!(planner.deferred_release_count(),1);
        assert_eq!(planner.take_deferred_releases(),plan.releases);
        assert_eq!(planner.deferred_release_count(),0);
        assert!(planner.take_deferred_releases().is_empty(),"repeated drain is idempotent");
        // Deferring does not clear cooldown/entry safety: same actor is not reissued.
        let mut next=input.clone();next.at=102;next.actors[0].authorized=known(true);
        let plan=planner.step(102,&next,&runtime());
        assert!(plan.proposals.is_empty());
        assert_eq!(planner.entry_count(),0);
    }
}
