//! M06: separate maritime, fixed-wing and ferry duties. Only current native
//! projection can nominate a command. A procurement sighting is never a target.
use super::{Asset,HostSnapshot,Order,Report,Role,Runtime};
use super::w15::passes;
use super::w15_runtime::{DomainCollectOptions,DomainCollectResult,DomainCommitOutcome,DomainIntent};
use crate::ra2::l0::plan_policy::BuildPlanItem as Item;
use super::front::{rotation::Post,tactical::Ring};
use crate::{core::*,ra2::CellKey};
use std::collections::{BTreeMap,BTreeSet};
pub mod joint;
pub mod reach;
pub mod shore;
const MAX_ACTIVE:usize=6;
const WATCH_GAP:Tick=180;
const ORPHAN_DWELL:Tick=120;

#[derive(Clone,Copy,Debug,PartialEq,Eq,PartialOrd,Ord)]
pub enum Kind { Sea, Sortie, Ferry }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Intent { Idle, Attack, Move, Return, Other }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum TargetDomain { Land, Sea, Air }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Contact {
    pub id:i64,pub ty:i64,pub at:Post,pub hp:i64,pub domain:TargetDomain,
    pub building:bool,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Pad {pub id:ActorId,pub ty:i64,pub at:Post}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Convoy{pub id:ActorId,pub ty:i64,pub at:Post,pub anchor:Pad}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Action {
    Fire{target:Contact},
    Sail{target:Contact,post:Post},
    Launch{target:Contact,pad:Pad},
    Ferry{anchor:Pad,post:Post},
    /// Position-only positive water exploration, never a remembered target.
    Patrol{goal:Post,post:Post},
    Escort{convoy:Convoy,post:Post},
    /// Reversible native Enter at a compatible own airport.
    Recover{pad:Pad},
}
impl Action {
    pub fn kind(self)->Kind{match self{
        Self::Fire{..}|Self::Sail{..}|Self::Patrol{..}|Self::Escort{..}=>Kind::Sea,
        Self::Launch{..}|Self::Recover{..}=>Kind::Sortie,Self::Ferry{..}=>Kind::Ferry,
    }}
    pub fn post(self)->Option<Post>{match self{
        Self::Sail{post,..}|Self::Ferry{post,..}|Self::Patrol{post,..}|Self::Escort{post,..}=>Some(post),_=>None,
    }}
    pub fn target(self)->Option<Contact>{match self{
        Self::Fire{target}|Self::Sail{target,..}|Self::Launch{target,..}=>Some(target),_=>None,
    }}
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Native {
    pub intent:Intent,pub target:i64,pub destination:i64,pub landed:bool,
    pub ammo:i64,pub capacity:i64,
    /// Legacy field name kept for fixture compatibility. F31: this is only a
    /// basic authored-action precondition (no positively known legacy block:
    /// rearm timer, finite ammo, module-only DisableWeapons); it is NOT final
    /// effective fire readiness (EMP/offline/Gattling/Ares/Phobos disabled
    /// remain Unknown until Host readiness contract). Native stays final.
    pub ready:bool,pub hp:u16,
    pub passengers:i64,pub zone:i64,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Choice {pub action:Action,pub utility:u64}
#[derive(Clone,Debug)]
pub struct Unit {
    pub id:ActorId,pub ty:i64,pub at:Post,pub kind:Kind,pub native:Native,
    /// Positive live airfield proximity, not ownership of a particular dock.
    pub pad:Option<Pad>,
    /// For loaded ferries the adapter must prove the exact own cargo count.
    pub cargo_complete:bool,
    pub cargo:Vec<(i64,i64)>,
    pub choices:Vec<Choice>,
    /// Positive host FACTS-02 projection: own parasite or two-sided tank-bunker
    /// installation. Err/Unsupported is Unknown and stays false (existing gates
    /// unchanged); only Ok(true)/Ok(Some(_)) sets this true.
    pub risk_excluded:bool,
}
/// F6/W13 Host-planned enemy-shore ferry-capture/taxi voyage. Every field is
/// derived from legal visible/own facts; loaded plans have exact aboard cargo
/// and can be executed by the existing Kind::Ferry/Action::Ferry Move path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShoreFerryPlan {
    pub carrier:i64, pub carrier_ty:i64,
    pub target:i64, pub target_ty:i64,
    pub capture:bool,
    pub origin:Post, pub drop:Post,
    pub cargo:Vec<(i64,i64)>, pub eta:i64,
    /// True only when the carrier's exact current onboard cargo equals `cargo`.
    pub loaded:bool,
}
#[derive(Clone,Debug,Default)]
pub struct Frame {
    pub observed_at:Tick,pub complete:bool,pub contacts:Vec<Contact>,pub units:Vec<Unit>,
    /// Enemy-shore ferry-capture/taxi destination plans (empty on old Host or
    /// whenever legal shore/route/cohort facts are incomplete).
    pub ferry_plans:Vec<ShoreFerryPlan>,
}
/// Expansion is a quote for a real existing foothold, not permission to
/// build on a remote coordinate or to move an MCV through hidden terrain.
#[derive(Clone,Debug)]
pub struct RegionalOre {
    pub at:Tick,pub yard:ActorId,pub yard_ty:i64,pub product:i64,pub site:CellKey,
    pub miners:Vec<ActorId>,pub bays:Vec<ActorId>,pub lower_stock:u32,pub complete:bool,
}
impl RegionalOre {
    pub fn valid(&self,f:&HostSnapshot)->bool{
        self.at==f.now&&self.complete&&self.lower_stock>=55&&self.site.0!=0
            &&self.bays==super::service::bay_ids(&f.assets)&&!self.bays.is_empty()
            &&self.miners.len()>=2&&self.miners.iter().copied().collect::<BTreeSet<_>>().len()==self.miners.len()
            &&self.miners.iter().all(|id|f.assets.iter().any(|a|a.id==*id&&a.role==Role::Truck)
                &&f.auth.permits(*id,Domain::Forces))
            &&f.assets.iter().any(|a|a.id==self.yard&&a.ty==self.yard_ty&&a.ready&&a.role==Role::Yard
                &&f.auth.permits(a.id,Domain::Production))
            &&f.offers.iter().any(|o|o.product==self.product&&o.item==Item::Refinery&&o.cost>0)
    }
}
#[derive(Clone)]
struct Duty {
    task:TaskId,revision:u64,ty:i64,action:Action,order:Order,sent:Tick,
    ammo:i64,cargo:Vec<(i64,i64)>,confirmed:bool,departed:bool,
    last_sample:Option<(Post,i64,Tick)>,
}
#[derive(Clone,Copy)]
struct Watch{ty:i64,at:Post,ammo:i64,first:Tick,last:Tick}
#[derive(Clone,Copy)]
struct PatrolDuty{goal:Post,started:Tick}
#[derive(Clone, Debug, PartialEq, Eq)]
enum LandingSync { Keep, Replace, Consumed }
/// Runtime consumer state for one pending sea landing cohort (carrier+drop+
/// exact cargo). `OnceLanding` enforces one success/cargo consumption and
/// bounded retry with cooldown; no duplicate cargo can be landed by the same
/// cohort, and Ferry submissions wait while a retry is cooling down.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ShoreLandingTrack { drop:Post, cargo:Vec<(i64,i64)>, landing:shore::OnceLanding,
    attempt_open:bool, pending:bool, enemy_plan:bool }
impl ShoreLandingTrack {
    fn new(drop:Post,cargo:Vec<(i64,i64)>,now:Tick)->Self{
        let mut landing=shore::OnceLanding::new(3,180);
        let opened=landing.begin(now);
        Self{drop,cargo,landing,attempt_open:opened,pending:true,enemy_plan:false}
    }
    fn with_enemy_source(mut self)->Self{self.enemy_plan=true;self}
    fn failure(&mut self,now:Tick){
        if self.attempt_open&&!self.landing.landed&&!self.landing.consumed{
            self.landing.failed(now);self.attempt_open=false;
        }
    }
    fn sync_cargo(&mut self,now:Tick,pending:bool,cargo:&[(i64,i64)])->LandingSync{
        if cargo!=self.cargo.as_slice(){
            if cargo.is_empty(){
                if self.attempt_open{let _=self.landing.succeeded();}
                else if !self.landing.landed{let _=self.landing.succeeded();}
                let _=self.landing.consume();
                self.attempt_open=false;self.pending=pending;
                return LandingSync::Consumed;
            }
            return LandingSync::Replace;
        }
        self.pending=pending;
        if self.landing.consumed{return LandingSync::Consumed;}
        if pending{
            if !self.attempt_open&&self.landing.retry_due(now)&&self.landing.begin(now){
                self.attempt_open=true;
            }
        }else if self.attempt_open{
            // Pending specialist trip disappeared before delivery: failed
            // attempt enters the 180-tick retry cooldown, never fake success.
            self.failure(now);
        }
        LandingSync::Keep
    }
    fn allows_ferry(&self)->bool{
        // Only an open, unconsumed landing attempt may submit a Ferry. After
        // a failed attempt the cooldown/retry must reopen it; pending alone
        // (or an old attempt) never submits a duplicate move.
        self.attempt_open && !self.landing.consumed
    }
}
/// W15 MOBILITY domain intent: writes active Duty/air cursor/ferry/patrol and
/// failure cooldown exactly once after unified commit. Collect does not assign
/// a task, touch L2, call the sink, or mutate owner pending/active state.
struct MobilityIntent {
    actor:ActorId, ty:i64, action:Action, order:Order, sent:Tick, ammo:i64,
    cargo:Vec<(i64,i64)>, at:Post, is_sea:bool, sortie_len:usize,
}
impl DomainIntent for MobilityIntent {
    fn on_domain_outcome(&mut self, rt:&mut Runtime, f:&HostSnapshot, outcome:&DomainCommitOutcome) {
        match outcome {
            DomainCommitOutcome::Submitted { task, revision, .. } => {
                if matches!(self.action, Action::Launch{..}) && self.sortie_len > 0 {
                    rt.mobility.air_cursor = crate::ra2::l0::siege_counter::next_air_cursor(
                        rt.mobility.air_cursor, self.sortie_len);
                }
                if let Action::Ferry{anchor,..} = self.action {
                    rt.mobility.ferry_goals.insert(self.actor, (anchor, self.cargo.clone()));
                    rt.mobility.ferry_wait.remove(&self.actor);
                }
                if let Action::Patrol{goal,..} = self.action {
                    rt.mobility.patrol.entry(self.actor).or_insert(PatrolDuty{goal, started:self.sent});
                } else if self.is_sea {
                    rt.mobility.patrol.remove(&self.actor);
                }
                rt.mobility.active.insert(self.actor, Duty{
                    task:*task, revision:*revision, ty:self.ty, action:self.action,
                    order:self.order, sent:self.sent, ammo:self.ammo, cargo:self.cargo.clone(),
                    confirmed:false, departed:false,
                    last_sample:Some((self.at, self.ammo, self.sent)),
                });
            }
            DomainCommitOutcome::Dropped { .. } => {}
            _ => {
                rt.mobility.cooldown.insert(self.actor, f.now.saturating_add(90));
            }
        }
    }
}
#[derive(Default)]
pub(super) struct State {
    active:BTreeMap<ActorId,Duty>,
    cooldown:BTreeMap<ActorId,Tick>,
    ferry_goals:BTreeMap<ActorId,(Pad,Vec<(i64,i64)>)>,
    pub(super) joint:Option<joint::Focus>,
    /// F16-b joint capture director (legal visible access/wall plans only).
    joint_director:crate::ra2::l0::capture_access::JointDirector,
    /// Joint-issued screen tasks/handles, keyed by actor native for release.
    joint_jobs:BTreeMap<i64,joint::JointDispatch>,
    joint_cooldown:BTreeMap<i64,Tick>,
    patrol:BTreeMap<ActorId,PatrolDuty>,
    /// Native mobile-air round-robin cursor (siege_counter::next_air_cursor):
    /// rotates equal-priority Sortie Launch tie-breaking so the tail is visited.
    air_cursor:usize,
    visited:BTreeMap<CellKey,(Post,Tick)>,
    orphan:BTreeMap<ActorId,Watch>,
    ferry_wait:BTreeMap<ActorId,Tick>,
    failed_air:BTreeMap<(i64,i64,i64),Tick>,
    landings:BTreeMap<ActorId,ShoreLandingTrack>,
}
pub fn distance(a:Post,b:Post)->u16 {
    a.xy.0.abs_diff(b.xy.0).max(a.xy.1.abs_diff(b.xy.1))
}
/// Bound risk by the static upper envelope intersecting a straight segment.
/// This is current known danger only, never a certificate of flight safety.
pub fn intersects(a:Post,b:Post,c:Post,radius:i32)->bool {
    let (dx,dy)=(i64::from(b.xy.0)-i64::from(a.xy.0),i64::from(b.xy.1)-i64::from(a.xy.1));
    let (x,y)=(i64::from(c.xy.0)-i64::from(a.xy.0),i64::from(c.xy.1)-i64::from(a.xy.1));
    let len=dx*dx+dy*dy;
    let t=x*dx+y*dy;
    let r=i64::from(radius.max(0));
    if len==0||t<=0{return x*x+y*y<=r*r;}
    if t>=len{return (x-dx).pow(2)+(y-dy).pow(2)<=r*r;}
    i128::from(x*dy-y*dx).pow(2)<=i128::from(r*r)*i128::from(len)
}
/// Recovery may leave a known danger disc monotonically, but must not enter
/// any new disc or land inside one. All input dangers must be current.
pub fn escape_clear(from:Post,to:Post,h:&[(Post,i32)])->bool{
    h.iter().all(|&(p,r)|{
        if intersects(to,to,p,r){return false;}
        if !intersects(from,from,p,r){return !intersects(from,to,p,r);}
        let ax=i64::from(from.xy.0)-i64::from(p.xy.0);
        let ay=i64::from(from.xy.1)-i64::from(p.xy.1);
        let dx=i64::from(to.xy.0)-i64::from(from.xy.0);
        let dy=i64::from(to.xy.1)-i64::from(from.xy.1);
        ax*dx+ay*dy>=0
    })
}
/// Positive conservative fresh firing envelope. The native predicate for an
/// already selected target is additional, never replaced by this estimate.
pub fn fire_ring(r:Ring,from:Post,to:Post)->bool{r.contains(from.xy,to.xy)}
/// F32: positive new Host status facts that must withhold all M06 mobile
/// dispatch (move/wait/cancel/patrol/ferry/fire/recover). `EmpActive==true`
/// (EMP), `TemporalTargeted==true` (Temporal chain lock), or
/// `Operational==Some(false)` (deactivated/PoweredBy/offline/derelict/Ares
/// toggle; Operational excludes LowPower/EMP/Temporal). `None` is old Host/
/// Err/HIDDEN or missing fact -> false, preserving existing admissibility
/// gates. BerserkActive is a weapon-planning uncertainty handled in the
/// front/engagement layer, not asserted as cannot-move here.
///
/// HOOK-F32-MOBILITY-STATUS (CLOSED, Round33): production M06 frame
/// projection in `adapters/shared/host/mobility.rs::choices` reads raw Host
/// Prop(446/444/448) via `client::get`, calls this helper, and returns empty
/// choices for withheld Sea/Sortie/Ferry units before any Choice push;
/// old-Host/Err/HIDDEN maps to None (legacy fallback); active-duty paths
/// are unchanged. Host `admit` still rejects EMP/Temporal/Operational=false
/// and own non-zero OperationalReason commands. This pure helper only
/// decides whether the Host choices projection withholds.
pub fn movement_status_withholds(emp_active:Option<bool>,
    temporal_targeted:Option<bool>,operational:Option<bool>)->bool{
    emp_active==Some(true)||temporal_targeted==Some(true)||operational==Some(false)
}
impl Unit {
    pub fn admissible(&self,frame:&Frame,action:Action)->bool{
        if self.risk_excluded{return false;}
        let n=self.native;
        if self.kind!=action.kind()||n.intent!=Intent::Idle||n.target!=0
            ||n.destination!=0||n.hp<(if matches!(action,Action::Recover{..}){25}else{60}){return false;}
        if let Some(c)=action.target(){
            if c.id==0||c.hp<=0||!frame.contacts.contains(&c)||c.domain==TargetDomain::Air{return false;}
        }
        match action {
            Action::Fire{..}=>n.landed&&n.ready&&n.passengers==0&&n.zone>0,
            Action::Sail{post,..}=>frame.complete&&n.landed&&n.passengers==0&&n.zone>0
                &&(1..=4).contains(&distance(self.at,post)),
            Action::Launch{pad,..}=>frame.complete&&n.landed&&n.hp>=80&&n.ready
                &&n.capacity>0&&n.ammo==n.capacity&&n.passengers==0&&self.pad==Some(pad),
            Action::Patrol{goal,post}=>frame.complete&&n.landed&&n.hp>=80&&n.passengers==0&&n.zone>0
                &&goal.cell.0!=0&&(1..=24).contains(&distance(self.at,goal))
                &&(1..=4).contains(&distance(self.at,post))&&distance(post,goal)<distance(self.at,goal),
            Action::Escort{convoy,post}=>frame.complete&&n.landed&&n.hp>=80&&n.passengers==0&&n.zone>0
                &&(6..=24).contains(&distance(self.at,convoy.at))
                &&(1..=4).contains(&distance(self.at,post))&&distance(post,convoy.at)>=3
                &&distance(post,convoy.at)<distance(self.at,convoy.at)
                &&frame.units.iter().any(|v|v.id==convoy.id&&v.ty==convoy.ty&&v.at==convoy.at
                    &&v.kind==Kind::Ferry&&v.cargo_complete&&v.native.passengers>0
                    &&v.cargo.len()==v.native.passengers as usize),
            Action::Recover{pad}=>frame.complete&&n.capacity>0&&(0..=n.capacity).contains(&n.ammo)
                &&n.passengers==0&&(!n.landed||self.pad.is_none())&&distance(self.at,pad.at)<=48,
            Action::Ferry{anchor,post}=>frame.complete&&n.landed&&n.zone>0
                &&self.cargo_complete&&n.passengers>0&&self.cargo.len()==n.passengers as usize
                &&self.cargo.iter().all(|&(id,ty)|id!=0&&ty!=0)
                &&self.cargo.iter().map(|&(id,_)|id).collect::<BTreeSet<_>>().len()==self.cargo.len()
                &&(1..=4).contains(&distance(self.at,post))
                &&distance(post,anchor.at)<distance(self.at,anchor.at),
        }
    }
}
/// F6/W13 actionable enemy-shore landing sources from Host mobility plans.
/// Only a loaded plan whose own live Ferry carrier currently holds exact
/// cargo_complete manifest equal to plan cargo becomes a sea_landing for
/// OnceLanding; unloaded/unknown/mismatched/old-Host frames yield nothing.
/// Unique loaded enemy-shore plan for one carrier. Requires a complete
/// current frame, identical duplicate rows (if any) for the same carrier/
/// target/drop/cargo, and an own live Ferry unit carrying the exact sorted
/// cargo_complete manifest. Any differing duplicate, mismatch, unknown or
/// missing carrier yields None (no source/admission).
fn unique_enemy_ferry_plan(frame:&Frame,carrier:i64)->Option<&ShoreFerryPlan>{
    if !frame.complete||carrier<=0{return None;}
    let mut found:Option<&ShoreFerryPlan>=None;
    for p in frame.ferry_plans.iter().filter(|p|p.loaded&&p.carrier==carrier){
        if let Some(first)=found{
            if p.carrier_ty!=first.carrier_ty||p.target!=first.target
                ||p.target_ty!=first.target_ty||p.drop!=first.drop||p.cargo!=first.cargo{
                return None;
            }
        }else{found=Some(p);}
    }
    let first=found?;
    frame.units.iter().find(|u|u.id.native==carrier&&u.ty==first.carrier_ty
        &&u.kind==Kind::Ferry&&u.cargo_complete&&u.cargo==first.cargo)?;
    Some(first)
}

/// True only for a current complete frame with a loaded enemy-shore plan
/// matching the carrier's existing goal anchor/cargo and exact live cargo;
/// target/plan loss, cargo change or revoked/missing carrier releases it.
fn enemy_ferry_plan_live(frame:&Frame,carrier:i64,anchor:&Pad,cargo:&[(i64,i64)])->bool{
    unique_enemy_ferry_plan(frame,carrier).is_some_and(|p|
        p.target==anchor.id.native&&p.target_ty==anchor.ty&&p.drop==anchor.at
            &&p.cargo.as_slice()==cargo)
}
/// Exact runtime Plan/group/tracked compatibility gate for a loaded Ferry
/// action. A group Ferry plan for this carrier must be unique, traveling,
/// own/type/anchor/manifest exact; any tracked single-trip for the same
/// carrier must either be absent or match the exact single passenger/anchor.
/// Older own-yard calls without a group plan remain allowed elsewhere.
fn enemy_ferry_action_plan_allowed(plans:&[super::specialist::group::Plan],unit:&Unit,
    anchor:&Pad,single:Option<super::specialist::Trip>)->bool{
    let group:Vec<&super::specialist::group::Plan>=plans.iter().filter(|t|
        t.site.mode==super::specialist::group::Mode::Ferry&&t.site.raw==unit.id.native).collect();
    if group.len()>1{return false;}
    if let Some(t)=group.first(){
        if !t.travel||t.site.own!=Some(unit.id)||t.site.ty!=unit.ty
            ||t.anchor!=Some(*anchor)||t.manifest().rows()!=unit.cargo{return false;}
    }
    !single.is_some_and(|t|t.carrier.id.native==unit.id.native
        &&(t.carrier.id!=unit.id||t.carrier.ty!=unit.ty||t.anchor!=*anchor
            ||unit.cargo!=vec![(t.passenger.id.native,t.passenger.ty)]))
}
fn enemy_ferry_sources(frame:&Frame)->Vec<(i64,Post)>{
    let mut out=Vec::new();
    let carriers:BTreeSet<i64>=frame.ferry_plans.iter().filter(|p|p.loaded)
        .map(|p|p.carrier).collect();
    for carrier in carriers{
        if let Some(p)=unique_enemy_ferry_plan(frame,carrier){
            if !out.contains(&(p.carrier,p.drop)){out.push((p.carrier,p.drop));}
        }
    }
    out
}
impl Runtime {
    pub(super) fn regional_yard<'a>(&self,f:&'a HostSnapshot)->Option<&'a Asset>{
        let q=f.aux_production.regional.as_ref().filter(|q|q.valid(f))?;
        f.assets.iter().find(|a|a.id==q.yard&&self.l2.holder(&Resource::Actor(a.id)).is_none())
    }
    pub(super) fn seed_ferry_goal(&mut self,id:ActorId,anchor:Pad,cargo:(i64,i64)){
        self.mobility.ferry_goals.insert(id,(anchor,vec![cargo]));
    }
    pub(super) fn seed_ferry_manifest(&mut self,id:ActorId,anchor:Pad,cargo:Vec<(i64,i64)>){
        self.mobility.ferry_goals.insert(id,(anchor,cargo));
    }
    pub(super) fn clear_ferry_goal(&mut self,id:ActorId){self.mobility.ferry_goals.remove(&id);}
    pub fn mobility_ferry_goals(&self)->Vec<(ActorId,Pad)>{self.mobility.ferry_goals.iter().map(|(&id,(p,_))|(id,*p)).collect()}
    pub fn mobility_priority(&self)->Vec<ActorId>{self.mobility.active.keys().copied().collect()}
    pub fn mobility_watch_priority(&self,now:Tick)->Vec<ActorId>{
        self.mobility.orphan.iter().filter(|(id,w)|now>=w.last&&now-w.last<=WATCH_GAP
            &&!self.mobility.active.contains_key(*id)&&!self.mobility.cooldown.get(*id).is_some_and(|until|now<*until))
            .min_by_key(|(_,w)|w.first).map(|(&id,_)|id).into_iter().collect()
    }
    pub fn mobility_patrol_goals(&self,now:Tick)->Vec<(ActorId,Post)>{
        self.mobility.patrol.iter().filter(|(_,p)|now>=p.started&&now-p.started<=900)
            .map(|(&id,p)|(id,p.goal)).collect()
    }
    pub fn mobility_patrol_recent(&self,now:Tick)->Vec<Post>{
        self.mobility.visited.values().filter(|(_,until)|now<*until).map(|(p,_)|*p)
            .chain(self.long_game_sea_avoid(now)).collect()
    }
    /// One non-paying tactical attempt shared with the M05 ground director.
    /// An unobserved unit in a bounded review is Unknown, not dead or idle.
    pub(super) fn mobility_step(&mut self,f:&HostSnapshot,frame:&Frame,
        _sink:&mut impl CommandSink<Order>)->(Report,bool){
        self.mobility_inner(f,frame,true,_sink)
    }
    pub(super) fn mobility_observe(&mut self,f:&HostSnapshot,frame:&Frame,_sink:&mut impl CommandSink<Order>)->Report{
        self.mobility_inner(f,frame,false,_sink).0
    }
    fn mobility_inner(&mut self,f:&HostSnapshot,frame:&Frame,allow:bool,_sink:&mut impl CommandSink<Order>)->(Report,bool){
        if !f.autonomous||frame.observed_at!=f.now||f.stamp.tick!=f.now||f.own_pages==0{return (Report::Waiting,false);}
        let now=f.now;
        let specialist_blocked=self.specialist_blocked();
        let focus=self.theater_focus(now);
        let joint=self.joint_focus(now);
        let protected=self.mobility_protected(f);
        let plans=self.group_plans();
        let single=self.specialist_transfer_manifest();
        let state=&mut self.mobility;
        state.cooldown.retain(|_,until|now<*until);
        // W13 sea-landing consumer: specialist-projected sea drops drive one-
        // shot landing/cargo cohorts; unknown manifests never consume/infer.
        let mut sea_drops:Vec<(i64,Post)>=f.aux_production.specialists.as_ref()
            .map(|s|s.sea_landings.clone()).unwrap_or_default();
        // F6/W13 enemy-shore ferry plans with exact current loaded cargo are
        // real pending sea-landing sources for the OnceLanding cohort consumer.
        sea_drops.extend(enemy_ferry_sources(frame));
        let track_ids:Vec<ActorId>=state.landings.keys().copied().collect();
        for id in track_ids{
            let Some(unit)=frame.units.iter().find(|u|u.id==id)else{state.landings.remove(&id);continue;};
            if unit.kind!=Kind::Ferry{state.landings.remove(&id);continue;}
            let pending={let Some(t)=state.landings.get(&id)else{continue;};
                // Mobility observation frames omit the full contacts projection;
                // keep an enemy-shore plan pending Unknown instead of failing it.
                if t.enemy_plan&&!frame.complete{t.pending}else{
                    sea_drops.iter().any(|(raw,drop)|*raw==id.native&&*drop==t.drop)
                }};
            if !unit.cargo_complete{
                if let Some(t)=state.landings.get_mut(&id){t.pending=pending;}
                continue;
            }
            let outcome={let Some(t)=state.landings.get_mut(&id)else{continue;};
                t.sync_cargo(now,pending,&unit.cargo)};
            match outcome{
                LandingSync::Keep=>{}
                LandingSync::Replace=>{state.landings.remove(&id);}
                LandingSync::Consumed=>{
                    state.ferry_goals.remove(&id);state.ferry_wait.remove(&id);
                }
            }
        }
        for &(raw,drop) in &sea_drops{
            let Some(unit)=frame.units.iter().find(|u|u.id.native==raw&&u.kind==Kind::Ferry)else{continue;};
            if state.landings.contains_key(&unit.id)||!unit.cargo_complete||unit.cargo.is_empty(){continue;}
            let enemy_source=unique_enemy_ferry_plan(frame,unit.id.native)
                .is_some_and(|p|p.carrier_ty==unit.ty&&p.drop==drop&&p.cargo==unit.cargo);
            let track=ShoreLandingTrack::new(drop,unit.cargo.clone(),now);
            state.landings.insert(unit.id,if enemy_source{track.with_enemy_source()}else{track});
        }
        state.visited.retain(|_,(_,until)|now<*until);
        state.patrol.retain(|&id,p|now.saturating_sub(p.started)<=900&&f.own_types.iter().any(|(a,_)|*a==id));
        state.failed_air.retain(|_,until|now<*until);
        state.orphan.retain(|&id,w|now.saturating_sub(w.last)<=WATCH_GAP&&f.own_types.contains(&(id,w.ty)));
        state.ferry_wait.retain(|&id,_|f.own_types.iter().any(|(a,_)|*a==id));
        // A watch needs repeated positive stationary orphan samples, not
        // mere omission from the narrow host review or a stale timeout.
        for u in &frame.units{
            let n=u.native;
            if u.kind==Kind::Sortie&&f.own_types.contains(&(u.id,u.ty))&&f.auth.permits(u.id,Domain::Forces)
                &&n.intent==Intent::Idle&&n.target==0&&n.destination==0&&(!n.landed||u.pad.is_none()){
                let fresh=state.orphan.get(&u.id).filter(|w|w.ty==u.ty&&w.at==u.at&&w.ammo==n.ammo
                    &&now>=w.last&&now-w.last<=WATCH_GAP);
                let first=fresh.map_or(now,|w|w.first);
                state.orphan.insert(u.id,Watch{ty:u.ty,at:u.at,ammo:n.ammo,first,last:now});
            }else{state.orphan.remove(&u.id);}
            if frame.complete&&u.kind==Kind::Ferry&&u.cargo_complete&&u.native.passengers>0&&u.native.intent==Intent::Idle
                &&u.choices.iter().any(|c|matches!(c.action,Action::Ferry{..})){
                state.ferry_wait.entry(u.id).or_insert(now);
            }else if frame.complete{state.ferry_wait.remove(&u.id);}
        }
        state.ferry_goals.retain(|&id,(anchor,cargo)|f.own_types.iter().any(|(a,_)|*a==id)
            &&(f.assets.iter().any(|a|a.id==anchor.id&&a.ty==anchor.ty&&a.ready&&a.role==Role::Yard)
                ||!frame.complete||unique_enemy_ferry_plan(frame,id.native).is_some_and(|p|
                    p.target==anchor.id.native&&p.target_ty==anchor.ty&&p.drop==anchor.at
                    &&p.cargo==*cargo))
            &&frame.units.iter().find(|u|u.id==id).is_none_or(|u|!u.cargo_complete||u.cargo.as_slice()==cargo.as_slice()));
        let keys:Vec<_>=state.active.keys().copied().collect();
        let mut report=Report::Waiting;
        for id in keys {
            let Some(mut d)=state.active.get(&id).cloned()else{continue;};
            let unit=frame.units.iter().find(|u|u.id==id&&u.ty==d.ty);
            if unit.is_some_and(|u|u.risk_excluded){
                self.l2.cancel(d.task);state.active.remove(&id);report=Report::Observed;continue;
            }
            let live=f.own_types.contains(&(id,d.ty));
            // The host only adds sampled actors to Forces auth; do not treat
            // omission from a partial operation review as revocation.
            if !live || unit.is_some()&&!f.auth.permits(id,Domain::Forces){
                self.l2.cancel(d.task); state.active.remove(&id);continue;
            }
            // Enemy-shore Ferry goals are not own-yard anchors: target/plan
            // loss or carrier/cargo change releases the task and marks the
            // landing attempt failed (bounded retry, never duplicate cargo).
            if let Action::Ferry{anchor,..}=d.action{
                let own_yard=f.assets.iter().any(|a|a.id==anchor.id&&a.ty==anchor.ty&&a.ready&&a.role==Role::Yard);
                if !own_yard&&frame.complete{
                    let plan_live=enemy_ferry_plan_live(frame,id.native,&anchor,&d.cargo);
                    if !plan_live{
                        self.l2.cancel(d.task);state.active.remove(&id);
                        state.ferry_goals.remove(&id);state.ferry_wait.remove(&id);
                        if let Some(t)=state.landings.get_mut(&id){t.failure(now);}
                        continue;
                    }
                }
            }
            let mut evidence=Evidence::Unknown;
            if let Some(u)=unit.filter(|_|now>d.sent){
                let n=u.native;
                let intent=match d.action{
                    Action::Fire{target}|Action::Launch{target,..}=>n.intent==Intent::Attack&&n.target==target.id,
                    Action::Sail{post,..}|Action::Ferry{post,..}|Action::Patrol{post,..}|Action::Escort{post,..}
                        =>n.intent==Intent::Move&&n.destination==post.cell.0,
                    Action::Recover{pad}=>n.intent==Intent::Return&&(n.destination==pad.id.native||n.target==pad.id.native),
                };
                let arrived=d.action.post().is_some_and(|p|p==u.at)&&n.intent==Intent::Idle
                    &&n.destination==0&&n.target==0
                    &&(!matches!(d.action,Action::Ferry{..})||u.cargo_complete&&u.cargo==d.cargo);
                let docked=matches!(d.action,Action::Recover{pad} if n.landed&&n.intent==Intent::Idle&&n.target==0&&n.destination==0
                    &&u.pad==Some(pad)&&distance(u.at,pad.at)<=4&&n.capacity>0&&n.ammo==n.capacity);
                if (intent||arrived||docked)&&!d.confirmed{
                    d.confirmed=true;
                    self.gateway.observe_reversible(id,d.task,d.revision,&d.order,now);
                    report=Report::Observed;
                }
                evidence=match d.action{
                    Action::Launch{..}=>{
                        // Ammo consumption, actual lift-off, or native return
                        // is progress only after the task's attack was witnessed.
                        let prior=d.departed;
                        if d.confirmed&&(!n.landed||n.ammo<d.ammo||n.intent==Intent::Return){d.departed=true;}
                        let progressed=d.last_sample.is_some_and(|(at,ammo,_)|u.at!=at||n.ammo<ammo);
                        if d.departed&&n.landed&&n.intent==Intent::Idle&&n.target==0&&n.destination==0
                            &&n.capacity>0&&n.ammo==n.capacity&&u.pad.is_some()
                            &&u.pad.is_some_and(|pad|f.assets.iter().any(|a|a.id==pad.id&&a.ty==pad.ty
                                &&a.ready&&a.role==Role::Building(Item::Aircraft)&&a.cell==pad.at.cell)){
                            Evidence::Satisfied // recovered/reloaded; never target destroyed
                        }else if (d.departed||now.saturating_sub(d.sent)>=240)&&state.orphan.get(&id).is_some_and(|w|w.last==now&&now.saturating_sub(w.first)>=ORPHAN_DWELL){
                            Evidence::Impossible // failed native return; separate recovery duty may follow
                        }else if d.departed&&!prior||d.confirmed&&progressed{Evidence::Progress}else{Evidence::Pending}
                    }
                    Action::Fire{..}=>{
                        if d.confirmed&&n.intent==Intent::Idle&&n.target==0{Evidence::Satisfied}
                        else if intent{Evidence::Maintaining}else{Evidence::Pending}
                    }
                    Action::Recover{pad}=>{
                        if !f.assets.iter().any(|a|a.id==pad.id&&a.ty==pad.ty&&a.ready&&a.role==Role::Building(Item::Aircraft)){
                            Evidence::Impossible
                        }else if docked&&d.confirmed{Evidence::Satisfied}
                        else if intent{Evidence::Remaining(u64::from(distance(u.at,pad.at)))}
                        else if n.landed&&u.pad==Some(pad)&&d.last_sample.is_some_and(|(_,ammo,_)|n.ammo>ammo){Evidence::Progress}
                        else{Evidence::Pending}
                    }
                    Action::Sail{post,..}|Action::Ferry{post,..}|Action::Patrol{post,..}|Action::Escort{post,..}=>{
                        if matches!(d.action,Action::Ferry{..})&&!u.cargo_complete{
                            Evidence::Unknown // missing detailed manifest is not changed cargo
                        }else if matches!(d.action,Action::Ferry{..})&&u.cargo!=d.cargo{
                            Evidence::Impossible
                        }else if d.confirmed&&u.at==post&&n.intent==Intent::Idle&&n.destination==0&&n.target==0{
                            Evidence::Satisfied // exact observed local leg, not an entire crossing
                        }else if intent{Evidence::Remaining(u64::from(distance(u.at,post)))}
                        else{Evidence::Pending}
                    }
                };
                d.last_sample=Some((u.at,n.ammo,now));
            }
            self.l2.observe(d.task,evidence,now);
            if self.l2.task(d.task).is_some_and(|t|t.state.active()){
                state.active.insert(id,d);
            }else{
                state.active.remove(&id);
                if matches!(d.action,Action::Ferry{..})&&evidence!=Evidence::Satisfied{
                    if let Some(t)=state.landings.get_mut(&id){t.failure(now);}
                }
                if self.l2.task(d.task).is_some_and(|t|t.state==TaskState::Satisfied){report=Report::Observed;}
                else{self.l2.cancel(d.task);}
                if let Action::Patrol{goal,..}=d.action{
                    if evidence!=Evidence::Satisfied||unit.is_some_and(|u|distance(u.at,goal)<=1){
                        state.patrol.remove(&id);
                        if state.visited.len()>=96{
                            if let Some(k)=state.visited.iter().min_by_key(|(_,(_,until))|*until).map(|(k,_)|*k){state.visited.remove(&k);}
                        }
                        // This mark is a coordinate revisit cooldown, not claimed exploration.
                        state.visited.insert(goal.cell,(goal,now.saturating_add(if evidence==Evidence::Satisfied{900}else{450})));
                    }
                }
                if let Action::Launch{target,..}=d.action{
                    if evidence!=Evidence::Satisfied&&d.confirmed{
                        if state.failed_air.len()>=64{
                            if let Some(k)=state.failed_air.iter().min_by_key(|(_,t)|**t).map(|(k,_)|*k){state.failed_air.remove(&k);}
                        }
                        state.failed_air.insert((d.ty,target.id,target.ty),now.saturating_add(450));
                    }
                }
                // No blind repeat after a stalled/refused intent or lost sortie.
                state.cooldown.insert(id,now.saturating_add(if evidence==Evidence::Satisfied{30}else{180}));
            }
        }
        if !allow||state.active.len()>=MAX_ACTIVE{return(report,false);}
        let mut options=Vec::new();
        let mut committed_targets=BTreeMap::<(i64,i64),(usize,usize)>::new();
        for d in state.active.values(){if let Some(c)=d.action.target(){
            let n=committed_targets.entry((c.id,c.ty)).or_default();
            if d.action.kind()==Kind::Sortie{n.1+=1;}else{n.0+=1;}
        }}
        for u in &frame.units {
            if u.risk_excluded||specialist_blocked.contains(&u.id.native)||u.id.session!=self.session||!f.own_types.contains(&(u.id,u.ty))||!f.auth.permits(u.id,Domain::Forces)
                ||state.active.contains_key(&u.id)||state.cooldown.contains_key(&u.id)
                ||self.l2.holder(&Resource::Actor(u.id)).is_some(){continue;}
            for &c in &u.choices{
                if !u.admissible(frame,c.action){continue;}
                if matches!(c.action,Action::Ferry{..})
                    &&state.landings.get(&u.id).is_some_and(|t|!t.allows_ferry()){continue;}
                let facility_ok=match c.action{
                    Action::Launch{pad,..}|Action::Recover{pad}=>f.assets.iter().any(|a|a.id==pad.id
                        &&a.ty==pad.ty&&a.ready&&a.role==Role::Building(Item::Aircraft)&&a.cell==pad.at.cell),
                    Action::Ferry{anchor,..}=>f.assets.iter().any(|a|a.id==anchor.id&&a.ty==anchor.ty
                        &&a.ready&&a.role==Role::Yard)||unique_enemy_ferry_plan(frame,u.id.native)
                            .is_some_and(|p|p.carrier_ty==u.ty&&p.target==anchor.id.native
                                &&p.target_ty==anchor.ty&&p.drop==anchor.at&&p.cargo==u.cargo),
                    _=>true,
                };
                if !facility_ok{continue;}
                if let Action::Ferry{anchor,..}=c.action{
                    if state.ferry_goals.get(&u.id).is_some_and(|(p,cargo)|p!=&anchor||cargo!=&u.cargo){continue;}
                    // F6/W13/HOOK-FERRY-07: unique runtime group/tracked
                    // compatibility; duplicate/mismatched/tracked conflicts
                    // never submit a second or unrelated Ferry action.
                    if !enemy_ferry_action_plan_allowed(&plans,u,&anchor,single){continue;}
                }
                if let Action::Escort{convoy,..}=c.action{
                    let Some(v)=frame.units.iter().find(|v|v.id==convoy.id&&v.ty==convoy.ty&&v.at==convoy.at)else{continue;};
                    if !f.own_types.contains(&(v.id,v.ty))||!f.auth.permits(v.id,Domain::Forces)
                        ||!plans.iter().any(|t|t.site.mode==super::specialist::group::Mode::Ferry&&t.travel
                            &&t.site.own==Some(v.id)&&t.site.ty==v.ty&&t.anchor==Some(convoy.anchor)
                            &&t.manifest().rows()==v.cargo)
                        ||!f.assets.iter().any(|a|a.id==convoy.anchor.id&&a.ty==convoy.anchor.ty&&a.ready&&a.role==Role::Yard)
                        ||state.active.values().any(|d|matches!(d.action,Action::Escort{convoy:old,..} if old.id==convoy.id)){continue;}
                }
                if let Action::Patrol{goal,..}=c.action{
                    if state.visited.contains_key(&goal.cell)||state.patrol.get(&u.id).is_some_and(|p|p.goal!=goal)
                        ||state.patrol.iter().any(|(id,p)|*id!=u.id&&distance(p.goal,goal)<=3){continue;}
                }
                if matches!(c.action,Action::Recover{..})
                    &&!state.orphan.get(&u.id).is_some_and(|w|w.last==now&&now.saturating_sub(w.first)>=ORPHAN_DWELL){continue;}
                if let Some(t)=c.action.target(){
                    let defense=joint.is_some_and(|j|j.mode==joint::Mode::Defense&&j.target==t);
                    if f.own_handles.contains(&t.id)||protected.contains(&t.id)&&!defense{continue;}
                    if let Some(&(sea,air))=committed_targets.get(&(t.id,t.ty)){
                        // A positive joint focus can reserve one air sortie and
                        // up to two surface hulls. Non-joint retains M06's
                        // exclusive target, not a guessed lethal damage budget.
                        if !joint.is_some_and(|j|j.target==t)
                            ||(if u.kind==Kind::Sortie{air>=1}else{sea>=2}){continue;}
                    }
                    if u.kind==Kind::Sortie&&state.failed_air.contains_key(&(u.ty,t.id,t.ty)){continue;}
                }
                if c.action.post().is_some_and(|p|frame.units.iter().any(|v|v.id!=u.id&&v.at==p)){continue;}
                let defense=c.action.target().is_some_and(|t|joint.is_some_and(|j|j.mode==joint::Mode::Defense&&j.target==t));
                let jointed=c.action.target().is_some_and(|t|joint.is_some_and(|j|j.target==t));
                let overdue=state.ferry_wait.get(&u.id).is_some_and(|at|now.saturating_sub(*at)>=180);
                let priority=if defense{0}else if matches!(c.action,Action::Recover{..}){1}
                    else if matches!(c.action,Action::Fire{..}){2}
                    else if overdue&&matches!(c.action,Action::Ferry{..}){3}
                    else if jointed||c.action.target().is_some_and(|t|focus==Some((t.id,t.ty))){4}
                    else if matches!(c.action,Action::Launch{..}|Action::Sail{..}|Action::Ferry{..}){5}
                    else if matches!(c.action,Action::Escort{..}){6}else{7};
                options.push((priority,!jointed,std::cmp::Reverse(c.utility),u.id,u,c.action));
            }
        }
        // Native mobile-air round robin: keep every priority/utility ordering
        // intact, but among equal-key Sortie Launch asks visit the tail using
        // the persistent next_air_cursor so high ids do not starve forever.
        let sortie_launch:Vec<ActorId>=options.iter().filter(|(_,_,_,_,u,a)|
            u.kind==Kind::Sortie&&matches!(a,Action::Launch{..})).map(|o|o.3).collect();
        let sortie_len=sortie_launch.len();
        let start=if sortie_len==0{0}else{self.mobility.air_cursor%sortie_len};
        let mut air_rank:BTreeMap<ActorId,usize>=BTreeMap::new();
        for (i,id) in sortie_launch.iter().cycle().skip(start).take(sortie_len).enumerate(){
            air_rank.insert(*id,i);
        }
        options.sort_by_key(|&(priority,not_joint,score,id,_,action)|(priority,not_joint,score,
            if matches!(action,Action::Launch{..}){air_rank.get(&id).copied().unwrap_or(usize::MAX)}else{usize::MAX},id));
        for (_,_,_,id,u,action) in options{
            let order=Order::Mobility{ty:u.ty,at:u.at.cell,action};
            let mut claims=Vec::new();
            if let Some(p)=action.post(){claims.push(Resource::Shared(format!("combat.post:{}",p.cell.0)));}
            // Do not monopolize a physical airport; the native landing system
            // owns its dock assignments. Only the sortie actor is leased.
            let spec=TaskSpec{actor:id,domain:Domain::Forces,goal:order,
                claims,deadline:now.saturating_add(if u.kind==Kind::Sortie{1800}else{360}),
                no_progress_limit:if matches!(action,Action::Recover{..}){450}else if u.kind==Kind::Sortie{1200}else{240}};
            // W15 MOBILITY: collect-only; no L2 assign, no sink, no owner state
            // mutation here. attempted is exactly the Collected outcome; active
            // Duty/air cursor/ferry/patrol updates happen in MobilityIntent.
            let result=self.w15_collect_new_task(f,passes::MOBILITY,spec,&BTreeSet::new(),
                DomainCollectOptions::default(),Box::new(MobilityIntent{actor:id,ty:u.ty,
                    action,order,sent:now,ammo:u.native.ammo,cargo:u.cargo.clone(),at:u.at,
                    is_sea:u.kind==Kind::Sea,sortie_len}));
            let attempted=matches!(result,DomainCollectResult::Collected(_));
            return (report,attempted);
        }
        (report,false)
    }
}

#[cfg(test)]
mod shore_landing_consumer_tests{
    use super::*;
    fn post(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    #[test]
    fn sea_landing_cohort_uses_once_landing_for_success_retry_and_no_duplicate_cargo(){
        let cargo=vec![(70,20),(71,21)];
        let mut t=ShoreLandingTrack::new(post(30,30),cargo.clone(),10);
        assert!(t.landing.attempts==1&&t.attempt_open&&t.allows_ferry());
        // Pending still present with same cargo: keep one attempt (no per-frame duplicate).
        assert_eq!(t.sync_cargo(12,true,&cargo),LandingSync::Keep);
        assert_eq!(t.landing.attempts,1);
        assert!(t.allows_ferry());
        // Pending disappeared before delivery => failed attempt + 180-tick retry
        // cooldown; Ferry submissions blocked while pending waits for retry.
        assert_eq!(t.sync_cargo(20,false,&cargo),LandingSync::Keep);
        assert!(!t.attempt_open&&!t.allows_ferry());
        assert_eq!(t.sync_cargo(21,true,&cargo),LandingSync::Keep,"cooldown blocks new attempt");
        assert!(t.landing.attempts==1&&!t.allows_ferry());
        assert_eq!(t.sync_cargo(201,true,&cargo),LandingSync::Keep,"retry due after 180");
        assert!(t.attempt_open&&t.landing.attempts==2&&t.allows_ferry());
        // Cargo emptied after landing: one success + one consumption, never twice.
        assert_eq!(t.sync_cargo(230,true,&[]),LandingSync::Consumed);
        assert!(t.landing.landed&&t.landing.consumed&&!t.allows_ferry());
        assert_eq!(t.sync_cargo(231,true,&[]),LandingSync::Consumed);
        assert!(t.landing.consume()==false,"duplicate consumption rejected");
        // A different non-empty manifest replaces the cohort instead of consuming it.
        let mut t2=ShoreLandingTrack::new(post(30,30),cargo.clone(),10);
        assert_eq!(t2.sync_cargo(11,true,&[(80,22)]),LandingSync::Replace);
        assert!(!t2.landing.consumed);
        // Bounded attempts: third failure/cooldown exhausts and blocks pending Ferry.
        let mut t3=ShoreLandingTrack::new(post(30,30),cargo.clone(),0);
        for now in [1,200,400]{t3.failure(now);t3.pending=true;let _=t3.sync_cargo(now+181,true,&cargo);}
        assert!(t3.landing.attempts==3);
        t3.failure(700);t3.pending=true;
        let _=t3.sync_cargo(1000,true,&cargo);
        assert!(!t3.allows_ferry(),"exhausted attempts cannot duplicate pending landing");
        assert_eq!(t3.landing.attempts,3);
    }
    #[test]
    fn enemy_ferry_plans_publish_sea_landing_only_for_loaded_exact_cargo(){
        let drop=post(20,20);
        let native=Native{intent:Intent::Idle,target:0,destination:0,landed:true,ammo:0,
            capacity:0,ready:true,hp:900,passengers:1,zone:4};
        let unit=Unit{id:ActorId{session:1,native:30,incarnation:1},ty:130,at:post(10,10),kind:Kind::Ferry,
            native,pad:None,cargo_complete:true,cargo:vec![(40,50)],choices:vec![],risk_excluded:false};
        let plan=ShoreFerryPlan{carrier:30,carrier_ty:130,target:90,target_ty:900,capture:true,
            origin:post(10,10),drop,cargo:vec![(40,50)],eta:100,loaded:true};
        let frame=Frame{observed_at:1,complete:true,contacts:vec![],units:vec![unit.clone()],
            ferry_plans:vec![plan]};
        assert_eq!(enemy_ferry_sources(&frame),vec![(30,drop)]);
        assert!(enemy_ferry_sources(&Frame::default()).is_empty(),"old Host/empty plans no landing");
        let mut unknown=frame.clone();unknown.units[0].cargo_complete=false;
        assert!(enemy_ferry_sources(&unknown).is_empty(),"unknown cargo manifest no landing");
        let mut mismatch=frame.clone();mismatch.units[0].cargo=vec![(41,50)];
        assert!(enemy_ferry_sources(&mismatch).is_empty(),"mismatched cargo no landing");
        let mut unloaded=frame.clone();unloaded.ferry_plans[0].loaded=false;
        assert!(enemy_ferry_sources(&unloaded).is_empty(),"unloaded/planned cohort not actionable");
        let mut gone=frame.clone();gone.units.clear();
        assert!(enemy_ferry_sources(&gone).is_empty(),"revoked/lost carrier no landing");
        // Retry and duplicate cargo semantics remain owned by OnceLanding.
        let mut track=ShoreLandingTrack::new(drop,vec![(40,50)],100);
        assert_eq!(track.sync_cargo(101,true,&[(40,50)]),LandingSync::Keep);
        assert!(track.allows_ferry());
        track.failure(110);
        assert!(!track.allows_ferry());
        assert_eq!(track.sync_cargo(291,true,&[(40,50)]),LandingSync::Keep);
        assert!(track.allows_ferry());
        assert_eq!(track.sync_cargo(300,true,&[]),LandingSync::Consumed);
        assert!(!track.landing.consume(),"duplicate cargo consumption rejected");
    }
    #[test]
    fn enemy_ferry_plan_loss_cargo_change_or_revocation_releases_goal(){
        let drop=post(20,20);
        let anchor=Pad{id:ActorId{session:0,native:90,incarnation:0},ty:900,at:drop};
        let cargo=[(40i64,50i64)];
        let native=Native{intent:Intent::Idle,target:0,destination:0,landed:true,ammo:0,
            capacity:0,ready:true,hp:900,passengers:1,zone:4};
        let unit=Unit{id:ActorId{session:1,native:30,incarnation:1},ty:130,at:post(10,10),kind:Kind::Ferry,
            native,pad:None,cargo_complete:true,cargo:cargo.to_vec(),choices:vec![],risk_excluded:false};
        let plan=ShoreFerryPlan{carrier:30,carrier_ty:130,target:90,target_ty:900,capture:true,
            origin:post(10,10),drop,cargo:cargo.to_vec(),eta:100,loaded:true};
        let frame=Frame{observed_at:1,complete:true,contacts:vec![],units:vec![unit.clone()],
            ferry_plans:vec![plan]};
        assert!(enemy_ferry_plan_live(&frame,30,&anchor,&cargo));
        let mut lost=frame.clone();lost.ferry_plans.clear();
        assert!(!enemy_ferry_plan_live(&lost,30,&anchor,&cargo),"target/plan lost releases");
        let mut revoked=frame.clone();revoked.units.clear();
        assert!(!enemy_ferry_plan_live(&revoked,30,&anchor,&cargo),"revoked/missing carrier releases");
        let mut changed=frame.clone();changed.units[0].cargo=vec![(41,50)];
        assert!(!enemy_ferry_plan_live(&changed,30,&anchor,&cargo),"cargo change releases");
        let mut unloaded=frame.clone();unloaded.ferry_plans[0].loaded=false;
        assert!(!enemy_ferry_plan_live(&unloaded,30,&anchor,&cargo));
        let mut unknown=frame.clone();unknown.complete=false;
        assert!(!enemy_ferry_plan_live(&unknown,30,&anchor,&cargo),"incomplete frame never proves a plan");
    }
    #[test]
    fn loaded_enemy_group_plan_unique_action_and_tracked_conflict(){
        let drop=post(20,20);
        let anchor=Pad{id:ActorId{session:0,native:90,incarnation:0},ty:900,at:drop};
        let cargo=vec![(40,50)];
        let native=Native{intent:Intent::Idle,target:0,destination:0,landed:true,ammo:0,
            capacity:0,ready:true,hp:900,passengers:1,zone:4};
        let unit=Unit{id:ActorId{session:1,native:30,incarnation:1},ty:130,at:post(10,10),
            kind:Kind::Ferry,native,pad:None,cargo_complete:true,cargo:cargo.clone(),choices:vec![],risk_excluded:false};
        let manifest=crate::ra2::runtime::specialist::group::Manifest::new(cargo.clone()).unwrap();
        let site=crate::ra2::runtime::specialist::group::Site{mode:crate::ra2::runtime::specialist::group::Mode::Ferry,
            raw:30,ty:130,owner:1,at:post(10,10),own:Some(unit.id),hp:90,cargo:Some(manifest),space:0,capacity:2};
        let mut members=[None;crate::ra2::runtime::specialist::group::MANIFEST_STORAGE_CAP];
        members[0]=Some(crate::ra2::runtime::specialist::Identity{id:ActorId{session:1,native:40,incarnation:1},ty:50});
        let plan=crate::ra2::runtime::specialist::group::Plan{site,anchor:Some(anchor),members,
            want:1,started:1,travel:true,attempt:1};
        assert!(enemy_ferry_action_plan_allowed(&[plan],&unit,&anchor,None));
        assert!(!enemy_ferry_action_plan_allowed(&[plan,plan],&unit,&anchor,None),"duplicate plans rejected");
        let mut untraveled=plan;untraveled.travel=false;
        assert!(!enemy_ferry_action_plan_allowed(&[untraveled],&unit,&anchor,None),"empty/boarding not loaded");
        let mut wrong_anchor=plan;wrong_anchor.anchor=Some(Pad{at:post(21,20),..anchor});
        assert!(!enemy_ferry_action_plan_allowed(&[wrong_anchor],&unit,&anchor,None));
        let mut wrong_ty=plan;wrong_ty.site.ty=131;
        assert!(!enemy_ferry_action_plan_allowed(&[wrong_ty],&unit,&anchor,None));
        let mut wrong_cargo=plan;wrong_cargo.members[0]=Some(crate::ra2::runtime::specialist::Identity{
            id:ActorId{session:1,native:41,incarnation:1},ty:50});
        assert!(!enemy_ferry_action_plan_allowed(&[wrong_cargo],&unit,&anchor,None));
        let tracked_other=crate::ra2::runtime::specialist::Trip{
            passenger:crate::ra2::runtime::specialist::Identity{id:ActorId{session:1,native:40,incarnation:1},ty:50},
            carrier:crate::ra2::runtime::specialist::Identity{id:ActorId{session:1,native:31,incarnation:1},ty:130},
            anchor,boarded:1};
        assert!(enemy_ferry_action_plan_allowed(&[plan],&unit,&anchor,Some(tracked_other)),"unrelated tracked carrier does not duplicate group carrier");
        let tracked_same=crate::ra2::runtime::specialist::Trip{carrier:crate::ra2::runtime::specialist::Identity{id:unit.id,ty:unit.ty},..tracked_other};
        // Same carrier tracked single trip with a different manifest/identity is not the same cargo authority.
        let mut tracked_bad=tracked_same;tracked_bad.passenger=crate::ra2::runtime::specialist::Identity{
            id:ActorId{session:1,native:41,incarnation:1},ty:50};
        assert!(!enemy_ferry_action_plan_allowed(&[plan],&unit,&anchor,Some(tracked_bad)));
        // Host frame loaded plan + group authority: unique enemy source and Action::Ferry admitted to drop.
        let ferry_plan=ShoreFerryPlan{carrier:30,carrier_ty:130,target:90,target_ty:900,capture:true,
            origin:post(10,10),drop,cargo:cargo.clone(),eta:100,loaded:true};
        let frame=Frame{observed_at:1,complete:true,contacts:vec![],units:vec![unit.clone()],ferry_plans:vec![ferry_plan.clone()]};
        assert_eq!(enemy_ferry_sources(&frame),vec![(30,drop)]);
        assert!(enemy_ferry_plan_live(&frame,30,&anchor,&cargo));
        assert!(unit.admissible(&frame,Action::Ferry{anchor,post:post(12,12)}));
        let mut duplicate=frame.clone();duplicate.ferry_plans.push(ferry_plan);
        assert_eq!(enemy_ferry_sources(&duplicate),vec![(30,drop)],"identical duplicate plan collapses to one source");
        let mut mismatch=frame.clone();let mut other=duplicate.ferry_plans[0].clone();other.drop=post(21,20);
        mismatch.ferry_plans.push(other);
        assert!(enemy_ferry_sources(&mismatch).is_empty(),"ambiguous carrier/drop plans yield no source");
        assert!(!enemy_ferry_plan_live(&mismatch,30,&anchor,&cargo));
        let mut hidden=frame.clone();hidden.complete=false;
        assert!(enemy_ferry_sources(&hidden).is_empty(),"old/incomplete Host frame yields no source");
        assert!(!enemy_ferry_plan_live(&hidden,30,&anchor,&cargo));
        let mut bad_unit=frame.clone();bad_unit.units[0].cargo_complete=false;
        assert!(enemy_ferry_sources(&bad_unit).is_empty(),"Unknown cargo manifest yields no source");
        let mut bad_ty=frame.clone();bad_ty.units[0].ty=131;
        assert!(enemy_ferry_sources(&bad_ty).is_empty(),"ty mismatch yields no source");
        // One OnceLanding cohort: pending source consumed once, duplicate consume refused.
        let mut track=ShoreLandingTrack::new(drop,cargo.clone(),10).with_enemy_source();
        assert_eq!(track.sync_cargo(11,true,&cargo),LandingSync::Keep);
        assert_eq!(track.sync_cargo(12,true,&[]),LandingSync::Consumed);
        assert!(!track.landing.consume());
    }
}

#[cfg(test)]
mod round32_status_tests{
    use super::*;
    #[test]
    fn movement_status_withholds_only_positive_new_host_facts(){
        assert!(movement_status_withholds(Some(true),None,None));
        assert!(movement_status_withholds(None,Some(true),None));
        assert!(movement_status_withholds(None,None,Some(false)));
        assert!(movement_status_withholds(Some(true),Some(true),Some(false)));
        assert!(!movement_status_withholds(Some(false),Some(false),Some(true)));
        assert!(!movement_status_withholds(None,None,None),
            "old Host Err/Unsupported or HIDDEN/None leaves prior gates unchanged");
        // One positive fact wins even when the other reads are unavailable.
        assert!(movement_status_withholds(Some(true),None,Some(true)));
        assert!(!movement_status_withholds(Some(false),None,None),
            "missing Operational/Temporal is not treated as blocked");
    }
}
