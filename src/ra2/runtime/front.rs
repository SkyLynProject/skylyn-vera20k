//! Limited ground response: the objective is a rally area, never a kill claim.
pub mod rotation;
pub mod tactical;
pub mod intel;
pub mod crate_ops;
pub(super) mod engagement;
mod formation;
use super::w15::passes;
use super::w15_runtime::{DomainCollectOptions,DomainCollectResult,DomainCommitOutcome,DomainIntent};
use super::{HostSnapshot, Order, Report, Runtime};
use crate::core::*;
use crate::ra2::{
    CellKey,
    l0::{
        site_risk::cell_distance as dist,
        strategy_policy::{ARMY_TO_ATTACK, BASE_RAID_CELLS},
    },
};
use std::collections::{BTreeMap, BTreeSet};
type Point = (u16, u16);
#[derive(Clone)]
pub struct Unit {
    pub id: ActorId,
    pub ty: i64,
    pub xy: Point,
    pub idle: bool,
    pub firing: bool,
    pub target: Option<i64>,
    pub hp: u16,
    pub interruptible: bool,
    pub posts: Vec<rotation::Post>,
    pub cell: CellKey,
    pub native: Option<tactical::NativeIntent>,
    pub tactical: Option<tactical::Slice>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Contact {
    pub target: i64,
    /// Current visible type and absolute HP; zero is unknown (Copilot).
    pub ty: i64,
    pub hp: i64,
    pub cell: CellKey,
    pub xy: Point,
    pub building: bool,
}
/// Read-only organization summary, not a native task/effect receipt.
/// Scoped to the current Runtime; `started` identifies the original wave
/// together with its typed target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CohortStatus {
    pub target: (i64,i64),
    pub started: Tick,
    pub desired: usize,
    pub anchor: (u16,u16),
    pub deadline: Tick,
    pub members: Vec<ActorId>,
    pub confirmed_losses: usize,
    pub replacements: usize,
    pub assembling: bool,
}
/// Coverage of the current legal *visible* ground hazard review, not
/// weapon readiness, terrain visibility, authority, or proof of no hidden foes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SliceCoverage {
    CompleteEmpty,
    SampledComplete,
    SampledPartial,
    Unsampled,
    BudgetDeferred,
    PhaseDeferred,
    Unavailable,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActorSliceCoverage {
    pub ty: i64,
    pub origin: Option<CellKey>,
    pub state: SliceCoverage,
}
#[derive(Clone, Debug)]
pub struct FrontCoverage {
    pub observed_at: Tick,
    /// Expected actors (full identity, type and origin), including those not
    /// scheduled. Missing, stale or mismatched evidence remains Unknown.
    pub expected: BTreeMap<ActorId, ActorSliceCoverage>,
}
impl FrontCoverage {
    pub fn for_unit(&self, now: Tick, unit: &Unit) -> Option<SliceCoverage> {
        if self.observed_at != now { return None; }
        let entry = self.expected.get(&unit.id)?;
        (entry.ty == unit.ty && entry.origin == Some(unit.cell)).then_some(entry.state)
    }
}
pub struct Front {
    pub points: Vec<(CellKey, Point)>,
    pub units: Vec<Unit>,
    pub bases: Vec<Point>,
    pub contacts: Vec<Contact>,
    pub complete: bool,
    /// Positive current-sight reads of known coordinate objectives.
    pub scout_seen: Vec<CellKey>,
}
struct March {
    task: TaskId,
    ty: i64,
    goal: Contact,
}
#[derive(Default)]
pub(super) struct Director {

    scouts: BTreeMap<ActorId, (TaskId, Point)>,
    seen: BTreeMap<Point, Tick>,
    contacts_seen: BTreeMap<i64, Tick>,
    rotation: rotation::Rotation,
    active: BTreeMap<ActorId, March>,
    cooldown: BTreeMap<ActorId, Tick>,
    /// Tasks retired from Director observation during a collect frame; cancellation
    /// is deferred to the next respond pass so a same-frame W15 replace of the
    /// old task can still commit (critic W15-3 P2).
    stale_cancels: Vec<TaskId>,
    wave: Option<(Contact, BTreeSet<ActorId>, Tick)>,
    engagement: engagement::State,
    /// Crate assist state; pure planner only until Lead Order/host
    /// admission hook calls plan_crates and submits/rolls back actions.
    crate_assist: crate::core::CrateAssist,
    crate_tasks: crate::core::TaskLedger,
    /// AP-ADV-06 avoid_invulnerable_assault planner state (Host legal facts).
    invuln_avoid: intel::invuln_avoid::InvulnAvoidPlanner,
    /// Actors held (frame-stamped) because a dangerous avoid_invulnerable_assault
    /// actor exhausted the shared finite escape budget; ordinary orders are held.
    invuln_escape_hold: BTreeMap<ActorId, Tick>,
    /// F16-SCREEN persistent site screen duty planner state.
    screen_ops: intel::screen_ops::ScreenPlanner,
    /// Retired non-cancel avoid tasks kept under observation: (task, grace deadline).
    invuln_avoid_grace: BTreeMap<ActorId, (TaskId, Tick)>,
    #[cfg(test)]
    pub(super) front: Option<Front>,
}
#[cfg(test)]
impl Director {
    pub(super) fn with_test_lease_worker(&mut self, actor:ActorId, task:TaskId, rev:u64,sent:Tick,old_event:bool) {
        self.engagement.with_test_lease_worker(actor,task,rev,sent,old_event);
    }
}
impl Unit {
    fn proposal(&self, goal: Contact) -> Order {
        if self.target == Some(goal.target) {
            Order::Attack { ty: self.ty, goal }
        } else {
            Order::Advance { ty: self.ty, goal }
        }
    }
}
impl Front {
    fn local(&self, c: Contact) -> bool {
        self.bases.iter().any(|&b| dist(b, c.xy) <= BASE_RAID_CELLS)
    }
}
struct ScoutIntent{actor:ActorId,ty:i64,xy:Point}
impl DomainIntent for ScoutIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                rt.director.scouts.insert(self.actor,(*task,self.xy));
            }
            DomainCommitOutcome::Dropped{..}=>{}
            _=>{rt.director.seen.insert(self.xy,f.now.saturating_add(300));}
        }
        let _=(self.ty,);
    }
}
struct MarchIntent{actor:ActorId,ty:i64,goal:Contact,new_wave:Option<(Contact,BTreeSet<ActorId>,Tick)>}
impl DomainIntent for MarchIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                // Only a committed submission mutates wave membership/state.
                if let Some(wave)=self.new_wave.clone(){rt.director.wave=Some(wave);}
                if let Some((_,members,_))=&mut rt.director.wave{members.remove(&self.actor);}
                rt.director.active.insert(self.actor,March{task:*task,ty:self.ty,goal:self.goal});
            }
            DomainCommitOutcome::Dropped{..}=>{} // no staged owner mutation
            _=>{if f.autonomous{rt.director.cooldown.insert(self.actor,f.now.saturating_add(90));}}
        }
    }
}
enum ResponsePlan{
    Scout{actor:ActorId,ty:i64,xy:Point,spec:TaskSpec<Order>},
    March{actor:ActorId,ty:i64,goal:Contact,spec:TaskSpec<Order>,new_wave:Option<(Contact,BTreeSet<ActorId>,Tick)>},
}
impl Runtime {
    /// Compact diagnostic for why a non-autonomous Front tick emits no
    /// Advance/Attack: bases/contacts/local-raid/ready-unit counts and owner
    /// gating state. No large Debug formatting.
    pub fn debug_front_diag(&self, f: &HostSnapshot) -> String {
        let Some(front) = f.front.as_ref() else {
            return "front=0".to_owned();
        };
        let d = &self.director;
        let mut free = 0usize;
        let mut idle = 0usize;
        let mut hp_ok = 0usize;
        let mut auth_ok = 0usize;
        let mut not_firing = 0usize;
        for u in &front.units {
            let session = u.id.session == self.session;
            let is_idle = u.idle;
            let is_hp = u.hp > 600;
            let is_auth = f.auth.permits(u.id, Domain::Forces);
            let not_fire = !u.firing;
            if is_idle { idle += 1; }
            if is_hp { hp_ok += 1; }
            if is_auth { auth_ok += 1; }
            if not_fire { not_firing += 1; }
            if session && is_idle && not_fire && is_hp && is_auth
                && !d.rotation.resting(u.id)
                && !d.scouts.contains_key(&u.id)
                && !d.active.contains_key(&u.id)
                && !d.cooldown.contains_key(&u.id)
            { free += 1; }
        }
        let local = front.contacts.iter().filter(|c| front.local(**c)).count();
        format!("front=1 bases={} complete={} contacts={} local={} units={} free={} idle={} hp_ok={} auth={} not_firing={} wave={} active={} scouts={} cooldown={} stale={}",
            front.bases.len(), front.complete as u8, front.contacts.len(), local,
            front.units.len(), free, idle, hp_ok, auth_ok, not_firing,
            d.wave.as_ref().is_some_and(|(_,m,e)| f.now < *e && !m.is_empty()) as u8,
            d.active.len(), d.scouts.len(), d.cooldown.len(), d.stale_cancels.len())
    }
    pub(super) fn respond(
        &mut self,
        f: &HostSnapshot,
        front: &Front,
        available: bool,
        sink: &mut impl CommandSink<Order>,
    ) -> Report {
        // Drain deferred stale-task cancels from the previous frame before any
        // earlier pass can stage a replace of the same old task this frame.
        let stale=std::mem::take(&mut self.director.stale_cancels);
        for task in stale{
            if self.l2.task(task).is_some_and(|t|t.state.active()){self.l2.cancel(task);}
        }
        if f.autonomous {
            return self.respond_bot(f, front, available, sink);
        }
        let now = f.now;
        let outcome = self.rotate(f, front, available, sink);
        // Observation/reconciliation above stays; the candidate submission below
        // is W15 collect-only: no L2 assign, no sink call, and no active/wave
        // owner mutation until the unified commit callback runs exactly once.
        let plan = {
            let d = &mut self.director;
            d.scouts.retain(|&id, (task, point)| {
                let Some(unit) = front
                    .units
                    .iter()
                    .find(|u| u.id == id && f.auth.permits(id, Domain::Forces))
                else {
                    self.l2.cancel(*task);
                    return false;
                };
                let left = dist(unit.xy, *point);
                self.l2.observe(
                    *task,
                    if left <= 4 {
                        Evidence::Satisfied
                    } else {
                        Evidence::Remaining(left as u64)
                    },
                    now,
                );
                let live = self.l2.task(*task).is_some_and(|t| t.state.active());
                if !live {
                    self.l2.cancel(*task);
                    d.seen.insert(*point, now.saturating_add(1800));
                }
                live
            });
            d.contacts_seen
                .retain(|_, at| now.saturating_sub(*at) < 180);
            for contact in &front.contacts {
                d.contacts_seen.insert(contact.target, now);
            }
            d.cooldown.retain(|_, until| now < *until);
            d.active.retain(|&id, m| {
                let Some(unit) = front.units.iter().find(|u| u.id == id && u.ty == m.ty) else {
                    d.stale_cancels.push(m.task);
                    return false;
                };
                let target = front.contacts.iter().find(|c| c.target == m.goal.target);
                let recent = d.contacts_seen.contains_key(&m.goal.target);
                if !f.auth.permits(id, Domain::Forces)
                    || target.is_some_and(|c| dist(c.xy, m.goal.xy) > 6)
                    || (target.is_none() && !recent)
                {
                    d.stale_cancels.push(m.task);
                    d.cooldown.insert(id, now.saturating_add(60));
                    return false;
                }
                if target.is_none() {
                    self.l2.observe(m.task, Evidence::Unknown, now);
                    return self.l2.task(m.task).is_some_and(|t| t.state.active());
                }
                let distance = dist(unit.xy, m.goal.xy);
                self.l2.observe(
                    m.task,
                    if distance <= 2 {
                        Evidence::Satisfied
                    } else {
                        Evidence::Remaining(distance as u64)
                    },
                    now,
                );
                let live = self.l2.task(m.task).is_some_and(|t| t.state.active());
                if !live {
                    d.cooldown.insert(id, now.saturating_add(180));
                }
                live
            });
            if outcome != Report::Waiting { return outcome; }
            if !available || front.bases.is_empty() {
                return Report::Waiting;
            }
            let ready = |u: &&Unit| {
                u.id.session == self.session
                    && u.idle
                    && !u.firing
                    && u.hp > 600
                    && !d.rotation.resting(u.id)
                    && f.auth.permits(u.id, Domain::Forces)
                    && !d.scouts.contains_key(&u.id)
                    && !d.active.contains_key(&u.id)
                    && !d.cooldown.contains_key(&u.id)
            };
            let mut free: Vec<_> = front.units.iter().filter(ready).collect();
            let Some(first) = free.first() else {
                return Report::Waiting;
            };
            let scout_unit=(*first).clone();
            let first_xy=scout_unit.xy;
            let raid = front
                .contacts
                .iter()
                .filter(|&&c| front.local(c))
                .min_by_key(|c| (front.bases.iter().map(|&b| dist(b, c.xy)).min(), c.target))
                .copied();
            (if f.autonomous
                && raid.is_none()
                && !front.contacts.iter().any(|c| c.building)
                && !self.strategy.protecting_base()
                && free.len() >= 6
                && d.scouts.len() < 2
                && crate::ra2::l0::recon_policy::spare_search_slots(free.len(), d.scouts.len(), false)
                    > 0
            {
                let scout = scout_unit;
                if let Some(&(cell, xy)) = front
                    .points
                    .iter()
                    .filter(|(_, xy)| {
                        front.bases.iter().all(|b| dist(*b, *xy) > 24)
                            && !d.scouts.values().any(|(_, p)| p == xy)
                            && d.seen.get(xy).is_none_or(|t| now >= *t)
                    })
                    .min_by_key(|(_, p)| (dist(scout.xy, *p), *p))
                {
                    let action = Order::Scout { ty: scout.ty, cell };
                    let spec = TaskSpec {
                        actor: scout.id,
                        domain: Domain::Forces,
                        goal: action,
                        claims: vec![Resource::Shared(format!("scout:{}", cell.0))],
                        deadline: now.saturating_add(1800),
                        no_progress_limit: 300,
                    };
                    Some(ResponsePlan::Scout{actor:scout.id,ty:scout.ty,xy,spec})
                } else { None }
            } else { None })
            .or_else(|| {
                // March plan (existing wave or locally created wave; wave state
                // is inserted in the intent callback only, never in collect).
                let mut new_wave: Option<(Contact,BTreeSet<ActorId>,Tick)> = None;
                if let Some(local) = raid {
                    d.wave = None;
                    if d.active.values().filter(|m| m.goal.target == local.target).count() >= 3 {
                        return None;
                    }
                    free.retain(|u| dist(u.xy, local.xy) <= BASE_RAID_CELLS * 2);
                    // Use local directly; no wave state needed for raid target.
                    let _ = local;
                    let goal = local;
                    let u = free.into_iter().filter(|u| dist(u.xy, goal.xy) > 2)
                        .min_by_key(|u| (dist(u.xy, goal.xy), u.id))?;
                    let action = u.proposal(goal);
                    let spec = TaskSpec{actor:u.id,domain:Domain::Forces,goal:action,claims:vec![],
                        deadline:now.saturating_add(900),no_progress_limit:180};
                    return Some(ResponsePlan::March{actor:u.id,ty:u.ty,goal,spec,new_wave:None});
                }
                if d.wave.as_ref().is_some_and(|(g, _, end)| now >= *end || !front.contacts.contains(g)) {
                    d.wave = None;
                }
                if d.wave.is_none() && free.len() >= ARMY_TO_ATTACK {
                    let Some(&goal) = front.contacts.iter().filter(|c| c.building)
                        .min_by_key(|c| (dist(c.xy, first_xy), c.target)) else { return None; };
                    let members: BTreeSet<ActorId> = free.iter().take(ARMY_TO_ATTACK).map(|u| u.id).collect();
                    new_wave = Some((goal,members,now.saturating_add(450)));
                }
                let (goal, members) = match d.wave.as_ref().or(new_wave.as_ref()) {
                    Some((g,m,_)) => (*g,m),
                    None => return None,
                };
                free.retain(|u| members.contains(&u.id));
                let u = free.into_iter().filter(|u| dist(u.xy, goal.xy) > 2)
                    .min_by_key(|u| (dist(u.xy, goal.xy), u.id))?;
                let action = u.proposal(goal);
                let spec = TaskSpec{actor:u.id,domain:Domain::Forces,goal:action,claims:vec![],
                    deadline:now.saturating_add(900),no_progress_limit:180};
                if let Some((_,m,_))=&mut new_wave { m.remove(&u.id); }
                Some(ResponsePlan::March{actor:u.id,ty:u.ty,goal,spec,new_wave})
            })
        };
        let Some(plan) = plan else { return Report::Waiting; };
        match plan {
            ResponsePlan::Scout{actor,ty,xy,spec} => {
                match self.w15_collect_new_task(f,passes::FRONT_RESPOND,spec,&BTreeSet::new(),
                    DomainCollectOptions::default(),Box::new(ScoutIntent{actor,ty,xy})){
                    DomainCollectResult::Collected(_) => Report::Waiting,
                    DomainCollectResult::Deferred|DomainCollectResult::Rejected => Report::Waiting,
                }
            }
            ResponsePlan::March{actor,ty,goal,spec,new_wave} => {
                match self.w15_collect_new_task(f,passes::FRONT_RESPOND,spec,&BTreeSet::new(),
                    DomainCollectOptions::default(),Box::new(MarchIntent{actor,ty,goal,new_wave})){
                    DomainCollectResult::Collected(_) => Report::Waiting,
                    // Deferred means the logical intent was staged/queued for a
                    // later frame, not a native refusal; only Rejected stops a
                    // non-autonomous delegated run.
                    DomainCollectResult::Deferred => Report::Waiting,
                    DomainCollectResult::Rejected =>
                        if f.autonomous { Report::Waiting } else { Report::Stopped("advance refused") },
                }
            }
        }
    }
}

const INVULN_AVOID_OBSERVE_GRACE: Tick = intel::invuln_avoid::AVOID_TERM_TICKS;

struct InvulnAvoidIntent {
    actor: ActorId,
}
impl DomainIntent for InvulnAvoidIntent {
    fn on_domain_outcome(&mut self, rt: &mut Runtime, f: &HostSnapshot, outcome: &DomainCommitOutcome) {
        use intel::invuln_avoid::InvulnAvoidDecision;
        match outcome {
            DomainCommitOutcome::Submitted { task, .. } => {
                // Late receipts for a released/retired or already-replaced task
                // must never adopt a newer Pending proposal or revive an old one.
                let Some((destination, _)) = rt.director.invuln_avoid.pending(self.actor) else { return; };
                if rt.director.invuln_avoid.pending_replace(self.actor) == Some(*task) { return; }
                let valid = rt.l2.task(*task).is_some_and(|t| {
                    t.state.active() && t.spec.actor == self.actor && t.spec.domain == Domain::Forces
                        && matches!(&t.spec.goal, Order::FallBack { post, .. } if post.xy == destination)
                });
                if !valid { return; }
                rt.director.invuln_avoid_grace.remove(&self.actor);
                rt.director.engagement.special.note_shared_attempt(self.actor, f.now, true);
                rt.director.invuln_avoid.on_outcome(self.actor, f.now, InvulnAvoidDecision::Submitted(*task));
            }
            DomainCommitOutcome::Dropped { .. } => {
                if rt.director.invuln_avoid.pending(self.actor).is_none() { return; }
                rt.director.invuln_avoid.on_outcome(self.actor, f.now, InvulnAvoidDecision::Dropped);
            }
            _ => {
                if rt.director.invuln_avoid.pending(self.actor).is_none() { return; }
                rt.director.engagement.special.note_shared_attempt(self.actor, f.now, false);
                rt.director.invuln_avoid.on_outcome(self.actor, f.now, InvulnAvoidDecision::Failed);
            }
        }
    }
}
impl Runtime {
    /// Unified own-census presence for the shared escape budget: both tactical
    /// and invuln-avoid passes use this same set. Missing from own census or
    /// type/incarnation rebind clears budget; temporary front/avoid omissions
    /// and authority loss keep attempts/cooldown/window history.
    pub(in crate::ra2::runtime) fn sync_escape_presence(&mut self, f: &HostSnapshot) {
        let present: BTreeMap<ActorId, i64> = f.own_types.iter().copied().collect();
        let ids: BTreeSet<ActorId> = present.keys().copied().collect();
        self.director.engagement.special.retain(&ids);
        for (id, ty) in present {
            self.director.engagement.special.sync_actor(id, ty);
        }
    }
    fn invuln_avoid_task_destination(&self, actor: ActorId, task: TaskId) -> Option<Point> {
        let t = self.l2.task(task)?;
        if !t.state.active() || t.spec.actor != actor || t.spec.domain != Domain::Forces {
            return None;
        }
        match &t.spec.goal {
            Order::FallBack { post, .. } => Some(post.xy),
            _ => None,
        }
    }

    fn clear_invuln_avoid_retired(&mut self, actor: ActorId, task: TaskId) {
        self.director.invuln_avoid.forget_last_task(actor, task);
        if self.director.invuln_avoid_grace.get(&actor).is_some_and(|(t, _)| *t == task) {
            self.director.invuln_avoid_grace.remove(&actor);
        }
    }

    /// Keep a retired non-cancel avoid task under observation. Arrival is
    /// observed as Satisfied; otherwise Remaining keeps L2 engaged. A bounded
    /// grace cancels a stalled/never-completing FallBack so it cannot hold the
    /// actor until the 360-tick task deadline. A foreign holder is never touched.
    fn settle_invuln_avoid_retired(
        &mut self, actor: ActorId, task: TaskId, now: Tick,
        cells: &BTreeMap<ActorId, Point>,
    ) {
        let Some(destination) = self.invuln_avoid_task_destination(actor, task) else {
            self.clear_invuln_avoid_retired(actor, task);
            return;
        };
        if self.l2.holder(&Resource::Actor(actor)) != Some(task) {
            self.clear_invuln_avoid_retired(actor, task);
            return;
        }
        if let Some(cell) = cells.get(&actor).copied() {
            if cell == destination {
                self.l2.observe(task, Evidence::Satisfied, now);
                if self.invuln_avoid_task_destination(actor, task).is_none() {
                    self.clear_invuln_avoid_retired(actor, task);
                    return;
                }
            } else {
                let dx = i64::from(cell.0) - i64::from(destination.0);
                let dy = i64::from(cell.1) - i64::from(destination.1);
                let left = dx.abs().max(dy.abs()) as u64;
                self.l2.observe(task, Evidence::Remaining(left), now);
                if self.invuln_avoid_task_destination(actor, task).is_none() {
                    self.clear_invuln_avoid_retired(actor, task);
                    return;
                }
            }
        }
        let grace_until = match self.director.invuln_avoid_grace.get(&actor).copied() {
            Some((t, until)) if t == task => until,
            _ => {
                let until = now.saturating_add(INVULN_AVOID_OBSERVE_GRACE);
                self.director.invuln_avoid_grace.insert(actor, (task, until));
                until
            }
        };
        if now >= grace_until {
            if self.invuln_avoid_task_destination(actor, task).is_some()
                && self.l2.holder(&Resource::Actor(actor)) == Some(task) {
                self.l2.cancel(task);
            }
            self.clear_invuln_avoid_retired(actor, task);
        }
    }

    /// AP-ADV-06 early safety prepass: consume Host legal invuln_avoid input,
    /// settle expired/arrived/cancel releases and collect bounded FallBack
    /// proposals through W15 safety collect. No submit_order/l2.assign here;
    /// unified commit invokes InvulnAvoidIntent exactly once per collected ask.
    pub(in crate::ra2::runtime) fn start_safety_invuln_avoid(
        &mut self, f: &HostSnapshot, _sink: &mut impl CommandSink<Order>,
    ) -> Report {
        if !f.autonomous || f.stamp.tick != f.now || f.own_pages == 0 { return Report::Waiting; }
        let Some(input) = f.aux_production.invuln_avoid.as_ref() else { return Report::Waiting; };
        if input.at != f.now || !input.coverage_complete { return Report::Waiting; }
        let cells: BTreeMap<ActorId, Point> = input.units.iter()
            .map(|u| (u.actor, u.cell)).collect();
        // Shared finite escape budget: unify presence on the own census so
        // temporary front/avoid subset absence or authority revocation does not
        // reset the same ActorId/type MAX2 budget (type/incarnation reuse still
        // resets via sync_actor). Then block new avoid proposals when exhausted.
        self.sync_escape_presence(f);
        self.director.invuln_escape_hold.retain(|_,tick| *tick==f.now);
        let mut blocked:BTreeSet<ActorId>=BTreeSet::new();
        for unit in &input.units {
            if !self.director.engagement.special.escape_budget_ready(unit.actor,f.now)
                && intel::invuln_avoid::avoid_danger_for(input,unit) {
                blocked.insert(unit.actor);
                self.director.invuln_escape_hold.insert(unit.actor,f.now);
            }
        }
        let plan = self.director.invuln_avoid.step_blocked(f.now, input, &blocked);
        for release in &plan.releases {
            let Some(task) = release.task else { continue; };
            let active = self.invuln_avoid_task_destination(release.actor, task).is_some();
            if release.cancel {
                if active { self.l2.cancel(task); }
                self.clear_invuln_avoid_retired(release.actor, task);
                continue;
            }
            match release.reason {
                intel::invuln_avoid::InvulnAvoidReleaseReason::Arrived => {
                    if active {
                        self.l2.observe(task, Evidence::Satisfied, f.now);
                        if self.invuln_avoid_task_destination(release.actor, task).is_none() {
                            self.clear_invuln_avoid_retired(release.actor, task);
                        }
                    } else {
                        self.clear_invuln_avoid_retired(release.actor, task);
                    }
                }
                intel::invuln_avoid::InvulnAvoidReleaseReason::Expired => {
                    // Never cancel an executing FallBack here; retain it for
                    // observation/replacement. Terminal/missing entries clear.
                    if !active { self.clear_invuln_avoid_retired(release.actor, task); }
                }
                _ => {
                    if !active { self.clear_invuln_avoid_retired(release.actor, task); }
                }
            }
        }
        for proposal in plan.proposals {
            let post = rotation::Post { cell: proposal.cell, xy: proposal.destination };
            let action = Order::FallBack { ty: proposal.ty, post };
            let mut replace = BTreeSet::new();
            if let Some(old) = proposal.replace {
                if self.invuln_avoid_task_destination(proposal.actor, old).is_some()
                    && self.l2.holder(&Resource::Actor(proposal.actor)) == Some(old) {
                    replace.insert(old);
                }
            }
            let spec = TaskSpec {
                actor: proposal.actor, domain: Domain::Forces, goal: action, claims: vec![],
                deadline: f.now.saturating_add(360), no_progress_limit: 120,
            };
            let result = self.w15_collect_safety_new(
                f, passes::SAFETY_FALLBACK, spec, &replace,
                DomainCollectOptions::default(),
                Box::new(InvulnAvoidIntent { actor: proposal.actor }),
            );
            if matches!(result, DomainCollectResult::Rejected) {
                self.director.invuln_avoid.on_dropped(proposal.actor);
            }
        }
        // Settle retained last_tasks (post-drop/expiry/arrival leftovers) only
        // when no current Pending/Active entry owns the actor.
        for (actor, task) in self.director.invuln_avoid.last_tasks() {
            if self.director.invuln_avoid.active(actor).is_some()
                || self.director.invuln_avoid.pending(actor).is_some() {
                continue;
            }
            self.settle_invuln_avoid_retired(actor, task, f.now, &cells);
        }
        Report::Waiting
    }
}

#[cfg(test)]
mod invuln_avoid_front_tests {
    use super::*;
    use crate::ra2::runtime::front::intel::invuln_avoid::{
        InvulnAvoidEnemy, InvulnAvoidInput, InvulnAvoidUnit,
    };
    use crate::ra2::runtime::{aux_production::Frame as AuxFrame, AuxiliaryLines, Line};
    fn aid(n: i64) -> ActorId { ActorId { session: 1, native: n, incarnation: 1 } }
    fn input(now: u64, authorized: Fact<bool>) -> InvulnAvoidInput {
        let actor = aid(20);
        InvulnAvoidInput {
            at: now, base: None,
            units: vec![InvulnAvoidUnit { actor, ty: 70, cell: (10, 10),
                controllable: Fact::Known(true), combat: Fact::Known(true),
                in_service: Fact::Known(false), ordered_this_frame: Fact::Known(false),
                committed_garrison: Fact::Known(false), authorized, fragile: Fact::Known(true) }],
            enemies: vec![InvulnAvoidEnemy { handle: 90, ty: 900, cell: (12, 10),
                visible: Fact::Known(true), hostile: Fact::Known(true),
                building: Fact::Known(false), invulnerable: Fact::Known(true) }],
            ground_maps: BTreeMap::new(),
            reach: BTreeMap::from([((actor, (30, 10)), Fact::Known(true))]),
            unsafe_post: BTreeMap::from([((actor, (30, 10)), Fact::Known(false))]),
            cells: BTreeMap::from([((30, 10), CellKey(777))]),
            coverage_complete: true,
        }
    }
    fn host(now: u64, input: InvulnAvoidInput) -> HostSnapshot {
        let own_types = vec![(aid(20), 70)];
        let auth = Authority { epoch: 1, allowed: own_types.iter()
            .map(|(a, _)| (*a, Domain::Forces)).collect() };
        let aux = AuxFrame { invuln_avoid: Some(input), ..Default::default() };
        HostSnapshot { native_production: None,
            stamp: snapshot::SnapshotStamp { tick: now, revision: now, host_generation: Fact::Unknown },
            own_handles: vec![20], own_pages: 1, own_types,
            auxiliary: AuxiliaryLines::default(), native_land: None, defense: Default::default(),
            aux_production: aux, autonomous: true, power: Some(100), now, auth,
            assets: vec![], offers: vec![], cash: 0, line: Line::Empty, site: None,
            district: None, front: None }
    }
    #[derive(Default)] struct Sink(Vec<Order>);
    impl CommandSink<Order> for Sink {
        fn submit(&mut self, _: ActorId, order: &Order) -> bool { self.0.push(*order); true }
    }
    struct RejectSink(Vec<Order>);
    impl CommandSink<Order> for RejectSink {
        fn submit(&mut self, _: ActorId, order: &Order) -> bool { self.0.push(*order); false }
    }
    #[test]
    fn invuln_avoid_collect_commit_is_side_effect_free_until_one_callback(){
        let f = host(1, input(1, Fact::Known(true)));
        let mut r = Runtime::new(1, 1, 1); let mut sink = Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f, &mut sink), Report::Waiting);
        assert!(sink.0.is_empty(), "collect must not call sink");
        assert!(r.l2.active_ids().is_empty(), "collect must not assign an L2 task");
        assert!(r.l2.holder(&Resource::Actor(aid(20))).is_none());
        assert_eq!(r.director.invuln_avoid.pending(aid(20)), Some(((30, 10), 90)));
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.0.len(), 1);
        assert!(matches!(sink.0[0], Order::FallBack { ty: 70, post }
            if post == rotation::Post { cell: CellKey(777), xy: (30, 10) }));
        let task = r.l2.holder(&Resource::Actor(aid(20))).expect("committed task");
        assert_eq!(r.director.invuln_avoid.active(aid(20)), Some(((30, 10), task)));
        assert!(r.director.invuln_avoid.pending(aid(20)).is_none());
        // Same frame/status active task blocks duplicate proposal/collection.
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f, &mut sink), Report::Waiting);
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Waiting);
        assert_eq!(sink.0.len(), 1);
    }
    #[test]
    fn invuln_avoid_failed_commit_sets_refused_cooldown_and_no_task(){
        let f = host(1, input(1, Fact::Known(true)));
        let mut r = Runtime::new(1, 1, 1); let mut reject = RejectSink(Vec::new());
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f, &mut reject), Report::Waiting);
        assert!(reject.0.is_empty());
        assert_eq!(r.w15_commit_main(&f, &mut reject), Report::Waiting);
        assert_eq!(reject.0.len(), 1);
        assert!(r.l2.holder(&Resource::Actor(aid(20))).is_none());
        assert!(r.director.invuln_avoid.pending(aid(20)).is_none());
        assert_eq!(r.director.invuln_avoid.cooldown_until(aid(20)), Some(31));
        // Still cooling at tick 30: no duplicate collect, sink/task untouched.
        let f2 = host(30, input(30, Fact::Known(true)));
        assert!(r.w15_begin_frame(&f2).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f2, &mut reject), Report::Waiting);
        assert_eq!(r.w15_commit_main(&f2, &mut reject), Report::Waiting);
        assert_eq!(reject.0.len(), 1, "cooldown blocks immediate duplicate");
        // Shared MAX2/90/150 budget: a failed escape enters the 150-tick
        // cooldown, so tick 100 is held (no FallBack/ordinary feed).
        let f3 = host(100, input(100, Fact::Known(true)));
        let mut held = Sink::default();
        assert!(r.w15_begin_frame(&f3).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f3, &mut held), Report::Waiting);
        assert_eq!(r.w15_commit_main(&f3, &mut held), Report::Waiting);
        assert!(held.0.is_empty(), "shared cooldown holds failed escape");
        assert_eq!(r.director.invuln_escape_hold.get(&aid(20)), Some(&100));
        assert_eq!(r.director.engagement.special.attempts(aid(20)), 1);
        // After cooldown + W15 fail-hold, the second shared attempt may submit.
        let f4 = host(151, input(151, Fact::Known(true)));
        let mut sink = Sink::default();
        assert!(r.w15_begin_frame(&f4).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f4, &mut sink), Report::Waiting);
        assert_eq!(r.w15_commit_main(&f4, &mut sink), Report::Submitted);
        assert_eq!(sink.0.len(), 1);
        assert_eq!(r.director.engagement.special.attempts(aid(20)), 2);
        assert!(r.l2.holder(&Resource::Actor(aid(20))).is_some());
    }
    #[test]
    fn invuln_avoid_expired_task_is_replaced_atomically_and_revocation_cancels(){
        let f1 = host(1, input(1, Fact::Known(true)));
        let mut r = Runtime::new(1, 1, 1); let mut sink = Sink::default();
        assert!(r.w15_begin_frame(&f1).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f1, &mut sink), Report::Waiting);
        assert_eq!(r.w15_commit_main(&f1, &mut sink), Report::Submitted);
        let old = r.l2.holder(&Resource::Actor(aid(20))).expect("old avoid task");
        // Term expires at tick 31, but the shared 150-tick cooldown blocks a
        // fresh escape: the old task is observed (not replaced) and actor held.
        let f2 = host(31, input(31, Fact::Known(true)));
        assert!(r.w15_begin_frame(&f2).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f2, &mut sink), Report::Waiting);
        assert_eq!(sink.0.len(), 1, "shared cooldown emits no replacement");
        assert_eq!(r.l2.holder(&Resource::Actor(aid(20))), Some(old), "old task stays active under observation");
        assert!(r.director.invuln_avoid.pending(aid(20)).is_none());
        assert_eq!(r.director.invuln_escape_hold.get(&aid(20)), Some(&31));
        assert_eq!(r.w15_commit_main(&f2, &mut sink), Report::Waiting);
        assert_eq!(
            r.director.invuln_avoid.last_tasks(),
            vec![(aid(20), old)]
        );
        // After shared cooldown tick 151, a fresh proposal atomically replaces
        // the still-active old task.
        let f2b = host(151, input(151, Fact::Known(true)));
        assert!(r.w15_begin_frame(&f2b).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f2b, &mut sink), Report::Waiting);
        assert_eq!(sink.0.len(), 1, "collect replacement leaves sink untouched");
        assert_eq!(r.l2.holder(&Resource::Actor(aid(20))), Some(old), "old task stays active until commit");
        assert!(r.director.invuln_avoid.pending(aid(20)).is_some());
        assert_eq!(r.w15_commit_main(&f2b, &mut sink), Report::Submitted);
        assert_eq!(sink.0.len(), 2);
        let new = r.l2.holder(&Resource::Actor(aid(20))).expect("new avoid task");
        assert_ne!(new, old);
        assert!(r.l2.task(old).is_some_and(|t| t.state == crate::core::TaskState::Cancelled));
        assert_eq!(r.director.invuln_avoid.active(aid(20)), Some(((30, 10), new)));
        assert_eq!(r.director.engagement.special.attempts(aid(20)), 2);
        // Authority revocation releases and cancels the still-active avoid task.
        let f3 = host(152, input(152, Fact::Known(false)));
        let mut sink2 = Sink::default();
        assert!(r.w15_begin_frame(&f3).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f3, &mut sink2), Report::Waiting);
        assert!(sink2.0.is_empty());
        assert!(r.l2.holder(&Resource::Actor(aid(20))).is_none(), "revoked avoid task cancelled");
        assert!(r.director.invuln_avoid.active(aid(20)).is_none());
        assert_eq!(r.w15_commit_main(&f3, &mut sink2), Report::Waiting);
    }
    #[test]
    fn invuln_avoid_arrived_task_is_satisfied_and_late_receipt_ignored(){
        let f1 = host(1, input(1, Fact::Known(true)));
        let mut r = Runtime::new(1, 1, 1); let mut sink = Sink::default();
        assert!(r.w15_begin_frame(&f1).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f1, &mut sink), Report::Waiting);
        assert_eq!(r.w15_commit_main(&f1, &mut sink), Report::Submitted);
        let old = r.l2.holder(&Resource::Actor(aid(20))).expect("old avoid task");
        assert_eq!(sink.0.len(), 1);
        // Unit reaches the FallBack destination; planner releases Arrived and
        // the old task is observed Satisfied rather than left to its deadline.
        let mut moved = input(2, Fact::Known(true));
        moved.units[0].cell = (30, 10); moved.enemies.clear();
        let f2 = host(2, moved);
        assert!(r.w15_begin_frame(&f2).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f2, &mut sink), Report::Waiting);
        assert!(r.l2.task(old).is_some_and(|t| t.state == crate::core::TaskState::Satisfied));
        assert!(r.l2.holder(&Resource::Actor(aid(20))).is_none(), "arrived old task released");
        assert!(r.director.invuln_avoid.active(aid(20)).is_none());
        assert!(r.director.invuln_avoid.pending(aid(20)).is_none());
        assert!(r.director.invuln_avoid.last_tasks().is_empty());
        assert!(r.director.invuln_avoid_grace.is_empty());
        assert_eq!(r.w15_commit_main(&f2, &mut sink), Report::Waiting);
        assert_eq!(sink.0.len(), 1, "no duplicate FallBack after arrival");
        // A late receipt for the satisfied old task cannot revive or replace it.
        let mut late = InvulnAvoidIntent { actor: aid(20) };
        late.on_domain_outcome(&mut r, &f2, &DomainCommitOutcome::Submitted {
            task: old, revision: 1, ticket: None });
        assert!(r.director.invuln_avoid.active(aid(20)).is_none());
        assert!(r.director.invuln_avoid.pending(aid(20)).is_none());
        assert!(r.l2.holder(&Resource::Actor(aid(20))).is_none());
        late.on_domain_outcome(&mut r, &f2, &DomainCommitOutcome::Failed {
            reason: "late old receipt".into() });
        assert_eq!(r.director.invuln_avoid.cooldown_until(aid(20)), None);
        assert_eq!(sink.0.len(), 1);
    }
    #[test]
    fn invuln_avoid_expired_task_tracks_observation_until_arrival(){
        let f1 = host(1, input(1, Fact::Known(true)));
        let mut r = Runtime::new(1, 1, 1); let mut sink = Sink::default();
        assert!(r.w15_begin_frame(&f1).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f1, &mut sink), Report::Waiting);
        assert_eq!(r.w15_commit_main(&f1, &mut sink), Report::Submitted);
        let old = r.l2.holder(&Resource::Actor(aid(20))).expect("old avoid task");
        // At term expiry without a replacement threat, do not cancel the
        // executing FallBack early: retain and observe it under a bounded grace.
        let mut idle = input(31, Fact::Known(true)); idle.enemies.clear();
        let f2 = host(31, idle);
        assert!(r.w15_begin_frame(&f2).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f2, &mut sink), Report::Waiting);
        assert_eq!(r.l2.holder(&Resource::Actor(aid(20))), Some(old));
        assert!(r.l2.task(old).is_some_and(|t| t.state.active()));
        assert!(r.director.invuln_avoid.active(aid(20)).is_none());
        assert_eq!(r.director.invuln_avoid.last_tasks(), vec![(aid(20), old)]);
        assert_eq!(r.director.invuln_avoid_grace.get(&aid(20)), Some(&(old, 61)));
        assert_eq!(r.w15_commit_main(&f2, &mut sink), Report::Waiting);
        assert_eq!(sink.0.len(), 1);
        // Still executing on the next observed tick: tracked, not duplicated.
        let mut idle40 = input(40, Fact::Known(true)); idle40.enemies.clear();
        let f3 = host(40, idle40);
        assert!(r.w15_begin_frame(&f3).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f3, &mut sink), Report::Waiting);
        assert_eq!(r.l2.holder(&Resource::Actor(aid(20))), Some(old));
        assert!(r.l2.task(old).is_some_and(|t| t.state.active()));
        assert_eq!(sink.0.len(), 1);
        assert_eq!(r.w15_commit_main(&f3, &mut sink), Report::Waiting);
        // Arrival observation completes and releases the old task without cancel.
        let mut moved = input(41, Fact::Known(true)); moved.enemies.clear();
        moved.units[0].cell = (30, 10);
        let f4 = host(41, moved);
        assert!(r.w15_begin_frame(&f4).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f4, &mut sink), Report::Waiting);
        assert!(r.l2.task(old).is_some_and(|t| t.state == crate::core::TaskState::Satisfied));
        assert!(r.l2.holder(&Resource::Actor(aid(20))).is_none());
        assert!(r.director.invuln_avoid.last_tasks().is_empty());
        assert!(r.director.invuln_avoid_grace.is_empty());
        assert_eq!(r.w15_commit_main(&f4, &mut sink), Report::Waiting);
        assert_eq!(sink.0.len(), 1);
    }
    #[test]
    fn invuln_avoid_expired_stalled_task_is_cancelled_at_bounded_grace(){
        let f1 = host(1, input(1, Fact::Known(true)));
        let mut r = Runtime::new(1, 1, 1); let mut sink = Sink::default();
        assert!(r.w15_begin_frame(&f1).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f1, &mut sink), Report::Waiting);
        assert_eq!(r.w15_commit_main(&f1, &mut sink), Report::Submitted);
        let old = r.l2.holder(&Resource::Actor(aid(20))).expect("old avoid task");
        let mut idle31 = input(31, Fact::Known(true)); idle31.enemies.clear();
        let f2 = host(31, idle31);
        assert!(r.w15_begin_frame(&f2).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f2, &mut sink), Report::Waiting);
        assert_eq!(r.w15_commit_main(&f2, &mut sink), Report::Waiting);
        assert_eq!(r.l2.holder(&Resource::Actor(aid(20))), Some(old));
        // Last tick before grace expiry: still observed, not prematurely cancelled.
        let mut idle60 = input(60, Fact::Known(true)); idle60.enemies.clear();
        let f3 = host(60, idle60);
        assert!(r.w15_begin_frame(&f3).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f3, &mut sink), Report::Waiting);
        assert_eq!(r.l2.holder(&Resource::Actor(aid(20))), Some(old));
        assert!(r.l2.task(old).is_some_and(|t| t.state.active()));
        assert_eq!(r.w15_commit_main(&f3, &mut sink), Report::Waiting);
        // Grace expiry (31 + 30) cancels the stalled task; actor is free before 360.
        let mut idle61 = input(61, Fact::Known(true)); idle61.enemies.clear();
        let f4 = host(61, idle61);
        assert!(r.w15_begin_frame(&f4).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f4, &mut sink), Report::Waiting);
        assert!(r.l2.task(old).is_some_and(|t| t.state == crate::core::TaskState::Cancelled));
        assert!(r.l2.holder(&Resource::Actor(aid(20))).is_none());
        assert!(r.director.invuln_avoid.last_tasks().is_empty());
        assert!(r.director.invuln_avoid_grace.is_empty());
        assert_eq!(r.w15_commit_main(&f4, &mut sink), Report::Waiting);
        assert_eq!(sink.0.len(), 1, "no duplicate after bounded release");
        // Late receipts for the cancelled old task are ignored (no pending entry).
        let mut late = InvulnAvoidIntent { actor: aid(20) };
        late.on_domain_outcome(&mut r, &f4, &DomainCommitOutcome::Submitted {
            task: old, revision: 1, ticket: None });
        late.on_domain_outcome(&mut r, &f4, &DomainCommitOutcome::Failed {
            reason: "late old receipt".into() });
        assert!(r.director.invuln_avoid.active(aid(20)).is_none());
        assert!(r.director.invuln_avoid.pending(aid(20)).is_none());
        assert_eq!(r.director.invuln_avoid.cooldown_until(aid(20)), None);
        assert!(r.l2.holder(&Resource::Actor(aid(20))).is_none());
        assert_eq!(sink.0.len(), 1);
    }
    #[test]
    fn invuln_avoid_non_autonomous_never_collects_or_mutates_planner(){
        let mut f = host(1, input(1, Fact::Known(true)));
        f.autonomous = false;
        let mut r = Runtime::new(1, 1, 1); let mut sink = Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f, &mut sink), Report::Waiting);
        assert!(sink.0.is_empty(), "manual/non-autonomous never emits FallBack");
        assert!(r.l2.active_ids().is_empty());
        assert!(r.director.invuln_avoid.pending(aid(20)).is_none());
        assert!(r.director.invuln_avoid.active(aid(20)).is_none());
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Waiting);
        assert!(sink.0.is_empty());
        // An already-active avoid lease is left untouched; manual withdrawal/refusal owns it.
        let mut auto = host(2, input(2, Fact::Known(true)));
        let mut r2 = Runtime::new(1, 1, 1); let mut auto_sink = Sink::default();
        assert!(r2.w15_begin_frame(&auto).is_ok());
        assert_eq!(r2.start_safety_invuln_avoid(&auto, &mut auto_sink), Report::Waiting);
        assert_eq!(r2.w15_commit_main(&auto, &mut auto_sink), Report::Submitted);
        let old = r2.l2.holder(&Resource::Actor(aid(20))).expect("old task");
        auto.autonomous = false;
        auto.now = 32; auto.stamp.tick = 32;
        if let Some(inp) = auto.aux_production.invuln_avoid.as_mut() { inp.at = 32; }
        let mut manual_sink = Sink::default();
        assert!(r2.w15_begin_frame(&auto).is_ok());
        assert_eq!(r2.start_safety_invuln_avoid(&auto, &mut manual_sink), Report::Waiting);
        assert!(manual_sink.0.is_empty());
        assert_eq!(r2.l2.holder(&Resource::Actor(aid(20))), Some(old));
        assert_eq!(r2.w15_commit_main(&auto, &mut manual_sink), Report::Waiting);
        assert!(manual_sink.0.is_empty());
    }
    #[test]
    fn invuln_avoid_shares_escape_budget_holds_and_resets_on_actor_rebind(){
        let mut r=Runtime::new(1,1,1);
        let psychic_post=rotation::Post{cell:CellKey(777),xy:(30,10)};
        r.director.engagement.special.note_attempt(aid(20),psychic_post,1,true);
        assert_eq!(r.director.engagement.special.attempts(aid(20)),1);
        // One shared attempt already recorded by psychic path blocks a new
        // invuln-avoid escape during cooldown; dangerous actor is held.
        let f1=host(100,input(100,Fact::Known(true)));
        let mut s1=Sink::default();
        assert!(r.w15_begin_frame(&f1).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f1,&mut s1),Report::Waiting);
        assert!(r.director.invuln_avoid.pending(aid(20)).is_none());
        assert_eq!(r.director.invuln_escape_hold.get(&aid(20)),Some(&100));
        assert_eq!(r.w15_commit_main(&f1,&mut s1),Report::Waiting);
        assert!(s1.0.is_empty(),"cooldown hold emits no FallBack/ordinary order");
        assert_eq!(r.director.engagement.special.attempts(aid(20)),1);
        // After cooldown the second shared attempt is proposed; failed commit
        // consumes it and enters the same 150-tick cooldown/MAX2 ledger.
        let f2=host(151,input(151,Fact::Known(true)));
        let mut reject=RejectSink(Vec::new());
        assert!(r.w15_begin_frame(&f2).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f2,&mut reject),Report::Waiting);
        assert!(r.director.invuln_avoid.pending(aid(20)).is_some());
        assert_eq!(r.w15_commit_main(&f2,&mut reject),Report::Waiting);
        assert_eq!(reject.0.len(),1);
        assert_eq!(r.director.engagement.special.attempts(aid(20)),2);
        assert_eq!(r.director.engagement.special.retry_at(aid(20)),Some(301));
        assert!(r.l2.holder(&Resource::Actor(aid(20))).is_none());
        // MAX2 exhausted: even long after cooldown, danger actor is held (no
        // proposal, no sink order) rather than sent into the invulnerable foe.
        let f3=host(500,input(500,Fact::Known(true)));
        let mut s3=Sink::default();
        assert!(r.w15_begin_frame(&f3).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f3,&mut s3),Report::Waiting);
        assert!(r.director.invuln_avoid.pending(aid(20)).is_none());
        assert_eq!(r.director.invuln_avoid.active(aid(20)),None);
        assert_eq!(r.director.invuln_escape_hold.get(&aid(20)),Some(&500));
        assert_eq!(r.w15_commit_main(&f3,&mut s3),Report::Waiting);
        assert!(s3.0.is_empty());
        assert_eq!(r.director.engagement.special.attempts(aid(20)),2);
        // Actor type rebound resets old budget; next frame may escape again.
        r.director.engagement.special.sync_actor(aid(20),71);
        let f4=host(600,input(600,Fact::Known(true)));
        let mut s4=Sink::default();
        assert!(r.w15_begin_frame(&f4).is_ok());
        assert_eq!(r.start_safety_invuln_avoid(&f4,&mut s4),Report::Waiting);
        assert_eq!(r.w15_commit_main(&f4,&mut s4),Report::Submitted);
        assert_eq!(s4.0.len(),1);
        assert_eq!(r.director.engagement.special.attempts(aid(20)),1);
    }
}


struct ScreenIntent {
    actor: ActorId,
}

impl DomainIntent for ScreenIntent {
    fn on_domain_outcome(
        &mut self,
        rt: &mut Runtime,
        f: &HostSnapshot,
        outcome: &DomainCommitOutcome,
    ) {
        let decision = match outcome {
            DomainCommitOutcome::Submitted { task, .. } =>
                intel::screen_ops::ScreenDecision::Submitted(*task),
            DomainCommitOutcome::Dropped { .. } => intel::screen_ops::ScreenDecision::Dropped,
            _ => intel::screen_ops::ScreenDecision::Failed,
        };
        let handled = rt
            .director
            .screen_ops
            .on_outcome(self.actor, f.now, decision);
        if let DomainCommitOutcome::Submitted { task, .. } = outcome {
            if !handled {
                rt.l2.cancel(*task);
            }
        }
    }
}

impl Runtime {
    /// F16-SCREEN collect-only pass: consults Host legal ScreenInput + current
    /// L2 holders/exclusions, issues bounded existing Orders (FallBack/
    /// GuardGround/Engage) through W15; unified commit settles ScreenIntent.
    pub(in crate::ra2::runtime) fn start_screen_ops(
        &mut self,
        f: &HostSnapshot,
        _sink: &mut impl CommandSink<Order>,
    ) -> Report {
        if !f.autonomous || f.stamp.tick != f.now || f.own_pages == 0 {
            return Report::Waiting;
        }
        let Some(input) = f.aux_production.screen_ops.as_ref() else {
            return Report::Waiting;
        };
        let own_ids: BTreeSet<ActorId> = f.own_types.iter().map(|(id, _)| *id).collect();
        let mut holders = BTreeMap::new();
        for &(actor, _) in &f.own_types {
            if let Some(task) = self.l2.holder(&Resource::Actor(actor)) {
                holders.insert(actor, task);
            }
        }
        let mut excluded = BTreeSet::new();
        for raw in self.specialist_blocked() {
            if let Some(&(id, _)) = f.own_types.iter().find(|(id, _)| id.native == raw) {
                excluded.insert(id);
            }
        }
        // F16-SCREEN: every readable L2 inter-owner conflict is excluded
        // conservatively. Only own census actors and L2 public tasks/claims
        // are read (no native/foreign/fog queries); an actor whose current
        // post, target or actor lease belongs to another owner task is held
        // out of new screen assignments and never released/cancelled here.
        let own_screen_tasks: BTreeSet<TaskId> = own_ids.iter().filter_map(|&actor| {
            self.director.screen_ops.assignment(actor).and_then(|(_, _, task, _)| task)
        }).collect();
        let mut post_resources: BTreeMap<String, BTreeSet<ActorId>> = BTreeMap::new();
        let mut target_resources: BTreeMap<String, BTreeSet<ActorId>> = BTreeMap::new();
        for &actor in &own_ids {
            if let Some(a) = input.actors.iter().find(|a| a.id == actor)
                && a.cell.0 != 0 {
                post_resources.entry(format!("combat.post:{}", a.cell.0))
                    .or_default().insert(actor);
            }
            for ((who, _), posts) in &input.posts {
                if *who == actor {
                    for post in posts {
                        if post.cell.0 == 0 { continue; }
                        for prefix in ["combat.post", "scout", "rally"] {
                            post_resources.entry(format!("{}:{}", prefix, post.cell.0))
                                .or_default().insert(actor);
                        }
                    }
                }
            }
            for threat in &input.threats {
                let target = threat.victim.contact.target;
                if target <= 0 { continue; }
                let can_hurt = input.can_hurt.get(&(actor, target)) == Some(&Fact::Known(true));
                let engageable = input.engageable.get(&(actor, target)) == Some(&Fact::Known(true));
                if can_hurt && engageable {
                    target_resources.entry(format!("specialist.target:{}", target))
                        .or_default().insert(actor);
                }
            }
        }
        for task_id in self.l2.task_ids() {
            let Some(task) = self.l2.task(task_id) else { continue; };
            if !task.state.active() || own_screen_tasks.contains(&task.id) { continue; }
            if own_ids.contains(&task.spec.actor) {
                excluded.insert(task.spec.actor);
            }
            for claim in &task.spec.claims {
                match claim {
                    Resource::Actor(id) if own_ids.contains(id) => { excluded.insert(*id); }
                    Resource::Shared(name) => {
                        if let Some(actors) = post_resources.get(name) {
                            excluded.extend(actors.iter().copied());
                        }
                        if let Some(actors) = target_resources.get(name) {
                            excluded.extend(actors.iter().copied());
                        }
                    }
                    _ => {}
                }
            }
        }
        for (actor, task) in &holders {
            if !own_screen_tasks.contains(task) {
                excluded.insert(*actor);
            }
        }
        let view = intel::screen_ops::ScreenRuntimeView { holders, excluded };
        let plan = self.director.screen_ops.step(f.now, input, &view);
        // W15 collect-only: defer cancel-required releases until the unified
        // commit/abort has settled (Runtime::flush_screen_releases). This keeps
        // the old task alive and rollback-safe during collect; its holder also
        // blocks conflicting same-actor L2 admission conservatively.
        self.director.screen_ops.defer_releases(&plan.releases);
        for proposal in plan.proposals {
            let Some(actor) = input
                .actors
                .iter()
                .find(|actor| actor.id == proposal.actor)
            else {
                continue;
            };
            let order = match proposal.command {
                intel::screen_ops::ScreenCommand::Move { post, .. } => {
                    Order::FallBack { ty: proposal.ty, post }
                }
                intel::screen_ops::ScreenCommand::Guard {
                    at, mission, target, destination, ..
                } => {
                    let before = match mission {
                        intel::screen_ops::ScreenMission::Guard => {
                            crate::ra2::runtime::ground_ops::Intent::Guard
                        }
                        intel::screen_ops::ScreenMission::Sleep => {
                            crate::ra2::runtime::ground_ops::Intent::Sleep
                        }
                        intel::screen_ops::ScreenMission::Move => {
                            crate::ra2::runtime::ground_ops::Intent::Move
                        }
                        intel::screen_ops::ScreenMission::AttackMove => {
                            crate::ra2::runtime::ground_ops::Intent::AttackMove
                        }
                        intel::screen_ops::ScreenMission::Attack => {
                            crate::ra2::runtime::ground_ops::Intent::Attack
                        }
                        intel::screen_ops::ScreenMission::Transition => {
                            crate::ra2::runtime::ground_ops::Intent::Transition
                        }
                        _ => crate::ra2::runtime::ground_ops::Intent::Other,
                    };
                    Order::GuardGround {
                        ty: proposal.ty,
                        at,
                        before,
                        target,
                        destination,
                    }
                }
                intel::screen_ops::ScreenCommand::Engage { victim, .. } => Order::Engage {
                    ty: proposal.ty,
                    at: actor.cell,
                    victim,
                },
            };
            let spec = TaskSpec {
                actor: proposal.actor,
                domain: Domain::Forces,
                goal: order,
                claims: vec![],
                deadline: f.now.saturating_add(intel::screen_ops::SCREEN_TASK_TICKS),
                no_progress_limit: 120,
            };
            let result = self.w15_collect_new_task(
                f,
                passes::FRONT_RESPOND,
                spec,
                &BTreeSet::new(),
                DomainCollectOptions::default(),
                Box::new(ScreenIntent { actor: proposal.actor }),
            );
            if matches!(
                result,
                DomainCollectResult::Rejected
            ) {
                self.director.screen_ops.on_dropped(proposal.actor, f.now);
            }
        }
        Report::Waiting
    }

    /// Execute deferred screen cancel releases only after the unified W15
    /// commit/abort. The planner queue is drained first, so repeated flush is
    /// idempotent; exact holder/live/actor/domain Forces checks keep unrelated
    /// or replaced tasks untouched.
    pub(in crate::ra2::runtime) fn flush_screen_releases(&mut self) {
        let releases = self.director.screen_ops.take_deferred_releases();
        for release in releases {
            if !release.cancel { continue; }
            let Some(task) = release.task else { continue; };
            let is_holder =
                self.l2.holder(&Resource::Actor(release.actor)) == Some(task);
            let live = self.l2.task(task).is_some_and(|t| {
                t.state.active()
                    && t.spec.actor == release.actor
                    && t.spec.domain == Domain::Forces
            });
            if is_holder && live {
                self.l2.cancel(task);
            }
        }
    }
}

#[cfg(test)]
mod screen_ops_front_tests {
    use super::*;
    use crate::ra2::runtime::front::intel::screen_ops::{
        ScreenActor, ScreenInput, ScreenMission, ScreenPost, ScreenRelease, ScreenReleaseReason,
        ScreenSite, ScreenSiteKind, ScreenThreat,
    };
    use crate::ra2::runtime::front::rotation::Post;
    use crate::ra2::runtime::front::tactical::Victim;
    use crate::ra2::runtime::front::Contact;
    use crate::ra2::runtime::{aux_production::Frame as AuxFrame, AuxiliaryLines, Line};
    use crate::ra2::CellKey;
    fn aid(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:1}}
    fn p(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn site()->ScreenSite{ScreenSite{id:aid(1),ty:36,at:p(20,20),hp:1000,
        kind:ScreenSiteKind::Core,owned:Fact::Known(true),active:Fact::Known(true),
        threatened:Fact::Known(false)}}
    fn actor_at(x:u16,y:u16)->ScreenActor{let at=p(x,y);ScreenActor{id:aid(20),ty:70,
        cell:at.cell,xy:(x,y),hp:1000,controllable:Fact::Known(true),combat:Fact::Known(true),
        can_screen:Fact::Known(true),authorized:Fact::Known(true),in_service:Fact::Known(false),
        guardable:Fact::Known(true),quiet:Fact::Known(true),mission:ScreenMission::Sleep,
        target:Fact::Known(0),destination:Fact::Known(0)}}
    fn post_at(x:u16,y:u16)->ScreenPost{let at=p(x,y);ScreenPost{cell:at.cell,xy:(x,y),
        reachable:Fact::Known(true),safe:Fact::Known(true),covered:Fact::Known(true)}}
    fn input(now:u64,actor:ScreenActor,posts:Vec<ScreenPost>)->ScreenInput{
        let mut map=BTreeMap::new();map.insert((aid(20),aid(1)),posts);
        ScreenInput{at:now,complete:true,sites:vec![site()],actors:vec![actor],threats:vec![],
            posts:map,can_hurt:BTreeMap::new(),engageable:BTreeMap::new()}
    }
    fn threat()->ScreenThreat{let at=p(20,22);let c=Contact{target:90,ty:80,hp:500,
        cell:at.cell,xy:(20,22),building:false};ScreenThreat{victim:Victim{contact:c,ty:80},
        visible:Fact::Known(true),hostile:Fact::Known(true),invulnerable:Fact::Known(false)}}
    fn host(now:u64,input:ScreenInput)->HostSnapshot{
        let own_types=vec![(aid(20),70),(aid(1),36)];
        let auth=Authority{epoch:1,allowed:own_types.iter().map(|(a,_)|(*a,Domain::Forces)).collect()};
        let mut aux=AuxFrame::default();aux.screen_ops=Some(input);
        HostSnapshot{native_production:None,
            stamp:snapshot::SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:vec![20,1],own_pages:1,own_types,auxiliary:AuxiliaryLines::default(),
            native_land:None,defense:Default::default(),aux_production:aux,autonomous:true,
            power:Some(100),now,auth,assets:vec![],offers:vec![],cash:0,line:Line::Empty,
            site:None,district:None,front:None}
    }
    #[derive(Default)]struct Sink(Vec<Order>);
    impl CommandSink<Order> for Sink{fn submit(&mut self,_:ActorId,o:&Order)->bool{self.0.push(*o);true}}
    struct RejectSink(Vec<Order>);
    impl CommandSink<Order> for RejectSink{fn submit(&mut self,_:ActorId,o:&Order)->bool{self.0.push(*o);false}}
    #[test]
    fn screen_move_collect_commit_once_and_revocation_release(){
        let f=host(1,input(1,actor_at(30,30),vec![post_at(18,20)]));
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_screen_ops(&f,&mut sink),Report::Waiting);
        assert!(sink.0.is_empty(),"collect must not reach Host sink");
        assert!(r.l2.active_ids().is_empty(),"collect must not assign L2");
        assert!(r.l2.holder(&Resource::Actor(aid(20))).is_none());
        assert_eq!(r.director.screen_ops.assignment(aid(20)).map(|x|x.2),Some(None));
        assert!(r.director.screen_ops.pending_command(aid(20)).is_some());
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert_eq!(sink.0.len(),1);
        assert!(matches!(sink.0[0],Order::FallBack{ty:70,post} if post==p(18,20)));
        let task=r.l2.holder(&Resource::Actor(aid(20))).expect("screen task");
        assert_eq!(r.director.screen_ops.assignment(aid(20)).map(|x|x.2),Some(Some(task)));
        assert!(r.director.screen_ops.pending_command(aid(20)).is_none());
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Waiting);
        assert_eq!(sink.0.len(),1,"single commit callback only");
        // Same-tick repeat while the screen lease is held never duplicates.
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_screen_ops(&f,&mut sink),Report::Waiting);
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Waiting);
        assert_eq!(sink.0.len(),1);
        // Authority revocation release is deferred during W15 collect: the old
        // task remains active/held until the post-commit/abort flush.
        let mut revoked=input(2,actor_at(30,30),vec![post_at(18,20)]);
        revoked.actors[0].authorized=Fact::Known(false);
        let f2=host(2,revoked);let mut sink2=Sink::default();
        assert!(r.w15_begin_frame(&f2).is_ok());
        assert_eq!(r.start_screen_ops(&f2,&mut sink2),Report::Waiting);
        assert!(sink2.0.is_empty());
        assert!(r.director.screen_ops.assignment(aid(20)).is_none());
        assert!(r.l2.task(task).is_some_and(|t|t.state.active()),"collect must not cancel old task");
        assert_eq!(r.l2.holder(&Resource::Actor(aid(20))),Some(task));
        assert_eq!(r.director.screen_ops.deferred_release_count(),1);
        assert_eq!(r.w15_commit_main(&f2,&mut sink2),Report::Waiting);
        assert!(r.l2.task(task).is_some_and(|t|t.state.active()),"flush is required after W15 commit/abort");
        // Even if the actor becomes authorized again, deferred release cooldown
        // prevents the planner from issuing another order for the same actor.
        let mut again=input(3,actor_at(30,30),vec![post_at(18,20)]);
        again.actors[0].authorized=Fact::Known(true);
        let f3=host(3,again);let mut sink3=Sink::default();
        assert!(r.w15_begin_frame(&f3).is_ok());
        assert_eq!(r.start_screen_ops(&f3,&mut sink3),Report::Waiting);
        assert_eq!(r.w15_commit_main(&f3,&mut sink3),Report::Waiting);
        assert!(sink3.0.is_empty(),"same actor is not re-proposed while release queued");
        assert_eq!(r.l2.holder(&Resource::Actor(aid(20))),Some(task));
        r.flush_screen_releases();
        assert!(!r.l2.task(task).is_some_and(|t|t.state.active()));
        assert!(r.l2.holder(&Resource::Actor(aid(20))).is_none());
        assert_eq!(r.director.screen_ops.deferred_release_count(),0);
        r.flush_screen_releases();
        assert!(!r.l2.task(task).is_some_and(|t|t.state.active()),"repeated flush idempotent");
    }
    #[test]
    fn screen_host_rejection_calls_intent_failed_and_sets_cooldown(){
        let f=host(1,input(1,actor_at(30,30),vec![post_at(18,20)]));
        let mut r=Runtime::new(1,1,1);let mut reject=RejectSink(Vec::new());
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_screen_ops(&f,&mut reject),Report::Waiting);
        assert!(reject.0.is_empty());
        assert_eq!(r.w15_commit_main(&f,&mut reject),Report::Waiting);
        assert_eq!(reject.0.len(),1);
        assert!(r.l2.holder(&Resource::Actor(aid(20))).is_none());
        assert!(r.director.screen_ops.assignment(aid(20)).is_none());
        assert!(r.director.screen_ops.cooldown_until(aid(20)).is_some_and(|t|t>1));
        // Cooldown blocks another attempt in the next frame.
        let f2=host(2,input(2,actor_at(30,30),vec![post_at(18,20)]));
        let mut sink=Sink::default();
        assert!(r.w15_begin_frame(&f2).is_ok());
        assert_eq!(r.start_screen_ops(&f2,&mut sink),Report::Waiting);
        assert_eq!(r.w15_commit_main(&f2,&mut sink),Report::Waiting);
        assert!(sink.0.is_empty());
        // After cooldown and W15 fail-hold, a fresh attempt commits once.
        let f3=host(1000,input(1000,actor_at(30,30),vec![post_at(18,20)]));
        let mut accept=Sink::default();
        assert!(r.w15_begin_frame(&f3).is_ok());
        assert_eq!(r.start_screen_ops(&f3,&mut accept),Report::Waiting);
        assert!(accept.0.is_empty());
        assert_eq!(r.w15_commit_main(&f3,&mut accept),Report::Submitted);
        assert_eq!(accept.0.len(),1);
        assert!(r.l2.holder(&Resource::Actor(aid(20))).is_some());
    }
    #[test]
    fn screen_submitted_without_live_assignment_is_cancelled_as_orphan(){
        let f=host(1,input(1,actor_at(30,30),vec![post_at(18,20)]));
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_screen_ops(&f,&mut sink),Report::Waiting);
        assert!(r.director.screen_ops.pending_command(aid(20)).is_some());
        // Simulate stale planner state when the unified commit arrives.
        r.director.screen_ops.clear();
        let _=r.w15_commit_main(&f,&mut sink);
        assert_eq!(sink.0.len(),1);
        assert!(r.l2.active_ids().is_empty(),"orphan task is cancelled after commit");
        assert!(r.l2.holder(&Resource::Actor(aid(20))).is_none());
        assert!(r.director.screen_ops.assignment(aid(20)).is_none());
        // Dropped outcome cleans a newly staged assignment without a task.
        let f2=host(2,input(2,actor_at(30,30),vec![post_at(18,20)]));
        assert!(r.w15_begin_frame(&f2).is_ok());
        assert_eq!(r.start_screen_ops(&f2,&mut sink),Report::Waiting);
        assert!(r.director.screen_ops.assignment(aid(20)).is_some());
        let mut intent=ScreenIntent{actor:aid(20)};
        intent.on_domain_outcome(&mut r,&f2,&DomainCommitOutcome::Dropped{reason:"not selected".into()});
        assert!(r.director.screen_ops.assignment(aid(20)).is_none());
        assert!(r.l2.holder(&Resource::Actor(aid(20))).is_none());
    }
    #[test]
    fn screen_guard_and_engage_map_to_existing_orders(){
        let f=host(1,input(1,actor_at(18,20),vec![post_at(18,20)]));
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_screen_ops(&f,&mut sink),Report::Waiting);
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert_eq!(sink.0.len(),1);
        assert!(matches!(sink.0[0],Order::GuardGround{ty:70,at,before,..}
            if at==p(18,20).cell&&before==crate::ra2::runtime::ground_ops::Intent::Sleep));
        let mut eng=input(1,actor_at(18,20),vec![post_at(18,20)]);
        eng.threats=vec![threat()];
        eng.can_hurt.insert((aid(20),90),Fact::Known(true));
        eng.engageable.insert((aid(20),90),Fact::Known(true));
        let fe=host(1,eng);let mut re=Runtime::new(1,1,1);let mut se=Sink::default();
        assert!(re.w15_begin_frame(&fe).is_ok());
        assert_eq!(re.start_screen_ops(&fe,&mut se),Report::Waiting);
        assert_eq!(re.w15_commit_main(&fe,&mut se),Report::Submitted);
        assert_eq!(se.0.len(),1);
        assert!(matches!(se.0[0],Order::Engage{ty:70,at,victim}
            if at==p(18,20).cell&&victim.contact.target==90&&victim.ty==80));
    }
    #[test]
    fn screen_nonautonomous_old_host_incomplete_and_unknown_never_collect(){
        let mut manual=host(1,input(1,actor_at(30,30),vec![post_at(18,20)]));
        manual.autonomous=false;
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        assert!(r.w15_begin_frame(&manual).is_ok());
        assert_eq!(r.start_screen_ops(&manual,&mut sink),Report::Waiting);
        assert_eq!(r.w15_commit_main(&manual,&mut sink),Report::Waiting);
        assert!(sink.0.is_empty());assert_eq!(r.director.screen_ops.entry_count(),0);
        let mut absent=host(1,input(1,actor_at(30,30),vec![post_at(18,20)]));
        absent.aux_production.screen_ops=None;
        let mut r2=Runtime::new(1,1,1);let mut s2=Sink::default();
        assert!(r2.w15_begin_frame(&absent).is_ok());
        assert_eq!(r2.start_screen_ops(&absent,&mut s2),Report::Waiting);
        assert_eq!(r2.w15_commit_main(&absent,&mut s2),Report::Waiting);
        assert!(s2.0.is_empty());assert_eq!(r2.director.screen_ops.entry_count(),0);
        let mut incomplete=input(1,actor_at(30,30),vec![post_at(18,20)]);
        incomplete.complete=false;
        let f_inc=host(1,incomplete);let mut r3=Runtime::new(1,1,1);let mut s3=Sink::default();
        assert!(r3.w15_begin_frame(&f_inc).is_ok());
        assert_eq!(r3.start_screen_ops(&f_inc,&mut s3),Report::Waiting);
        assert_eq!(r3.w15_commit_main(&f_inc,&mut s3),Report::Waiting);
        assert!(s3.0.is_empty());assert_eq!(r3.director.screen_ops.entry_count(),0);
        let mut unknown=post_at(18,20);unknown.safe=Fact::Unknown;
        let f_unk=host(1,input(1,actor_at(30,30),vec![unknown]));
        let mut r4=Runtime::new(1,1,1);let mut s4=Sink::default();
        assert!(r4.w15_begin_frame(&f_unk).is_ok());
        assert_eq!(r4.start_screen_ops(&f_unk,&mut s4),Report::Waiting);
        assert_eq!(r4.w15_commit_main(&f_unk,&mut s4),Report::Waiting);
        assert!(s4.0.is_empty(),"Unknown safe post never authorizes a move");
        assert_eq!(r4.director.screen_ops.entry_count(),0);
    }
    #[test]
    fn screen_flush_checks_exact_holder_task_actor_forces_and_is_idempotent(){
        let mut f=host(1,input(1,actor_at(30,30),vec![post_at(18,20)]));
        f.auth.allowed.insert((aid(21),Domain::Forces));
        f.auth.allowed.insert((aid(22),Domain::Production));
        let mut r=Runtime::new(1,1,1);
        let goal=Order::FallBack{ty:70,post:p(18,20)};
        let old=r.l2.assign(TaskSpec{actor:aid(20),domain:Domain::Forces,goal,
            claims:vec![],deadline:100,no_progress_limit:120},&f.auth,1).expect("old task");
        let other=r.l2.assign(TaskSpec{actor:aid(21),domain:Domain::Forces,goal,
            claims:vec![],deadline:100,no_progress_limit:120},&f.auth,1).expect("other task");
        let prod=r.l2.assign(TaskSpec{actor:aid(22),domain:Domain::Production,goal,
            claims:vec![],deadline:100,no_progress_limit:120},&f.auth,1).expect("prod task");
        let release=|actor,task,cancel|ScreenRelease{actor,site:aid(1),task:Some(task),
            cancel,reason:ScreenReleaseReason::AuthorityRevoked};
        r.director.screen_ops.defer_releases(&[
            release(aid(20),TaskId(999_999),true),
            release(aid(20),other,true),
            release(aid(20),old,false),
            release(aid(22),prod,true),
        ]);
        assert_eq!(r.director.screen_ops.deferred_release_count(),3,"non-cancel release ignored");
        r.flush_screen_releases();
        assert!(r.l2.task(old).is_some_and(|t|t.state.active()));
        assert_eq!(r.l2.holder(&Resource::Actor(aid(20))),Some(old));
        assert!(r.l2.task(other).is_some_and(|t|t.state.active()));
        assert_eq!(r.l2.holder(&Resource::Actor(aid(21))),Some(other));
        assert!(r.l2.task(prod).is_some_and(|t|t.state.active()));
        assert_eq!(r.l2.holder(&Resource::Actor(aid(22))),Some(prod));
        assert_eq!(r.director.screen_ops.deferred_release_count(),0);
        // Exact matching actor/Forces live holder task is cancelled once.
        r.director.screen_ops.defer_releases(&[release(aid(20),old,true)]);
        r.flush_screen_releases();
        assert!(!r.l2.task(old).is_some_and(|t|t.state.active()));
        assert!(r.l2.holder(&Resource::Actor(aid(20))).is_none());
        assert!(r.l2.task(other).is_some_and(|t|t.state.active()));
        assert!(r.l2.task(prod).is_some_and(|t|t.state.active()));
        // Repeated flush and re-queued stale release are idempotent.
        r.flush_screen_releases();
        r.director.screen_ops.defer_releases(&[release(aid(20),old,true)]);
        r.flush_screen_releases();
        assert!(!r.l2.task(old).is_some_and(|t|t.state.active()));
        assert!(r.l2.task(other).is_some_and(|t|t.state.active()));
        assert!(r.l2.task(prod).is_some_and(|t|t.state.active()));
    }
    #[test]
    fn screen_inter_owner_holder_and_claim_conflicts_are_excluded_and_preserved(){
        // Case A: candidate post is leased by another owner's active task.
        let mut f=host(1,input(1,actor_at(30,30),vec![post_at(18,20)]));
        f.auth.allowed.insert((aid(22),Domain::Forces));
        f.own_types.push((aid(22),70));
        let post_cell=post_at(18,20).cell;
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        let other=r.l2.assign(TaskSpec{actor:aid(22),domain:Domain::Forces,
            goal:Order::FallBack{ty:70,post:p(18,20)},
            claims:vec![Resource::Shared(format!("combat.post:{}",post_cell.0))],
            deadline:100,no_progress_limit:120},&f.auth,1).expect("other owner post task");
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_screen_ops(&f,&mut sink),Report::Waiting);
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Waiting);
        assert!(sink.0.is_empty(),"conflicting post lease blocks new screen order");
        assert_eq!(r.director.screen_ops.entry_count(),0);
        assert!(r.l2.task(other).is_some_and(|t|t.state.active()));
        assert_eq!(r.l2.holder(&Resource::Actor(aid(22))),Some(other));
        assert_eq!(r.l2.holder(&Resource::Actor(aid(20))),None);
        r.flush_screen_releases();
        assert!(r.l2.task(other).is_some_and(|t|t.state.active()));
        // Case B: threat target is leased to another owner; even a legal
        // Engage-capable screen actor stays excluded (no steal/cancel).
        let mut inp=input(1,actor_at(18,20),vec![post_at(18,20)]);
        inp.threats=vec![threat()];
        inp.can_hurt.insert((aid(20),90),Fact::Known(true));
        inp.engageable.insert((aid(20),90),Fact::Known(true));
        let mut f2=host(1,inp);f2.auth.allowed.insert((aid(22),Domain::Forces));
        f2.own_types.push((aid(22),70));
        let mut r2=Runtime::new(1,1,1);let mut sink2=Sink::default();
        let other2=r2.l2.assign(TaskSpec{actor:aid(22),domain:Domain::Forces,
            goal:Order::FallBack{ty:70,post:p(10,10)},
            claims:vec![Resource::Shared("specialist.target:90".into())],
            deadline:100,no_progress_limit:120},&f2.auth,1).expect("other owner target task");
        assert!(r2.w15_begin_frame(&f2).is_ok());
        assert_eq!(r2.start_screen_ops(&f2,&mut sink2),Report::Waiting);
        assert_eq!(r2.w15_commit_main(&f2,&mut sink2),Report::Waiting);
        assert!(sink2.0.is_empty(),"conflicting target lease blocks new screen engage");
        assert_eq!(r2.director.screen_ops.entry_count(),0);
        assert!(r2.l2.task(other2).is_some_and(|t|t.state.active()));
        // Case C: an existing external holder replaces a stale screen holder;
        // release is non-cancel and external task remains live/held.
        let f3=host(1,input(1,actor_at(30,30),vec![post_at(18,20)]));
        let mut r3=Runtime::new(1,1,1);let mut s3=Sink::default();
        assert!(r3.w15_begin_frame(&f3).is_ok());
        assert_eq!(r3.start_screen_ops(&f3,&mut s3),Report::Waiting);
        assert_eq!(r3.w15_commit_main(&f3,&mut s3),Report::Submitted);
        let screen_task=r3.l2.holder(&Resource::Actor(aid(20))).expect("screen task");
        r3.l2.cancel(screen_task);
        let mut f4=host(2,input(2,actor_at(30,30),vec![post_at(18,20)]));
        f4.auth.allowed.insert((aid(20),Domain::Production));
        let external=r3.l2.assign(TaskSpec{actor:aid(20),domain:Domain::Production,
            goal:Order::FallBack{ty:70,post:p(10,10)},claims:vec![],deadline:100,
            no_progress_limit:120},&f4.auth,2).expect("external holder");
        let mut s4=Sink::default();
        assert!(r3.w15_begin_frame(&f4).is_ok());
        assert_eq!(r3.start_screen_ops(&f4,&mut s4),Report::Waiting);
        assert_eq!(r3.w15_commit_main(&f4,&mut s4),Report::Waiting);
        assert!(s4.0.is_empty(),"stale screen entry is not re-issued over external holder");
        assert_eq!(r3.director.screen_ops.entry_count(),0);
        assert!(r3.l2.task(external).is_some_and(|t|t.state.active()));
        assert_eq!(r3.l2.holder(&Resource::Actor(aid(20))),Some(external));
        r3.flush_screen_releases();
        assert!(r3.l2.task(external).is_some_and(|t|t.state.active()));
        assert_eq!(r3.l2.holder(&Resource::Actor(aid(20))),Some(external));
    }
}
