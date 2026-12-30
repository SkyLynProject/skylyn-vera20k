//! M07: bounded specialist transactions. Native commands and observations
//! are intentionally separate. A disappearing passenger/spy is not success.
use super::{HostSnapshot,LifecycleArchive,Order,Report,Runtime,Role};
use super::front::{Contact as FrontContact,rotation::Post};
use super::mobility::{Pad,distance};
use super::w15::passes;
use super::w15_runtime::{DomainCollectOptions,DomainCollectResult,DomainCommitOutcome,DomainIntent};
use crate::{core::*,ra2::CellKey};
use std::collections::{BTreeMap,BTreeSet};
pub mod group;

fn gateway_effect(gateway:&mut Gateway<Order>,scope:CommandScope,task:TaskId,action:&Order,now:Tick)->bool{
    let bound=gateway.pending_attempt(scope).filter(|a|a.task==task&&&a.action==action)
        .and_then(|a|gateway.pending_actor(scope).map(|actor|(a.revision,actor)));
    let Some((revision,actor))=bound else{return false;};
    gateway.effect_checked_observed(scope,task,revision,actor,action,now,now)
}
fn gateway_settle_lost(gateway:&mut Gateway<Order>,scope:CommandScope,task:TaskId,action:&Order,now:Tick)->bool{
    let bound=gateway.pending_attempt(scope).filter(|a|a.task==task&&&a.action==action)
        .and_then(|a|gateway.pending_actor(scope).map(|actor|(a.revision,actor)));
    let Some((revision,actor))=bound else{return false;};
    gateway.settle_lost_checked(scope,task,revision,actor,action,now)
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Identity { pub id:ActorId,pub ty:i64 }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Kind { Infantry, Engineer, Spy, Wounded, Suicide, BombPlanter, C4 }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Intent { Idle, Move, Capture, Enter, Unload, Other }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Actor {
    pub who:Identity,pub at:Post,pub kind:Kind,pub intent:Intent,
    pub target:i64,pub destination:i64,pub hp:u16,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Carrier {
    pub who:Identity,pub at:Post,pub idle:bool,pub hp:u16,pub count:i64,pub space:i64,
    /// For a tracked single-passenger trip, positive current off-map proof.
    /// Count alone never establishes identity.
    pub passenger:Option<Identity>,pub landing:bool,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum TargetKind { Capture, EnemyCapture, Spy, Repair, Depot, Garrison, Bridge, BridgeDone, Disarm, DisarmDone, Errand, PlantC4 }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Target {
    pub raw:i64,pub ty:i64,pub owner:i64,pub at:Post,pub hp:i64,pub strength:i64,
    pub kind:TargetKind,pub own:Option<ActorId>,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Action {
    Stage{target:Target,post:Post},
    Board{carrier:Identity,anchor:Pad},
    Unload{passenger:Identity,anchor:Pad},
    Capture{target:Target},
    Repair{target:Target},
    Infiltrate{target:Target},
    GroupBoard{q:group::Quote},
    GroupUnload{q:group::Quote},
    /// F3 special errand policy choice: Suicide / Crazy-Ivan bomb errand
    /// issues the existing explicit Order::Attack (never AttackMove), while
    /// C4 PlantC4 issues Order::PlantC4{ty,at,target}. Both are tracked in the
    /// actor-keyed specialist errand state machine, not a CommandScope lane.
    Attack{target:Target},
    PlantC4{target:Target},
}
/// Target-keyed dynamic Specialist lane keys (F3). Core CommandScope has no
/// dynamic Specialist variant; use disjoint negative Deployment ranges, not
/// the InfantryPose namespace or positive native deployment actor handles.
///
/// Preserve the legacy low-ID lane formula for old fixtures/checkpoints.
/// Actual StandardPlayer TypeRefs use the ABI TechnoType tag (1<<48,
/// name-kind 0) and low u32 ID, including ID zero. Encode this domain in a
/// separate namespace so a plain low, encoded TechnoType, other name kind,
/// wildcard or invalid handle can never alias. Keep the bounded raw and
/// type-index limits; out-of-range is refused, never clamped.
const LANE_RAW_MAX:i64=1_000_000_000;
const LANE_TY_MAX:i64=1_000_000;
const LANE_DISARM_BASE:i64=1_000_000_000_000;
const LANE_CAPTURE_BASE:i64=2_000_000_000_000_000;
const LANE_REPAIR_BASE:i64=4_000_000_000_000_000;
const LANE_SPY_BASE:i64=6_000_000_000_000_000;
const TECHNO_TYPE_REF_TAG:i64=1<<48;
const NATIVE_LANE_OFFSET:i64=8_000_000_000_000_000;
fn target_lane_key(base:i64,target:Target)->Option<i64>{
    if !(1..=LANE_RAW_MAX).contains(&target.raw){return None;}
    let (namespace,ty):(i64,i64)=if (1..=LANE_TY_MAX).contains(&target.ty){
        (0,target.ty)
    }else if target.ty&!i64::from(u32::MAX)==TECHNO_TYPE_REF_TAG{
        let low=target.ty&i64::from(u32::MAX);
        if low>LANE_TY_MAX{return None;}
        (NATIVE_LANE_OFFSET,low)
    }else{return None;};
    let body=target.raw.checked_mul(1_000_001)?.checked_add(ty)?.checked_add(1)?;
    namespace.checked_add(base)?.checked_add(body)?.checked_neg()
}
fn disarm_lane_key(target:Target)->Option<i64>{target_lane_key(LANE_DISARM_BASE,target)}
impl Action {
    /// Public dynamic lane-scope query for Host/recovery/tests. Returns the
    /// exact CommandScope written to Gateway; target-keyed Capture (non
    /// Disarm), Repair and Infiltrate each get a unique negative Deployment
    /// lane per target identity, or None for non-encodable target identities
    /// (callers must fail closed, never fall back to a fixed/merged scope).
    pub fn lane_scope(self)->Option<CommandScope>{self.scope()}
    /// True for actions whose execution requires a target-keyed dynamic lane;
    /// if scope() is None for these (out-of-range/non-positive target), the
    /// action is rejected rather than treated as an unguarded Stage/Move.
    pub fn requires_target_lane(self)->bool{
        matches!(self,Self::Capture{..}|Self::Repair{..}|Self::Infiltrate{..})
    }
    pub(super) fn scope(self)->Option<CommandScope>{match self{
        Self::Board{..}|Self::Unload{..}=>Some(CommandScope::SpecialistTransport),
        Self::Capture{target} if target.kind==TargetKind::Disarm
            =>disarm_lane_key(target).map(CommandScope::Deployment),
        Self::Capture{target}=>target_lane_key(LANE_CAPTURE_BASE,target).map(CommandScope::Deployment),
        Self::Repair{target}=>target_lane_key(LANE_REPAIR_BASE,target).map(CommandScope::Deployment),
        Self::Infiltrate{target}=>target_lane_key(LANE_SPY_BASE,target).map(CommandScope::Deployment),
        Self::GroupBoard{q}|Self::GroupUnload{q}=>Some(q.site.mode.scope()),
        Self::Stage{..}|Self::Attack{..}|Self::PlantC4{..}=>None,
    }}
    pub fn target(self)->Option<Target>{match self{
        Self::Stage{target,..}|Self::Capture{target}|Self::Repair{target}
            |Self::Infiltrate{target}|Self::Attack{target}|Self::PlantC4{target}=>Some(target),
        _=>None,
    }}
}
/// Whether a Stage target kind requires a target-keyed dynamic lane and
/// whether its exact (raw,ty) is encodable. Non-lane kinds (Depot/Garrison)
/// are always true here.
fn target_lane_encodable(kind:TargetKind,target:Target)->bool{
    match kind{
        TargetKind::Disarm=>disarm_lane_key(target).is_some(),
        TargetKind::Capture|TargetKind::EnemyCapture|TargetKind::Bridge
            =>target_lane_key(LANE_CAPTURE_BASE,target).is_some(),
        TargetKind::Repair=>target_lane_key(LANE_REPAIR_BASE,target).is_some(),
        TargetKind::Spy=>target_lane_key(LANE_SPY_BASE,target).is_some(),
        _=>true,
    }
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct CapturedSite{pub id:ActorId,pub ty:i64,pub at:Post,pub until:Tick}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Recruit {pub at:Tick,pub kind:Kind,pub ty:i64,pub cost:i64,pub objective:Target}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Choice { pub who:Identity,pub at:Post,pub action:Action,pub utility:u64 }
#[derive(Clone,Debug,Default)]
pub struct Frame {
    pub at:Tick,pub complete:bool,pub actors:Vec<Actor>,pub carriers:Vec<Carrier>,
    pub targets:Vec<Target>,pub choices:Vec<Choice>,
    pub groups:group::Frame,
    /// Exact pending sea-landing drops (carrier native handle, drop Post),
    /// derived only from a real pending transport/trip with a sea drop. Own
    /// yard anchors are never a sea drop and are never included here; an
    /// empty list means no proven pending sea landing (Front must not infer
    /// one). The current specialist transport only targets own yard anchors,
    /// so the Host projection leaves this empty until a real sea-drop
    /// producer is added (see W13-2 HOOK).
    pub sea_landings:Vec<(i64,Post)>,
}
/// Native AutoPlay spy journal proposal (orders.rs L2412-2426): exact
/// actor target/cell/tick plus the stock purpose/permanent classification.
/// Pure helper; production journalling still needs Host-provided purpose and
/// exact dispatch receipt (see HOOK-12H-BATCH4-01).
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SpyProposal{pub target:u64,pub cell:(u16,u16),pub at:u64,pub purpose:u8,pub permanent:Option<u8>}
/// Take only the exact pending proposal for this actor,target,tick; a second
/// take for the same tick returns None (native orders.rs L2420-2426).
pub fn take_spy_proposal(pending:&mut BTreeMap<u64,SpyProposal>,
    now:u64,actor:u64,target:u64)->Option<SpyProposal>{
    if !pending.get(&actor).is_some_and(|p|p.at==now&&p.target==target){return None;}
    pending.remove(&actor)
}
/// Native power-spy mission liveness (orders.rs L2458-2462): a real native
/// capture is live even while in service; otherwise a non-service mission is
/// live only while younger than 75 ticks.
pub fn power_spy_mission_live(native:bool,in_service:bool,age:u64)->bool{
    native||(!in_service&&age<75)
}
/// Native lower-bound travel cost in speed-scaled ticks including waiting
/// for the other participant and boarding/unloading overhead (orders.rs
/// L5055-5073).
pub fn ferry_eta(person_speed:i32,boat_speed:i32,person_pickup:i32,
    boat_pickup:i32,trip:i32,exit:i32)->i64{
    let eta=|distance:i32,speed:i32|i64::from(distance.max(0))*100/i64::from(speed.max(1));
    eta(person_pickup,person_speed).max(eta(boat_pickup,boat_speed))
        +eta(trip,boat_speed)+eta(exit,person_speed)+45
}
/// Whether a ferry ride actually saves >=20% versus walking (walks always
/// eligible when speeds are positive; zero speed refuses). Pure native
/// policy; Host speed/pickup facts are not yet projected (HOOK-12H-BATCH4-02).
pub fn ferry_eta_saves(walking:bool,walk:i32,person_speed:i32,boat_speed:i32,
    person_pickup:i32,boat_pickup:i32,trip:i32,exit:i32)->bool{
    if person_speed<=0||boat_speed<=0{return false;}
    if !walking{return true;}
    let ride=ferry_eta(person_speed,boat_speed,person_pickup,boat_pickup,trip,exit);
    let walk=i64::from(walk.max(0))*100/i64::from(person_speed);
    ride.saturating_mul(5)<walk.saturating_mul(4)
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Transfer { Entered, Exited }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct TransferEvent {
    pub at:Tick,pub kind:Transfer,pub passenger:i64,pub carrier:i64,pub space:i64,pub garrison:bool,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Trip {
    pub passenger:Identity,pub carrier:Identity,pub anchor:Pad,pub boarded:Tick,
}
/// Native landing->handoff window bound (AP022 orders.rs:5007): a landed
/// passenger is pending handoff only while now-landed < 180 frames.
pub fn landing_pending(now:Tick,landed:Tick)->bool{now.saturating_sub(landed)<180}
/// One transport cohort passenger (AP022 orders.rs FerryPassenger,
/// ActorId identity preserved; no raw-handle lifetime transfer).
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct FerryPassenger {
    pub actor:ActorId,pub boarded:bool,pub landed_at:Option<Tick>,
    pub handoff_at:Option<Tick>,pub landing_confirmed:bool,
    pub last_cell:(u16,u16),pub refusals:u8,
}
/// Ported transport cohort ticket (AP022 orders.rs:4925-5007). Exact
/// handoff receipts are keyed by tick+actor+capture target; only an accepted
/// receipt removes the passenger and releases the capture reservation.
/// Deferred (accepted=false) clears only the handoff appointment and keeps
/// the reservation and refusal budget unchanged. Aborted/returning tickets
/// never transfer a late receipt. This state machine performs no native
/// side effects: production receipt application is wired from the exact
/// dispatch-receipt path (see 12H-HOOKS HOOK-12H-W12-03).
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct SpecialistShuttle {
    pub passengers:Vec<FerryPassenger>,
    pub target:ActorId,pub target_cell:(u16,u16),
    pub capture:bool,pub target_static:bool,
    pub drop:(u16,u16),pub origin:(u16,u16),
    pub until:Tick,pub departed:bool,pub returning:bool,
    pub return_post:Option<(u16,u16)>,pub last_carrier:(u16,u16),
    pub progress:Tick,pub initial_boarding:Option<(ActorId,Tick)>,
}
/// Real W13 pending/active/returning sea-landing state derived from actual
/// transport trips/convoy plans and the Host legal shore-projection frame.
/// shuttle is the ported SpecialistShuttle transaction record: an active
/// landing has nonempty boarded passengers, returning=false, and a legal
/// drop; disappearance/timeout/revocation/loss sets returning=true (which
/// makes sea_landing() None) and prunes after the bounded retirement window.
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct SeaLanding {
    pub carrier:Identity,
    pub drop:Post,
    pub target:ActorId,
    pub shuttle:SpecialistShuttle,
    pub retired_at:Option<Tick>,
}
impl SpecialistShuttle {
    pub fn sea_landing(&self)->Option<(ActorId,(u16,u16))>{
        (!self.returning&&!self.is_empty()).then_some((self.target,self.drop))
    }
    pub fn has_passenger(&self,id:ActorId)->bool{
        self.passengers.iter().any(|p|p.actor==id)
    }
    pub fn passenger_ids(&self)->impl Iterator<Item=ActorId>+'_ {
        self.passengers.iter().map(|p|p.actor)
    }
    pub fn cancel_waiting(&mut self,id:ActorId){
        if self.passengers.iter().any(|p|p.actor==id&&p.boarded&&p.landed_at.is_none()){
            self.returning=true;
        }else{
            self.passengers.retain(|p|p.actor!=id);
        }
    }
    pub fn boarding_refused(&mut self,id:ActorId){
        let Some(p)=self.passengers.iter_mut().find(|p|p.actor==id&&!p.boarded)else{return;};
        p.refusals=p.refusals.saturating_add(1);
        let cancel=p.refusals>=3;
        if cancel{self.cancel_waiting(id);}
    }
    pub fn abort_route(&mut self){
        self.returning=true;self.departed=true;self.return_post=None;
    }
    pub fn is_empty(&self)->bool{self.passengers.is_empty()}
    pub fn reserves_capture(&self,target:ActorId)->bool{
        self.capture&&!self.returning&&self.target==target&&!self.is_empty()
    }
    /// Only the exact submitted Capture may transfer a landed passenger.
    /// Deferred, refused or filtered proposals retain the appointment.
    pub fn settle_handoff(&mut self,now:Tick,actor:ActorId,
        goal:&crate::ra2::world::Goal,accepted:bool)->bool{
        if !self.capture||self.returning
            ||!matches!(goal,crate::ra2::world::Goal::Capture{target} if *target==self.target){
            return false;
        }
        let Some(i)=self.passengers.iter().position(|p|p.actor==actor
            &&p.landed_at.is_some()&&p.landing_confirmed&&p.handoff_at==Some(now))else{
            return false;
        };
        if accepted{self.passengers.remove(i);}else{self.passengers[i].handoff_at=None;}
        true
    }
    pub fn refuse_handoff(&mut self,now:Tick,actor:ActorId,
        goal:&crate::ra2::world::Goal)->bool{
        if !self.capture||self.returning
            ||!matches!(goal,crate::ra2::world::Goal::Capture{target} if *target==self.target){
            return false;
        }
        let Some(i)=self.passengers.iter().position(|p|p.actor==actor
            &&p.landed_at.is_some()&&p.landing_confirmed&&p.handoff_at==Some(now))else{
            return false;
        };
        let p=&mut self.passengers[i];
        p.handoff_at=None;p.refusals=p.refusals.saturating_add(1);
        let remove=p.refusals>=3;
        if !remove{return false;}
        self.passengers.remove(i);
        true
    }
}
#[derive(Clone,Copy)]
struct Pending {
    task:TaskId,peer:Option<TaskId>,choice:Choice,order:Order,sent:Tick,
    event_at:Option<Tick>,confirmed:bool,timed_out:bool,restored:bool,
}
#[derive(Clone,Copy)]
struct MoveDuty { task:TaskId,revision:u64,choice:Choice,order:Order,sent:Tick }
/// F3 errand transaction kind. Suicide/BombPlanter use explicit Order::Attack;
/// C4 uses Order::PlantC4. Success requires an exact positive observed event
/// (never mere disappearance); loss/revocation/target-loss/timeout fail.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum ErrandKind { Suicide, Bomb, C4 }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum ErrandEvent { SuicideDetonated, BombExploded, C4Planted, C4Exploded }
#[derive(Clone,Copy)]
struct ErrandDuty {
    task:TaskId,revision:u64,choice:Choice,order:Order,sent:Tick,
    kind:ErrandKind,target:Target,confirmed:bool,
    planted_at:Option<Tick>,effect_at:Option<Tick>,timed_out:bool,
}
struct ErrandIntent { q:Choice,order:Order,now:Tick,kind:ErrandKind,target:Target }
impl DomainIntent for ErrandIntent{
    fn on_domain_outcome(&mut self,runtime:&mut Runtime,f:&HostSnapshot,
        outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,revision,..}=>{
                runtime.specialist.errands.insert(self.q.who.id,ErrandDuty{
                    task:*task,revision:*revision,choice:self.q,order:self.order,
                    sent:self.now,kind:self.kind,target:self.target,confirmed:false,
                    planted_at:None,effect_at:None,timed_out:false});
            }
            DomainCommitOutcome::Deferred|DomainCommitOutcome::Denied{..}
            |DomainCommitOutcome::Failed{..}|DomainCommitOutcome::Rejected=>{
                runtime.specialist.cooldown.insert(self.q.who.id,f.now.saturating_add(90));
            }
            DomainCommitOutcome::Dropped{..}=>{}
        }
    }
}
/// W15 deferred commit callback for one single-TaskSpec specialist ask. The
/// collect path never writes owner pending/move state; callback writes the
/// exact backend task/revision or applies the original cooldown cleanup.
struct SpecialistIntent{q:Choice,order:Order,now:Tick}
impl DomainIntent for SpecialistIntent{
    fn on_domain_outcome(&mut self,runtime:&mut Runtime,f:&HostSnapshot,
        outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,revision,..}=>{
                if self.q.action.requires_target_lane()&&self.q.action.scope().is_none(){
                    // Fail-closed defense in depth: an out-of-range/non-positive
                    // target-lane action must never degrade into an unguarded
                    // Stage/Move duty. Normal runtime gates reject it before
                    // collect; direct callers are cancelled without pending.
                    runtime.l2.cancel(*task);
                    runtime.specialist.cooldown.insert(self.q.who.id,f.now.saturating_add(90));
                }else if let Some(scope)=self.q.action.scope(){
                    runtime.specialist.pending.insert(scope,Pending{task:*task,peer:None,
                        choice:self.q,order:self.order,sent:self.now,event_at:None,
                        confirmed:false,timed_out:false,restored:false});
                }else{
                    runtime.specialist.moves.insert(self.q.who.id,MoveDuty{task:*task,
                        revision:*revision,choice:self.q,order:self.order,sent:self.now});
                }
            }
            DomainCommitOutcome::Deferred|DomainCommitOutcome::Denied{..}
            |DomainCommitOutcome::Failed{..}|DomainCommitOutcome::Rejected=>{
                runtime.specialist.cooldown.insert(self.q.who.id,f.now.saturating_add(90));
            }
            // Not selected by W15 review/arbitration: collect wrote no owner
            // state and the backend created no task, so only cleanup is needed.
            DomainCommitOutcome::Dropped{..}=>{}
        }
    }
}
/// W15 multi-TaskSpec batch callback for Action::Board (primary actor task +
/// carrier peer task created atomically). Only primary intent is attached;
/// its on_domain_outcome remains the trait no-op to avoid double mutation.
struct SpecialistBatchIntent{q:Choice,order:Order,now:Tick}
impl DomainIntent for SpecialistBatchIntent{
    fn on_domain_batch_outcome(&mut self,runtime:&mut Runtime,f:&HostSnapshot,
        outcomes:&[DomainCommitOutcome]){
        let all_ok=!outcomes.is_empty()&&outcomes.iter()
            .all(|o|matches!(o,DomainCommitOutcome::Submitted{..}));
        if all_ok{
            let Some(DomainCommitOutcome::Submitted{task,revision,..})=outcomes.first() else{return;};
            let peer=outcomes.get(1).and_then(|o|match o{
                DomainCommitOutcome::Submitted{task,..}=>Some(*task),_=>None});
            if let Some(scope)=self.q.action.scope(){
                runtime.specialist.pending.insert(scope,Pending{task:*task,peer,
                    choice:self.q,order:self.order,sent:self.now,event_at:None,
                    confirmed:false,timed_out:false,restored:false});
            }else{
                runtime.specialist.moves.insert(self.q.who.id,MoveDuty{task:*task,
                    revision:*revision,choice:self.q,order:self.order,sent:self.now});
            }
        }else{
            // Batch backend rolls back primary+member on any failure; apply
            // the original single failure cooldown only.
            runtime.specialist.cooldown.insert(self.q.who.id,f.now.saturating_add(90));
        }
    }
}
#[derive(Default)]
pub(super) struct State {
    groups:group::State,
    captured:BTreeMap<(i64,i64),CapturedSite>,
    enabled:bool,
    spy_enabled:bool,
    repair_events:bool,
    pending:BTreeMap<CommandScope,Pending>,
    moves:BTreeMap<ActorId,MoveDuty>,
    errands:BTreeMap<ActorId,ErrandDuty>,
    trip:Option<Trip>,
    detached_trip:Option<Trip>,
    losses:BTreeMap<i64,Tick>,
    cooldown:BTreeMap<ActorId,Tick>,
    target_cooldown:BTreeMap<(i64,i64),Tick>,
    sea_landings:BTreeMap<i64,SeaLanding>,
}
/// Observation-only continuity across a same-house, same-match Runtime
/// rebuild. Retired TaskIds remain exact Gateway tokens, never new leases.
#[derive(Default)]
pub(super) struct Recovery{
    groups:group::State,
    pending:BTreeMap<CommandScope,Pending>,trip:Option<Trip>,
    losses:BTreeMap<i64,Tick>,
    target_cooldown:BTreeMap<(i64,i64),Tick>,
    sea_landings:BTreeMap<i64,SeaLanding>,
    repair_events:bool,
}
/// Exact own-engineer native repair effect. Same-target identity includes
/// receiver type, owner and original cell, not just remembered raw serial.
/// Reject stale, late, conflicting and timed-out receipts; exact replay is
/// idempotent. Gateway still needs the exact command dispatch receipt.
fn record_repair(p:&mut Pending,at:Tick,actor:i64,actor_ty:i64,target:i64,
    target_ty:i64,target_owner:i64,cell:CellKey)->bool{
    if p.timed_out||at<=p.sent||at>p.sent.saturating_add(900)
        ||p.choice.who.id.native!=actor||p.choice.who.ty!=actor_ty
        ||!matches!(p.choice.action,Action::Repair{target:t} if
            t.raw==target&&t.ty==target_ty&&t.owner==target_owner&&t.at.cell==cell
                &&t.hp<t.strength){return false;}
    match p.event_at{Some(old)=>old==at,None=>{p.event_at=Some(at);true}}
}
/// Shared active/detached exact own-engineer repair effect acceptance. Exactly
/// one pending repair for this raw actor must exist; a conflicting duplicate
/// actor never settles either side.
fn repair_effect_in(pending:&mut BTreeMap<CommandScope,Pending>,repair_events:bool,
    at:Tick,actor:i64,actor_ty:i64,target:i64,target_ty:i64,target_owner:i64,
    cell:CellKey)->bool{
    if !repair_events||actor<=0||actor_ty<=0||target<=0
        ||target_ty<=0||target_owner<=0||cell.0==0{return false;}
    let mut rows=pending.values_mut().filter(|p|p.choice.who.id.native==actor);
    let Some(p)=rows.next()else{return false;};
    if rows.next().is_some(){return false;}
    record_repair(p,at,actor,actor_ty,target,target_ty,target_owner,cell)
}
fn record_spy(p:&mut Pending,at:Tick,building:i64,spy:i64)->bool{
    if at<p.sent||at>p.sent.saturating_add(1200)||!matches!(p.choice.action,Action::Infiltrate{target}
        if target.raw==building&&p.choice.who.id.native==spy){return false;}
    p.event_at.get_or_insert(at);true
}

fn record_transfer(p:&mut Pending,e:TransferEvent)->bool{
    if e.garrison||e.space!=1||e.at<p.sent||e.at>p.sent.saturating_add(1200){return false;}
    let matches=match p.choice.action{
        Action::Board{carrier,..}=>e.kind==Transfer::Entered&&e.passenger==p.choice.who.id.native&&e.carrier==carrier.id.native,
        Action::Unload{passenger,..}=>e.kind==Transfer::Exited&&e.passenger==passenger.id.native&&e.carrier==p.choice.who.id.native,
        _=>false,
    };
    if matches{p.event_at.get_or_insert(e.at);}
    matches
}
fn transport_pair(p:Pending)->Option<(i64,i64)>{
    match p.choice.action{
        Action::Board{carrier,..}=>Some((p.choice.who.id.native,carrier.id.native)),
        Action::Unload{passenger,..}=>Some((passenger.id.native,p.choice.who.id.native)),
        _=>None,
    }
}
fn tracked_loss(pending:&BTreeMap<CommandScope,Pending>,trip:Option<Trip>,
    losses:&mut BTreeMap<i64,Tick>,at:Tick,raw:i64)->bool{
    if raw<=0{return false;}
    let pending_match=pending.get(&CommandScope::SpecialistTransport).is_some_and(|p|
        at>p.sent&&transport_pair(*p).is_some_and(|(a,b)|raw==a||raw==b));
    let trip_match=trip.is_some_and(|t|at>t.boarded
        &&(raw==t.passenger.id.native||raw==t.carrier.id.native));
    if !pending_match&&!trip_match{return false;}
    losses.entry(raw).and_modify(|old|*old=(*old).min(at)).or_insert(at);
    true
}
pub(super) fn lost_own(losses:&BTreeMap<i64,Tick>,f:&HostSnapshot,sent:Tick,raw:i64)->bool{
    f.complete_after(sent)&&!f.own_handles.contains(&raw)
        &&!f.own_types.iter().any(|(id,_)|id.native==raw)
        &&losses.get(&raw).is_some_and(|&at|at>sent&&at<f.now)
}
/// A post-command Birth (same raw handle reincarnated) or Deployed transition
/// proves the old object identity is no longer the one an outstanding
/// specialist obligation was issued against. Facts are observation-only and
/// never complete a task; here they only end an impossible obligation.
pub(super) fn identity_changed(life:&LifecycleArchive,f:&HostSnapshot,sent:Tick,raws:&[i64])->bool{
    raws.iter().any(|&raw|
        life.born_fact(raw).is_some_and(|(at,_)|at>sent&&at<=f.now)
        ||life.deployed_fact(raw).is_some_and(|(at,became,deployed)|
            at>sent&&at<=f.now&&(deployed||became.is_some())))
}
/// Carrier-side PassengerRemoved mirror after the command tick. Only a
/// contradiction for an expected boarding; an unload expects removals.
pub(super) fn passenger_left_after(life:&LifecycleArchive,f:&HostSnapshot,carrier:i64,passenger:i64,sent:Tick)->bool{
    life.passenger_fact(carrier,passenger).is_some_and(|(at,_count,_garrison,added)|
        at>sent&&at<=f.now&&!added)
}
fn lost_endpoint(losses:&BTreeMap<i64,Tick>,f:&HostSnapshot,sent:Tick,pair:(i64,i64))->bool{
    lost_own(losses,f,sent,pair.0)||lost_own(losses,f,sent,pair.1)
}
/// Own-actor loss evidence for every non-group pending specialist obligation
/// and the single-passenger trip. object_killed is fed by the authenticated
/// KILLED and HouseTransferred-loss events; a recorded raw only fails an
/// obligation after a later complete own census confirms the actor is gone.
fn tracked_actor_loss(pending:&BTreeMap<CommandScope,Pending>,trip:Option<Trip>,
    losses:&mut BTreeMap<i64,Tick>,at:Tick,raw:i64)->bool{
    if raw<=0{return false;}
    let mut hit=trip.is_some_and(|t|at>t.boarded
        &&(raw==t.passenger.id.native||raw==t.carrier.id.native));
    for p in pending.values(){
        if at<=p.sent{continue;}
        let m=match p.choice.action{
            Action::Board{carrier,..}=>raw==p.choice.who.id.native||raw==carrier.id.native,
            Action::Unload{passenger,..}=>raw==p.choice.who.id.native||raw==passenger.id.native,
            Action::Capture{..}|Action::Repair{..}|Action::Infiltrate{..}|Action::Stage{..}
                |Action::Attack{..}|Action::PlantC4{..}=>raw==p.choice.who.id.native,
            Action::GroupBoard{..}|Action::GroupUnload{..}=>false,
        };
        hit|=m;
    }
    if hit{losses.entry(raw).and_modify(|old|*old=(*old).min(at)).or_insert(at);}
    hit
}
fn tracked_move_loss(moves:&BTreeMap<ActorId,MoveDuty>,losses:&mut BTreeMap<i64,Tick>,
    at:Tick,raw:i64)->bool{
    if raw<=0||!moves.values().any(|d|at>d.sent&&raw==d.choice.who.id.native){return false;}
    losses.entry(raw).and_modify(|old|*old=(*old).min(at)).or_insert(at);true
}
impl Recovery{
    pub(super) fn object_killed(&mut self,at:Tick,raw:i64)->bool{
        tracked_loss(&self.pending,self.trip,&mut self.losses,at,raw)
            ||tracked_actor_loss(&self.pending,self.trip,&mut self.losses,at,raw)
    }
    pub(super) fn repair_effect(&mut self,at:Tick,actor:i64,actor_ty:i64,
        target:i64,target_ty:i64,target_owner:i64,cell:CellKey)->bool{
        let enabled=self.repair_events;
        repair_effect_in(&mut self.pending,enabled,
            at,actor,actor_ty,target,target_ty,target_owner,cell)
    }
    pub(super) fn spy_event(&mut self,at:Tick,building:i64,spy:i64)->bool{
        self.pending.values_mut().find(|p|{
            let action=p.choice.action;
            matches!(action,Action::Infiltrate{target}
                if target.raw==building&&p.choice.who.id.native==spy)
        }).is_some_and(|p|record_spy(p,at,building,spy))
    }
    pub(super) fn transport_event(&mut self,e:TransferEvent)->bool{
        self.groups.event(e)||self.pending.get_mut(&CommandScope::SpecialistTransport).is_some_and(|p|record_transfer(p,e))
    }
    pub fn group_transport_event(&mut self,e:TransferEvent,attempt:u64)->bool{
        self.groups.event_attempt(e,attempt)
    }
    pub fn group_attempt(&self,mode:group::Mode)->Option<u64>{
        self.groups.pending_attempt(mode)
    }
    pub fn group_event_attempt(&self,e:TransferEvent)->Option<u64>{
        self.groups.event_attempt_for(e)
    }
    pub fn group_stale_events(&self)->u64{self.groups.stale_event_count()}
}
impl State{
    pub(super) fn captured_sites(&self,now:Tick)->Vec<CapturedSite>{
        self.captured.values().filter(|s|now<s.until).copied().collect()
    }
    pub(super) fn suspend(&mut self)->Recovery{
        let mut pending=std::mem::take(&mut self.pending);
        for p in pending.values_mut(){p.restored=true;}
        self.moves.clear(); // reversible path orders are never resumed blindly
        self.errands.clear(); // errand transactions are likewise never resumed blindly
        self.captured.clear();
        Recovery{groups:self.groups.suspend(),pending,trip:self.trip.take().or(self.detached_trip.take()),
            losses:std::mem::take(&mut self.losses),target_cooldown:std::mem::take(&mut self.target_cooldown),
            sea_landings:std::mem::take(&mut self.sea_landings),repair_events:self.repair_events}
    }
    pub(super) fn restore(&mut self,r:Recovery){
        self.groups=r.groups;
        self.pending=r.pending;self.detached_trip=r.trip;self.trip=None;
        self.losses=r.losses;self.target_cooldown=r.target_cooldown;
        self.sea_landings=r.sea_landings;self.repair_events=r.repair_events;
    }
}
// Match tagged raw/type only for positive new observations. These helpers do
// not grant write permission to the old actor or infer existence off-map.
fn raw_identity(a:Identity,b:Identity)->bool{a.id.native==b.id.native&&a.ty==b.ty}
fn rebound_anchor(f:&HostSnapshot,anchor:Pad)->Option<Pad>{
    let mut rows=f.assets.iter().filter(|a|a.id.native==anchor.id.native&&a.ty==anchor.ty&&a.role==Role::Yard&&a.ready
        &&f.own_types.contains(&(a.id,a.ty)));
    let a=rows.next()?;
    if rows.next().is_some(){return None;}
    // Host still checks current anchor geometry/landing/route before writing.
    Some(Pad{id:a.id,..anchor})
}
const SCOPES:[CommandScope;4]=[CommandScope::SpecialistTransport,CommandScope::SpecialistCapture,
    CommandScope::SpecialistRepair,CommandScope::SpecialistSpy];

fn own(f:&HostSnapshot,who:Identity)->bool{
    f.own_types.contains(&(who.id,who.ty))&&f.auth.permits(who.id,Domain::Forces)
}
fn anchor_live(f:&HostSnapshot,pad:Pad)->bool{
    f.assets.iter().any(|a|a.id==pad.id&&a.ty==pad.ty&&a.ready&&a.role==Role::Yard)
}
fn target_live(f:&HostSnapshot,t:Target)->bool {
    t.raw!=0&&t.ty!=0&&t.owner!=0&&t.hp>0&&t.strength>=t.hp
        &&match t.own {
            Some(id)=>id.native==t.raw&&f.own_types.contains(&(id,t.ty)),
            None=>!f.own_handles.contains(&t.raw),
        }
}
fn errand_kind_for(frame:&Frame,q:Choice)->Option<ErrandKind>{
    match (q.action,frame.actor(q.who).map(|a|a.kind)){
        (Action::Attack{..},Some(Kind::Suicide))=>Some(ErrandKind::Suicide),
        (Action::Attack{..},Some(Kind::BombPlanter))=>Some(ErrandKind::Bomb),
        (Action::PlantC4{..},Some(Kind::C4))=>Some(ErrandKind::C4),
        _=>None,
    }
}
fn errand_cap(kind:ErrandKind)->usize{
    match kind{ErrandKind::Suicide=>3,ErrandKind::Bomb=>2,ErrandKind::C4=>2}
}
/// Convert a Host-projected errand policy choice into the exact existing
/// Order::Attack (explicit victim, never AttackMove) or Order::PlantC4.
fn errand_order(f:&HostSnapshot,q:Choice)->Option<Order>{
    let target=q.action.target()?;
    match q.action{
        Action::Attack{..}=>{
            let goal=f.front.as_ref().and_then(|front|front.contacts.iter().copied()
                .find(|c|c.target==target.raw&&c.ty==target.ty
                    &&c.cell==target.at.cell&&c.xy==target.at.xy))
                .unwrap_or(FrontContact{target:target.raw,ty:target.ty,hp:target.hp,
                    cell:target.at.cell,xy:target.at.xy,building:false});
            Some(Order::Attack{ty:q.who.ty,goal})
        }
        Action::PlantC4{..}=>Some(Order::PlantC4{ty:q.who.ty,at:q.at.cell,target:target.raw}),
        _=>None,
    }
}
/// Pure monotone F3 errand event state transitions. Returns false for wrong
/// kind, stale/early tick, deadline expiry, timed-out duty, conflicting
/// duplicate tick and impossible C4 ordering; exact replay is idempotent.
fn apply_errand_event(d:&mut ErrandDuty,at:Tick,event:ErrandEvent)->bool{
    if d.timed_out||at<=d.sent||at>d.sent.saturating_add(1200){return false;}
    match (d.kind,event){
        (ErrandKind::Suicide,ErrandEvent::SuicideDetonated)
        |(ErrandKind::Bomb,ErrandEvent::BombExploded)=>{
            match d.effect_at{Some(old)=>old==at,None=>{d.effect_at=Some(at);true}}
        }
        (ErrandKind::C4,ErrandEvent::C4Planted)=>{
            if d.effect_at.is_some(){return false;}
            match d.planted_at{Some(old)=>old==at,None=>{d.planted_at=Some(at);true}}
        }
        (ErrandKind::C4,ErrandEvent::C4Exploded)=>{
            // Critic R20 P2: an explosion must be preceded by an already
            // recorded plant at a strictly earlier tick. Explosion-first /
            // no-plant never sets effect_at or returns success.
            let Some(planted)=d.planted_at else{return false;};
            if at<=planted{return false;}
            match d.effect_at{Some(old)=>old==at,None=>{d.effect_at=Some(at);true}}
        }
        _=>false,
    }
}
fn tracked_errand_loss(errands:&BTreeMap<ActorId,ErrandDuty>,
    losses:&mut BTreeMap<i64,Tick>,at:Tick,raw:i64)->bool{
    if raw<=0||!errands.iter().any(|(id,d)|at>d.sent&&id.native==raw){return false;}
    losses.entry(raw).and_modify(|old|*old=(*old).min(at)).or_insert(at);true
}
impl Frame {
    fn actor(&self,who:Identity)->Option<&Actor>{self.actors.iter().find(|a|a.who==who)}
    fn carrier(&self,who:Identity)->Option<&Carrier>{self.carriers.iter().find(|a|a.who==who)}
    fn target(&self,t:Target)->Option<&Target>{
        self.targets.iter().find(|a|a.raw==t.raw&&a.ty==t.ty&&a.at==t.at&&a.kind==t.kind&&a.own==t.own)
    }
    fn admitted(&self,f:&HostSnapshot,q:Choice,trip:Option<Trip>,events:bool,spy_events:bool,repair_events:bool)->bool{
        if !self.complete||!own(f,q.who)||!self.choices.contains(&q){return false;}
        // Round24 fail-closed: target-lane actions with non-encodable target
        // identities have no dynamic scope and must never be admitted.
        if q.action.requires_target_lane()&&q.action.scope().is_none(){return false;}
        if let Some(t)=q.action.target(){
            if !target_live(f,t)||!self.targets.contains(&t){return false;}
        }
        if let Action::Unload{passenger,anchor}=q.action{
            return events&&trip.is_some_and(|t|t.carrier==q.who&&t.passenger==passenger&&t.anchor==anchor)
                &&anchor_live(f,anchor)&&self.carrier(q.who).is_some_and(|c|c.at==q.at&&c.at==anchor.at
                    &&c.idle&&c.hp>=60&&c.count==1&&c.passenger==Some(passenger)&&c.landing);
        }
        let Some(a)=self.actor(q.who)else{return false;};
        if a.at!=q.at||a.intent!=Intent::Idle||a.target!=0||a.destination!=0||a.hp==0{return false;}
        match q.action {
            Action::Board{carrier,anchor}=>events&&trip.is_none()&&a.kind==Kind::Infantry&&a.hp>=80
                &&own(f,carrier)&&anchor_live(f,anchor)
                &&self.carrier(carrier).is_some_and(|c|c.idle&&c.hp>=80&&c.count==0&&c.space>=1
                    &&distance(a.at,c.at)==1&&(8..=32).contains(&distance(c.at,anchor.at))),
            Action::Stage{target,post}=>{
                if !target_lane_encodable(target.kind,target){return false;}
                let kind=match target.kind{
                    TargetKind::Capture|TargetKind::EnemyCapture|TargetKind::Repair
                        |TargetKind::Bridge|TargetKind::Disarm=>Kind::Engineer,
                    TargetKind::Spy=>Kind::Spy,TargetKind::Depot=>Kind::Wounded,TargetKind::Garrison=>Kind::Infantry,
                    TargetKind::BridgeDone|TargetKind::DisarmDone
                        |TargetKind::Errand|TargetKind::PlantC4=>return false,
                };
                a.kind==kind&&(1..=4).contains(&distance(a.at,post))
                    &&if kind==Kind::Wounded{a.hp<=55&&target.own.is_some()}
                        else{a.hp>=80&&match target.kind{
                            TargetKind::Capture|TargetKind::EnemyCapture|TargetKind::Spy|TargetKind::Bridge=>target.own.is_none(),
                            TargetKind::Repair=>(target.own.is_some()||repair_events)&&target.hp<target.strength,
                            TargetKind::Disarm=>target.own.is_some(),
                            TargetKind::Depot|TargetKind::BridgeDone|TargetKind::DisarmDone
                                |TargetKind::Errand|TargetKind::PlantC4=>false,
                            TargetKind::Garrison=>self.groups.sites.iter().any(|s|s.mode==group::Mode::Garrison&&s.raw==target.raw&&s.ty==target.ty&&s.at==target.at&&s.owner==target.owner),
                        }}
            }
            Action::Capture{target}=>a.kind==Kind::Engineer&&a.hp>=80
                &&target_lane_encodable(target.kind,target)&&match target.kind{
                TargetKind::Capture|TargetKind::EnemyCapture|TargetKind::Bridge=>target.own.is_none(),
                TargetKind::Disarm=>target.own.is_some(),
                TargetKind::Errand|TargetKind::PlantC4=>false,
                _=>false,
            },
            Action::Repair{target}=>a.kind==Kind::Engineer&&a.hp>=80&&target.kind==TargetKind::Repair
                &&target_lane_encodable(target.kind,target)
                &&(target.own.is_some()||repair_events)&&target.hp<target.strength,
            Action::Infiltrate{target}=>spy_events&&a.kind==Kind::Spy&&a.hp>=80
                &&target_lane_encodable(target.kind,target)
                &&target.kind==TargetKind::Spy&&target.own.is_none(),
            Action::Attack{target}=>matches!(a.kind,Kind::Suicide|Kind::BombPlanter)
                &&a.hp>0&&target.kind==TargetKind::Errand&&target.own.is_none(),
            Action::PlantC4{target}=>a.kind==Kind::C4
                &&a.hp>0&&target.kind==TargetKind::PlantC4&&target.own.is_none(),
            Action::Unload{..}|Action::GroupBoard{..}|Action::GroupUnload{..}=>false,
        }
    }
}
impl Runtime {
    pub fn specialist_recruit_allowed(&self,kind:Kind)->bool{
        match kind{
            Kind::Engineer=>!self.gateway.pending(CommandScope::SpecialistCapture)
                &&!self.gateway.pending(CommandScope::SpecialistRepair)
                &&!self.specialist.pending.values().any(|p|matches!(p.choice.action,
                    Action::Capture{..}|Action::Repair{..})),
            Kind::Spy=>self.specialist.spy_enabled&&!self.gateway.pending(CommandScope::SpecialistSpy)
                &&!self.specialist.pending.values().any(|p|matches!(p.choice.action,Action::Infiltrate{..})),
            _=>false,
        }
    }
    pub(super) fn choose_specialist(&self,f:&HostSnapshot,d:&super::service::District)->Option<(super::Asset,i64,i64)>{
        use super::reinforce::Product;
        let q=f.aux_production.specialist_recruit?;
        let r=d.roster.as_ref()?;let scope=CommandScope::Infantry;
        if !f.autonomous||q.at!=f.now||q.ty==0||q.cost<=0||!self.specialist_recruit_allowed(q.kind)
            ||(q.objective.kind==TargetKind::Repair&&q.objective.own.is_none()&&!self.specialist.repair_events)
            ||!target_live(f,q.objective)||self.specialist.target_cooldown.get(&(q.objective.raw,q.objective.ty)).is_some_and(|t|f.now<*t)||!matches!((q.kind,q.objective.kind),
                (Kind::Engineer,TargetKind::Capture|TargetKind::EnemyCapture|TargetKind::Repair
                    |TargetKind::Bridge|TargetKind::Disarm)|(Kind::Spy,TargetKind::Spy))
            ||r.mobile.len()<4||r.infantry!=super::Line::Empty||self.spending_quarantined(f)
            ||self.yard_hold!=0||self.strategy.recovering_income()||self.gateway.pending(scope)
            ||self.service.has_lane(scope)||!self.service.retry_due(scope,f.now)
            ||f.own_types.iter().any(|(_,ty)|*ty==q.ty)
            ||f.cash.saturating_sub(self.committed_for(f)).saturating_sub(r.reserve?).saturating_sub(1000)<q.cost{
            return None;
        }
        let a=Product::Infantry.producer(f)?;
        self.l2.holder(&Resource::Actor(a.id)).is_none().then_some((a,q.ty,q.cost))
    }
    pub fn set_transport_events(&mut self,enabled:bool){self.specialist.enabled=enabled;}
    pub fn set_spy_events(&mut self,enabled:bool){self.specialist.spy_enabled=enabled;}
    pub fn spy_events_enabled(&self)->bool{self.specialist.spy_enabled}
    pub fn set_engineer_repair_events(&mut self,enabled:bool){self.specialist.repair_events=enabled;}
    pub fn engineer_repair_events_enabled(&self)->bool{self.specialist.repair_events}
    pub fn specialist_repair_effect(&mut self,at:Tick,actor:i64,actor_ty:i64,
        target:i64,target_ty:i64,target_owner:i64,cell:CellKey)->bool{
        let enabled=self.specialist.repair_events;
        repair_effect_in(&mut self.specialist.pending,enabled,
            at,actor,actor_ty,target,target_ty,target_owner,cell)
            ||self.detached.iter_mut().any(|s|s.specialist_repair_effect(
                at,actor,actor_ty,target,target_ty,target_owner,cell))
    }
    /// Native SpiedBy is raised after entry on the building, with the spy
    /// as other. The host trigger is filtered on the other object's owner.
    pub fn spy_event(&mut self,at:Tick,building:i64,spy:i64)->bool{
        self.specialist.pending.values_mut().find(|p|{
            let action=p.choice.action;
            matches!(action,Action::Infiltrate{target}
                if target.raw==building&&p.choice.who.id.native==spy)
        }).is_some_and(|p|record_spy(p,at,building,spy))
            ||self.detached.iter_mut().any(|s|s.spy_event(at,building,spy))
    }
    /// Legacy raw-only F3 errand event entry. Conservative under actor reuse:
    /// exactly one active duty for this raw actor and target must exist; if
    /// the same raw handle has multiple active incarnations/duties, reject.
    /// Host should migrate to specialist_errand_event_typed.
    pub fn specialist_errand_event(&mut self,at:Tick,actor_raw:i64,target_raw:i64,
        event:ErrandEvent)->bool{
        let raw_duties=self.specialist.errands.keys().filter(|id|id.native==actor_raw).count();
        if raw_duties!=1{return false;}
        let matching:Vec<_>=self.specialist.errands.values()
            .filter(|d|d.choice.who.id.native==actor_raw&&d.target.raw==target_raw)
            .map(|d|(d.choice.who.ty,d.target.ty)).collect();
        if matching.len()!=1{return false;}
        let (actor_ty,target_ty)=matching[0];
        self.specialist_errand_event_typed(at,actor_raw,actor_ty,target_raw,target_ty,event)
    }
    /// Exact typed positive F3 errand event: authenticated tick + actor raw/type
    /// + target raw/type + event kind. Requires one unique active duty for the
    /// raw actor and exact actor type/target identity; earlier/equal send tick,
    /// beyond 1200-tick deadline, timed-out, conflicting duplicate (same event
    /// at a different tick), or out-of-order C4 events return false. Exact
    /// replay (same kind + same tick) is idempotent true and never double-
    /// settles. Settlement still happens only in observe_specialists on a
    /// current frame; actor_type validation is enforced here (HOOK: Host event
    /// feed must carry exact actor type/tick/target rather than raw-only).
    pub fn specialist_errand_event_typed(&mut self,at:Tick,actor_raw:i64,actor_ty:i64,
        target_raw:i64,target_ty:i64,event:ErrandEvent)->bool{
        if actor_raw<=0||actor_ty<=0||target_raw<=0||target_ty<=0{return false;}
        let ids:Vec<ActorId>=self.specialist.errands.keys().copied()
            .filter(|id|id.native==actor_raw).collect();
        if ids.len()!=1{return false;}
        let Some(d)=self.specialist.errands.get_mut(&ids[0])else{return false;};
        if d.choice.who.id.native!=actor_raw||d.choice.who.ty!=actor_ty
            ||d.target.raw!=target_raw||d.target.ty!=target_ty{return false;}
        apply_errand_event(d,at,event)
    }
    pub fn specialist_errand_pending(&self,actor_raw:i64)->Option<(ErrandKind,i64)>{
        let mut it=self.specialist.errands.values().filter(|d|d.choice.who.id.native==actor_raw);
        let d=it.next()?;
        if it.next().is_some(){return None;}
        Some((d.kind,d.target.raw))
    }
    pub fn specialist_errand_pending_typed(&self,actor_raw:i64,actor_ty:i64)
        ->Option<(ErrandKind,i64,i64)>{
        let raw_duties=self.specialist.errands.keys().filter(|id|id.native==actor_raw).count();
        if raw_duties!=1{return None;}
        let d=self.specialist.errands.values().find(|d|d.choice.who.id.native==actor_raw
            &&d.choice.who.ty==actor_ty)?;
        Some((d.kind,d.target.raw,d.target.ty))
    }
    pub fn specialist_errand_count(&self)->usize{self.specialist.errands.len()}
    pub fn transport_events_enabled(&self)->bool{self.specialist.enabled}
    pub fn specialist_trip(&self)->Option<Trip>{self.specialist.trip}
    pub fn specialist_transfer_manifest(&self)->Option<Trip>{
        self.specialist.trip.or(self.specialist.detached_trip).or_else(||{
            let p=self.specialist.pending.get(&CommandScope::SpecialistTransport)?;
            match p.choice.action{
                Action::Board{carrier,anchor}=>Some(Trip{passenger:p.choice.who,carrier,anchor,boarded:p.sent}),
                _=>None,
            }
        })
    }
    pub fn specialist_targets(&self)->Vec<Target>{
        let mut out:Vec<Target>=self.specialist.pending.values()
            .filter_map(|p|p.choice.action.target()).collect();
        out.extend(self.specialist.errands.values().map(|d|d.target));
        out
    }
    /// All active Specialist pending scopes, including dynamic Disarm lanes.
    fn specialist_scopes(&self)->Vec<CommandScope>{
        let mut scopes=SCOPES.to_vec();
        for scope in self.specialist.pending.keys(){
            if !scopes.contains(scope){scopes.push(*scope);}
        }
        scopes
    }
    fn specialist_target_pending(&self,t:Target)->bool{
        self.specialist.pending.values().any(|p|p.choice.action.target()
            .is_some_and(|pt|pt.raw==t.raw&&pt.ty==t.ty))
    }
    /// Pending subjects and secondary carrier participants. Preserve raw
    /// quarantine across same-house suspension even if ActorIds were rebuilt.
    pub(super) fn specialist_base_blocked(&self)->Vec<i64>{
        let mut out=BTreeSet::new();
        for scope in self.specialist_scopes(){
            if let Some(a)=self.gateway.pending_attempt(scope)
                &&let Order::Specialist{who,action,..}=a.action{
                out.insert(who.id.native);
                if let Action::Board{carrier,..}=action{out.insert(carrier.id.native);}
            }
        }
        for id in self.specialist.errands.keys(){out.insert(id.native);}
        if let Some(t)=self.specialist.detached_trip{
            out.insert(t.carrier.id.native);out.insert(t.passenger.id.native);
        }
        if let Some(a)=self.gateway.pending_attempt(CommandScope::HospitalService)
            &&let Order::Hospital{q}=a.action{out.insert(q.patient.id.native);out.insert(q.facility.id.native);}
        if let Some(q)=self.repair_interest(){out.insert(q.patient.id.native);out.insert(q.depot.id.native);}
        for q in self.pose_interests(){out.insert(q.actor.native);}
        out.into_iter().collect()
    }
    pub fn specialist_blocked(&self)->Vec<i64>{
        let mut out=self.specialist_base_blocked();
        out.extend(self.specialist.groups.blocked());out.sort_unstable();out.dedup();out
    }
    pub fn captured_sites(&self,now:Tick)->Vec<CapturedSite>{
        self.specialist.captured_sites(now)
    }
    /// Bounded active observation hints, not authority.
    pub fn specialist_interests(&self)->Vec<i64>{
        let mut out:BTreeSet<_>=self.specialist_blocked().into_iter().collect();
        out.extend(self.specialist.groups.interests());
        for p in self.specialist.pending.values(){if let Some(t)=p.choice.action.target(){out.insert(t.raw);}}
        for p in self.specialist.moves.values(){out.insert(p.choice.who.id.native);}
        for d in self.specialist.errands.values(){
            out.insert(d.choice.who.id.native);out.insert(d.target.raw);
        }
        for (raw,s) in &self.specialist.sea_landings{
            if s.retired_at.is_none(){out.insert(*raw);}
        }
        if let Some(t)=self.specialist.trip{out.insert(t.carrier.id.native);out.insert(t.passenger.id.native);}
        // Pending unload needs the returning passenger prioritized, too.
        for p in self.specialist.pending.values(){
            if let Action::Unload{passenger,..}=p.choice.action{out.insert(passenger.id.native);}
        }
        out.into_iter().collect()
    }
    /// Terminal own-object evidence from the authenticated native lifecycle
    /// feed. Retain only currently tracked transport pairs or combat members.
    pub fn object_killed(&mut self,at:Tick,raw:i64)->bool{
        let trip=self.specialist.trip.or(self.specialist.detached_trip);
        let (transport,actor,moved)={
            let st=&mut self.specialist;
            let transport=tracked_loss(&st.pending,trip,&mut st.losses,at,raw);
            let actor=tracked_actor_loss(&st.pending,trip,&mut st.losses,at,raw);
            let moved=tracked_move_loss(&st.moves,&mut st.losses,at,raw);
            (transport,actor,moved)
        };
        let errand={let st=&mut self.specialist;tracked_errand_loss(&st.errands,&mut st.losses,at,raw)};
        let group=self.specialist.groups.record_loss(at,raw);
        let cohort=self.combat_object_killed(at,raw);
        transport||actor||moved||errand||group||cohort
            ||self.detached.iter_mut().any(|s|s.object_killed(at,raw))
    }
    /// Exact pending passenger/transport pair only. The event is still not
    /// enough to release a guarded command without a later native snapshot.
    pub fn transport_event(&mut self,e:TransferEvent)->bool{
        self.specialist.groups.event(e)||self.specialist.pending.get_mut(&CommandScope::SpecialistTransport)
            .is_some_and(|p|record_transfer(p,e))
            ||self.detached.iter_mut().any(|s|s.transport_event(e))
    }
    /// Host can cheaply reconcile old writes on ordinary callbacks without
    /// running enemy/route searches or creating another tactical attempt.
    pub fn specialist_observation_due(&self)->bool{
        if !self.specialist.pending.is_empty()||self.specialist.detached_trip.is_some()
            ||self.specialist.trip.is_some()||!self.specialist.moves.is_empty()
            ||!self.specialist.errands.is_empty()
            ||self.specialist.groups.due()||!self.specialist.sea_landings.is_empty()
            {return true;}
        // Temporary bounded Host bridge (HOOK-12H-FERRY-01): once every 8
        // snapshots request a cheap observation frame, so Host mobility
        // operations (which carry ferry_plans) can coincide with a specialist
        // snapshot until host.rs passes ferry_plans to specialist::project
        // directly. Fresh Runtime's first call stays false (M10 contract).
        use std::sync::atomic::Ordering;
        let n=self.specialist.groups.probe_calls.load(Ordering::Relaxed).wrapping_add(1);
        self.specialist.groups.probe_calls.store(n,Ordering::Relaxed);
        n%8==0
    }
    /// Public active sea-landing view for Host/front projections and tests.
    /// Only non-returning nonempty shuttles with a matched current source are
    /// exported; Host Frame.sea_landings is the same active set from Host's
    /// legal shore-projection check.
    pub fn specialist_sea_landings(&self)->Vec<(i64,Post)>{
        let mut out:Vec<(i64,Post)>=self.specialist.sea_landings.iter()
            .filter(|(_,s)|s.retired_at.is_none()&&!s.shuttle.returning&&!s.shuttle.is_empty()
                &&s.drop.cell.0!=0)
            .map(|(&raw,s)|(raw,s.drop)).collect();
        out.sort_by_key(|(raw,post)|(*raw,post.cell.0,post.xy));
        out.dedup();
        out
    }
    /// Reconcile Runtime SpecialistShuttle sea landings with Host's current
    /// Frame.sea_landings. A Host entry is accepted only for a current own
    /// carrier that has a matching real trip/Ferry convoy source and exact
    /// drop; a previously active landing absent from the fresh frame becomes
    /// returning (never fake success), is retained briefly for diagnostics,
    /// and is pruned after 180 ticks or when the carrier is no longer own.
    pub(super) fn sync_sea_landings(&mut self,f:&HostSnapshot,frame:&Frame,now:Tick){
        let mut fresh:BTreeMap<i64,SeaLanding>=BTreeMap::new();
        // Unified producer: Host specialist sea_landings plus complete current
        // mobility loaded enemy ferry plans with exact aboard cargo. Both are
        // reconciled only against a real Specialist trip/group source, so
        // empty/planned/mismatched/old-Host plans never create a sea landing.
        let mut candidates:Vec<(i64,Post)>=frame.sea_landings.clone();
        let ops=f.aux_production.operations.as_ref().filter(|o|o.observed_at==now
            &&o.complete);
        if let Some(ops)=ops{
            for p in ops.ferry_plans.iter().filter(|p|p.loaded&&!p.cargo.is_empty()
                &&p.drop.cell.0!=0){
                if ops.units.iter().any(|u|u.id.native==p.carrier&&u.ty==p.carrier_ty
                    &&u.kind==super::mobility::Kind::Ferry&&u.cargo_complete
                    &&u.cargo==p.cargo){
                    candidates.push((p.carrier,p.drop));
                }
            }
        }
        candidates.sort_unstable_by_key(|(raw,post)|(*raw,post.cell.0,post.xy));
        candidates.dedup();
        for &(raw,drop) in candidates.iter().take(8){
            if raw<=0||drop.cell.0==0{continue;}
            let single=self.specialist.trip.and_then(|t|{
                (t.carrier.id.native==raw&&t.carrier.ty>0&&t.anchor.at==drop
                    &&t.passenger.id.native>0&&t.passenger.ty>0)
                    .then(||(t.carrier,drop,t.anchor,vec![t.passenger]))
            });
            let source=single.or_else(||{
                let (carrier,anchor,members,_,_)=self.specialist.groups.sea_landing_source(raw)?;
                (anchor.at==drop&&!members.is_empty())
                    .then_some((carrier,drop,anchor,members))
            });
            let Some((carrier,drop,target_pad,members))=source else{continue;};
            if !own(f,carrier)||!f.own_handles.contains(&raw)
                ||!f.own_types.iter().any(|(id,ty)|id.native==raw&&*ty==carrier.ty)
                ||!members.iter().all(|m|m.id.native>0&&m.ty>0){continue;}
            if let Some(ops)=ops&&let Some(p)=ops.ferry_plans.iter().find(|p|p.loaded
                &&p.carrier==raw&&p.target==target_pad.id.native&&p.target_ty==target_pad.ty
                &&p.drop==drop){
                let rows:Vec<(i64,i64)>=members.iter().map(|m|(m.id.native,m.ty)).collect();
                if rows!=p.cargo{continue;}
            }
            let target=target_pad.id;
            let passengers=members.iter().map(|m|FerryPassenger{actor:m.id,boarded:true,
                landed_at:None,handoff_at:None,landing_confirmed:false,
                last_cell:drop.xy,refusals:0}).collect();
            let shuttle=SpecialistShuttle{passengers,target,target_cell:drop.xy,
                capture:false,target_static:false,drop:drop.xy,origin:drop.xy,
                until:now.saturating_add(1200),departed:true,returning:false,
                return_post:None,last_carrier:drop.xy,progress:now,initial_boarding:None};
            fresh.insert(raw,SeaLanding{carrier,drop,target,shuttle,retired_at:None});
        }
        let old=std::mem::take(&mut self.specialist.sea_landings);
        for (raw,mut sl) in old{
            if fresh.contains_key(&raw){continue;}
            let carrier_own=f.own_handles.contains(&raw)
                &&f.own_types.iter().any(|(id,ty)|id.native==raw&&*ty==sl.carrier.ty);
            // An incomplete Host specialist observation frame omits the full
            // foreign/hazard projection required for projected_sea_landings;
            // absence there is Unknown, not a lost landing. Keep the active
            // shuttle while the carrier is own; complete frames/plan loss
            // still retire it below (never fake success).
            if !frame.complete&&carrier_own{
                self.specialist.sea_landings.insert(raw,sl);continue;
            }
            if sl.retired_at.is_none(){
                sl.retired_at=Some(now);sl.shuttle.returning=true;
            }
            let expired=sl.retired_at.is_some_and(|at|now.saturating_sub(at)>=180)||!carrier_own;
            if !expired{self.specialist.sea_landings.insert(raw,sl);}
        }
        self.specialist.sea_landings.extend(fresh);
    }
    fn resume_trip(&mut self,f:&HostSnapshot,frame:&Frame){
        let Some(t)=self.specialist.detached_trip else{return;};
        if self.gateway.pending(CommandScope::SpecialistTransport){return;}
        // A complete on-map census rules out the original transport at this
        // instant, but is not evidence that the passenger arrived.
        if f.complete_after(t.boarded)&&!f.own_handles.contains(&t.carrier.id.native){
            self.specialist.detached_trip=None;return;
        }
        let Some(c)=frame.carriers.iter().find(|c|raw_identity(c.who,t.carrier)&&own(f,c.who))else{return;};
        if c.count==0||c.count>1{
            // No remaining single-passenger duty; no completion/credit.
            self.specialist.detached_trip=None;return;
        }
        if c.count!=1||c.passenger!=Some(t.passenger)||f.own_handles.contains(&t.passenger.id.native){return;}
        let Some(anchor)=rebound_anchor(f,t.anchor)else{return;};
        let fresh=Trip{carrier:c.who,anchor,..t};
        self.specialist.detached_trip=None;self.specialist.trip=Some(fresh);
        self.seed_ferry_goal(fresh.carrier.id,fresh.anchor,(fresh.passenger.id.native,fresh.passenger.ty));
    }
    /// F4: retire one timed-out/uncertain specialist scope without leaving a
    /// permanently pending local obligation. Exact ticket history is archived
    /// by Gateway; local pending/trip/ferry goal/cooldown are cleared so the
    /// same actor/scope can be admitted again. Never credits success.
    fn abandon_specialist_pending(&mut self,frame:&Frame,scope:CommandScope,p:Pending,now:Tick){
        self.gateway.retire_timeout(scope);
        if !p.restored{
            self.l2.cancel(p.task);
            if let Some(peer)=p.peer{self.l2.cancel(peer);}
        }
        self.specialist.pending.remove(&scope);
        if let Some(t)=self.specialist.trip.take().or(self.specialist.detached_trip.take()){
            self.clear_ferry_goal(t.carrier.id);
        }
        if let Some((_,carrier))=transport_pair(p){
            for c in frame.carriers.iter().filter(|c|c.who.id.native==carrier){
                self.clear_ferry_goal(c.who.id);
                self.specialist.cooldown.insert(c.who.id,now.saturating_add(300));
            }
        }
        self.specialist.cooldown.insert(p.choice.who.id,now.saturating_add(300));
    }
    pub(super) fn observe_specialists(&mut self,f:&HostSnapshot,frame:&Frame)->Report{
        if !f.autonomous||frame.at!=f.now||f.stamp.tick!=f.now{return Report::Waiting;}
        let now=f.now;let mut report=self.observe_groups(f,frame);
        self.specialist.captured.retain(|_,s|now<s.until&&f.own_types.contains(&(s.id,s.ty)));
        self.specialist.cooldown.retain(|_,t|now<*t);
        self.specialist.target_cooldown.retain(|_,t|now<*t);
        // Reconciliation runs on incomplete enemy scans too. Own records
        // are independently exact; the complete flag gates new actions.
        for scope in self.specialist_scopes(){
            let Some(mut p)=self.specialist.pending.get(&scope).copied()else{continue;};
            if now<=p.sent{continue;}
            let q=p.choice;
            // Birth/Deployed/PassengerRemoved lifecycle facts (exact own-seat
            // events, never completion evidence) can prove that the object
            // identity or boarding this command addressed no longer exists.
            // Release the scope without claiming capture/repair/transport.
            {
                let mut raws=vec![q.who.id.native];
                if let Action::Board{carrier,..}=q.action{raws.push(carrier.id.native);}
                if let Action::Unload{passenger,..}=q.action{raws.push(passenger.id.native);}
                let life=self.lifecycle();
                let changed=!p.restored&&identity_changed(life,f,p.sent,&raws);
                let left=!p.restored&&match q.action{
                    Action::Board{carrier,..}=>passenger_left_after(life,f,carrier.id.native,q.who.id.native,p.sent),
                    _=>false,
                };
                if changed||left{
                    self.gateway.retire_timeout(scope);
                    if !p.restored{
                        self.l2.cancel(p.task);
                        if let Some(peer)=p.peer{self.l2.cancel(peer);}
                    }
                    self.specialist.pending.remove(&scope);
                    if scope==CommandScope::SpecialistTransport
                        &&let Some(t)=self.specialist.trip.take().or(self.specialist.detached_trip.take()){
                        self.clear_ferry_goal(t.carrier.id);
                    }
                    self.specialist.cooldown.insert(q.who.id,now.saturating_add(300));
                    report=Report::Observed;
                    continue;
                }
            }
            if scope==CommandScope::SpecialistTransport
                &&transport_pair(p).is_some_and(|pair|lost_endpoint(&self.specialist.losses,f,p.sent,pair)){
                // Never turn a lost passenger/carrier into an arrival. Wait
                // for the exact command to drain before freeing its scope.
                if gateway_settle_lost(&mut self.gateway,scope,p.task,&p.order,now){
                    if !p.restored{
                        self.l2.cancel(p.task);
                        if let Some(peer)=p.peer{self.l2.cancel(peer);}
                    }
                    self.specialist.pending.remove(&scope);
                    if let Some(t)=self.specialist.trip.take().or(self.specialist.detached_trip.take()){
                        self.clear_ferry_goal(t.carrier.id);
                    }
                    if let Some((_,carrier))=transport_pair(p){
                        for c in frame.carriers.iter().filter(|c|c.who.id.native==carrier){
                            self.clear_ferry_goal(c.who.id);
                            self.specialist.cooldown.insert(c.who.id,now.saturating_add(300));
                        }
                    }
                    self.specialist.cooldown.insert(q.who.id,now.saturating_add(300));
                    report=Report::Observed;
                }else if p.timed_out||now.saturating_sub(p.sent)>=900{
                    p.timed_out=true;
                    self.abandon_specialist_pending(frame,scope,p,now);
                    report=Report::Observed;
                    continue;
                }else{
                    self.specialist.pending.insert(scope,p);
                }
                continue;
            }
            // Non-transport own actor loss (KILLED or HouseTransferred) is
            // terminal failure once a later complete own census confirms the
            // actor is gone and the exact dispatch receipt allows settlement.
            // It is never converted into a capture/repair/infiltration success.
            if scope!=CommandScope::SpecialistTransport{
                let losses=&self.specialist.losses;
                let lost=lost_own(losses,f,p.sent,q.who.id.native)
                    ||match q.action{
                        Action::Board{carrier,..}=>lost_own(losses,f,p.sent,carrier.id.native),
                        Action::Unload{passenger,..}=>lost_own(losses,f,p.sent,passenger.id.native),
                        _=>false,
                    };
                let exact_repair=matches!(q.action,Action::Repair{..})&&p.event_at.is_some_and(|at|at<=now);
                if lost&&!exact_repair&&gateway_settle_lost(&mut self.gateway,scope,p.task,&p.order,now){
                    if !p.restored{
                        self.l2.cancel(p.task);
                        if let Some(peer)=p.peer{self.l2.cancel(peer);}
                    }
                    self.specialist.pending.remove(&scope);
                    if let Some(t)=self.specialist.trip.take().or(self.specialist.detached_trip.take()){
                        self.clear_ferry_goal(t.carrier.id);
                    }
                    self.specialist.cooldown.insert(q.who.id,now.saturating_add(300));
                    report=Report::Observed;
                    continue;
                }
            }
            if let Some(a)=frame.actors.iter().find(|a|if p.restored{raw_identity(a.who,q.who)}else{a.who==q.who})
                &&own(f,a.who)&&a.intent==Intent::Capture&&q.action.target().is_some_and(|t|a.target==t.raw||a.destination==t.raw){
                p.confirmed=true;
            }
            let mut new_trip=None;
            let mut delivered=false;
            let done=match q.action{
                Action::Board{carrier,anchor}=>{
                    let current=if p.restored{
                        frame.carriers.iter().find(|c|raw_identity(c.who,carrier)&&own(f,c.who))
                    }else{frame.carrier(carrier).filter(|c|own(f,c.who))};
                    let arrived=p.event_at.is_some_and(|at|at<=now)&&!f.own_handles.contains(&q.who.id.native)
                        &&current.is_some_and(|c|c.count==1&&c.passenger==Some(q.who));
                    if arrived{if let Some(c)=current{new_trip=Some(Trip{passenger:q.who,carrier:c.who,anchor,boarded:now});}}
                    arrived
                }
                Action::Unload{passenger,anchor}=>{
                    // Passenger is a current fresh on-map incarnation. No
                    // transfer of the old actor's lease or permission. An
                    // admitted single trip has count==1, for which native
                    // UnloadKeep is 0 (the stock/Ares keep of one applies to
                    // multi-cargo carriers, handled by group::unload_completion).
                    let current=if p.restored{frame.carriers.iter().find(|c|raw_identity(c.who,q.who)&&own(f,c.who))}
                        else{frame.carrier(q.who).filter(|c|own(f,c.who))};
                    delivered=p.event_at.is_some_and(|at|at<=now)
                        &&current.is_some_and(|c|c.count==0&&distance(c.at,anchor.at)<=2)
                        &&frame.actors.iter().any(|a|a.who.id.native==passenger.id.native&&a.who.ty==passenger.ty
                            &&a.who.id!=passenger.id&&own(f,a.who)&&distance(a.at,anchor.at)<=4&&a.hp>0);
                    delivered
                }
                Action::Capture{target}=>match target.kind{
                    // Bridge repair: positive visible non-damaged bridge-hut
                    // witness from Host, never an own-building capture claim.
                    TargetKind::Bridge=>frame.complete&&frame.targets.iter().any(|t|
                        t.raw==target.raw&&t.ty==target.ty&&t.at==target.at
                        &&t.kind==TargetKind::BridgeDone&&t.own.is_none()&&target_live(f,*t)),
                    // Bomb disarm: positive bomb-cleared marker on the same
                    // own carrier; carrier loss is handled by the loss branch.
                    // Own carriers may move while the engineer chases them;
                    // exact raw/type/own identity (including incarnation) is
                    // stronger than the initial cell, so position is not
                    // required to stay frozen for DisarmDone.
                    TargetKind::Disarm=>frame.complete&&frame.targets.iter().any(|t|
                        t.raw==target.raw&&t.ty==target.ty
                        &&t.kind==TargetKind::DisarmDone&&t.own==target.own
                        &&t.own.is_some()&&target_live(f,*t)),
                    _=>{
                        // Exact formerly visible position/type is now an own
                        // live building. Objective achieved, not kill/causal credit.
                        frame.targets.iter().any(|t|t.raw==target.raw&&t.ty==target.ty&&t.at==target.at
                            &&t.owner!=target.owner&&t.own.is_some()&&target_live(f,*t))
                    }
                }
                Action::Repair{target}=>{
                    if target.own.is_none()||self.specialist.repair_events||p.event_at.is_some(){
                        // Actual native effect is sufficient target evidence even
                        // if the receiver becomes fogged after the repair; a
                        // fresh own census proves consumption. No hidden reread.
                        p.event_at.is_some_and(|at|at<=now&&f.complete_after(p.sent))
                            &&!f.own_handles.contains(&q.who.id.native)
                    }else{
                        // Pre-extension own-only observation fallback; not a
                        // causal receipt. Foreign repair can never use it.
                        let current=if p.restored{frame.targets.iter().find(|t|t.raw==target.raw&&t.ty==target.ty&&t.at==target.at
                            &&t.kind==target.kind&&t.own.is_some()&&target_live(f,**t))}else{frame.target(target)};
                        p.confirmed&&!f.own_handles.contains(&q.who.id.native)&&current
                            .is_some_and(|t|t.owner==target.owner&&t.hp>target.hp&&t.hp==t.strength)
                    }
                }
                // Exact SpiedBy plus subsequent absence establishes the
                // native entry transaction, not a class-specific stolen effect.
                Action::Infiltrate{..}=>p.event_at.is_some_and(|at|at<=now)&&!f.own_handles.contains(&q.who.id.native),
                Action::Stage{..}|Action::GroupBoard{..}|Action::GroupUnload{..}
                    |Action::Attack{..}|Action::PlantC4{..}=>false,
            };
            // Native landing_pending bound: a landed passenger's post-exit
            // handoff window is 180 frames. Expiry abandons the obligation
            // (never success) and releases the scope/trip; active live cases
            // inside the window are unaffected.
            if !done&&let Action::Unload{..}=q.action&&let Some(at)=p.event_at
                &&!landing_pending(now,at){
                if !p.restored{
                    self.gateway.retire_timeout(scope);
                    self.l2.cancel(p.task);
                    if let Some(peer)=p.peer{self.l2.cancel(peer);}
                }
                self.specialist.pending.remove(&scope);
                if let Some(t)=self.specialist.trip.take().or(self.specialist.detached_trip.take()){
                    self.clear_ferry_goal(t.carrier.id);
                }
                self.specialist.cooldown.insert(q.who.id,now.saturating_add(300));
                report=Report::Observed;
                continue;
            }
            if done&&gateway_effect(&mut self.gateway,scope,p.task,&p.order,now){
                if !p.restored{
                    self.l2.observe(p.task,Evidence::Satisfied,now);
                    self.l2.cancel(p.task);
                    if let Some(peer)=p.peer{self.l2.cancel(peer);}
                }
                self.specialist.pending.remove(&scope);
                if let Action::Capture{target}=q.action
                    &&matches!(target.kind,TargetKind::Capture|TargetKind::EnemyCapture){
                    if let Some(t)=frame.targets.iter().find(|t|t.raw==target.raw&&t.ty==target.ty&&t.at==target.at
                        &&t.owner!=target.owner&&t.own.is_some()&&target_live(f,**t)){
                        if let Some(id)=t.own{
                            if self.specialist.captured.len()>=8{
                                if let Some(key)=self.specialist.captured.iter().min_by_key(|(_,s)|s.until).map(|(k,_)|*k){self.specialist.captured.remove(&key);}
                            }
                            self.specialist.captured.insert((t.raw,t.ty),CapturedSite{id,ty:t.ty,at:t.at,until:now.saturating_add(3600)});
                        }
                    }
                }
                if let Some(t)=q.action.target(){
                    self.specialist.target_cooldown.insert((t.raw,t.ty),now.saturating_add(1800));
                }
                if let Some(t)=new_trip{
                    if p.restored{
                        // Rebind only upon a fresh current actor, anchor and
                        // exact manifest. No restored ferry lease.
                        self.specialist.detached_trip=Some(t);
                    }else{
                        self.specialist.trip=Some(t);
                        self.seed_ferry_goal(t.carrier.id,t.anchor,(t.passenger.id.native,t.passenger.ty));
                    }
                }
                if delivered{
                    self.specialist.trip=None;self.specialist.detached_trip=None;
                    self.clear_ferry_goal(q.who.id);
                    if let Some(c)=frame.carriers.iter().find(|c|raw_identity(c.who,q.who)&&own(f,c.who)){
                        self.clear_ferry_goal(c.who.id);
                        self.specialist.cooldown.insert(c.who.id,now.saturating_add(300));
                    }
                }
                report=Report::Observed;
            }else if p.timed_out||now.saturating_sub(p.sent)>=900{
                p.timed_out=true;
                self.abandon_specialist_pending(frame,scope,p,now);
                report=Report::Observed;
            }else{
                self.specialist.pending.insert(scope,p);
            }
        }
        let move_ids:Vec<_>=self.specialist.moves.keys().copied().collect();
        for id in move_ids{
            let Some(d)=self.specialist.moves.get(&id).copied()else{continue;};
            let Action::Stage{post,..}=d.choice.action else{continue;};
            if lost_own(&self.specialist.losses,f,d.sent,d.choice.who.id.native)
                ||identity_changed(self.lifecycle(),f,d.sent,&[d.choice.who.id.native]){
                self.l2.cancel(d.task);self.specialist.moves.remove(&id);
                self.specialist.cooldown.insert(id,now.saturating_add(180));
                report=Report::Observed;
                continue;
            }
            let arrived=now>d.sent&&frame.actor(d.choice.who).is_some_and(|a|own(f,a.who)&&a.at==post&&a.intent==Intent::Idle&&a.target==0&&a.destination==0);
            if arrived{
                self.gateway.observe_reversible(id,d.task,d.revision,&d.order,now);
                self.l2.observe(d.task,Evidence::Satisfied,now);report=Report::Observed;
            }
            if arrived||now.saturating_sub(d.sent)>=240||!f.own_types.contains(&(id,d.choice.who.ty)){
                self.l2.cancel(d.task);self.specialist.moves.remove(&id);
                self.specialist.cooldown.insert(id,now.saturating_add(if arrived{30}else{180}));
            }
        }
        // F3 errands: exact positive events settle; disappearance/loss/revocation/target loss/timeout fail, never fake success.
        let errand_ids:Vec<ActorId>=self.specialist.errands.keys().copied().collect();
        for id in errand_ids{
            let Some(mut d)=self.specialist.errands.get(&id).copied()else{continue;};
            if now<=d.sent{continue;}
            let positive=match d.kind{
                ErrandKind::Suicide|ErrandKind::Bomb=>d.effect_at,
                ErrandKind::C4=>d.planted_at.or(d.effect_at),
            };
            if positive.is_some_and(|at|at<=now){
                self.l2.observe(d.task,Evidence::Satisfied,now);
                self.l2.cancel(d.task);
                let _=self.gateway.observe_reversible(id,d.task,d.revision,&d.order,now);
                self.specialist.errands.remove(&id);
                self.specialist.target_cooldown.insert((d.target.raw,d.target.ty),now.saturating_add(600));
                self.specialist.cooldown.insert(id,now.saturating_add(30));
                report=Report::Observed;
                continue;
            }
            let life=self.lifecycle();
            let lost=lost_own(&self.specialist.losses,f,d.sent,id.native)
                ||identity_changed(life,f,d.sent,&[id.native]);
            let actor_live=own(f,d.choice.who)&&f.own_types.contains(&(d.choice.who.id,d.choice.who.ty));
            let target_present=!frame.complete||frame.targets.iter().any(|t|
                t.raw==d.target.raw&&t.ty==d.target.ty&&t.kind==d.target.kind&&t.own==d.target.own);
            if lost||!actor_live||!target_live(f,d.target)||!target_present{
                self.l2.cancel(d.task);
                self.specialist.errands.remove(&id);
                self.specialist.cooldown.insert(id,now.saturating_add(if lost||!actor_live{300}else{90}));
                report=Report::Observed;
                continue;
            }
            if let Some(a)=frame.actor(d.choice.who).filter(|a|a.who==d.choice.who)
                &&a.target==d.target.raw{d.confirmed=true;}
            if d.timed_out||now.saturating_sub(d.sent)>=900{
                d.timed_out=true;
                self.l2.cancel(d.task);
                self.specialist.errands.remove(&id);
                self.specialist.cooldown.insert(id,now.saturating_add(300));
                report=Report::Observed;
                continue;
            }
            self.specialist.errands.insert(id,d);
        }
        if !self.gateway.pending(CommandScope::SpecialistTransport)
            &&let Some(t)=self.specialist.trip.or(self.specialist.detached_trip)
            &&lost_endpoint(&self.specialist.losses,f,t.boarded,(t.passenger.id.native,t.carrier.id.native)){
            self.specialist.trip=None;self.specialist.detached_trip=None;
            self.clear_ferry_goal(t.carrier.id);
            report=Report::Observed;
        }
        // An unauthorized or changed manifest cannot create an unload
        // ticket. Missing detailed rows remain unknown, not empty cargo.
        if let Some(t)=self.specialist.trip
            &&!self.gateway.pending(CommandScope::SpecialistTransport)
            &&(f.complete_after(t.boarded)&&!f.own_handles.contains(&t.carrier.id.native)
                ||f.own_types.iter().any(|(id,ty)|id.native==t.carrier.id.native&&(*id!=t.carrier.id||*ty!=t.carrier.ty))
                ||!anchor_live(f,t.anchor)
                ||identity_changed(self.lifecycle(),f,t.boarded,&[t.carrier.id.native])
                ||passenger_left_after(self.lifecycle(),f,t.carrier.id.native,t.passenger.id.native,t.boarded)
                    &&!self.gateway.pending(CommandScope::SpecialistTransport)
                ||frame.carrier(t.carrier).is_some_and(|c|c.count==0||c.count>1
                    ||c.passenger.is_some_and(|p|p!=t.passenger))){
            self.specialist.trip=None;self.clear_ferry_goal(t.carrier.id);
        }
        self.resume_trip(f,frame);
        // Loss evidence is retained only while an exact pending obligation,
        // move duty or trip still references that raw identity.
        let mut keep=BTreeSet::new();
        if let Some(t)=self.specialist.trip.or(self.specialist.detached_trip){
            keep.insert(t.passenger.id.native);keep.insert(t.carrier.id.native);
        }
        for d in self.specialist.moves.values(){keep.insert(d.choice.who.id.native);}
        for p in self.specialist.pending.values(){
            keep.insert(p.choice.who.id.native);
            if let Action::Board{carrier,..}=p.choice.action{keep.insert(carrier.id.native);}
            if let Action::Unload{passenger,..}=p.choice.action{keep.insert(passenger.id.native);}
        }
        for d in self.specialist.errands.values(){keep.insert(d.choice.who.id.native);}
        self.specialist.losses.retain(|raw,_|keep.contains(raw));
        self.sync_sea_landings(f,frame,now);
        report
    }
    pub(super) fn specialist_step(&mut self,f:&HostSnapshot,frame:&Frame,
        _sink:&mut impl CommandSink<Order>)->(Report,bool){
        if !f.autonomous||frame.at!=f.now||f.stamp.tick!=f.now{return(Report::Waiting,false);}
        let now=f.now;
        let report=self.observe_specialists(f,frame);
        let (group_report,attempted)=self.group_step(f,frame,_sink);
        if attempted{return(if group_report==Report::Submitted{group_report}else{report},true);}
        let blocked=self.specialist_blocked();
        let mut candidates=frame.choices.clone();
        candidates.sort_by_key(|q|(std::cmp::Reverse(q.utility),q.who.id));
        let mut errand_attempted=false;
        let mut used_actors:BTreeSet<ActorId>=BTreeSet::new();
        let mut used_targets:BTreeSet<(i64,i64)>=BTreeSet::new();
        let (mut suicide_n,mut bomb_n,mut c4_n)=(0usize,0usize,0usize);
        for q in candidates{
            if q.who.id.session!=self.session||blocked.contains(&q.who.id.native)
                ||(q.action.requires_target_lane()&&q.action.scope().is_none())
                ||matches!(q.action,Action::Stage{target,..} if !target_lane_encodable(target.kind,target))
                ||self.specialist.trip.is_some_and(|t|t.carrier==q.who&&!matches!(q.action,Action::Unload{..}))
                ||self.specialist.cooldown.contains_key(&q.who.id)||self.specialist.moves.contains_key(&q.who.id)
                ||self.specialist.errands.contains_key(&q.who.id)||used_actors.contains(&q.who.id)
                ||self.l2.holder(&Resource::Actor(q.who.id)).is_some()
                ||q.action.scope().is_some_and(|s|self.gateway.pending(s))
                ||q.action.target().is_some_and(|t|self.specialist.target_cooldown.contains_key(&(t.raw,t.ty)))
                ||q.action.target().is_some_and(|t|self.specialist_target_pending(t))
                ||matches!(q.action,Action::Stage{target,..} if match target.kind{
                    TargetKind::Capture|TargetKind::EnemyCapture|TargetKind::Bridge
                        |TargetKind::Disarm|TargetKind::Repair=>self.specialist_target_pending(target),
                    TargetKind::Spy=>!self.specialist.spy_enabled||self.specialist_target_pending(target),
                    TargetKind::Depot|TargetKind::BridgeDone|TargetKind::DisarmDone
                        |TargetKind::Errand|TargetKind::PlantC4=>false,
                    TargetKind::Garrison=>self.gateway.pending(CommandScope::SpecialistGarrison),
                })
                ||!frame.admitted(f,q,self.specialist.trip,self.specialist.enabled,self.specialist.spy_enabled,self.specialist.repair_events){continue;}
            if let Some(kind)=errand_kind_for(&frame,q){
                let count=match kind{ErrandKind::Suicide=>suicide_n,ErrandKind::Bomb=>bomb_n,ErrandKind::C4=>c4_n};
                if count>=errand_cap(kind){continue;}
                let Some(t)=q.action.target()else{continue;};
                if used_targets.contains(&(t.raw,t.ty)){continue;}
                let Some(order)=errand_order(f,q)else{continue;};
                let claims=vec![Resource::Shared(format!("specialist.target:{}",t.raw))];
                let spec=TaskSpec{actor:q.who.id,domain:Domain::Forces,goal:order,claims,
                    deadline:now.saturating_add(900),no_progress_limit:300};
                let intent=Box::new(ErrandIntent{q,order,now,kind,target:t});
                match self.w15_collect_new_task(f,passes::SPECIALIST,spec,
                    &BTreeSet::new(),DomainCollectOptions::default(),intent){
                    DomainCollectResult::Collected(_)=>{
                        used_actors.insert(q.who.id);used_targets.insert((t.raw,t.ty));
                        match kind{ErrandKind::Suicide=>suicide_n+=1,ErrandKind::Bomb=>bomb_n+=1,ErrandKind::C4=>c4_n+=1}
                        errand_attempted=true;continue;
                    }
                    DomainCollectResult::Deferred=>continue,
                    DomainCollectResult::Rejected=>{
                        self.specialist.cooldown.insert(q.who.id,now.saturating_add(90));continue;
                    }
                }
            }
            if errand_attempted{break;}
            let order=Order::Specialist{who:q.who,at:q.at.cell,action:q.action};
            let mut claims=Vec::new();
            if let Action::Stage{post,..}=q.action{claims.push(Resource::Shared(format!("combat.post:{}",post.cell.0)));}
            if let Some(t)=q.action.target(){claims.push(Resource::Shared(format!("specialist.target:{}",t.raw)));}
            if let Action::Board{carrier,..}=q.action{
                // Action::Board is the multi-TaskSpec path: primary actor task
                // + carrier peer task must be admitted atomically. Use Core
                // HOOK-12H-16 batch collect (single Host action = primary);
                // never pre-assign or assign in a callback.
                if blocked.contains(&carrier.id.native){continue;}
                let actor_id=q.who.id;
                let primary_spec=TaskSpec{actor:actor_id,domain:Domain::Forces,goal:order,
                    claims:claims.clone(),deadline:now.saturating_add(1200),no_progress_limit:1200};
                let carrier_spec=TaskSpec{actor:carrier.id,domain:Domain::Forces,goal:order,
                    claims:vec![],deadline:now.saturating_add(1200),no_progress_limit:1200};
                let intent=Box::new(SpecialistBatchIntent{q,order,now});
                let tasks=vec![
                    (primary_spec,order,Some(intent as Box<dyn DomainIntent>)),
                    (carrier_spec,order,None),
                ];
                return match self.w15_collect_new_tasks(f,passes::SPECIALIST,tasks,
                    &BTreeSet::new(),DomainCollectOptions::default()){
                    DomainCollectResult::Collected(_)=>(report,true),
                    DomainCollectResult::Deferred=> (report,false),
                    DomainCollectResult::Rejected=>{
                        self.specialist.cooldown.insert(actor_id,now.saturating_add(90));
                        (report,false)
                    }
                };
            }
            // Single-TaskSpec W15 collect path (Capture/EnemyCapture/Bridge/
            // Disarm/Repair/Spy/Stage/Depot/Garrison/Unload). Collect only: no
            // pre-assign, pending state or submit_order/sink here; the unified
            // main batch commits at frame end and SpecialistIntent runs once.
            let actor_id=q.who.id;
            let spec=TaskSpec{actor:actor_id,domain:Domain::Forces,goal:order,claims,
                deadline:now.saturating_add(1200),no_progress_limit:1200};
            let intent=Box::new(SpecialistIntent{q,order,now});
            return match self.w15_collect_new_task(f,passes::SPECIALIST,spec,
                &BTreeSet::new(),DomainCollectOptions::default(),intent){
                DomainCollectResult::Collected(_)=>(report,true),
                DomainCollectResult::Deferred|DomainCollectResult::Rejected=>{
                    // Original non-Submitted failure branch: the backend never
                    // creates an L2 task for collect Deferred/Rejected; apply
                    // the same retry cooldown without any pre-assigned task.
                    self.specialist.cooldown.insert(actor_id,now.saturating_add(90));
                    (report,false)
                }
            };
        }
        (report,errand_attempted)
    }
}


#[cfg(test)]
mod final_loss_evidence_tests {
    use super::*;
    use crate::core::{Authority, Fact, snapshot::SnapshotStamp};
    use crate::ra2::runtime::{AuxiliaryLines, Line};

    #[test]
    fn round20_transport_loss_requires_later_consistent_census() {
        let mut f=HostSnapshot{
            native_production:None,
            stamp:SnapshotStamp{tick:12,revision:12,host_generation:Fact::Unknown},
            own_handles:vec![],own_types:vec![],own_pages:1,
            native_land:None,auxiliary:AuxiliaryLines::default(),
            defense:Default::default(),aux_production:Default::default(),
            autonomous:true,power:Some(100),now:12,auth:Authority::default(),
            assets:vec![],offers:vec![],cash:0,line:Line::Empty,
            site:None,front:None,district:None,
        };
        let losses=[(20,12)].into_iter().collect();
        assert!(!lost_endpoint(&losses,&f,10,(20,21)));
        f.now=13;f.stamp.tick=13;
        f.own_types.push((ActorId{session:1,native:20,incarnation:1},70));
        assert!(!lost_endpoint(&losses,&f,10,(20,21)));
        f.own_types.clear();f.own_pages=0;
        assert!(!lost_endpoint(&losses,&f,10,(20,21)));
        f.own_pages=1;f.own_handles.push(20);
        assert!(!lost_endpoint(&losses,&f,10,(20,21)));
        f.own_handles.clear();
        assert!(lost_endpoint(&losses,&f,10,(20,21)));
    }
    #[test]
    fn abandon_pending_retires_scope_and_clears_trip_task_and_cooldown(){
        struct T(NativeTicket);
        impl CommandSink<Order> for T{
            fn submit(&mut self,_:ActorId,_:&Order)->bool{true}
            fn submit_with_ticket(&mut self,_:ActorId,_:&Order)->(bool,Option<NativeTicket>){(true,Some(self.0))}
        }
        let who=Identity{id:ActorId{session:1,native:20,incarnation:20},ty:120};
        let carrier=Identity{id:ActorId{session:1,native:21,incarnation:21},ty:121};
        let at=Post{cell:CellKey(1+i64::from(8)+512*i64::from(10)),xy:(8,10)};
        let anchor=Pad{id:carrier.id,ty:carrier.ty,at:Post{cell:CellKey(2),xy:(22,10)}};
        let action=Action::Board{carrier,anchor};
        let order=Order::Specialist{who,at:at.cell,action};
        let auth=Authority{epoch:1,allowed:[(who.id,Domain::Forces)].into()};
        let mut rt=Runtime::new(1,1,1);
        let task=rt.l2.assign(TaskSpec{actor:who.id,domain:Domain::Forces,goal:order,claims:vec![],
            deadline:1200,no_progress_limit:1200},&auth,10).unwrap();
        let revision=rt.l2.task(task).unwrap().revision;
        let ticket=NativeTicket{owner:3,key:10u64<<32};
        assert_eq!(rt.gateway.submit_guarded(CommandScope::SpecialistTransport,&rt.l2,&auth,10,
            Proposal{task,revision,actor:who.id,domain:Domain::Forces,action:order},
            &mut T(ticket)),Submit::Submitted);
        rt.specialist.trip=Some(Trip{passenger:who,carrier,anchor,boarded:10});
        let p=Pending{task,peer:None,choice:Choice{who,at,action,utility:1},order,sent:10,
            event_at:None,confirmed:false,timed_out:true,restored:false};
        rt.abandon_specialist_pending(&Frame::default(),CommandScope::SpecialistTransport,p,901);
        assert!(!rt.gateway.pending(CommandScope::SpecialistTransport),"retire releases guarded scope");
        assert!(rt.specialist.pending.is_empty(),"no local pending remains");
        assert!(rt.specialist.trip.is_none(),"tracked trip must not linger");
        assert!(rt.l2.task(task).is_none_or(|t|!t.state.active()));
        assert!(rt.gateway.last(who.id).is_none(),"late exact tickets are isolated");
        assert_eq!(rt.specialist.cooldown.get(&who.id),Some(&1201));
    }
}

#[cfg(test)]
mod batch4_api_tests{
    use super::*;
    #[test]
    fn spy_proposal_matches_exact_actor_target_and_tick(){
        let mut pending=BTreeMap::from([(7,SpyProposal{target:42,cell:(20,20),at:10,purpose:21,permanent:None})]);
        assert!(take_spy_proposal(&mut pending,10,8,42).is_none());
        assert!(take_spy_proposal(&mut pending,10,7,43).is_none());
        assert!(take_spy_proposal(&mut pending,11,7,42).is_none());
        assert_eq!(take_spy_proposal(&mut pending,10,7,42).unwrap().purpose,21);
        assert!(take_spy_proposal(&mut pending,10,7,42).is_none());
    }
    #[test]
    fn power_spy_mission_live_respects_native_capture_and_age_bound(){
        assert!(power_spy_mission_live(true,true,900));
        assert!(power_spy_mission_live(false,false,74));
        assert!(!power_spy_mission_live(false,false,75));
        assert!(!power_spy_mission_live(false,true,0));
    }
    #[test]
    fn ferry_eta_saves_requires_real_speed_scaled_savings(){
        assert!(ferry_eta_saves(false,10,4,5,2,2,8,2));
        assert!(!ferry_eta_saves(true,10,4,5,2,2,8,2));
        assert!(ferry_eta_saves(true,60,4,20,1,2,52,7));
        assert!(!ferry_eta_saves(true,60,4,20,1,200,52,7));
        assert!(ferry_eta_saves(true,60,4,12,2,0,54,4));
        assert!(!ferry_eta_saves(true,8,4,12,2,0,6,2));
        assert!(!ferry_eta_saves(true,60,4,12,0,100,54,4));
        assert!(!ferry_eta_saves(true,60,4,0,0,0,54,4));
    }
}

#[cfg(test)]
mod w15_specialist_collect_tests{
    use super::*;
    use crate::core::snapshot::SnapshotStamp;
    use crate::core::{ActorId,Authority,CommandScope,CommandSink,Domain,Fact,Resource,TaskSpec,Tick};
    use crate::ra2::CellKey;
    use crate::ra2::runtime::{AuxiliaryLines,Line as RuntimeLine};
    use std::collections::BTreeSet;
    fn aid(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:n as u64}}
    fn who(n:i64)->Identity{Identity{id:aid(n),ty:100+n}}
    fn post(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn target(raw:i64)->Target{Target{raw,ty:191,owner:2,at:post(9,10),hp:200,strength:400,
        kind:TargetKind::Capture,own:None}}
    fn host(now:Tick)->HostSnapshot{
        let a=aid(20);let b=aid(21);let mut auth=Authority::default();auth.epoch=1;
        auth.allowed.insert((a,Domain::Forces));auth.allowed.insert((b,Domain::Forces));
        HostSnapshot{native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:vec![a.native,b.native],own_types:vec![(a,70),(b,121)],own_pages:1,
            auxiliary:AuxiliaryLines::default(),native_land:None,
            defense:Default::default(),aux_production:Default::default(),
            autonomous:true,power:Some(100),now,auth,assets:vec![],offers:vec![],cash:0,
            line:RuntimeLine::Empty,site:None,front:None,district:None}
    }
    #[derive(Default)]
    struct Sink{orders:Vec<(ActorId,Order)>,attempts:usize,reject:bool}
    impl CommandSink<Order> for Sink{
        fn submit(&mut self,actor:ActorId,action:&Order)->bool{
            self.attempts+=1;if self.reject{return false;}
            self.orders.push((actor,*action));true
        }
    }
    fn ask(raw:i64)->(Choice,Order){
        let action=Action::Capture{target:target(raw)};
        let q=Choice{who:who(20),at:post(8,10),action,utility:1};
        let order=Order::Specialist{who:q.who,at:q.at.cell,action};
        (q,order)
    }
    #[test]
    fn specialist_single_task_collect_has_no_side_effects_and_callbacks_once(){
        let f=host(10);let mut r=Runtime::new(1,1,1);
        r.w15_begin_frame(&f).unwrap();
        let (q,order)=ask(91);let a=q.who.id;
        let spec=TaskSpec{actor:a,domain:Domain::Forces,goal:order,
            claims:vec![Resource::Shared("specialist.target:91".into())],
            deadline:1210,no_progress_limit:1200};
        let token=match r.w15_collect_new_task(&f,passes::SPECIALIST,spec,
            &BTreeSet::new(),DomainCollectOptions::default(),
            Box::new(SpecialistIntent{q,order,now:10})){
            DomainCollectResult::Collected(t)=>t,other=>panic!("collect failed: {other:?}"),
        };
        // Collect is side-effect free: no owner pending/cooldown, no L2 task,
        // no sink attempt, no committed outcome yet.
        assert!(r.specialist.pending.is_empty());
        assert!(r.specialist.moves.is_empty());
        assert!(r.specialist.cooldown.is_empty());
        assert!(r.l2.task_ids().is_empty());
        assert_eq!(r.l2.reservation_count(),0);
        assert!(r.l2.holder(&Resource::Actor(a)).is_none());
        assert!(r.w15_domain_outcome(token).is_none());
        let mut sink=Sink::default();
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert_eq!(sink.attempts,1);
        assert_eq!(sink.orders,vec![(a,order)]);
        assert_eq!(r.specialist.pending.len(),1);
        // DR-12H-05 (Round23): pending is keyed by the exact target dynamic
        // lane scope exposed through public Action::lane_scope(); fixed
        // SpecialistCapture remains only a legacy restored-snapshot key.
        let lane=q.action.lane_scope().expect("target-keyed lane scope");
        assert!(matches!(lane,CommandScope::Deployment(v) if v<0));
        let p=r.specialist.pending.get(&lane).copied().unwrap();
        assert_eq!(p.order,order);assert_eq!(p.peer,None);assert_eq!(p.sent,10);
        let outcome=r.w15_domain_outcome(token).cloned();
        assert!(matches!(outcome,
            Some(DomainCommitOutcome::Submitted{task,revision,..}) if task==p.task&&revision==1));
        // Re-running commit with no new collect must not invoke the callback again.
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Waiting);
        assert_eq!(sink.attempts,1);assert_eq!(r.specialist.pending.len(),1);
    }
    #[test]
    fn specialist_failure_cools_actor_and_rejected_replace_restores_old_task(){
        let f=host(10);let mut r=Runtime::new(1,1,1);let a=aid(20);
        let old_order=ask(92).1;
        let old=r.l2.assign(TaskSpec{actor:a,domain:Domain::Forces,goal:old_order,
            claims:vec![],deadline:100,no_progress_limit:100},&f.auth,9).unwrap();
        let old_rev=r.l2.task(old).unwrap().revision;
        r.w15_begin_frame(&f).unwrap();
        let (q,order)=ask(91);
        let spec=TaskSpec{actor:a,domain:Domain::Forces,goal:order,
            claims:vec![Resource::Shared("specialist.target:91".into())],
            deadline:1210,no_progress_limit:1200};
        let replace=BTreeSet::from([old]);
        let token=match r.w15_collect_new_task(&f,passes::SPECIALIST,spec,
            &replace,DomainCollectOptions::default(),
            Box::new(SpecialistIntent{q,order,now:10})){
            DomainCollectResult::Collected(t)=>t,other=>panic!("collect failed: {other:?}"),
        };
        // Old task is not touched by collect; callback/rollback handle it at commit.
        assert!(r.l2.task(old).is_some_and(|t|t.state.active()&&t.revision==old_rev));
        let mut sink=Sink{reject:true,..Default::default()};
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Waiting);
        assert_eq!(sink.attempts,1);
        assert_eq!(r.w15_domain_outcome(token),Some(&DomainCommitOutcome::Rejected));
        assert!(r.specialist.pending.is_empty()&&r.specialist.moves.is_empty());
        assert_eq!(r.specialist.cooldown.get(&a),Some(&100));
        // Host reject rolled back the new task and restored the exact old task.
        assert_eq!(r.l2.holder(&Resource::Actor(a)),Some(old));
        assert!(r.l2.task(old).is_some_and(|t|t.state.active()&&t.revision==old_rev
            &&t.spec.goal==old_order));
    }
    fn board_ask()->(Choice,Order){
        let carrier=Identity{id:aid(21),ty:121};
        let anchor=Pad{id:carrier.id,ty:carrier.ty,at:post(22,14)};
        let action=Action::Board{carrier,anchor};
        let q=Choice{who:who(20),at:post(8,10),action,utility:1};
        let order=Order::Specialist{who:q.who,at:q.at.cell,action};
        (q,order)
    }
    #[test]
    fn specialist_board_batch_collect_is_atomic_and_writes_peer_once(){
        let f=host(10);let mut r=Runtime::new(1,1,1);
        r.w15_begin_frame(&f).unwrap();
        let (q,order)=board_ask();let actor=q.who.id;
        let Action::Board{carrier,..}=q.action else{panic!("board")};
        let primary=TaskSpec{actor,domain:Domain::Forces,goal:order,claims:vec![],deadline:1210,no_progress_limit:1200};
        let member=TaskSpec{actor:carrier.id,domain:Domain::Forces,goal:order,claims:vec![],deadline:1210,no_progress_limit:1200};
        let tasks=vec![
            (primary,order,Some(Box::new(SpecialistBatchIntent{q,order,now:10}) as Box<dyn DomainIntent>)),
            (member,order,None),
        ];
        let token=match r.w15_collect_new_tasks(&f,passes::SPECIALIST,tasks,
            &BTreeSet::new(),DomainCollectOptions::default()){
            DomainCollectResult::Collected(t)=>t,other=>panic!("collect failed: {other:?}"),
        };
        // Collect creates neither task nor owner state for primary or peer.
        assert!(r.l2.task_ids().is_empty());
        assert!(r.l2.holder(&Resource::Actor(actor)).is_none());
        assert!(r.l2.holder(&Resource::Actor(carrier.id)).is_none());
        assert!(r.specialist.pending.is_empty());
        assert!(r.specialist.cooldown.is_empty());
        let mut sink=Sink::default();
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert_eq!(sink.attempts,1,"only the primary action is sent to Host sink");
        assert_eq!(sink.orders,vec![(actor,order)]);
        let outcomes=r.w15_domain_batch_outcomes(token).map(|v|v.to_vec()).unwrap();
        assert_eq!(outcomes.len(),2);
        let task0=match &outcomes[0]{DomainCommitOutcome::Submitted{task,revision,..}=>{
            assert_eq!(*revision,1);*task},other=>panic!("primary: {other:?}")};
        let task1=match &outcomes[1]{DomainCommitOutcome::Submitted{task,revision,..}=>{
            assert_eq!(*revision,1);*task},other=>panic!("member: {other:?}")};
        assert_ne!(task0,task1);
        assert_eq!(r.l2.holder(&Resource::Actor(actor)),Some(task0));
        assert_eq!(r.l2.holder(&Resource::Actor(carrier.id)),Some(task1));
        let p=r.specialist.pending.get(&CommandScope::SpecialistTransport).copied().unwrap();
        assert_eq!(p.task,task0);assert_eq!(p.peer,Some(task1));
        assert_eq!(p.sent,10);assert!(!p.restored&&!p.timed_out);
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Waiting);
        assert_eq!(sink.attempts,1);assert_eq!(r.specialist.pending.len(),1);
    }
    #[test]
    fn specialist_board_batch_reject_rolls_back_both_tasks_and_cools_actor(){
        let f=host(10);let mut r=Runtime::new(1,1,1);
        r.w15_begin_frame(&f).unwrap();
        let (q,order)=board_ask();let actor=q.who.id;
        let Action::Board{carrier,..}=q.action else{panic!("board")};
        let primary=TaskSpec{actor,domain:Domain::Forces,goal:order,claims:vec![],deadline:1210,no_progress_limit:1200};
        let member=TaskSpec{actor:carrier.id,domain:Domain::Forces,goal:order,claims:vec![],deadline:1210,no_progress_limit:1200};
        let tasks=vec![
            (primary,order,Some(Box::new(SpecialistBatchIntent{q,order,now:10}) as Box<dyn DomainIntent>)),
            (member,order,None),
        ];
        let token=match r.w15_collect_new_tasks(&f,passes::SPECIALIST,tasks,
            &BTreeSet::new(),DomainCollectOptions::default()){
            DomainCollectResult::Collected(t)=>t,other=>panic!("collect failed: {other:?}"),
        };
        let mut sink=Sink{reject:true,..Default::default()};
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Waiting);
        assert_eq!(sink.attempts,1);assert!(sink.orders.is_empty());
        let outcomes=r.w15_domain_batch_outcomes(token).map(|v|v.to_vec()).unwrap();
        assert_eq!(outcomes.len(),2);
        assert!(outcomes.iter().all(|o|!matches!(o,DomainCommitOutcome::Submitted{..})));
        assert!(matches!(outcomes[0],DomainCommitOutcome::Rejected));
        assert_eq!(outcomes[0],outcomes[1]);
        assert!(r.specialist.pending.is_empty()&&r.specialist.moves.is_empty());
        assert_eq!(r.specialist.cooldown.get(&actor),Some(&100));
        assert!(r.l2.active_ids().is_empty());
        assert!(r.l2.holder(&Resource::Actor(actor)).is_none());
        assert!(r.l2.holder(&Resource::Actor(carrier.id)).is_none());
    }
}

#[cfg(test)]
mod sea_landing_state_tests{
    use super::*;
    use crate::core::snapshot::SnapshotStamp;
    use crate::core::{ActorId,Authority,Domain,Fact,Tick};
    use crate::ra2::CellKey;
    use crate::ra2::runtime::{Asset,AuxiliaryLines,Line as RuntimeLine,Role};
    fn aid(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:n as u64}}
    fn post(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn host(now:Tick)->HostSnapshot{
        let mut auth=Authority::default();auth.epoch=1;
        for n in [20,30]{auth.allowed.insert((aid(n),Domain::Forces));}
        HostSnapshot{native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:vec![20,30],own_types:vec![(aid(20),120),(aid(30),130)],own_pages:1,
            auxiliary:AuxiliaryLines::default(),native_land:None,
            defense:Default::default(),aux_production:Default::default(),
            autonomous:true,power:Some(100),now,auth,assets:vec![],offers:vec![],cash:0,
            line:RuntimeLine::Empty,site:None,front:None,district:None}
    }
    fn frame(at:Tick,sea:Vec<(i64,Post)>)->Frame{Frame{groups:Default::default(),at,
        complete:true,actors:vec![],carriers:vec![],targets:vec![],choices:vec![],sea_landings:sea}}
    fn trip(drop:Post)->Trip{Trip{passenger:Identity{id:aid(20),ty:120},
        carrier:Identity{id:aid(30),ty:130},
        anchor:Pad{id:aid(31),ty:131,at:drop},boarded:10}}
    #[test]
    fn sea_landing_state_syncs_host_frame_and_tracks_active_returning_prune(){
        let f=host(15);let mut r=Runtime::new(1,1,1);
        let drop=post(9,10);r.specialist.trip=Some(trip(drop));
        let fr=frame(15,vec![(30,drop)]);
        r.sync_sea_landings(&f,&fr,15);
        assert_eq!(r.specialist.sea_landings.len(),1);
        assert_eq!(r.specialist_sea_landings(),vec![(30,drop)]);
        let sl=r.specialist.sea_landings.get(&30).unwrap();
        assert_eq!(sl.carrier,Identity{id:aid(30),ty:130});
        assert_eq!(sl.drop,drop);
        assert_eq!(sl.target,aid(31));
        assert_eq!(sl.shuttle.sea_landing(),Some((aid(31),(9,10))));
        assert_eq!(sl.shuttle.passengers.len(),1);
        assert!(sl.shuttle.passengers[0].boarded);
        assert!(sl.retired_at.is_none());
        // Repeated sync of same frame is idempotent (no duplicate entry/cargo).
        r.sync_sea_landings(&f,&fr,15);
        assert_eq!(r.specialist.sea_landings.len(),1);
        assert_eq!(r.specialist_sea_landings(),vec![(30,drop)]);
        // Pending disappears (unload/timeout/cancel): returning, not active, no fake success.
        let empty=frame(16,vec![]);
        r.sync_sea_landings(&f,&empty,16);
        assert!(r.specialist_sea_landings().is_empty());
        let sl=r.specialist.sea_landings.get(&30).unwrap();
        assert!(sl.shuttle.returning);assert_eq!(sl.retired_at,Some(16));
        assert_eq!(sl.shuttle.sea_landing(),None);
        // Late/fresh legal landing before retirement reactivates same real source.
        let fr2=frame(20,vec![(30,drop)]);
        r.sync_sea_landings(&f,&fr2,20);
        assert_eq!(r.specialist_sea_landings(),vec![(30,drop)]);
        let sl=r.specialist.sea_landings.get(&30).unwrap();
        assert!(!sl.shuttle.returning);assert!(sl.retired_at.is_none());
        // Disappearance then bounded retirement prunes after 180 frames.
        let gone=frame(21,vec![]);
        r.sync_sea_landings(&f,&gone,21);
        assert!(r.specialist.sea_landings.get(&30).is_some_and(|s|s.retired_at==Some(21)));
        r.sync_sea_landings(&f,&gone,201);
        assert!(r.specialist.sea_landings.is_empty());
        assert!(r.specialist_sea_landings().is_empty());
    }
    #[test]
    fn sea_landing_state_rejects_mismatched_or_unowned_and_prunes_on_revocation(){
        let mut f=host(15);let mut r=Runtime::new(1,1,1);
        let drop=post(9,10);r.specialist.trip=Some(trip(drop));
        // Frame drop differs from real trip anchor: Unknown, never project it.
        let wrong=frame(15,vec![(30,post(10,10))]);
        r.sync_sea_landings(&f,&wrong,15);
        assert!(r.specialist.sea_landings.is_empty());
        // Old Host/Copilot frame with empty sea_landings -> no landing state.
        let empty=frame(15,vec![]);
        r.sync_sea_landings(&f,&empty,15);
        assert!(r.specialist.sea_landings.is_empty());
        // Active landing then own carrier revoked/lost: no active export and prune immediately.
        let ok=frame(15,vec![(30,drop)]);
        r.sync_sea_landings(&f,&ok,15);
        assert_eq!(r.specialist_sea_landings(),vec![(30,drop)]);
        f.own_handles.retain(|&raw|raw!=30);
        f.own_types.retain(|(id,_)|id.native!=30);
        r.sync_sea_landings(&f,&ok,16);
        assert!(r.specialist_sea_landings().is_empty());
        assert!(r.specialist.sea_landings.is_empty());
    }
    #[test]
    fn observe_specialists_syncs_active_sea_landing_from_frame(){
        let mut f=host(15);let drop=post(9,10);
        f.own_handles.push(31);f.own_types.push((aid(31),131));
        f.assets.push(Asset{id:aid(31),ty:131,role:Role::Yard,cell:drop.cell,ready:true,radar:false});
        let mut r=Runtime::new(1,1,1);
        r.specialist.trip=Some(trip(drop));
        let fr=frame(15,vec![(30,drop)]);
        let _=r.observe_specialists(&f,&fr);
        assert_eq!(r.specialist_sea_landings(),vec![(30,drop)]);
        assert!(r.specialist_observation_due());
        assert!(r.specialist_interests().contains(&30));
    }
}

#[cfg(test)]
mod errand_state_tests{
    use super::*;
    use crate::core::snapshot::SnapshotStamp;
    use crate::core::{ActorId,Authority,CommandSink,Domain,Fact,Resource,Tick};
    use crate::ra2::CellKey;
    use crate::ra2::runtime::{AuxiliaryLines,Line as RuntimeLine};
    fn aid(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:n as u64}}
    fn who(n:i64)->Identity{Identity{id:aid(n),ty:100+n}}
    fn post(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn actor(n:i64,kind:Kind)->Actor{Actor{who:who(n),at:post(8,10),kind,intent:Intent::Idle,target:0,destination:0,hp:100}}
    fn errand_target(raw:i64,kind:TargetKind)->Target{Target{raw,ty:191,owner:2,at:post(9,10),hp:200,strength:400,kind,own:None}}
    fn host(now:Tick,actors:&[Actor],targets:Vec<Target>,choices:Vec<Choice>,complete:bool)->HostSnapshot{
        let mut auth=Authority::default();auth.epoch=1;
        let mut own_handles=Vec::new();let mut own_types=Vec::new();
        for a in actors{
            auth.allowed.insert((a.who.id,Domain::Forces));
            own_handles.push(a.who.id.native);own_types.push((a.who.id,a.who.ty));
        }
        let mut f=HostSnapshot{native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles,own_types,own_pages:1,auxiliary:AuxiliaryLines::default(),native_land:None,
            defense:Default::default(),aux_production:Default::default(),
            autonomous:true,power:Some(100),now,auth,assets:vec![],offers:vec![],cash:0,
            line:RuntimeLine::Empty,site:None,front:None,district:None};
        f.aux_production.specialists=Some(Frame{at:now,complete,actors:actors.to_vec(),
            targets,choices,..Default::default()});f
    }
    fn tick(f:&mut HostSnapshot,d:u64){f.now+=d;f.stamp.tick=f.now;f.stamp.revision=f.now;
        if let Some(fr)=f.aux_production.specialists.as_mut(){fr.at=f.now;}}
    #[derive(Default)]struct Sink{orders:Vec<(ActorId,Order)>,attempts:usize,reject:bool}
    impl CommandSink<Order> for Sink{
        fn submit(&mut self,actor:ActorId,action:&Order)->bool{
            self.attempts+=1;if self.reject{return false;}self.orders.push((actor,*action));true
        }
    }
    #[test]
    fn suicide_errand_collects_w15_attack_and_only_positive_event_settles(){
        let a=actor(20,Kind::Suicide);let t=errand_target(91,TargetKind::Errand);
        let q=Choice{who:a.who,at:a.at,action:Action::Attack{target:t},utility:1_000_000};
        let mut f=host(10,&[a],vec![t],vec![q],true);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),1);
        assert!(matches!(s.orders[0].1,Order::Attack{ty:120,goal} if goal.target==91));
        assert_eq!(r.specialist_errand_pending(20),Some((ErrandKind::Suicide,91)));
        assert_eq!(r.specialist_errand_count(),1);
        assert!(r.specialist_blocked().contains(&20));
        assert!(r.specialist_observation_due());
        // Wrong/stale event kinds never settle.
        assert!(!r.specialist_errand_event(50,20,91,ErrandEvent::BombExploded));
        assert!(!r.specialist_errand_event(50,21,91,ErrandEvent::SuicideDetonated));
        assert!(!r.specialist_errand_event(50,20,92,ErrandEvent::SuicideDetonated));
        assert!(r.specialist_errand_event(50,20,91,ErrandEvent::SuicideDetonated));
        // Observation-only frame: actor remains own; target visibility unknown.
        tick(&mut f,120);
        if let Some(fr)=f.aux_production.specialists.as_mut(){fr.complete=false;fr.choices.clear();fr.targets.clear();}
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        assert_eq!(r.specialist_errand_count(),0);
        assert!(r.l2.holder(&Resource::Actor(a.who.id)).is_none());
        assert!(s.orders.len()==1);
    }
    #[test]
    fn errand_disappearance_or_target_loss_fails_without_fake_success(){
        let a=actor(20,Kind::Suicide);let t=errand_target(91,TargetKind::Errand);
        let q=Choice{who:a.who,at:a.at,action:Action::Attack{target:t},utility:1_000_000};
        let mut f=host(10,&[a],vec![t],vec![q],true);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        // Complete target-loss frame without positive event: fail, never success.
        tick(&mut f,120);
        if let Some(fr)=f.aux_production.specialists.as_mut(){fr.choices.clear();fr.targets.clear();}
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        assert_eq!(r.specialist_errand_count(),0);
        assert_eq!(r.specialist.cooldown.get(&a.who.id),Some(&(f.now+90)));
        // Actor loss without event is failure too; no target cooldown credit.
        let b=actor(21,Kind::BombPlanter);let t2=errand_target(92,TargetKind::Errand);
        let q2=Choice{who:b.who,at:b.at,action:Action::Attack{target:t2},utility:1_000_000};
        let mut f2=host(200,&[b],vec![t2],vec![q2],true);
        let mut r2=Runtime::new(1,1,1);let mut s2=Sink::default();
        assert_eq!(r2.advance(&f2,&mut s2),Report::Submitted);
        assert!(!r2.specialist_errand_event(250,21,92,ErrandEvent::SuicideDetonated));
        tick(&mut f2,120);
        f2.own_handles.clear();f2.own_types.clear();f2.auth.allowed.clear();
        if let Some(fr)=f2.aux_production.specialists.as_mut(){fr.choices.clear();fr.targets.clear();fr.actors.clear();}
        assert_eq!(r2.advance(&f2,&mut s2),Report::Observed);
        assert_eq!(r2.specialist_errand_count(),0);
        assert_eq!(r2.specialist.cooldown.get(&b.who.id),Some(&(f2.now+300)));
    }
    #[test]
    fn bomb_explosion_and_c4_plant_events_are_kind_exact(){
        let b=actor(21,Kind::BombPlanter);let tb=errand_target(92,TargetKind::Errand);
        let qb=Choice{who:b.who,at:b.at,action:Action::Attack{target:tb},utility:1_000_000};
        let mut fb=host(10,&[b],vec![tb],vec![qb],true);
        let mut rb=Runtime::new(1,1,1);let mut sb=Sink::default();
        assert_eq!(rb.advance(&fb,&mut sb),Report::Submitted);
        assert!(!rb.specialist_errand_event(30,21,92,ErrandEvent::SuicideDetonated));
        assert!(!rb.specialist_errand_event(30,21,92,ErrandEvent::C4Planted));
        assert!(rb.specialist_errand_event(30,21,92,ErrandEvent::BombExploded));
        tick(&mut fb,120);
        if let Some(fr)=fb.aux_production.specialists.as_mut(){fr.complete=false;fr.choices.clear();fr.targets.clear();}
        assert_eq!(rb.advance(&fb,&mut sb),Report::Observed);
        assert_eq!(rb.specialist_errand_count(),0);
        let c=actor(22,Kind::C4);let tc=errand_target(93,TargetKind::PlantC4);
        let qc=Choice{who:c.who,at:c.at,action:Action::PlantC4{target:tc},utility:1_000_000};
        let mut fc=host(10,&[c],vec![tc],vec![qc],true);
        let mut rc=Runtime::new(1,1,1);let mut sc=Sink::default();
        assert_eq!(rc.advance(&fc,&mut sc),Report::Submitted);
        assert!(matches!(sc.orders.as_slice(),[(_,Order::PlantC4{ty:122,at,target:93})] if *at==post(8,10).cell));
        assert!(!rc.specialist_errand_event(30,22,93,ErrandEvent::BombExploded));
        assert!(rc.specialist_errand_event(30,22,93,ErrandEvent::C4Planted));
        tick(&mut fc,120);
        if let Some(fr)=fc.aux_production.specialists.as_mut(){fr.complete=false;fr.choices.clear();fr.targets.clear();}
        assert_eq!(rc.advance(&fc,&mut sc),Report::Observed);
        assert_eq!(rc.specialist_errand_count(),0);
        assert!(rc.specialist.target_cooldown.get(&(93,191)).is_some_and(|end|*end>fc.now));
    }
    #[test]
    fn errand_caps_wrong_actor_kind_and_hidden_target_are_bounded(){
        let mut actors=Vec::new();let mut targets=Vec::new();let mut choices=Vec::new();
        for i in 0..4i64{
            let a=actor(20+i,Kind::Suicide);actors.push(a);
            let t=errand_target(91+i,TargetKind::Errand);targets.push(t);
            choices.push(Choice{who:a.who,at:a.at,action:Action::Attack{target:t},utility:1_000_000u64-i as u64});
        }
        // Wrong actor kind and target absent from projected targets are refused.
        let wrong=actor(30,Kind::Infantry);actors.push(wrong);
        let wt=errand_target(99,TargetKind::Errand);
        choices.push(Choice{who:wrong.who,at:wrong.at,action:Action::Attack{target:wt},utility:999_999});
        let hidden=actor(31,Kind::BombPlanter);actors.push(hidden);
        let ht=errand_target(98,TargetKind::Errand);
        choices.push(Choice{who:hidden.who,at:hidden.at,action:Action::Attack{target:ht},utility:999_998});
        let mut f=host(10,&actors,targets,choices,true);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),3,"suicide cap is 3");
        assert_eq!(r.specialist_errand_count(),3);
        assert!(!s.orders.iter().any(|(who,_)|who.native==30||who.native==31));
        // Active errand actors are not duplicated on a repeated frame; the
        // per-frame cap may admit the fourth actor only on a later frame.
        tick(&mut f,1);
        r.advance(&f,&mut s);
        for raw in [20,21,22]{assert_eq!(s.orders.iter().filter(|(who,_)|who.native==raw).count(),1);}
        assert!(r.specialist_errand_count()>=3&&r.specialist_errand_count()<=4);
    }
    #[test]
    fn errand_commit_reject_rolls_back_and_cools_actor(){
        let a=actor(20,Kind::C4);let t=errand_target(93,TargetKind::PlantC4);
        let q=Choice{who:a.who,at:a.at,action:Action::PlantC4{target:t},utility:1_000_000};
        let f=host(10,&[a],vec![t],vec![q],true);
        let mut r=Runtime::new(1,1,1);let mut s=Sink{reject:true,..Default::default()};
        assert_eq!(r.advance(&f,&mut s),Report::Waiting);
        assert_eq!(s.attempts,1);
        assert_eq!(r.specialist_errand_count(),0);
        assert_eq!(r.specialist.cooldown.get(&a.who.id),Some(&100));
        assert!(r.l2.holder(&Resource::Actor(a.who.id)).is_none());
        assert!(r.l2.active_ids().is_empty());
    }
}
#[cfg(test)]
mod round20_specialist_tests{
    use super::*;
    use crate::core::snapshot::SnapshotStamp;
    use crate::core::{ActorId,Authority,CommandScope,CommandSink,Domain,Fact,Tick};
    use crate::ra2::CellKey;
    use crate::ra2::runtime::{AuxiliaryLines,Line as RuntimeLine};
    use std::collections::BTreeSet;
    fn aid(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:n as u64}}
    fn who(n:i64,ty:i64)->Identity{Identity{id:aid(n),ty}}
    fn post(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn actor(n:i64,ty:i64,kind:Kind)->Actor{Actor{who:who(n,ty),at:post(8,10),kind,intent:Intent::Idle,target:0,destination:0,hp:100}}
    fn bomb_target(raw:i64,ty:i64,carrier:ActorId)->Target{Target{raw,ty,owner:1,at:post(9,10),hp:100,strength:200,kind:TargetKind::Disarm,own:Some(carrier)}}
    fn disarm_done(raw:i64,ty:i64,carrier:ActorId)->Target{Target{raw,ty,owner:1,at:post(10,10),hp:100,strength:200,kind:TargetKind::DisarmDone,own:Some(carrier)}}
    fn errand_target(raw:i64,kind:TargetKind)->Target{Target{raw,ty:191,owner:2,at:post(9,10),hp:200,strength:400,kind,own:None}}
    fn host(now:Tick,actors:&[Actor],targets:Vec<Target>,choices:Vec<Choice>,complete:bool)->HostSnapshot{
        let mut auth=Authority::default();auth.epoch=1;
        let mut own_handles=Vec::new();let mut own_types=Vec::new();
        for a in actors{
            auth.allowed.insert((a.who.id,Domain::Forces));
            if !own_handles.contains(&a.who.id.native){own_handles.push(a.who.id.native);}
            own_types.push((a.who.id,a.who.ty));
        }
        for t in &targets{
            if let Some(id)=t.own{
                if !own_handles.contains(&id.native){own_handles.push(id.native);}
                if !own_types.iter().any(|(a,ty)|*a==id&&*ty==t.ty){own_types.push((id,t.ty));}
            }
        }
        let mut f=HostSnapshot{native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles,own_types,own_pages:1,auxiliary:AuxiliaryLines::default(),native_land:None,
            defense:Default::default(),aux_production:Default::default(),
            autonomous:true,power:Some(100),now,auth,assets:vec![],offers:vec![],cash:0,
            line:RuntimeLine::Empty,site:None,front:None,district:None};
        f.aux_production.specialists=Some(Frame{at:now,complete,actors:actors.to_vec(),targets,choices,..Default::default()});
        f
    }
    fn reset_frame(f:&mut HostSnapshot,actors:&[Actor],targets:Vec<Target>,choices:Vec<Choice>,complete:bool){
        let now=f.now;
        f.aux_production.specialists=Some(Frame{at:now,complete,actors:actors.to_vec(),targets,choices,..Default::default()});
    }
    fn tick(f:&mut HostSnapshot,d:u64){f.now+=d;f.stamp.tick=f.now;f.stamp.revision=f.now;
        if let Some(fr)=f.aux_production.specialists.as_mut(){fr.at=f.now;}}
    #[derive(Default)]struct Sink{orders:Vec<(ActorId,Order)>,attempts:usize}
    impl CommandSink<Order> for Sink{
        fn submit(&mut self,id:ActorId,action:&Order)->bool{self.attempts+=1;self.orders.push((id,*action));true}
    }
    #[test]
    fn disarm_lane_scope_is_per_target_and_preserves_legacy_capture_repair_scopes(){
        let c1=aid(91);let c2=aid(92);
        let t1=bomb_target(91,190,c1);let t2=bomb_target(92,190,c2);
        let s1=Action::Capture{target:t1}.scope().unwrap();
        let s2=Action::Capture{target:t2}.scope().unwrap();
        assert!(matches!(s1,CommandScope::Deployment(v) if v<0));
        assert!(matches!(s2,CommandScope::Deployment(v) if v<0));
        assert_ne!(s1,s2);
        assert_eq!(s1,Action::Capture{target:t1}.scope().unwrap());
        assert!(disarm_lane_key(t1).is_some());
        assert_eq!(disarm_lane_key(t1),disarm_lane_key(t1));
        assert_ne!(disarm_lane_key(t1),disarm_lane_key(t2));
        // Round23: non-Disarm Capture/Repair/Spy also use target-keyed
        // negative Deployment lanes; classes and targets stay disjoint even
        // for the same raw/ty target (no fixed Specialist* scope for new work).
        let normal=Target{kind:TargetKind::Capture,own:None,..t1};
        let normal2=Target{raw:92,..normal};
        assert_ne!(Action::Capture{target:t1}.scope(),Action::Capture{target:normal}.scope(),
            "Disarm and Capture lanes use disjoint key classes");
        let cap=Action::Capture{target:normal}.scope().unwrap();
        let cap2=Action::Capture{target:normal2}.scope().unwrap();
        assert!(matches!(cap,CommandScope::Deployment(v) if v<0));
        assert!(matches!(cap2,CommandScope::Deployment(v) if v<0));
        assert_ne!(cap,cap2);
        let repair=Target{kind:TargetKind::Repair,..t1};
        let spy=Target{kind:TargetKind::Spy,..t1};
        let rep=Action::Repair{target:repair}.scope().unwrap();
        let sp=Action::Infiltrate{target:spy}.scope().unwrap();
        assert!(matches!(rep,CommandScope::Deployment(v) if v<0));
        assert!(matches!(sp,CommandScope::Deployment(v) if v<0));
        assert_ne!(rep,sp);assert_ne!(cap,rep);assert_ne!(cap,sp);
        assert_eq!(cap,Action::Capture{target:normal}.lane_scope().unwrap());
        assert_ne!(rep,Action::Repair{target:Target{raw:92,..repair}}.scope().unwrap());
        assert_ne!(sp,Action::Infiltrate{target:Target{raw:92,..spy}}.scope().unwrap());
        // All lane key classes remain disjoint across boundary target values.
        for (class_base,raw,ty) in [(LANE_DISARM_BASE,1_000_000_000,1_000_000),
            (LANE_CAPTURE_BASE,1_000_000_000,1_000_000),
            (LANE_REPAIR_BASE,1_000_000_000,1_000_000),(LANE_SPY_BASE,1_000_000_000,1_000_000)]{
            let key=target_lane_key(class_base,Target{raw,ty,..normal})
                .expect("max encodable boundary");
            assert!(key<0);
        }
    }
    #[test]
    fn dynamic_lane_key_encoding_is_exact_and_out_of_range_fails_closed(){
        let base=Target{raw:91,ty:190,owner:2,at:post(9,10),hp:200,strength:400,
            kind:TargetKind::Capture,own:None};
        let key=|base_k:i64,raw:i64,ty:i64| target_lane_key(base_k,Target{raw,ty,..base});
        assert!(key(LANE_CAPTURE_BASE,1,1).is_some());
        let max_raw=key(LANE_CAPTURE_BASE,LANE_RAW_MAX,LANE_TY_MAX).expect("max boundary");
        assert!(max_raw<0);
        assert_ne!(max_raw,key(LANE_CAPTURE_BASE,LANE_RAW_MAX-1,LANE_TY_MAX).unwrap(),
            "raw boundary is not clamped/merged");
        assert_ne!(max_raw,key(LANE_CAPTURE_BASE,LANE_RAW_MAX,LANE_TY_MAX-1).unwrap(),
            "ty boundary is not clamped/merged");
        for (raw,ty) in [(LANE_RAW_MAX+1,1),(1,LANE_TY_MAX+1),
            (LANE_RAW_MAX+1,LANE_TY_MAX),(0,1),(1,0),(-1,1),(1,-1),
            (i64::MIN,1),(1,i64::MAX),(i64::MAX,i64::MAX)]{
            assert!(key(LANE_CAPTURE_BASE,raw,ty).is_none(),"raw={raw} ty={ty}");
        }
        let keys=[disarm_lane_key(base).unwrap(),
            key(LANE_CAPTURE_BASE,LANE_RAW_MAX,LANE_TY_MAX).unwrap(),
            key(LANE_REPAIR_BASE,LANE_RAW_MAX,LANE_TY_MAX).unwrap(),
            key(LANE_SPY_BASE,LANE_RAW_MAX,LANE_TY_MAX).unwrap()];
        for i in 0..keys.len(){
            assert!(keys[i]<0);
            for j in 0..i{assert_ne!(keys[i],keys[j],"lane class bases stay disjoint");}
        }
        for over in [Target{raw:LANE_RAW_MAX+1,..base},Target{ty:LANE_TY_MAX+1,..base}]{
            let cap=Action::Capture{target:over};
            assert!(cap.requires_target_lane());
            assert_eq!(cap.scope(),None);assert_eq!(cap.lane_scope(),None);
            let dis=Action::Capture{target:Target{kind:TargetKind::Disarm,..over}};
            assert_eq!(dis.scope(),None);assert_eq!(dis.lane_scope(),None);
            let rep=Action::Repair{target:Target{kind:TargetKind::Repair,..over}};
            assert_eq!(rep.scope(),None);assert_eq!(rep.lane_scope(),None);
            let spy=Action::Infiltrate{target:Target{kind:TargetKind::Spy,..over}};
            assert_eq!(spy.scope(),None);assert_eq!(spy.lane_scope(),None);
        }
        for bad in [Target{raw:0,..base},Target{ty:0,..base},
            Target{raw:-5,..base},Target{ty:-1,..base}]{
            assert_eq!(Action::Capture{target:bad}.scope(),None);
            assert_eq!(Action::Repair{target:Target{kind:TargetKind::Repair,..bad}}.scope(),None);
            assert_eq!(Action::Infiltrate{target:Target{kind:TargetKind::Spy,..bad}}.scope(),None);
        }
        assert!(matches!(Action::Capture{target:Target{raw:LANE_RAW_MAX,ty:LANE_TY_MAX,..base}}.scope(),
            Some(CommandScope::Deployment(v)) if v<0));
    }
    #[test]
    fn real_techno_type_refs_have_distinct_noncolliding_lanes(){
        let t=Target{raw:91,ty:TECHNO_TYPE_REF_TAG|191,owner:2,at:post(9,10),hp:100,
            strength:400,kind:TargetKind::Repair,own:None};
        let native=Action::Repair{target:t}.lane_scope().unwrap();
        let low=Action::Repair{target:Target{ty:191,..t}}.lane_scope().unwrap();
        assert_ne!(native,low);
        assert!(Action::Repair{target:Target{ty:TECHNO_TYPE_REF_TAG,..t}}.lane_scope().is_some());
        assert_ne!(native,Action::Repair{target:Target{ty:TECHNO_TYPE_REF_TAG|192,..t}}.lane_scope().unwrap());
        assert_ne!(native,Action::Capture{target:Target{kind:TargetKind::Capture,..t}}.lane_scope().unwrap());
        for ty in [TECHNO_TYPE_REF_TAG|(1i64<<32)|191,TECHNO_TYPE_REF_TAG|i64::from(u32::MAX),
            TECHNO_TYPE_REF_TAG|(LANE_TY_MAX+1),2i64<<48,-1]{
            assert!(Action::Repair{target:Target{ty,..t}}.lane_scope().is_none());
        }
        let bases=[LANE_DISARM_BASE,LANE_CAPTURE_BASE,LANE_REPAIR_BASE,LANE_SPY_BASE];
        let key=|base,raw,ty|target_lane_key(base,Target{raw,ty,..t}).unwrap();
        let mut bounds=Vec::new();
        for base in bases{
            bounds.push((key(base,1,1),key(base,LANE_RAW_MAX,LANE_TY_MAX)));
            bounds.push((key(base,1,TECHNO_TYPE_REF_TAG),key(base,LANE_RAW_MAX,TECHNO_TYPE_REF_TAG|LANE_TY_MAX)));
        }
        for (i,(hi,lo)) in bounds.iter().enumerate(){
            assert!(lo<hi&&*hi<0);
            for (hi2,lo2) in bounds.iter().take(i){assert!(hi<lo2||hi2<lo);}
        }
    }

    #[test]
    fn out_of_range_target_lane_choices_are_rejected_without_pending_or_moves(){
        let e1=actor(20,70,Kind::Engineer);
        for (raw,ty) in [(LANE_RAW_MAX+1,191),(-1,191),(91,LANE_TY_MAX+1),(91,0)]{
            let t=capture_target(raw,ty);
            let q=Choice{who:e1.who,at:e1.at,action:Action::Capture{target:t},utility:10};
            let f=host(10,&[e1],vec![t],vec![q],true);
            let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
            assert_ne!(r.advance(&f,&mut s),Report::Submitted);
            assert!(s.orders.is_empty(),"out-of-range lane target never reaches Host");
            assert!(r.specialist.pending.is_empty()&&r.specialist.moves.is_empty());
            assert!(r.specialist_blocked().is_empty());
        }
        // Stage to an out-of-range target-lane target is fail-closed too.
        let t=capture_target(LANE_RAW_MAX+1,191);
        let q=Choice{who:e1.who,at:e1.at,action:Action::Stage{target:t,post:post(8,10)},utility:10};
        let f=host(10,&[e1],vec![t],vec![q],true);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_ne!(r.advance(&f,&mut s),Report::Submitted);
        assert!(s.orders.is_empty()&&r.specialist.pending.is_empty()&&r.specialist.moves.is_empty());
        // Repair target raw overflow: own identity is live/own, still rejected.
        let over_raw=LANE_RAW_MAX+1;
        let tr=repair_target(over_raw,191,aid(over_raw));
        let qr=Choice{who:e1.who,at:e1.at,action:Action::Repair{target:tr},utility:10};
        let fr=host(10,&[e1],vec![tr],vec![qr],true);
        let mut rr=Runtime::new(1,1,1);let mut sr=Sink::default();
        assert_ne!(rr.advance(&fr,&mut sr),Report::Submitted);
        assert!(sr.orders.is_empty()&&rr.specialist.pending.is_empty()&&rr.specialist.moves.is_empty());
        // Spy target type overflow with spy events enabled still rejected.
        let e2=actor(21,121,Kind::Spy);
        let ts=spy_target(91,LANE_TY_MAX+1);
        let qs=Choice{who:e2.who,at:e2.at,action:Action::Infiltrate{target:ts},utility:10};
        let fs=host(10,&[e2],vec![ts],vec![qs],true);
        let mut rs=Runtime::new(1,1,1);let mut ss=Sink::default();
        rs.set_spy_events(true);rs.set_transport_events(true);
        assert_ne!(rs.advance(&fs,&mut ss),Report::Submitted);
        assert!(ss.orders.is_empty()&&rs.specialist.pending.is_empty()&&rs.specialist.moves.is_empty());
    }
    #[test]
    fn two_engineers_disarm_different_bombs_concurrently_then_settle_exact_actor_target(){
        let e1=actor(20,70,Kind::Engineer);let e2=actor(21,121,Kind::Engineer);
        let c1=aid(91);let c2=aid(92);
        let t1=bomb_target(91,190,c1);let t2=bomb_target(92,190,c2);
        let q1=Choice{who:e1.who,at:e1.at,action:Action::Capture{target:t1},utility:10};
        let q2=Choice{who:e2.who,at:e2.at,action:Action::Capture{target:t2},utility:9};
        let mut f=host(10,&[e1,e2],vec![t1,t2],vec![q1,q2],true);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(r.specialist.pending.len(),1);
        tick(&mut f,1);
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),2);
        assert_eq!(r.specialist.pending.len(),2,"two different own bomb targets coexist");
        let scopes:Vec<_>=r.specialist.pending.keys().copied().collect();
        assert!(scopes.iter().all(|s|matches!(s,CommandScope::Deployment(v) if *v<0)));
        assert!(scopes.iter().all(|s|r.gateway.pending(*s)));
        assert!(!r.gateway.pending(CommandScope::SpecialistCapture));
        let raws:BTreeSet<i64>=r.specialist.pending.values()
            .filter_map(|p|p.choice.action.target().map(|t|t.raw)).collect();
        assert_eq!(raws,BTreeSet::from([91,92]));
        assert!(r.specialist_blocked().contains(&20));
        assert!(r.specialist_blocked().contains(&21));
        // Wrong own carrier binding for target 91 never settles either duty.
        let wrong=disarm_done(91,190,c2);
        reset_frame(&mut f,&[e1,e2],vec![wrong,t1,t2],vec![],true);
        tick(&mut f,1);
        assert_ne!(r.advance(&f,&mut s),Report::Observed);
        assert_eq!(r.specialist.pending.len(),2);
        assert!(!r.specialist.target_cooldown.contains_key(&(91,190)));
        // Exact DisarmDone settles only actor 20/target 91; actor 21/target 92 stays pending.
        let done1=disarm_done(91,190,c1);
        reset_frame(&mut f,&[e1,e2],vec![done1,t2],vec![],true);
        tick(&mut f,1);
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        assert_eq!(r.specialist.pending.len(),1);
        let remain=r.specialist.pending.values().next().unwrap();
        assert_eq!(remain.choice.who.id.native,21);
        assert_eq!(remain.choice.action.target().unwrap().raw,92);
        assert!(r.specialist.target_cooldown.contains_key(&(91,190)));
        assert!(!r.specialist.target_cooldown.contains_key(&(92,190)));
        assert!(!r.specialist_blocked().contains(&20));
        assert!(r.specialist_blocked().contains(&21));
        // Timeout of remaining duty releases only its lane/target, never credits success.
        reset_frame(&mut f,&[e1,e2],vec![t2],vec![],true);
        tick(&mut f,900);
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        assert!(r.specialist.pending.is_empty());
        assert!(!r.specialist.target_cooldown.contains_key(&(92,190)));
        assert_eq!(r.specialist.cooldown.get(&e2.who.id),Some(&(f.now.saturating_add(300))));
        assert!(r.gateway.pending(scopes[0])==false||r.specialist.pending.is_empty());
    }
    #[test]
    fn same_actor_cannot_open_two_disarm_lanes_even_for_different_bombs(){
        let e1=actor(20,70,Kind::Engineer);let c1=aid(91);let c2=aid(92);
        let t1=bomb_target(91,190,c1);let t2=bomb_target(92,190,c2);
        let q1=Choice{who:e1.who,at:e1.at,action:Action::Capture{target:t1},utility:10};
        let q2=Choice{who:e1.who,at:e1.at,action:Action::Capture{target:t2},utility:9};
        let mut f=host(10,&[e1],vec![t1,t2],vec![q1,q2],true);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(r.specialist.pending.len(),1);
        tick(&mut f,1);
        assert_eq!(r.advance(&f,&mut s),Report::Waiting);
        assert_eq!(r.specialist.pending.len(),1);
        assert_eq!(s.orders.len(),1);
        assert_eq!(r.specialist.pending.values().next().unwrap().choice.action.target().unwrap().raw,91);
        let s91=Action::Capture{target:t1}.scope().unwrap();
        let s92=Action::Capture{target:t2}.scope().unwrap();
        assert!(r.gateway.pending(s91));
        assert!(!r.gateway.pending(s92));
    }
    #[test]
    fn typed_errand_event_requires_exact_actor_type_target_is_idempotent_and_late_safe(){
        let a=actor(20,120,Kind::Suicide);let t=errand_target(91,TargetKind::Errand);
        let q=Choice{who:a.who,at:a.at,action:Action::Attack{target:t},utility:1_000_000};
        let mut f=host(10,&[a],vec![t],vec![q],true);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(r.specialist_errand_pending_typed(20,120),Some((ErrandKind::Suicide,91,191)));
        assert!(r.specialist_errand_pending_typed(20,121).is_none());
        assert!(!r.specialist_errand_event_typed(10,20,120,91,191,ErrandEvent::SuicideDetonated),"equal sent tick");
        assert!(!r.specialist_errand_event_typed(9,20,120,91,191,ErrandEvent::SuicideDetonated));
        assert!(!r.specialist_errand_event_typed(1211,20,120,91,191,ErrandEvent::SuicideDetonated),"past 1200 deadline");
        assert!(!r.specialist_errand_event_typed(50,20,121,91,191,ErrandEvent::SuicideDetonated),"actor type mismatch");
        assert!(!r.specialist_errand_event_typed(50,20,120,91,192,ErrandEvent::SuicideDetonated),"target type mismatch");
        assert!(!r.specialist_errand_event_typed(50,21,120,91,191,ErrandEvent::SuicideDetonated),"different actor");
        assert!(!r.specialist_errand_event_typed(50,20,120,92,191,ErrandEvent::SuicideDetonated),"different target");
        assert!(r.specialist_errand_event_typed(50,20,120,91,191,ErrandEvent::SuicideDetonated));
        assert!(r.specialist_errand_event_typed(50,20,120,91,191,ErrandEvent::SuicideDetonated),"exact replay idempotent");
        assert!(!r.specialist_errand_event_typed(51,20,120,91,191,ErrandEvent::SuicideDetonated),"conflicting duplicate tick");
        tick(&mut f,120);
        if let Some(fr)=f.aux_production.specialists.as_mut(){fr.complete=false;fr.choices.clear();fr.targets.clear();}
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        assert_eq!(r.specialist_errand_count(),0);
        assert!(!r.specialist_errand_event_typed(50,20,120,91,191,ErrandEvent::SuicideDetonated),"already settled");
    }
    #[test]
    fn c4_event_state_machine_rejects_reordering_and_conflicting_duplicates(){
        let a=actor(22,122,Kind::C4);let t=errand_target(93,TargetKind::PlantC4);
        let q=Choice{who:a.who,at:a.at,action:Action::PlantC4{target:t},utility:1_000_000};
        let mut f=host(10,&[a],vec![t],vec![q],true);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        // Critic R20 P2: C4Exploded-first / without any recorded C4Planted is
        // rejected and leaves both state timestamps untouched.
        assert!(!r.specialist_errand_event_typed(25,22,122,93,191,ErrandEvent::C4Exploded));
        assert!(r.specialist.errands.values().next().is_some_and(|d|
            d.planted_at.is_none()&&d.effect_at.is_none()));
        assert!(r.specialist_errand_event_typed(30,22,122,93,191,ErrandEvent::C4Planted));
        assert!(r.specialist_errand_event_typed(30,22,122,93,191,ErrandEvent::C4Planted));
        assert!(!r.specialist_errand_event_typed(31,22,122,93,191,ErrandEvent::C4Planted));
        assert!(!r.specialist_errand_event_typed(25,22,122,93,191,ErrandEvent::C4Exploded),"effect tick <= planted tick");
        assert!(r.specialist_errand_event_typed(40,22,122,93,191,ErrandEvent::C4Exploded));
        assert!(r.specialist_errand_event_typed(40,22,122,93,191,ErrandEvent::C4Exploded));
        assert!(!r.specialist_errand_event_typed(41,22,122,93,191,ErrandEvent::C4Exploded));
        assert!(!r.specialist_errand_event_typed(45,22,122,93,191,ErrandEvent::C4Planted),"plant after effect");
        tick(&mut f,120);
        if let Some(fr)=f.aux_production.specialists.as_mut(){fr.complete=false;fr.choices.clear();fr.targets.clear();}
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        assert_eq!(r.specialist_errand_count(),0);
        assert!(r.specialist.target_cooldown.contains_key(&(93,191)));
        // Explosion-only duty never settles by observation alone; a later
        // planted event is still the only path to positive settlement.
        let a2=actor(23,123,Kind::C4);let t2=errand_target(94,TargetKind::PlantC4);
        let q2=Choice{who:a2.who,at:a2.at,action:Action::PlantC4{target:t2},utility:1_000_000};
        let mut f2=host(10,&[a2],vec![t2],vec![q2],true);
        let mut r2=Runtime::new(1,1,1);let mut s2=Sink::default();
        assert_eq!(r2.advance(&f2,&mut s2),Report::Submitted);
        assert!(!r2.specialist_errand_event_typed(30,23,123,94,191,ErrandEvent::C4Exploded));
        tick(&mut f2,120);
        if let Some(fr)=f2.aux_production.specialists.as_mut(){fr.complete=false;fr.choices.clear();fr.targets.clear();}
        assert_eq!(r2.advance(&f2,&mut s2),Report::Waiting);
        assert_eq!(r2.specialist_errand_count(),1,"explosion-only never settles");
        assert!(r2.specialist.errands.values().next().is_some_and(|d|d.effect_at.is_none()));
        assert!(r2.specialist_errand_event_typed(50,23,123,94,191,ErrandEvent::C4Planted));
        tick(&mut f2,1);
        assert_eq!(r2.advance(&f2,&mut s2),Report::Observed);
        assert_eq!(r2.specialist_errand_count(),0);
    }
    #[test]
    fn errand_actor_reuse_is_ambiguous_conservative_and_timeout_never_accepts_event(){
        let a=actor(20,120,Kind::Suicide);let t=errand_target(91,TargetKind::Errand);
        let q=Choice{who:a.who,at:a.at,action:Action::Attack{target:t},utility:1_000_000};
        let f=host(10,&[a],vec![t],vec![q],true);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        let d=r.specialist.errands.get(&a.who.id).copied().unwrap();
        let id2=ActorId{session:1,native:20,incarnation:999};
        r.specialist.errands.insert(id2,ErrandDuty{task:d.task,revision:d.revision,
            choice:Choice{who:Identity{id:id2,ty:120},..d.choice},order:d.order,sent:d.sent,
            kind:d.kind,target:d.target,confirmed:false,planted_at:None,effect_at:None,timed_out:false});
        assert_eq!(r.specialist_errand_pending(20),None,"ambiguous raw reuse");
        assert!(r.specialist_errand_pending_typed(20,120).is_none());
        assert!(!r.specialist_errand_event(50,20,91,ErrandEvent::SuicideDetonated));
        assert!(!r.specialist_errand_event_typed(50,20,120,91,191,ErrandEvent::SuicideDetonated));
        assert_eq!(r.specialist_errand_count(),2);
        r.specialist.errands.remove(&id2);
        assert!(r.specialist_errand_event_typed(50,20,120,91,191,ErrandEvent::SuicideDetonated));
        // Fresh duty that reaches 900-tick timeout is removed without credit;
        // a later event for the same actor/target is rejected.
        let a2=actor(30,130,Kind::Suicide);let t2=errand_target(95,TargetKind::Errand);
        let q2=Choice{who:a2.who,at:a2.at,action:Action::Attack{target:t2},utility:1_000_000};
        let mut f2=host(10,&[a2],vec![t2],vec![q2],true);
        let mut r2=Runtime::new(1,1,1);let mut s2=Sink::default();
        assert_eq!(r2.advance(&f2,&mut s2),Report::Submitted);
        tick(&mut f2,900);
        if let Some(fr)=f2.aux_production.specialists.as_mut(){fr.complete=false;fr.choices.clear();fr.targets.clear();}
        assert_eq!(r2.advance(&f2,&mut s2),Report::Observed);
        assert_eq!(r2.specialist_errand_count(),0);
        assert!(!r2.specialist_errand_event_typed(f2.now+1,30,130,95,191,ErrandEvent::SuicideDetonated));
        assert_eq!(r2.specialist.cooldown.get(&a2.who.id),Some(&(f2.now.saturating_add(300))));
    }
    fn capture_target(raw:i64,ty:i64)->Target{Target{raw,ty,owner:2,at:post(9,10),
        hp:200,strength:400,kind:TargetKind::Capture,own:None}}
    fn repair_target(raw:i64,ty:i64,owner:ActorId)->Target{Target{raw,ty,owner:1,at:post(9,10),
        hp:200,strength:400,kind:TargetKind::Repair,own:Some(owner)}}
    fn spy_target(raw:i64,ty:i64)->Target{Target{raw,ty,owner:2,at:post(9,10),
        hp:200,strength:400,kind:TargetKind::Spy,own:None}}
    #[test]
    fn capture_lanes_run_concurrently_and_done_settles_only_exact_target(){
        let e1=actor(20,70,Kind::Engineer);let e2=actor(21,121,Kind::Engineer);
        let t1=capture_target(91,191);let t2=capture_target(92,191);
        let q1=Choice{who:e1.who,at:e1.at,action:Action::Capture{target:t1},utility:10};
        let q2=Choice{who:e2.who,at:e2.at,action:Action::Capture{target:t2},utility:9};
        let mut f=host(10,&[e1,e2],vec![t1,t2],vec![q1,q2],true);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        tick(&mut f,1);
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),2);assert_eq!(r.specialist.pending.len(),2);
        let l1=Action::Capture{target:t1}.lane_scope().unwrap();
        let l2=Action::Capture{target:t2}.lane_scope().unwrap();
        assert!(matches!(l1,CommandScope::Deployment(v) if v<0));
        assert_ne!(l1,l2);assert!(r.gateway.pending(l1)&&r.gateway.pending(l2));
        assert!(!r.gateway.pending(CommandScope::SpecialistCapture));
        assert!(r.specialist_blocked().contains(&20)&&r.specialist_blocked().contains(&21));
        // Wrong done witness bound to a non-existent carrier identity never
        // settles target 91; original target identity remains visible for A.
        let wrong=Target{owner:1,own:Some(aid(93)),..t1};
        let fw=host(12,&[e1,e2],vec![t1,wrong,t2],vec![],true);
        assert_ne!(r.advance(&fw,&mut s),Report::Observed);
        assert_eq!(r.specialist.pending.len(),2);
        assert!(!r.specialist.target_cooldown.contains_key(&(91,191)));
        // Exact captured-own witness settles only actor 20/target 91.
        let done1=Target{owner:1,own:Some(aid(91)),..t1};
        let fdone=host(13,&[e1,e2],vec![done1,t2],vec![],true);
        assert_eq!(r.advance(&fdone,&mut s),Report::Observed);
        assert_eq!(r.specialist.pending.len(),1);
        let remain=r.specialist.pending.values().next().unwrap();
        assert_eq!(remain.choice.action.target().unwrap().raw,92);
        assert_eq!(remain.choice.who.id.native,21);
        assert_eq!(r.specialist.pending.keys().next().copied(),Some(l2));
        assert!(r.specialist.target_cooldown.contains_key(&(91,191)));
        assert!(!r.specialist.target_cooldown.contains_key(&(92,191)));
        assert!(r.captured_sites(fdone.now).iter().any(|c|c.id.native==91&&c.ty==191));
        assert!(!r.specialist_blocked().contains(&20));
        assert!(r.specialist_blocked().contains(&21));
        // Timeout of the remaining lane releases only target 92, no success credit.
        let ftimeout=host(913,&[e1,e2],vec![t2],vec![],true);
        assert_eq!(r.advance(&ftimeout,&mut s),Report::Observed);
        assert!(r.specialist.pending.is_empty());
        assert!(!r.specialist.target_cooldown.contains_key(&(92,191)));
        assert_eq!(r.specialist.cooldown.get(&e2.who.id),Some(&(ftimeout.now.saturating_add(300))));
    }
    #[test]
    fn capture_same_target_or_same_actor_is_serialized(){
        let e1=actor(20,70,Kind::Engineer);let e2=actor(21,121,Kind::Engineer);
        let t1=capture_target(91,191);let t2=capture_target(92,191);
        // Same target, different actors: only one lane scope exists.
        let q1=Choice{who:e1.who,at:e1.at,action:Action::Capture{target:t1},utility:10};
        let q2=Choice{who:e2.who,at:e2.at,action:Action::Capture{target:t1},utility:9};
        let mut f=host(10,&[e1,e2],vec![t1],vec![q1,q2],true);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        tick(&mut f,1);
        assert_eq!(r.advance(&f,&mut s),Report::Waiting);
        assert_eq!(r.specialist.pending.len(),1);assert_eq!(s.orders.len(),1);
        let lane1=Action::Capture{target:t1}.lane_scope().unwrap();
        assert!(r.gateway.pending(lane1));
        assert!(!r.specialist_blocked().contains(&21));
        // Same actor, different targets: actor claim/gateway native actor conflict serializes.
        let q3=Choice{who:e1.who,at:e1.at,action:Action::Capture{target:t1},utility:10};
        let q4=Choice{who:e1.who,at:e1.at,action:Action::Capture{target:t2},utility:9};
        let mut fa=host(10,&[e1],vec![t1,t2],vec![q3,q4],true);
        let mut ra=Runtime::new(1,1,1);let mut sa=Sink::default();
        assert_eq!(ra.advance(&fa,&mut sa),Report::Submitted);
        tick(&mut fa,1);
        assert_eq!(ra.advance(&fa,&mut sa),Report::Waiting);
        assert_eq!(ra.specialist.pending.len(),1);assert_eq!(sa.orders.len(),1);
        let lane2=Action::Capture{target:t2}.lane_scope().unwrap();
        assert!(ra.gateway.pending(lane1));assert!(!ra.gateway.pending(lane2));
    }
    #[test]
    fn passive_repair_requires_feed_and_exact_effect_not_heal_or_disappearance(){
        let aty=TECHNO_TYPE_REF_TAG|70;let tty=TECHNO_TYPE_REF_TAG|191;
        let owner=(1i64<<47)|2;
        let e=actor(20,aty,Kind::Engineer);
        let t=Target{kind:TargetKind::Repair,owner,..capture_target(91,tty)};
        let q=Choice{who:e.who,at:e.at,action:Action::Repair{target:t},utility:10};
        let f=host(10,&[e],vec![t],vec![q],true);
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        assert_eq!(r.advance(&f,&mut sink),Report::Waiting);
        assert!(sink.orders.is_empty());
        r.set_engineer_repair_events(true);
        let mut f=host(11,&[e],vec![t],vec![q],true);
        assert_eq!(r.advance(&f,&mut sink),Report::Submitted);
        let lane=q.action.lane_scope().unwrap();
        assert!(r.gateway.pending(lane));
        assert!(!r.specialist_repair_effect(11,20,aty,91,tty,owner,t.at.cell));
        assert!(!r.specialist_repair_effect(12,20,aty+1,91,tty,owner,t.at.cell));
        assert!(!r.specialist_repair_effect(12,20,aty,91,tty+1,owner,t.at.cell));
        assert!(!r.specialist_repair_effect(12,20,aty,91,tty,owner+1,t.at.cell));
        assert!(!r.specialist_repair_effect(12,20,aty,91,tty,owner,CellKey(t.at.cell.0+1)));
        let ec=Actor{intent:Intent::Capture,target:t.raw,..e};
        reset_frame(&mut f,&[ec],vec![t],vec![],true);tick(&mut f,1);
        r.advance(&f,&mut sink);
        f.own_handles.clear();f.own_types.clear();
        reset_frame(&mut f,&[],vec![Target{hp:t.strength,..t}],vec![],true);
        tick(&mut f,1);
        r.advance(&f,&mut sink);
        assert!(r.gateway.pending(lane),"unrelated heal and absent actor not an effect");
        assert!(r.specialist_repair_effect(13,20,aty,91,tty,owner,t.at.cell));
        assert!(r.specialist_repair_effect(13,20,aty,91,tty,owner,t.at.cell));
        assert!(!r.specialist_repair_effect(14,20,aty,91,tty,owner,t.at.cell));
        reset_frame(&mut f,&[],vec![],vec![],false);tick(&mut f,1);
        assert_eq!(r.advance(&f,&mut sink),Report::Observed);
        assert!(!r.gateway.pending(lane));
        assert!(r.specialist.target_cooldown.contains_key(&(91,tty)));
        assert!(!r.specialist_repair_effect(14,20,aty,91,tty,owner,t.at.cell));
    }

    #[test]
    fn repair_lanes_run_concurrently_confirm_then_done_settles_exact_target(){
        let e1=actor(20,70,Kind::Engineer);let e2=actor(21,121,Kind::Engineer);
        let r1=repair_target(91,191,aid(91));let r2=repair_target(92,191,aid(92));
        let q1=Choice{who:e1.who,at:e1.at,action:Action::Repair{target:r1},utility:10};
        let q2=Choice{who:e2.who,at:e2.at,action:Action::Repair{target:r2},utility:9};
        let mut f=host(10,&[e1,e2],vec![r1,r2],vec![q1,q2],true);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        tick(&mut f,1);
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),2);assert_eq!(r.specialist.pending.len(),2);
        let l1=Action::Repair{target:r1}.lane_scope().unwrap();
        let l2=Action::Repair{target:r2}.lane_scope().unwrap();
        assert!(matches!(l1,CommandScope::Deployment(v) if v<0));
        assert_ne!(l1,l2);assert!(r.gateway.pending(l1)&&r.gateway.pending(l2));
        assert!(!r.gateway.pending(CommandScope::SpecialistRepair));
        // Confirm actor 20 on its exact mission while target 91 is fully healed.
        let a1c=Actor{intent:Intent::Capture,target:91,..e1};
        let heal1=Target{hp:400,..r1};
        reset_frame(&mut f,&[a1c,e2],vec![heal1,r2],vec![],true);
        tick(&mut f,1);
        assert_eq!(r.advance(&f,&mut s),Report::Waiting);
        assert_eq!(r.specialist.pending.len(),2);
        let p1=r.specialist.pending.get(&l1).copied().unwrap();
        assert!(p1.confirmed);
        assert!(!r.specialist.target_cooldown.contains_key(&(91,191)));
        // Actor 20 leaves own census; confirmed full-health witness settles A only.
        f.own_handles.retain(|&x|x!=20);
        f.own_types.retain(|(a,_)|a.native!=20);
        reset_frame(&mut f,&[e2],vec![heal1,r2],vec![],true);
        tick(&mut f,1);
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        assert_eq!(r.specialist.pending.len(),1);
        let remain=r.specialist.pending.values().next().unwrap();
        assert_eq!(remain.choice.action.target().unwrap().raw,92);
        assert_eq!(r.specialist.pending.keys().next().copied(),Some(l2));
        assert!(r.specialist.target_cooldown.contains_key(&(91,191)));
        assert!(!r.specialist.target_cooldown.contains_key(&(92,191)));
        assert!(!r.specialist_blocked().contains(&20));
        assert!(r.specialist_blocked().contains(&21));
        // Remaining target 92 times out without fake repair success.
        let ftimeout=host(913,&[e2],vec![r2],vec![],true);
        assert_eq!(r.advance(&ftimeout,&mut s),Report::Observed);
        assert!(r.specialist.pending.is_empty());
        assert!(!r.specialist.target_cooldown.contains_key(&(92,191)));
        assert_eq!(r.specialist.cooldown.get(&e2.who.id),Some(&(ftimeout.now.saturating_add(300))));
    }
    #[test]
    fn spy_lanes_run_concurrently_and_exact_events_settle_only_their_target(){
        let e1=actor(20,120,Kind::Spy);let e2=actor(21,121,Kind::Spy);
        let s1=spy_target(91,191);let s2=spy_target(92,191);
        let q1=Choice{who:e1.who,at:e1.at,action:Action::Infiltrate{target:s1},utility:10};
        let q2=Choice{who:e2.who,at:e2.at,action:Action::Infiltrate{target:s2},utility:9};
        let mut f=host(10,&[e1,e2],vec![s1,s2],vec![q1,q2],true);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        r.set_spy_events(true);r.set_transport_events(true);
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        tick(&mut f,1);
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),2);assert_eq!(r.specialist.pending.len(),2);
        let l1=Action::Infiltrate{target:s1}.lane_scope().unwrap();
        let l2=Action::Infiltrate{target:s2}.lane_scope().unwrap();
        assert!(matches!(l1,CommandScope::Deployment(v) if v<0));
        assert_ne!(l1,l2);assert!(r.gateway.pending(l1)&&r.gateway.pending(l2));
        assert!(!r.gateway.pending(CommandScope::SpecialistSpy));
        // Wrong actor/target events never touch either lane.
        assert!(!r.spy_event(11,92,20));
        assert!(!r.spy_event(11,91,21));
        assert!(r.spy_event(11,91,20));
        assert!(r.spy_event(11,91,20),"exact duplicate spy event idempotent");
        f.own_handles.retain(|&x|x!=20);
        f.own_types.retain(|(a,_)|a.native!=20);
        reset_frame(&mut f,&[e2],vec![s1,s2],vec![],true);
        tick(&mut f,1);
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        assert_eq!(r.specialist.pending.len(),1);
        let remain=r.specialist.pending.values().next().unwrap();
        assert_eq!(remain.choice.action.target().unwrap().raw,92);
        assert_eq!(r.specialist.pending.keys().next().copied(),Some(l2));
        assert!(r.specialist.target_cooldown.contains_key(&(91,191)));
        assert!(!r.specialist.target_cooldown.contains_key(&(92,191)));
        assert!(r.spy_event(12,92,21));
        f.own_handles.retain(|&x|x!=21);
        f.own_types.retain(|(a,_)|a.native!=21);
        reset_frame(&mut f,&[],vec![s2],vec![],true);
        tick(&mut f,1);
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        assert!(r.specialist.pending.is_empty());
        assert!(r.specialist.target_cooldown.contains_key(&(92,191)));
    }
    #[test]
    fn concurrent_dynamic_lanes_survive_cross_session_detach_with_exact_scopes(){
        let e1=actor(20,70,Kind::Engineer);let e2=actor(21,121,Kind::Engineer);
        let t1=capture_target(91,191);let t2=capture_target(92,191);
        let q1=Choice{who:e1.who,at:e1.at,action:Action::Capture{target:t1},utility:10};
        let q2=Choice{who:e2.who,at:e2.at,action:Action::Capture{target:t2},utility:9};
        let mut f=host(10,&[e1,e2],vec![t1,t2],vec![q1,q2],true);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        tick(&mut f,1);
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        let l1=Action::Capture{target:t1}.lane_scope().unwrap();
        let l2=Action::Capture{target:t2}.lane_scope().unwrap();
        let state=r.suspend_production();
        let mut n=Runtime::new(f.now.saturating_add(120),2,2);
        n.restore_production(state);
        assert_eq!(n.detached_len(),1);
        assert!(!n.active_pending(l1));assert!(!n.active_pending(l2));
        assert!(n.detached_pending(l1));assert!(n.detached_pending(l2));
        assert!(n.specialist_blocked().is_empty(),"detached lanes never block active work");
        assert_eq!(n.detached_attempt_state(e1.who.id),Some(crate::core::AttemptState::Sent));
        assert_eq!(n.detached_attempt_state(e2.who.id),Some(crate::core::AttemptState::Sent));
    }
    #[test]
    fn concurrent_dynamic_lanes_restore_active_same_origin_with_exact_scopes(){
        let e1=actor(20,70,Kind::Engineer);let e2=actor(21,121,Kind::Engineer);
        let t1=capture_target(91,191);let t2=capture_target(92,191);
        let q1=Choice{who:e1.who,at:e1.at,action:Action::Capture{target:t1},utility:10};
        let q2=Choice{who:e2.who,at:e2.at,action:Action::Capture{target:t2},utility:9};
        let mut f=host(10,&[e1,e2],vec![t1,t2],vec![q1,q2],true);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        tick(&mut f,1);
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        let l1=Action::Capture{target:t1}.lane_scope().unwrap();
        let l2=Action::Capture{target:t2}.lane_scope().unwrap();
        let state=r.suspend_production();
        // Same session/grant/started origin (fresh Runtime::new(1,1,1) matches
        // original Runtime::new(1,1,1)) restores both dynamic lanes active.
        let mut n=Runtime::new(1,1,1);
        n.restore_production(state);
        assert_eq!(n.detached_len(),0);
        assert!(n.active_pending(l1)&&n.active_pending(l2));
        assert!(!n.detached_pending(l1)&&!n.detached_pending(l2));
        assert!(n.specialist_blocked().contains(&20)&&n.specialist_blocked().contains(&21));
        assert_eq!(n.specialist.pending.len(),2);
    }
}

#[cfg(test)]
mod detached_event_forwarding_tests{
    use super::*;
    use crate::core::{ActorId,TaskId,Tick};
    use crate::ra2::CellKey;
    fn aid(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:n as u64}}
    fn post(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn spy_pending(sent:Tick)->(CommandScope,Pending){
        let who=Identity{id:aid(7),ty:70};
        let target=Target{raw:42,ty:900,owner:2,at:post(20,20),hp:200,strength:400,
            kind:TargetKind::Spy,own:None};
        let action=Action::Infiltrate{target};
        let order=Order::Specialist{who,at:post(10,10).cell,action};
        (action.scope().expect("spy lane"),Pending{task:TaskId(7),peer:None,
            choice:Choice{who,at:post(10,10),action,utility:1},order,sent,
            event_at:None,confirmed:false,timed_out:false,restored:false})
    }
    fn board_pending(sent:Tick)->(CommandScope,Pending){
        let who=Identity{id:aid(7),ty:70};
        let carrier=Identity{id:aid(30),ty:130};
        let anchor=Pad{id:carrier.id,ty:carrier.ty,at:post(22,14)};
        let action=Action::Board{carrier,anchor};
        let order=Order::Specialist{who,at:post(10,10).cell,action};
        (CommandScope::SpecialistTransport,Pending{task:TaskId(8),peer:None,
            choice:Choice{who,at:post(10,10),action,utility:1},order,sent,
            event_at:None,confirmed:false,timed_out:false,restored:false})
    }
    fn repair_pending(sent:Tick)->(CommandScope,Pending){
        let who=Identity{id:aid(7),ty:70};
        let target=Target{raw:42,ty:900,owner:2,at:post(20,20),hp:100,strength:400,
            kind:TargetKind::Repair,own:Some(aid(50))};
        let action=Action::Repair{target};
        let order=Order::Specialist{who,at:post(10,10).cell,action};
        (action.scope().expect("repair lane"),Pending{task:TaskId(9),peer:None,
            choice:Choice{who,at:post(10,10),action,utility:1},order,sent,
            event_at:None,confirmed:false,timed_out:false,restored:false})
    }
    fn detached_from(mut old:Runtime)->Runtime{
        let state=old.suspend_production();
        let mut fresh=Runtime::new(1,2,2);
        fresh.restore_production(state);
        assert_eq!(fresh.detached_len(),1);
        fresh
    }
    #[test]
    fn detached_spy_and_killed_events_reach_archived_pending_obligation(){
        let mut old=Runtime::new(1,1,1);
        let (scope,p)=spy_pending(1);
        old.specialist.pending.insert(scope,p);
        let mut fresh=detached_from(old);
        assert!(fresh.specialist.pending.is_empty());
        assert!(!fresh.spy_event(5,43,7),"wrong building never matches");
        assert!(!fresh.spy_event(5,42,8),"wrong spy never matches");
        assert!(fresh.spy_event(5,42,7),"archived spy event is accepted");
        assert!(!fresh.object_killed(1,7),"loss at/before send tick is rejected");
        assert!(!fresh.object_killed(5,8),"unrelated raw loss is rejected");
        assert!(fresh.object_killed(5,7),"archived actor loss is recorded");
    }
    #[test]
    fn detached_transport_event_reaches_archived_boarding_obligation(){
        let mut old=Runtime::new(1,1,1);
        let (scope,p)=board_pending(1);
        old.specialist.pending.insert(scope,p);
        let mut fresh=detached_from(old);
        assert!(fresh.specialist.pending.is_empty());
        let e=TransferEvent{at:5,kind:Transfer::Entered,passenger:7,carrier:30,space:1,garrison:false};
        let wrong_carrier=TransferEvent{carrier:31,..e};
        let wrong_passenger=TransferEvent{passenger:8,..e};
        let wrong_kind=TransferEvent{kind:Transfer::Exited,..e};
        assert!(!fresh.transport_event(wrong_carrier),"wrong carrier never matches");
        assert!(!fresh.transport_event(wrong_passenger),"wrong passenger never matches");
        assert!(!fresh.transport_event(wrong_kind),"wrong event kind never matches");
        assert!(fresh.transport_event(e),"archived boarding event is accepted");
    }
    #[test]
    fn detached_repair_effect_reaches_archived_repair_obligation(){
        let mut old=Runtime::new(1,1,1);
        old.set_engineer_repair_events(true);
        let (scope,p)=repair_pending(1);
        old.specialist.pending.insert(scope,p);
        let mut fresh=detached_from(old);
        assert!(fresh.specialist.pending.is_empty());
        let cell=post(20,20).cell;
        assert!(!fresh.specialist_repair_effect(1,7,70,42,900,2,cell),"event at send tick rejected");
        assert!(!fresh.specialist_repair_effect(5,7,71,42,900,2,cell),"wrong actor type rejected");
        assert!(!fresh.specialist_repair_effect(5,7,70,42,901,2,cell),"wrong target type rejected");
        assert!(!fresh.specialist_repair_effect(5,7,70,42,900,3,cell),"wrong target owner rejected");
        assert!(!fresh.specialist_repair_effect(5,7,70,42,900,2,CellKey(cell.0+1)),"wrong cell rejected");
        assert!(fresh.specialist_repair_effect(5,7,70,42,900,2,cell),"archived repair effect accepted");
        assert!(!fresh.specialist_repair_effect(6,7,70,42,900,2,cell),"conflicting later repair tick rejected");
        // An archive whose old runtime had repair events disabled rejects even
        // when the current runtime enables them: the historical capability gate
        // belongs to the obligation that was created.
        let mut old_off=Runtime::new(1,1,1);
        let (scope,p)=repair_pending(1);
        old_off.specialist.pending.insert(scope,p);
        let mut fresh_off=detached_from(old_off);
        fresh_off.set_engineer_repair_events(true);
        assert!(!fresh_off.specialist_repair_effect(5,7,70,42,900,2,cell),"archived capability flag gates detached repair");
    }
}
