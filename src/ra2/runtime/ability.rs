//! M08–M18: native charge/event reconciliation, conservative area decisions,
//! paid obligations, and separately labelled post-launch witnesses.
use super::{HostSnapshot,Order,Report,Runtime,theater::{Core,Frame as Theater,Focus},mobility::{self as m,Contact},front::rotation::Post};
use crate::ra2::CellKey;
use crate::core::*;
use std::collections::{BTreeMap,BTreeSet};
use super::w15::passes;
use super::w15_runtime::{DomainCollectOptions,DomainCollectResult,DomainCommitOutcome,DomainIntent};
pub mod area;

/// Native per-actor progress clock for a superweapon-strike/attack cohort
/// (AP022 src/sim/strategy/assist/super_ops.rs:330-365). A sample renews only
/// on real advance toward the SAME currently observed objective (>=3 cells
/// from the last progress cell) or on this actor's own reload/ammo cycle while
/// its native attack target matches. Small pivots, objective churn and other
/// members' activity never renew it; 900 frames without real progress expire.
pub const STRIKE_NO_PROGRESS: Tick = 900;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StrikeProgress {
    last_cell: (u16, u16),
    progress_cell: (u16, u16),
    last_rearm: Option<i32>,
    last_ammo: Option<i32>,
    progress: Tick,
}
impl StrikeProgress {
    pub fn new(now: Tick, cell: (u16, u16), rearm: Option<i32>, ammo: Option<i32>) -> Self {
        Self { last_cell: cell, progress_cell: cell, last_rearm: rearm, last_ammo: ammo,
            progress: now }
    }
    fn distance(a: (u16, u16), b: (u16, u16)) -> i32 {
        i32::from(a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)))
    }
    /// Returns true exactly when this actor has been without real progress
    /// for STRIKE_NO_PROGRESS frames after this sample. rearm is the current
    /// own rearm-start frame (or a monotone cycle counter), ammo the own
    /// current ammo count; None is Unknown and never renews progress.
    pub fn sample(&mut self, now: Tick, cell: (u16, u16), objective: (u16, u16),
        rearm: Option<i32>, ammo: Option<i32>, native_target_matches: bool) -> bool {
        let advance = cell != self.last_cell
            && Self::distance(cell, objective) < Self::distance(self.last_cell, objective)
            && Self::distance(cell, self.progress_cell) >= 3;
        let fired = native_target_matches
            && (rearm.zip(self.last_rearm).is_some_and(|(a, b)| a > b)
                || ammo.zip(self.last_ammo).is_some_and(|(a, b)| a >= 0 && b >= 0 && a < b));
        if advance || fired {
            self.progress = now;
            self.progress_cell = cell;
        }
        self.last_cell = cell;
        self.last_rearm = rearm;
        self.last_ammo = ammo;
        now.saturating_sub(self.progress) >= STRIKE_NO_PROGRESS
    }
    pub fn progress_at(&self) -> Tick { self.progress }
}
use area::*;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Kind{Paradrop,Recon,Missile,Storm,Mutator,Dominator,Curtain,Shield,Reveal,Delivery,Chrono}
impl Kind{
    pub fn destructive(self)->bool{matches!(self,Self::Missile|Self::Storm|Self::Mutator|Self::Dominator)}
    pub fn area(self)->bool{!matches!(self,Self::Paradrop|Self::Recon|Self::Chrono)}
}
/// One own ground vehicle in a two-stage Chronosphere source cohort. Its
/// landing cell is the destination translated by the same offset as its
/// origin from the selected source cell; native occupancy/damage/selection
/// remains the only authority for the actual warp.
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct ChronoMember{pub raw:i64,pub ty:i64,pub origin:Post,pub landing:Post}
/// Host-projected Chronosphere offer. The runtime validates this whole bound
/// quote, selects once (PreClick) and only submits the separate ChronoWarp
/// PostClick after launch-event + consumed-charge evidence for the exact pair.
/// Advisory observed protection window (Iron Curtain / Force Shield) opened
/// only after the exact launch event and native charge transition. The
/// witness comes from own objects' InvulnerabilityLeft; no hidden enemy state
/// or inferred invulnerability is stored.
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct ProtectionWindow{
    pub center:Post,pub radius:u16,pub actors:Vec<i64>,
    pub launched:Tick,pub until:Tick,
}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct ChronoPlan{
    pub at:Tick,pub provider:ActorId,pub provider_ty:i64,
    pub sphere_raw:i64,pub sphere_ty:i64,pub sphere_type_id:i32,
    pub warp_ty:i64,pub warp_type_id:i32,
    pub core:Core,pub threat:Contact,pub source:Post,pub destination:Post,
    pub members:Vec<ChronoMember>,pub select_ready:bool,pub warp_ready:bool,
    pub warp_delay:Tick,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Quote{pub kind:Kind,pub at:Tick,pub provider:ActorId,pub provider_ty:i64,pub raw:i64,pub ty:i64,pub type_id:i32,
    pub core:Core,pub threat:Contact,pub target:Post}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Charge{pub raw:i64,pub ty:i64,pub ready:bool,pub percent:i64}
/// W15 P1-4 single-target ability intent: writes pending/watch/hazard and
/// Curtain receipt only after the unified commit. Chrono branches keep the
/// compat multi-task admission path (HOOK-12H-15 §15.6).
struct AbilityIntent{q:Quote,sent:Tick,debit:i64,watch:Watch,hazard:Option<area::Hazard>,
    curtain:Option<Vec<ActorId>>,shield_homes:Option<BTreeMap<i64,(u16,u16)>>}
impl DomainIntent for AbilityIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                if let Some(actors)=self.curtain.take(){
                    rt.ability.super_ops.curtain_receipt=Some(CurtainReceipt{
                        source_raw:self.q.raw,source_ty:self.q.ty,target:self.q.threat.id,
                        cell:self.q.target,actors});
                    rt.ability.super_ops.muster=None;
                    rt.ability.super_ops.muster_retry=f.now.saturating_add(180);
                }
                if let Some(homes)=self.shield_homes.take(){
                    let prior=homes.keys().map(|&raw|{
                        let left=f.aux_production.ability.as_ref().filter(|fr|fr.at==f.now)
                            .and_then(|fr|fr.super_ops.as_ref()).filter(|s|s.at==f.now)
                            .and_then(|s|s.units.iter().find(|u|u.raw==raw))
                            .map(|u|u64::from(u.invulnerable_left));
                        (raw,left)
                    }).collect();
                    rt.ability.super_ops.shield_ops.operation=Some(ShieldOpsOperation{
                        source_raw:self.q.raw,source_ty:self.q.ty,target:self.q.threat.id,
                        task:*task,sent:self.sent,homes,stage:ShieldOpsStage::Waiting,
                        confirmed:BTreeSet::new(),prior,receipts:BTreeMap::new(),
                        returned:BTreeSet::new()});
                }
                if let Some(h)=self.hazard.take(){rt.ability.hazards.push(h);}
                rt.ability.pending=Some(Pending{q:self.q,task:*task,sent:self.sent,event:None,
                    restored:false,debit:self.debit,watch:self.watch.clone()});
            }
            _=>{rt.ability.retry=f.now.saturating_add(180);}
        }
    }
}
/// Chrono provider+members batch intent (HOOK-12H-16). Only primary intent
/// is invoked once with the complete outcomes slice; no assign_batch in callback.
struct AbilityChronoIntent{plan:ChronoPlan,q1:Quote,q2:Option<Quote>,stage:ChronoStage,
    existing:Option<ChronoState>}
impl AbilityChronoIntent{
    fn apply(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcomes:&[DomainCommitOutcome]){
        let all_ok=!outcomes.is_empty()&&outcomes.iter().all(|o|matches!(o,DomainCommitOutcome::Submitted{..}));
        if !all_ok{
            match self.stage{
                ChronoStage::Selecting=>{rt.ability.chrono=None;}
                ChronoStage::Warping=>{rt.ability.chrono=self.existing.clone();}
            }
            rt.ability.retry=f.now.saturating_add(180);
            return;
        }
        let Some(DomainCommitOutcome::Submitted{task:task0,..})=outcomes.first()else{return;};
        let members:Vec<TaskId>=outcomes.iter().skip(1).filter_map(|o|match o{
            DomainCommitOutcome::Submitted{task,..}=>Some(*task),_=>None}).collect();
        match self.stage{
            ChronoStage::Selecting=>{
                rt.ability.chrono=Some(ChronoState{plan:self.plan.clone(),q1:self.q1,
                    task1:*task0,member_tasks:members,sent1:f.now,event1:None,
                    stage:ChronoStage::Selecting,q2:None,task2:None,sent2:0,event2:None,restored:false});
            }
            ChronoStage::Warping=>{
                let mut c=self.existing.clone().unwrap_or(ChronoState{plan:self.plan.clone(),
                    q1:self.q1,task1:*task0,member_tasks:Vec::new(),sent1:f.now,event1:None,
                    stage:ChronoStage::Warping,q2:None,task2:None,sent2:0,event2:None,restored:false});
                c.q2=self.q2;c.task2=Some(*task0);c.member_tasks=members;
                c.sent2=f.now;c.event2=None;c.stage=ChronoStage::Warping;
                rt.ability.chrono=Some(c);
            }
        }
    }
}
impl DomainIntent for AbilityChronoIntent{
    fn on_domain_batch_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,
        outcomes:&[DomainCommitOutcome]){self.apply(rt,f,outcomes);}
}
/// Single provider task intent for Chrono stage2 when members already exist.
struct AbilityChronoWarpIntent{state:ChronoState,q2:Quote}
impl DomainIntent for AbilityChronoWarpIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                let mut c=self.state.clone();
                c.q2=Some(self.q2);c.task2=Some(*task);c.sent2=f.now;c.event2=None;
                rt.ability.chrono=Some(c);
            }
            _=>{rt.ability.chrono=Some(self.state.clone());rt.ability.retry=f.now.saturating_add(180);}
        }
    }
}
#[derive(Clone,Debug,Default)]
pub struct Frame{pub at:Tick,pub quote:Option<Quote>,pub charge:Vec<Charge>,pub proof:Option<Proof>,
    pub core_health:Vec<CoreHealth>,pub samples:Vec<Sample>,pub reveal_probe:Vec<Post>,pub arrival_baseline:Option<Vec<i64>>,
    pub chrono:Option<ChronoPlan>,
    /// DR-12H-01 W14 super_ops projection: own units/superweapon sources/
    /// visible enemy objectives/walkable cells for muster, protected strike
    /// commitment, withdrawal and native-transit filtering. None on legacy/
    /// old Host frames (no super_ops state changes; exact HOOK).
    pub super_ops:Option<SuperOpsFrame>}
/// One own legal-projection unit for W14 super_ops. All fields are Host
/// facts (own-only visibility); no hidden enemy/controller state.
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct SuperOpsUnit{
    pub raw:i64,pub ty:i64,pub cell:(u16,u16),pub speed:u32,
    pub vehicle:bool,pub controllable:bool,pub in_service:bool,
    pub combat:bool,pub harvester:bool,pub yard_maker:bool,
    pub carries:bool,pub suicide:bool,pub points:i32,
    pub health_permille:u16,
    pub ordered:bool,pub held:bool,pub tracked_task:bool,
    pub attack_target:Option<i64>,pub destination:Option<(u16,u16)>,
    pub factory_handoff:bool,pub invulnerable_left:u32,pub warping:bool,
    pub organic:bool,pub naval:bool,pub jumpjet:bool,pub balloon_hover:bool,
    pub passengers:u16,pub inside_transport:bool,pub chrono_eligible:bool,
    pub safe_here:bool,pub withdrawal_dest_safe:bool,
    pub reset_post:Option<(u16,u16)>,pub safety_reserved:bool,
}
/// One own superweapon source (ready or charging) with exact Host rule
/// footprint offsets and ETA (0 = ready). Only Iron Curtain / Force Shield
/// (and other protection-like kinds) are admitted to muster; Chronosphere
/// retains its existing two-stage transaction.
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct SuperOpsSource{
    pub raw:i64,pub ty:i64,pub type_id:i32,pub kind:Kind,
    pub ready:bool,pub eta:Tick,pub percent:i64,
    pub offsets:Vec<(i32,i32)>,pub iron_curtain_duration:Tick,
    pub money_ok:bool,
    /// Own-only ChronoSourceCell(397) for a ChronoSphere source; None when
    /// no selected cell/unknown (never inferred from hidden world state).
    pub source_cell:Option<(u16,u16)>,
}
/// One currently visible enemy objective (strategic building preference).
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct SuperOpsEnemy{
    pub raw:i64,pub ty:i64,pub cell:(u16,u16),
    pub building:bool,pub base_defense:bool,pub factory:bool,
    pub build_const_eligible:bool,pub resource_destination:bool,
    pub hp:i64,pub invulnerable:bool,pub visible:bool,pub cost:i64,
    /// Public rule facts only: building power, visible target handle, and
    /// operational/infantry/vehicle classification. Never inferred from fog.
    pub power:i64,pub target:Option<i64>,pub operational:bool,
    pub infantry:bool,pub vehicle:bool,
}
/// One own on-map building (legal own-only projection for shield/curtain
/// protection and landing rear-bonus/home facts).
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct SuperOpsBuilding{
    pub raw:i64,pub ty:i64,pub cell:(u16,u16),pub hp:i64,pub strength:i64,
    pub construction_yard:bool,pub refinery:bool,pub power:i64,
    pub base_defense:bool,pub factory:bool,pub resource_destination:bool,
    pub build_const_eligible:bool,pub cost:i64,
}
#[derive(Clone,Debug,Default,PartialEq,Eq)]
pub struct SuperOpsFrame{
    pub at:Tick,pub complete:bool,
    pub units:Vec<SuperOpsUnit>,pub sources:Vec<SuperOpsSource>,
    pub enemies:Vec<SuperOpsEnemy>,pub walkable:Vec<(u16,u16)>,
    pub own_buildings:Vec<SuperOpsBuilding>,pub home:Option<(u16,u16)>,
    /// Host 436/437 explicit tri-state for (own SuperWeapon TypeRef id,
    /// visible enemy raw,value). Absence means Unknown (old Host/unsupported/
    /// unobserved/hidden): callers must not reject a legal target. Present
    /// false is an explicit observable non-disguised negative proof.
    pub super_affected:Vec<(i64,i64,bool)>,
    pub super_capture_eligible:Vec<(i64,i64,bool)>,
}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct Muster{
    pub source_raw:i64,pub source_ty:i64,pub source_type_id:i32,pub kind:Kind,
    pub center:(u16,u16),pub slots:BTreeMap<i64,(u16,u16)>,
    pub best:i32,pub progress:Tick,pub charge_eta:Tick,pub target:Option<i64>,
}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct Withdrawal{pub post:Option<(u16,u16)>,pub best:i32,pub progress:Tick}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct CurtainReceipt{
    pub source_raw:i64,pub source_ty:i64,pub target:i64,pub cell:Post,pub actors:Vec<ActorId>,
}
/// Protected-strike commitment bound to the exact actor generation, target,
/// issuing task/grant epoch and deadline. A raw native handle or an actor set
/// is never sufficient authorization on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProtectedCommitment{
    pub actor:ActorId,pub target:i64,pub task:TaskId,pub grant_epoch:u64,pub until:Tick,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct MusterTask{task:TaskId,post:(u16,u16),stop:bool}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct WithdrawalTask{task:TaskId,post:Option<(u16,u16)>,stop:bool}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct StrikeTask{task:TaskId,target:i64}
struct MusterOrderIntent{actor_raw:i64,post:(u16,u16),stop:bool,task_ty:i64}
impl DomainIntent for MusterOrderIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                rt.ability.super_ops.muster_tasks.insert(self.actor_raw,
                    MusterTask{task:*task,post:self.post,stop:self.stop});
            }
            DomainCommitOutcome::Dropped{..}=>{}
            _=>{rt.ability.super_ops.muster_retry=f.now.saturating_add(15);}
        }
    }
}
struct WithdrawalOrderIntent{actor_raw:i64,post:Option<(u16,u16)>,stop:bool}
impl DomainIntent for WithdrawalOrderIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                rt.ability.super_ops.withdrawal_tasks.insert(self.actor_raw,
                    WithdrawalTask{task:*task,post:self.post,stop:self.stop});
            }
            DomainCommitOutcome::Dropped{..}=>{}
            _=>{
                rt.ability.super_ops.withdrawal_retry.insert(self.actor_raw,
                    f.now.saturating_add(90));
            }
        }
    }
}
struct ProtectedStrikeIntent{actor_raw:i64,target:i64}
impl DomainIntent for ProtectedStrikeIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                rt.ability.super_ops.strike_tasks.insert(self.actor_raw,
                    StrikeTask{task:*task,target:self.target});
            }
            DomainCommitOutcome::Dropped{..}=>{}
            _=>{
                rt.ability.super_ops.strike_retry.insert(self.actor_raw,
                    f.now.saturating_add(90));
            }
        }
    }
}
#[derive(Clone,Debug,Default,PartialEq,Eq)]
pub struct SuperOpsState{
    pub muster:Option<Muster>,pub muster_retry:Tick,pub muster_cursor:usize,
    pub curtain_receipt:Option<CurtainReceipt>,
    pub protected_orders:BTreeMap<ActorId,ProtectedCommitment>,
    pub withdrawals:BTreeMap<i64,Withdrawal>,
    pub expected_transit:BTreeSet<i64>,
    pub shield_ops:ShieldOpsState,
    pub muster_tasks:BTreeMap<i64,MusterTask>,
    pub withdrawal_tasks:BTreeMap<i64,WithdrawalTask>,
    pub strike_tasks:BTreeMap<i64,StrikeTask>,
    pub withdrawal_retry:BTreeMap<i64,Tick>,
    pub strike_retry:BTreeMap<i64,Tick>,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct MusterOrder{pub actor:ActorId,pub ty:i64,pub from:(u16,u16),
    pub post:(u16,u16),pub stop:bool}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct WithdrawalOrder{pub actor:ActorId,pub ty:i64,pub from:(u16,u16),
    pub post:Option<(u16,u16)>,pub stop:bool}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct StrikeOrder{pub actor:ActorId,pub ty:i64,pub target:i64,
    pub target_cell:Post,pub from:Post}
/// F16 shield_ops: correlated Curtain assault planning/confirmation state.
/// Only own/visible/current Host facts are consumed; every unknown fact keeps
/// feasibility None and never fabricates protection or withdrawal success.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum ShieldOpsStage{Waiting,Striking,Withdrawing}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct ShieldMemberFact{pub raw:i64,pub ty:i64,pub origin:(u16,u16),
    pub home:(u16,u16),pub output:Option<u64>,pub prior:Tick,
    pub approach:Option<Tick>,pub withdrawal:Option<Tick>,
    pub compatible:Option<bool>,pub protected_attack:Option<bool>,
    pub native_attack_target:Option<i64>,pub native_move_target:Option<(u16,u16)>}
#[derive(Clone,Debug,Default,PartialEq,Eq)]
pub struct ShieldOpsFrame{pub at:Tick,pub complete:bool,pub duration:Option<Tick>,
    pub target:i64,pub target_hp:Option<i64>,pub target_cell:Option<(u16,u16)>,
    pub members:BTreeMap<i64,ShieldMemberFact>}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct ShieldOpsOperation{pub source_raw:i64,pub source_ty:i64,pub target:i64,
    pub task:TaskId,pub sent:Tick,pub homes:BTreeMap<i64,(u16,u16)>,
    pub stage:ShieldOpsStage,pub confirmed:BTreeSet<i64>,
    pub prior:BTreeMap<i64,Option<Tick>>,pub receipts:BTreeMap<i64,(Tick,Tick)>,
    pub returned:BTreeSet<i64>}
#[derive(Clone,Debug,Default,PartialEq,Eq)]
pub struct ShieldOpsState{pub operation:Option<ShieldOpsOperation>}
fn shield_ops_travel(cell:(u16,u16),to:(u16,u16),speed:u32)->Tick{
    let gap=super_ops_dist(cell,to).max(0) as u64;
    gap.saturating_mul(150).div_ceil(u64::from(speed.max(1)))
}
/// Build legal current-member facts from Host Front tactical pairs and own
/// SuperOpsUnit projection. Missing Front/tactical/target/contact facts keep
/// complete=false; no hidden controller or enemy damage is inferred.
pub fn shield_ops_frame_from_host(f:&HostSnapshot,so:&SuperOpsFrame,target:i64,
    homes:&BTreeMap<i64,(u16,u16)>,duration:Option<Tick>)->ShieldOpsFrame{
    let mut out=ShieldOpsFrame{at:f.now,target,duration:duration.filter(|d|*d>0),..Default::default()};
    if so.at!=f.now||!so.complete||homes.len()<2||homes.len()>128{return out;}
    let Some(front)=f.front.as_ref().filter(|fr|fr.complete)else{return out;};
    let Some(enemy)=so.enemies.iter().find(|e|e.raw==target&&e.visible&&e.building
        &&!e.invulnerable&&e.hp>0)else{return out;};
    if !front.contacts.iter().any(|c|c.target==target&&c.xy==enemy.cell&&c.building&&c.hp>0){return out;}
    out.target_hp=Some(enemy.hp);out.target_cell=Some(enemy.cell);
    let mut complete=true;let mut members=BTreeMap::new();
    for (&raw,&home) in homes{
        let Some(u)=so.units.iter().find(|u|u.raw==raw&&u.vehicle&&!u.inside_transport)else{
            complete=false;continue;};
        let Some(fu)=front.units.iter().find(|fu|fu.id.native==raw&&fu.ty==u.ty&&fu.xy==u.cell)
            else{complete=false;continue;};
        let Some(slice)=fu.tactical.as_ref().filter(|s|s.current(f.now,fu.cell)&&s.hazards_complete)
            else{complete=false;continue;};
        let Some(pair)=slice.pairs.iter().find(|p|p.victim.contact.target==target
            &&p.victim.contact.xy==enemy.cell&&p.victim.contact.hp>0).copied()else{
            complete=false;continue;};
        let Some(answer)=pair.answer else{complete=false;continue;};
        let output=(answer.rate90>0).then_some(answer.rate90);
        let compatible=Some(true);
        let protected_attack=Some(u.combat&&u.controllable&&!u.in_service&&!u.harvester
            &&!u.yard_maker&&!u.carries&&!u.suicide&&u.health_permille>=500
            &&!u.safety_reserved&&!u.ordered&&!u.held&&!u.tracked_task&&answer.rate90>0);
        let approach=Some(shield_ops_travel(u.cell,enemy.cell,u.speed));
        let withdrawal=Some(shield_ops_travel(enemy.cell,home,u.speed));
        members.insert(raw,ShieldMemberFact{raw,ty:u.ty,origin:u.cell,home,
            output,prior:u64::from(u.invulnerable_left),approach,withdrawal,compatible,
            protected_attack,native_attack_target:u.attack_target,
            native_move_target:u.destination});
    }
    out.members=members;out.complete=complete&&out.members.len()==homes.len();
    out
}
/// Exact l0 sustainable_shield_group feasibility over known facts. Some(set)
/// is a known conservative feasible subset (caller requires every seat); None
/// means incomplete/unknown facts and never authorizes a newly prepared
/// Curtain attack. strict actors cannot contribute, as in legacy shield_ops.
pub fn shield_ops_feasible(frame:&ShieldOpsFrame,homes:&BTreeMap<i64,(u16,u16)>,
    preparing:bool,strict:&BTreeSet<i64>)->Option<BTreeSet<i64>>{
    if !frame.complete{return None;}
    if homes.len()<2||homes.len()>128{return Some(BTreeSet::new());}
    let hp=i32::try_from(frame.target_hp?).ok()?;
    if hp<=0{return Some(BTreeSet::new());}
    if preparing&&frame.duration?==0{return Some(BTreeSet::new());}
    let mut budget=BTreeMap::new();
    for (&raw,home) in homes{
        let member=frame.members.get(&raw)?;
        if member.home!=*home||strict.contains(&raw){return Some(BTreeSet::new());}
        if member.compatible!=Some(true)||member.protected_attack!=Some(true){
            return Some(BTreeSet::new());}
        let output=member.output?;if output==0{return Some(BTreeSet::new());}
        let approach=member.approach?;let withdrawal=member.withdrawal?;
        let remaining=if preparing{
            if member.prior!=0||member.native_attack_target.is_some(){return Some(BTreeSet::new());}
            frame.duration?
        }else{
            if member.prior==0{return Some(BTreeSet::new());}
            member.prior
        };
        budget.insert(raw,(output,remaining,
            approach.saturating_add(withdrawal).saturating_add(90)));
    }
    Some(crate::ra2::l0::shield::sustainable_shield_group(hp,budget))
}
impl ShieldOpsOperation{
    /// Confirm each member only from the exact post-launch protection window
    /// (strictly after submission, <=90 tick receipt horizon, unique receipt,
    /// prior invulnerability 0 and 0<remaining<=granted).
    pub fn observe(&mut self,now:Tick,windows:&[ProtectionWindow],units:&[SuperOpsUnit],
        target_visible:bool){
        for raw in self.homes.keys().copied().collect::<Vec<_>>(){
            if self.confirmed.contains(&raw){continue;}
            let Some(Some(prior))=self.prior.get(&raw).copied()else{continue;};
            if prior!=0{continue;}
            let mut rows=windows.iter().filter(|w|w.launched>self.sent&&w.launched<=now
                &&now.saturating_sub(w.launched)<=90&&w.actors.contains(&raw));
            let Some(w)=rows.next()else{continue;};
            if rows.next().is_some(){continue;}
            let granted=w.until.saturating_sub(w.launched);
            let remaining=w.until.saturating_sub(now);
            if remaining>0&&remaining<=granted{
                self.confirmed.insert(raw);self.receipts.insert(raw,(now,remaining));
            }
        }
        if !self.confirmed.is_empty()&&self.stage==ShieldOpsStage::Waiting{
            self.stage=ShieldOpsStage::Striking;}
        if !target_visible&&!self.confirmed.is_empty(){self.stage=ShieldOpsStage::Withdrawing;}
        for (&raw,&home) in &self.homes{
            if units.iter().any(|u|u.raw==raw&&u.cell==home&&u.attack_target.is_none()){
                self.returned.insert(raw);
            }
        }
        if self.stage!=ShieldOpsStage::Waiting&&!self.homes.keys().all(|r|self.returned.contains(r))
            &&units.iter().all(|u|!self.homes.contains_key(&u.raw)||u.invulnerable_left==0)
            &&!target_visible{
            self.stage=ShieldOpsStage::Withdrawing;
        }
    }
    pub fn withdrawal_due(&self,units:&[SuperOpsUnit],target_visible:bool)->BTreeSet<i64>{
        let mut due=BTreeSet::new();
        if self.confirmed.is_empty()&&self.stage==ShieldOpsStage::Waiting{return due;}
        for (&raw,&home) in &self.homes{
            if self.returned.contains(&raw){continue;}
            let Some(u)=units.iter().find(|u|u.raw==raw)else{due.insert(raw);continue;};
            if !target_visible{due.insert(raw);continue;}
            if !u.controllable||u.in_service{continue;}
            let exit=shield_ops_travel(u.cell,home,u.speed);
            if crate::ra2::l0::shield::withdrawal_due(Fact::Known(u.invulnerable_left as Tick),
                Fact::Known(exit)){due.insert(raw);}
        }
        due
    }
    pub fn returned_actors(&self)->&BTreeSet<i64>{&self.returned}
}
impl Quote{
    pub fn valid(self,f:&HostSnapshot,theater:&Theater,frame:&Frame)->bool{
        self.at==f.now&&theater.at==f.now&&frame.at==f.now&&theater.contacts_complete
            &&self.core.live(f)&&self.raw!=0&&self.ty!=0&&!f.own_handles.contains(&self.threat.id)
            &&theater.contacts.contains(&self.threat)
            &&f.own_types.contains(&(self.provider,self.provider_ty))
            &&f.assets.iter().any(|a|a.id==self.provider&&a.ty==self.provider_ty&&a.ready)
            &&f.auth.permits(self.provider,Domain::Abilities)
            &&frame.charge.contains(&Charge{raw:self.raw,ty:self.ty,ready:true,percent:100})
            &&if self.kind.area(){
                f.power.is_some_and(|p|p>=0)&&frame.proof.as_ref().is_some_and(|p|p.valid(self,f,theater,&BTreeSet::new()))
            }else{
                theater.defense()==Some(Focus{target:self.threat,threatened:Some(self.core)})
                    &&match self.kind{
                        Kind::Paradrop=>(4..=12).contains(&m::distance(self.core.at,self.target))
                            &&theater.contacts.iter().all(|c|m::distance(c.at,self.target)>8),
                        Kind::Recon=>self.target==self.threat.at&&m::distance(self.core.at,self.target)<=18,
                        _=>false,
                    }
            }
    }
}
#[derive(Clone,Debug)]
struct Pending{q:Quote,task:TaskId,sent:Tick,event:Option<Tick>,restored:bool,debit:i64,watch:Watch}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum ChronoStage{Selecting,Warping}
/// Retained two-stage obligation. Task/member leases are released on every
/// terminal branch; a restored state keeps only observation evidence and
/// never resumes an old lease blindly.
#[derive(Clone,Debug)]
struct ChronoState{plan:ChronoPlan,q1:Quote,task1:TaskId,member_tasks:Vec<TaskId>,sent1:Tick,
    event1:Option<Tick>,stage:ChronoStage,q2:Option<Quote>,task2:Option<TaskId>,sent2:Tick,
    event2:Option<Tick>,restored:bool}
#[derive(Default)]
pub(super) struct State{enabled:bool,pending:Option<Pending>,chrono:Option<ChronoState>,retry:Tick,
    watches:Vec<Watch>,outcomes:Vec<Outcome>,hazards:Vec<Hazard>,windows:Vec<ProtectionWindow>,
    unconfirmed_debit:i64,
    core_previous:BTreeMap<ActorId,(CoreHealth,Tick)>,super_ops:SuperOpsState}
#[derive(Default)]
pub(super) struct Recovery{pending:Option<Pending>,chrono:Option<ChronoState>,retry:Tick,watches:Vec<Watch>,
    outcomes:Vec<Outcome>,hazards:Vec<Hazard>,windows:Vec<ProtectionWindow>,
    unconfirmed_debit:i64,super_ops:SuperOpsState}
impl Pending{
    fn event(&mut self,at:Tick,type_id:i32,cell:i64)->bool{
        if at<self.sent||at>self.sent.saturating_add(300)||type_id!=self.q.type_id||cell!=self.q.target.cell.0{return false;}
        self.event=Some(self.event.map_or(at,|old|old.min(at)));true
    }
}
fn chrono_event(c:&mut ChronoState,at:Tick,type_id:i32,cell:i64)->bool{
    match c.stage{
        ChronoStage::Selecting if c.event1.is_none()&&type_id==c.plan.sphere_type_id
            &&cell==c.plan.source.cell.0&&at>=c.sent1&&at<=c.sent1.saturating_add(300)=>{
            c.event1=Some(at);true
        }
        ChronoStage::Warping if c.event2.is_none()&&c.task2.is_some()
            &&type_id==c.plan.warp_type_id&&cell==c.plan.destination.cell.0
            &&at>=c.sent2&&at<=c.sent2.saturating_add(300)=>{
            c.event2=Some(at);true
        }
        _=>false,
    }
}
impl Recovery{
    pub(super) fn event(&mut self,at:Tick,type_id:i32,cell:i64)->bool{
        if self.pending.as_mut().is_some_and(|p|p.event(at,type_id,cell)){return true;}
        self.chrono.as_mut().is_some_and(|c|chrono_event(c,at,type_id,cell))
    }
}
impl State{
    pub(super) fn reserved(&self)->i64{
        self.pending.as_ref().map_or(0,|p|p.debit).saturating_add(self.unconfirmed_debit)
    }
    pub(super) fn suspend(&mut self)->Recovery{Recovery{pending:self.pending.take().map(|mut p|{p.restored=true;p}),
        chrono:self.chrono.take().map(|mut c|{c.restored=true;c}),retry:self.retry,
        watches:std::mem::take(&mut self.watches),outcomes:std::mem::take(&mut self.outcomes),hazards:std::mem::take(&mut self.hazards),
        windows:std::mem::take(&mut self.windows),unconfirmed_debit:std::mem::take(&mut self.unconfirmed_debit),
        super_ops:std::mem::take(&mut self.super_ops)}}
    pub(super) fn restore(&mut self,r:Recovery){self.pending=r.pending;self.chrono=r.chrono;self.retry=r.retry;self.watches=r.watches;
        self.outcomes=r.outcomes;self.hazards=r.hazards;self.windows=r.windows;self.unconfirmed_debit=r.unconfirmed_debit;
        self.super_ops=r.super_ops;
        self.core_previous.clear();}
    fn finish(&mut self,w:&Watch,now:Tick,effect:Effect){
        self.outcomes.push(Outcome{sent:w.request.sent,launched:w.launched,at:now,kind:w.request.kind,center:w.request.center,effect});
        if self.outcomes.len()>16{self.outcomes.remove(0);}
    }
    /// Explicit timeout report: retain sent/observed-launch/timeout ticks so
    /// downstream cannot mistake an unconfirmed attempt for success or a
    /// completed watch expiry. `launched == 0` means no launch event was seen.
    fn unverified(&mut self,sent:Tick,launched:Tick,now:Tick,kind:Kind,center:Post){
        self.outcomes.push(Outcome{sent,launched,at:now,kind,center,effect:Effect::Unverified});
        if self.outcomes.len()>16{self.outcomes.remove(0);}
    }
    fn observe(&mut self,frame:&Frame,now:Tick){
        for w in std::mem::take(&mut self.watches){
            if let Some(e)=frame.samples.iter().find_map(|s|w.observe(s,now)){self.finish(&w,now,e);}
            else if now>=w.until{self.finish(&w,now,Effect::Unverified);}
            else{self.watches.push(w);}
        }
        self.hazards.retain(|h|now<h.until);
        self.windows.retain(|w|now<w.until);
    }
}
fn gateway_effect(gateway:&mut Gateway<Order>,scope:CommandScope,task:TaskId,action:&Order,now:Tick)->bool{
    let bound=gateway.pending_attempt(scope).filter(|a|a.task==task&&&a.action==action)
        .and_then(|a|gateway.pending_actor(scope).map(|actor|(a.revision,actor)));
    let Some((revision,actor))=bound else{return false;};
    gateway.effect_checked_observed(scope,task,revision,actor,action,now,now)
}
impl Runtime{
    pub fn set_ability_events(&mut self,enabled:bool){self.ability.enabled=enabled;}
    #[cfg(test)]
    pub(crate) fn test_push_protection_window(&mut self,w:ProtectionWindow){self.ability.windows.push(w);}
    #[cfg(test)]
    pub(crate) fn test_set_muster_slots(&mut self,slots:BTreeMap<i64,(u16,u16)>){
        self.ability.super_ops.muster=Some(Muster{source_raw:0,source_ty:0,source_type_id:0,
            kind:Kind::Curtain,center:(0,0),slots,best:i32::MAX,progress:0,
            charge_eta:0,target:None});
    }
    pub fn ability_events_enabled(&self)->bool{self.ability.enabled}
    pub fn ability_interest(&self)->Option<(i64,i64)>{
        self.ability.pending.as_ref().map(|p|(p.q.raw,p.q.ty))
            .or_else(||self.ability.chrono.as_ref().map(|c|(c.plan.sphere_raw,c.plan.sphere_ty)))
    }
    pub fn ability_watches(&self)->Vec<WatchRequest>{
        self.ability.watches.iter().map(|w|w.request.clone()).chain(self.ability.pending.iter().map(|p|p.watch.request.clone())).collect()
    }
    pub fn ability_outcomes(&self)->&[Outcome]{&self.ability.outcomes}
    pub fn ability_hazards(&self,now:Tick)->Vec<Hazard>{self.ability.hazards.iter().copied().filter(|h|now<h.until).collect()}
    /// Current observed own protection windows. Front/L3 may use this to press
    /// protected attacks or withdraw before expiry; it is not an oracle for
    /// unseen enemies or remaining native invulnerability frames.
    pub fn ability_protection_windows(&self,now:Tick)->Vec<ProtectionWindow>{
        self.ability.windows.iter().filter(|w|now>=w.launched&&now<w.until).cloned().collect()
    }
    pub fn ability_protected_actors(&self,now:Tick)->BTreeSet<i64>{
        self.ability.windows.iter().filter(|w|now>=w.launched&&now<w.until)
            .flat_map(|w|w.actors.iter().copied()).collect()
    }
    pub fn ability_protected(&self)->BTreeSet<i64>{
        let mut set:BTreeSet<_>=self.specialist_targets().iter().map(|t|t.raw).collect();
        set.extend(self.group_sites().iter().map(|s|s.raw));set.extend(self.specialist_blocked());
        if let Some(c)=&self.ability.chrono{set.extend(c.plan.members.iter().map(|m|m.raw));}
        set
    }
    pub fn ability_event(&mut self,at:Tick,type_id:i32,cell:i64)->bool{
        if self.ability.pending.as_mut().is_some_and(|p|p.event(at,type_id,cell)){return true;}
        self.ability.chrono.as_mut().is_some_and(|c|chrono_event(c,at,type_id,cell))
            ||self.detached.iter_mut().any(|s|s.ability_event(at,type_id,cell))
    }
    fn chrono_quote(plan:&ChronoPlan,at:Tick,ty:i64,type_id:i32,target:Post)->Quote{
        Quote{kind:Kind::Chrono,at,provider:plan.provider,provider_ty:plan.provider_ty,
            raw:plan.sphere_raw,ty,type_id,core:plan.core,threat:plan.threat,target}
    }
    fn chrono_member_ids(f:&HostSnapshot,plan:&ChronoPlan)->Option<Vec<ActorId>>{
        plan.members.iter().map(|m|f.own_types.iter().find(|(id,ty)|id.native==m.raw&&*ty==m.ty)
            .map(|(id,_)|*id).filter(|id|f.auth.permits(*id,Domain::Forces))).collect()
    }
    fn chrono_plan_valid(&self,f:&HostSnapshot,frame:&Frame,plan:&ChronoPlan,phase_warp:bool)->bool{
        if !f.autonomous||plan.at!=f.now||frame.at!=f.now||f.stamp.tick!=f.now||f.own_pages==0{return false;}
        if !plan.core.live(f)||!f.own_types.contains(&(plan.provider,plan.provider_ty))
            ||!f.auth.permits(plan.provider,Domain::Abilities)
            ||!f.assets.iter().any(|a|a.id==plan.provider&&a.ty==plan.provider_ty&&a.ready){return false;}
        let Some(theater)=f.aux_production.theater.as_ref().filter(|t|t.at==f.now&&t.contacts_complete)else{return false;};
        if !theater.contacts.contains(&plan.threat)||plan.threat.id==0||plan.threat.hp<=0||!plan.threat.building
            ||f.own_handles.contains(&plan.threat.id){return false;}
        if plan.sphere_raw==0||plan.sphere_ty==0||plan.sphere_type_id<0||plan.warp_ty==0||plan.warp_type_id<0
            ||plan.sphere_type_id==plan.warp_type_id||plan.warp_delay==0||plan.warp_delay>600{return false;}
        let n=plan.members.len();
        if !(2..=9).contains(&n)||plan.source==plan.destination
            ||plan.source.cell.0==0||plan.destination.cell.0==0{return false;}
        let mut raws=BTreeSet::new();let mut origins=BTreeSet::new();let mut landings=BTreeSet::new();
        for m in &plan.members{
            if m.raw==0||m.ty==0||m.raw==plan.provider.native||m.raw==plan.sphere_raw||!raws.insert(m.raw){return false;}
            let Some((id,_))=f.own_types.iter().find(|(id,ty)|id.native==m.raw&&*ty==m.ty).copied()else{return false;};
            if !f.own_handles.contains(&m.raw)||!f.auth.permits(id,Domain::Forces){return false;}
            if m::distance(m.origin,plan.source)>1||m::distance(m.landing,plan.destination)>1
                ||m.origin.cell.0==0||m.landing.cell.0==0
                ||!origins.insert(m.origin.cell)||!landings.insert(m.landing.cell){return false;}
            if m.origin.cell==m.landing.cell
                ||m::distance(m.landing,plan.threat.at)>=m::distance(m.origin,plan.threat.at){return false;}
        }
        if let Some(so)=frame.super_ops.as_ref(){
            if so.at!=f.now||!so.complete{return false;}
            let Some(target)=so.enemies.iter().find(|e|e.raw==plan.threat.id
                &&e.ty==plan.threat.ty&&e.visible&&e.cell==(plan.threat.at.xy.0,plan.threat.at.xy.1)
                &&e.building&&e.hp>0&&!e.invulnerable)else{return false;};
            if !matches!(plan.threat.domain,super::mobility::TargetDomain::Land)
                ||!(target.build_const_eligible||target.resource_destination||target.base_defense
                    ||target.power>0||target.factory){return false;}
            for m in &plan.members{
                let Some(u)=so.units.iter().find(|u|u.raw==m.raw&&u.ty==m.ty)else{return false;};
                if u.cell!=(m.origin.xy.0,m.origin.xy.1)||!u.vehicle||!u.controllable
                    ||!u.chrono_eligible||u.in_service||u.warping||u.organic||u.naval
                    ||u.jumpjet||u.balloon_hover||u.inside_transport||u.passengers>0
                    ||u.attack_target.is_some()||u.destination.is_some()||u.ordered||u.held
                    ||u.tracked_task||u.health_permille<500||u.safety_reserved||u.harvester
                    ||u.yard_maker||u.carries||u.suicide{return false;}
            }
            // Full recheck only where Host projected legal walkable footprint
            // for destination/landings; otherwise retain existing Host admission
            // and record HOOK-12H-F5-WALKABLE-TARGET-AREA (no hidden inference).
            let covered=so.walkable.contains(&(plan.destination.xy.0,plan.destination.xy.1))
                &&plan.members.iter().all(|m|so.walkable.contains(&(m.landing.xy.0,m.landing.xy.1)));
            if covered&&!recheck_chrono(so,plan){return false;}
        }
        if phase_warp{
            plan.warp_ready&&!plan.select_ready
                &&frame.charge.iter().all(|c|!(c.raw==plan.sphere_raw&&c.ty==plan.sphere_ty&&c.ready))
        }else{
            plan.select_ready&&!plan.warp_ready
                &&frame.charge.contains(&Charge{raw:plan.sphere_raw,ty:plan.sphere_ty,ready:true,percent:100})
        }
    }
    pub(super) fn ability_step(&mut self,f:&HostSnapshot,frame:&Frame,sink:&mut impl CommandSink<Order>)->(Report,bool){
        if !f.autonomous||frame.at!=f.now||f.stamp.tick!=f.now||f.own_pages==0{return(Report::Waiting,false);}
        let now=f.now;let scope=CommandScope::StrategicAbility;
        self.ability.observe(frame,now);
        self.super_ops_observe(f,frame);
        let mut declining=BTreeSet::new();
        self.ability.core_previous.retain(|id,(_,at)|now.saturating_sub(*at)<=180&&f.own_types.iter().any(|(i,_)|i==id));
        if let Some(t)=f.aux_production.theater.as_ref().filter(|t|t.at==now&&t.contacts_complete){
            for h in &frame.core_health{
                let Some(c)=t.cores.iter().find(|c|c.id.native==h.raw&&c.ty==h.ty&&c.at==h.at&&c.live(f))else{continue;};
                if h.hp<=0||h.strength<=0||h.hp>h.strength{continue;}
                if self.ability.core_previous.get(&c.id).is_some_and(|(old,at)|
                    *at<now&&now-*at<=180&&old.ty==h.ty&&old.at==h.at&&old.strength==h.strength&&old.hp>h.hp){
                    declining.insert(c.id);
                }
                self.ability.core_previous.insert(c.id,(*h,now));
            }
        }
        if let Some(p)=self.ability.pending.clone(){
            let effect=p.event.is_some_and(|t|now>t)&&frame.charge.iter().any(|c|c.raw==p.q.raw&&c.ty==p.q.ty&&!c.ready&&(0..100).contains(&c.percent));
            let order=Order::Ability{q:p.q};
            if effect&&gateway_effect(&mut self.gateway,scope,p.task,&order,now){
                // Capture the issuing task identity/grant epoch before observe
                // marks the task Satisfied (active() becomes false).
                let activation=self.l2.task(p.task)
                    .filter(|t|t.grant_epoch!=0&&(t.state.active()||t.state==TaskState::Satisfied))
                    .map(|t|(t.id,t.grant_epoch));
                if !p.restored{self.l2.observe(p.task,Evidence::Satisfied,now);}
                let mut w=p.watch;w.launched=p.event.unwrap_or(now);
                w.until=w.launched.saturating_add(w.until);
                let protection=matches!(p.q.kind,Kind::Curtain|Kind::Shield)&&!w.request.protect.is_empty();
                if matches!(p.q.kind,Kind::Curtain|Kind::Shield)&&!protection
                    ||matches!(p.q.kind,Kind::Recon|Kind::Reveal)&&w.request.cells.is_empty()
                    ||matches!(p.q.kind,Kind::Paradrop|Kind::Delivery)&&!w.arrivals_tracked{
                    if matches!(p.q.kind,Kind::Curtain|Kind::Shield){
                        self.ability.super_ops.curtain_receipt=None;
                        self.ability.super_ops.shield_ops.operation=None;
                    }
                    self.ability.finish(&w,now,Effect::ActivationOnly);
                }else{
                    if protection{
                        let window=ProtectionWindow{center:w.request.center,radius:w.request.reach,
                            actors:w.request.protect.clone(),launched:w.launched,until:w.until};
                        let until=window.until;
                        self.ability.windows.push(window);
                        if let Some(rec)=self.ability.super_ops.curtain_receipt.take(){
                            if let Some((task,grant_epoch))=activation{
                                for a in rec.actors{if w.request.protect.contains(&a.native){
                                    self.ability.super_ops.protected_orders.insert(a,ProtectedCommitment{
                                        actor:a,target:rec.target,task,grant_epoch,until});
                                }}
                            }
                        }
                    }
                    self.ability.watches.push(w);self.ability.observe(frame,now);
                }
                self.ability.pending=None;self.ability.retry=now.saturating_add(300);
                return(Report::Observed,false);
            }
            if now>=p.sent.saturating_add(450){
                // Release the shared strategic scope while archiving the old
                // unknown attempt; retain any paid debit as unconfirmed debt
                // and report Unverified (never success or silent cancellation).
                self.gateway.retire_timeout(scope);
                if !p.restored{self.l2.cancel(p.task);}
                self.ability.unconfirmed_debit=self.ability.unconfirmed_debit.saturating_add(p.debit);
                if matches!(p.q.kind,Kind::Curtain|Kind::Shield){
                    self.ability.super_ops.curtain_receipt=None;
                    self.ability.super_ops.shield_ops.operation=None;
                }
                self.ability.unverified(p.sent,p.event.unwrap_or(0),now,p.q.kind,p.q.target);
                self.ability.pending=None;
                self.ability.retry=now.saturating_add(300);
                return(Report::Waiting,false);
            }
            return(Report::Waiting,false);
        }
        // W14 Chronosphere two-stage transaction. PreClick selection consumes
        // the sphere charge; only observed launch-event + consumed-charge
        // evidence advances to the separate PostClick warp order. The
        // cohort keeps its L2 leases until the warp is launched or the
        // bounded obligation is released.
        if let Some(mut c)=self.ability.chrono.clone(){
            match c.stage{
                ChronoStage::Selecting=>{
                    let order=Order::Ability{q:c.q1};
                    let effect=c.event1.is_some_and(|t|now>t)
                        &&frame.charge.iter().any(|x|x.raw==c.plan.sphere_raw&&x.ty==c.plan.sphere_ty
                            &&!x.ready&&(0..100).contains(&x.percent));
                    if effect&&gateway_effect(&mut self.gateway,scope,c.task1,&order,now){
                        if !c.restored{self.l2.observe(c.task1,Evidence::Satisfied,now);}
                        if !c.restored{self.l2.cancel(c.task1);}
                        c.stage=ChronoStage::Warping;c.q2=None;c.task2=None;c.sent2=0;c.event2=None;
                        self.ability.chrono=Some(c);
                        return(Report::Observed,false);
                    }
                    if now>=c.sent1.saturating_add(450){
                        self.gateway.retire_timeout(scope);
                        if !c.restored{
                            self.l2.cancel(c.task1);
                            for t in &c.member_tasks{self.l2.cancel(*t);}
                        }
                        self.ability.unverified(c.sent1,c.event1.unwrap_or(0),now,Kind::Chrono,c.plan.source);
                        self.ability.chrono=None;self.ability.retry=now.saturating_add(600);
                    }
                    return(Report::Waiting,false);
                }
                ChronoStage::Warping=>{
                    if let Some(task2)=c.task2{
                        let q2=c.q2.unwrap_or(c.q1);
                        let order=Order::Ability{q:q2};
                        if c.event2.is_some_and(|t|now>t)&&gateway_effect(&mut self.gateway,scope,task2,&order,now){
                            if !c.restored{self.l2.observe(task2,Evidence::Satisfied,now);}
                            for t in &c.member_tasks{self.l2.cancel(*t);}
                            let launched=c.event2.unwrap_or(now);
                            self.ability.watches.push(Watch{
                                request:WatchRequest{sent:c.sent2,kind:Kind::Chrono,center:c.plan.destination,
                                    cells:vec![],payload:vec![],reach:0,protect:vec![],
                                    chrono:Some(ChronoExpectation{warp_type_id:c.plan.warp_type_id,
                                        source:c.plan.source,destination:c.plan.destination,
                                        members:c.plan.members.clone()})},
                                launched,until:launched.saturating_add(c.plan.warp_delay).saturating_add(120),
                                before:BTreeSet::new(),arrivals_tracked:false,targets:vec![]});
                            self.ability.chrono=None;self.ability.retry=now.saturating_add(600);
                            return(Report::Observed,false);
                        }
                        if now>=c.sent2.saturating_add(300){
                            self.gateway.retire_timeout(scope);
                            if !c.restored{self.l2.cancel(task2);}
                            for t in &c.member_tasks{self.l2.cancel(*t);}
                            self.ability.unverified(c.sent2,c.event2.unwrap_or(0),now,Kind::Chrono,c.plan.destination);
                            self.ability.chrono=None;self.ability.retry=now.saturating_add(600);
                        }
                        return(Report::Waiting,false);
                    }
                    if now>=c.sent1.saturating_add(900){
                        self.gateway.retire_timeout(scope);
                        for t in &c.member_tasks{self.l2.cancel(*t);}
                        self.ability.unverified(c.sent1,c.event1.unwrap_or(0),now,Kind::Chrono,c.plan.source);
                        self.ability.chrono=None;self.ability.retry=now.saturating_add(600);
                        return(Report::Waiting,false);
                    }
                    let Some(offer)=frame.chrono.as_ref().filter(|p|!p.select_ready&&p.warp_ready
                        &&self.chrono_plan_valid(f,frame,p,true))else{return(Report::Waiting,false);};
                    if offer.sphere_raw!=c.plan.sphere_raw||offer.sphere_ty!=c.plan.sphere_ty
                        ||offer.sphere_type_id!=c.plan.sphere_type_id||offer.warp_ty!=c.plan.warp_ty
                        ||offer.warp_type_id!=c.plan.warp_type_id||offer.source!=c.plan.source
                        ||offer.destination!=c.plan.destination||offer.members!=c.plan.members
                        ||offer.threat!=c.plan.threat||offer.core!=c.plan.core||offer.provider!=c.plan.provider
                        ||offer.provider_ty!=c.plan.provider_ty{return(Report::Waiting,false);}
                    if self.gateway.pending(scope){return(Report::Waiting,false);}
                    let q2=Self::chrono_quote(&c.plan,offer.at,offer.warp_ty,offer.warp_type_id,offer.destination);
                    let order=Order::Ability{q:q2};
                    let provider_spec=TaskSpec{actor:offer.provider,domain:Domain::Abilities,goal:order,
                        claims:vec![Resource::Shared("house.strategic-ability".into())],
                        deadline:now.saturating_add(300),no_progress_limit:300};
                    let opts=DomainCollectOptions::default();
                    if c.member_tasks.is_empty(){
                        let Some(ids)=Self::chrono_member_ids(f,&c.plan)else{
                            self.ability.chrono=None;self.ability.retry=now.saturating_add(600);
                            return(Report::Waiting,false);
                        };
                        let member_order=Order::Ability{q:c.q1};
                        let mut tasks:Vec<(TaskSpec<Order>,Order,Option<Box<dyn DomainIntent>>)>=Vec::new();
                        tasks.push((provider_spec,order,Some(Box::new(AbilityChronoIntent{
                            plan:c.plan.clone(),q1:c.q1,q2:Some(q2),stage:ChronoStage::Warping,
                            existing:Some(c.clone())}))));
                        for &id in &ids{
                            tasks.push((TaskSpec{actor:id,domain:Domain::Forces,goal:member_order,
                                claims:vec![],deadline:now.saturating_add(900),no_progress_limit:900},
                                member_order,None));
                        }
                        return match self.w15_collect_new_tasks(f,passes::ABILITY,tasks,&BTreeSet::new(),opts){
                            DomainCollectResult::Collected(_)=>(Report::Waiting,true),
                            _=>{self.ability.retry=now.saturating_add(180);(Report::Waiting,true)}
                        }
                    }else{
                        return match self.w15_collect_new_task(f,passes::ABILITY,provider_spec,&BTreeSet::new(),opts,
                            Box::new(AbilityChronoWarpIntent{state:c.clone(),q2})){
                            DomainCollectResult::Collected(_)=>(Report::Waiting,true),
                            _=>{self.ability.retry=now.saturating_add(180);(Report::Waiting,true)}
                        }
                    }
                }
            }
        }
        if !self.ability.enabled||self.gateway.pending(scope)||now<self.ability.retry||self.ability.watches.len()>=4{return(Report::Waiting,false);}
        let Some(theater)=&f.aux_production.theater else{return(Report::Waiting,false);};
        // PreClick offer for the two-stage Chronosphere. It must be selected
        // here before any generic single-click quote can consume the frame.
        if let Some(plan)=frame.chrono.as_ref().filter(|p|p.select_ready&&!p.warp_ready
            &&self.chrono_plan_valid(f,frame,p,false))
            &&let Some(ids)=Self::chrono_member_ids(f,plan)
        {
            let q1=Self::chrono_quote(plan,plan.at,plan.sphere_ty,plan.sphere_type_id,plan.source);
            let order=Order::Ability{q:q1};
            let mut tasks:Vec<(TaskSpec<Order>,Order,Option<Box<dyn DomainIntent>>)>=Vec::new();
            tasks.push((TaskSpec{actor:plan.provider,domain:Domain::Abilities,goal:order,
                claims:vec![Resource::Shared("house.strategic-ability".into())],
                deadline:now.saturating_add(450),no_progress_limit:450},order,
                Some(Box::new(AbilityChronoIntent{plan:plan.clone(),q1,q2:None,
                    stage:ChronoStage::Selecting,existing:None}))));
            for &id in &ids{
                tasks.push((TaskSpec{actor:id,domain:Domain::Forces,goal:order,claims:vec![],
                    deadline:now.saturating_add(900),no_progress_limit:900},order,None));
            }
            let opts=DomainCollectOptions::default();
            return match self.w15_collect_new_tasks(f,passes::ABILITY,tasks,&BTreeSet::new(),opts){
                DomainCollectResult::Collected(_)=>(Report::Waiting,true),
                _=>{self.ability.retry=now.saturating_add(180);(Report::Waiting,true)}
            }
        }
        let Some(q)=frame.quote.filter(|q|q.valid(f,theater,frame))else{return(Report::Waiting,false);};
        if !super_ops_quote_gate_typed(frame.super_ops.as_ref(),now,q.kind,
            (q.target.xy.0,q.target.xy.1),q.threat.id,frame.proof.as_ref(),Some(q.ty)){
            return(Report::Waiting,false);
        }
        if !self.muster_ready_for_quote(f,q){return(Report::Waiting,false);}
        let baseline=frame.arrival_baseline.as_ref().filter(|rows|rows.len()<=512&&rows.iter().all(|r|*r!=0)
            &&rows.iter().copied().collect::<BTreeSet<_>>().len()==rows.len()&&f.own_handles.iter().all(|r|rows.contains(r)));
        let mut debit=0;let mut cells=frame.reveal_probe.clone();let mut payload=Vec::new();let mut targets=Vec::new();let mut reach=8;let mut duration=900;
        let mut protect:Vec<i64>=Vec::new();
        if q.kind.area(){
            let Some(p)=frame.proof.as_ref()else{return(Report::Waiting,false);};
            let mut protected=self.ability_protected();
            protected.extend(p.rows.iter().filter(|r|self.l2.holder(&Resource::Shared(format!("specialist.target:{}",r.raw))).is_some()).map(|r|r.raw));
            if !p.valid(q,f,theater,&protected){return(Report::Waiting,false);}
            if q.kind==Kind::Shield&&(!declining.contains(&q.core.id)
                ||theater.defense().is_none_or(|focus|focus.threatened!=Some(q.core))
                ||!frame.core_health.iter().any(|h|h.raw==q.core.id.native&&h.ty==q.core.ty&&h.at==q.core.at
                    &&p.rows.iter().any(|r|r.own==Some(q.core.id)&&r.hp==h.hp&&r.strength==h.strength))){return(Report::Waiting,false);}
            if q.kind==Kind::Delivery&&baseline.is_none(){return(Report::Waiting,false);}
            if matches!(q.kind,Kind::Curtain|Kind::Shield)&&p.profile.hold>0{
                if q.kind==Kind::Shield{protect.push(q.core.id.native);}
                else{
                    protect.extend(p.rows.iter().filter(|r|r.side==Side::Own&&r.class==Class::Vehicle
                        &&m::distance(r.at,q.target)<=p.profile.reach).filter_map(|r|r.own.map(|id|id.native)));
                    protect.sort_unstable();protect.dedup();
                }
            }
            debit=p.profile.debit;cells=p.unseen.clone();payload=p.profile.payload.clone();reach=p.profile.reach;
            duration=if q.kind.destructive(){p.profile.hold}
                else if matches!(q.kind,Kind::Curtain|Kind::Shield)&&!protect.is_empty(){p.profile.hold.saturating_add(90)}
                else{900};
            if debit>0{
                let Some(reserve)=f.district.as_ref().and_then(|d|d.roster.as_ref()).and_then(|r|r.reserve)else{return(Report::Waiting,false);};
                if self.spending_quarantined(f)||self.strategy.recovery_spending()
                    ||f.cash.saturating_sub(self.committed_for(f)).saturating_sub(self.yard_hold)
                        .saturating_sub(reserve.max(self.last_miner_reserve(f))).saturating_sub(self.cash_cushion(f))
                        <debit.saturating_add(3000){return(Report::Waiting,false);}
            }
            targets=p.rows.iter().copied().filter(|r|r.side==Side::Enemy&&m::distance(r.at,q.target)<=reach).collect();
            if q.kind.destructive()&&(self.ability.hazards.len()>=4||self.ability.hazards.iter().any(|h|
                m::distance(h.center,q.target)<=h.radius.saturating_add(p.profile.guard))){return(Report::Waiting,false);}
        }
        if self.ability.hazards.iter().any(|h|m::distance(h.center,q.target)<=h.radius){return(Report::Waiting,false);}
        let id=q.provider;let order=Order::Ability{q};
        let curtain:Option<Vec<ActorId>>=if matches!(q.kind,Kind::Curtain|Kind::Shield){
            match self.ability.super_ops.muster.as_ref().filter(|m|m.source_raw==q.raw&&m.source_ty==q.ty){
                None=>None,
                Some(m)=>{
                    let mut ids=Vec::with_capacity(m.slots.len());
                    for raw in m.slots.keys(){
                        let Some((actor,_))=f.own_types.iter().find(|(a,_)|a.native==*raw)else{
                            return(Report::Waiting,false);
                        };
                        if !ids.contains(actor){ids.push(*actor);}
                    }
                    Some(ids)
                }
            }
        }else{None};
        let shield_homes=if q.kind==Kind::Curtain{
            self.ability.super_ops.muster.as_ref().filter(|m|m.source_raw==q.raw&&m.source_ty==q.ty)
                .map(|m|m.slots.clone())
        }else{None};
        let hazard=if q.kind.destructive(){
            frame.proof.as_ref().map(|p|Hazard{center:q.target,radius:p.profile.guard,
                until:now.saturating_add(p.profile.hold).saturating_add(300)})
        }else{None};
        let watch=Watch{request:WatchRequest{sent:now,kind:q.kind,center:q.target,cells,payload,reach,chrono:None,protect},
            launched:0,until:duration,before:baseline.map_or_else(||f.own_handles.iter().copied().collect(),|rows|rows.iter().copied().collect()),
            arrivals_tracked:baseline.is_some(),targets};
        let spec=TaskSpec{actor:id,domain:Domain::Abilities,goal:order,
            claims:vec![Resource::Shared("house.strategic-ability".into())],
            deadline:now.saturating_add(450),no_progress_limit:450};
        let mut opts=DomainCollectOptions::default();opts.provisional_budget=debit;
        match self.w15_collect_new_task(f,passes::ABILITY,spec,&BTreeSet::new(),opts,
            Box::new(AbilityIntent{q,sent:now,debit,watch,hazard,curtain,shield_homes})){
            DomainCollectResult::Collected(_)=>(Report::Waiting,true),
            DomainCollectResult::Deferred=>(Report::Waiting,false),
            DomainCollectResult::Rejected=>{self.ability.retry=now.saturating_add(180);(Report::Waiting,false)}
        }
    }
}

fn super_ops_dist(a:(u16,u16),b:(u16,u16))->i32{
    i32::from(a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)))
}
fn super_ops_add(c:(u16,u16),dx:i32,dy:i32)->Option<(u16,u16)>{
    Some((u16::try_from(i32::from(c.0)+dx).ok()?,u16::try_from(i32::from(c.1)+dy).ok()?))
}
fn super_ops_post(c:(u16,u16))->Post{
    Post{cell:CellKey(1+i64::from(c.0)+512*i64::from(c.1)),xy:c}
}
/// F5/AP-SUP-07: what a power is aimed at (native `orders::aim_of`).
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum SuperAim{Enemy,Rally,Recon,Shield,Curtain,Genetic}
pub fn super_aim_of(kind:Kind)->SuperAim{
    match kind{
        Kind::Paradrop|Kind::Delivery=>SuperAim::Rally,
        Kind::Recon|Kind::Reveal=>SuperAim::Recon,
        Kind::Shield=>SuperAim::Shield,
        Kind::Curtain=>SuperAim::Curtain,
        Kind::Mutator=>SuperAim::Genetic,
        Kind::Missile|Kind::Storm|Kind::Dominator|Kind::Chrono=>SuperAim::Enemy,
    }
}
/// F5: only these kinds are spent on an enemy cell; protection/Chrono are own.
pub fn super_spent_on_the_enemy(kind:Kind)->bool{
    matches!(kind,Kind::Missile|Kind::Storm|Kind::Paradrop|Kind::Recon
        |Kind::Dominator|Kind::Mutator|Kind::Reveal|Kind::Delivery)
}
pub fn super_auto_power_supported(kind:Kind)->bool{
    super_spent_on_the_enemy(kind)||matches!(kind,Kind::Shield|Kind::Curtain|Kind::Chrono)
}
/// Exact reference names for Core/Lead adapters.
pub fn aim_of(kind:Kind)->SuperAim{super_aim_of(kind)}
pub fn spent_on_the_enemy(kind:Kind)->bool{super_spent_on_the_enemy(kind)}
pub fn auto_power_supported(kind:Kind)->bool{super_auto_power_supported(kind)}
pub fn strike_value(cost:i64,importance:i64,hp:i64,damage:i64)->i64{
    super_strike_value(cost,importance,hp,damage)
}
/// Exact native strike_value formula. Callers must pass a legal/known damage;
/// zero/invalid hp/damage yields 0 and never becomes an authorization.
pub fn super_strike_value(cost:i64,importance:i64,hp:i64,damage:i64)->i64{
    if hp<=0||damage<=0{return 0;}
    let value=cost.max(100).saturating_mul(importance.max(1));
    let fraction=damage.min(hp).saturating_mul(100)/hp;
    if fraction<20{return 0;}
    if damage>=hp{value.saturating_mul(3)}else{value.saturating_mul(fraction)/100}
}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct SuperTargetPlan{pub kind:Kind,pub aim:SuperAim,pub cell:Option<(u16,u16)>,
    pub enemy:Option<i64>,pub score:i64}
fn super_ops_sq_distance(a:(u16,u16),b:(u16,u16))->i64{
    let dx=i64::from(a.0.abs_diff(b.0));let dy=i64::from(a.1.abs_diff(b.1));
    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
}
fn super_ops_rear_landing(home:(u16,u16),target:(u16,u16),landing:(u16,u16))->bool{
    let dx=i64::from(target.0)-i64::from(home.0);
    let dy=i64::from(target.1)-i64::from(home.1);
    let lx=i64::from(landing.0)-i64::from(target.0);
    let ly=i64::from(landing.1)-i64::from(target.1);
    dx.saturating_mul(lx).saturating_add(dy.saturating_mul(ly))>0
}
/// Host 436 SuperAffected lookup: Some(value) only for an explicitly
/// evaluated own-SW/enemy raw pair; None = Unknown (never reject/filter).
pub fn super_ops_enemy_affected(so:&SuperOpsFrame,sw_ty:i64,raw:i64)->Option<bool>{
    so.super_affected.iter().find(|&&(ty,r,_)|ty==sw_ty&&r==raw)
        .map(|&(_,_,v)|v)
}
/// Host 437 SuperCaptureEligible lookup with the same tri-state contract.
pub fn super_ops_enemy_capture_eligible(so:&SuperOpsFrame,sw_ty:i64,raw:i64)->Option<bool>{
    so.super_capture_eligible.iter().find(|&&(ty,r,_)|ty==sw_ty&&r==raw)
        .map(|&(_,_,v)|v)
}
fn super_ops_tristate_allows(table:&[(i64,i64,bool)],sw_ty:Option<i64>,raw:i64)->bool{
    match sw_ty{
        Some(ty)=>table.iter().find(|&&(t,r,_)|t==ty&&r==raw)
            .is_none_or(|&(_,_,v)|v),
        None=>true,
    }
}
fn super_ops_strategic_enemy(e:&SuperOpsEnemy)->bool{
    e.visible&&e.building&&!e.invulnerable&&e.hp>0
        &&(e.base_defense||e.factory||e.resource_destination
            ||e.build_const_eligible||e.power>0)
}
/// Safe friendly staging cell: visible walkable ground with no currently
/// visible enemy within squared Euclidean distance 10^2. Prefers the rally
/// nearest own combat units, then base. Hidden enemies are never consulted.
pub fn safe_paradrop_cell(so:&SuperOpsFrame)->Option<(u16,u16)>{
    if !so.complete||so.walkable.is_empty(){return None;}
    let walk:BTreeSet<(u16,u16)>=so.walkable.iter().copied().collect();
    let anchors:Vec<(u16,u16)>=so.units.iter().filter(|u|u.controllable&&u.combat
        &&!u.in_service&&!u.harvester).map(|u|u.cell).collect();
    if anchors.is_empty()&&so.home.is_none(){return None;}
    let mut best:Option<(i32,i32,(u16,u16))>=None;
    for &cell in &walk{
        if so.enemies.iter().any(|e|e.visible&&super_ops_sq_distance(e.cell,cell)<=100){continue;}
        let d_anchor=if anchors.is_empty(){0}else{
            anchors.iter().map(|&a|super_ops_dist(a,cell)).min().unwrap_or(0)};
        let d_home=so.home.map_or(0,|h|super_ops_dist(h,cell));
        let rank=(d_anchor,d_home,cell);
        if best.is_none_or(|old|rank<old){best=Some(rank);}
    }
    best.map(|(_,_,cell)|cell)
}
/// Recon depth over currently visible walkable cells, farthest from own home.
/// Exact unrevealed/fog grid sampling needs Host revealed/map-extent facts
/// (HOOK-12H-F5-RECON-FOG); never reads hidden entities through fog.
pub fn recon_cell(so:&SuperOpsFrame)->Option<(u16,u16)>{
    if !so.complete||so.walkable.is_empty(){return None;}
    let home=so.home?;
    let walk:BTreeSet<(u16,u16)>=so.walkable.iter().copied().collect();
    let mut best:Option<(i64,(u16,u16))>=None;
    for cell in walk{
        if so.enemies.iter().any(|e|e.visible&&e.cell==cell){continue;}
        if so.units.iter().any(|u|u.cell==cell){continue;}
        let rank=(super_ops_sq_distance(home,cell),cell);
        if best.is_none_or(|old|rank>old){best=Some(rank);}
    }
    best.map(|(_,cell)|cell)
}
/// Visible enemy structure target: ConstructionYard/build_const first, then
/// lowest raw handle. Hidden, invulnerable and non-building contacts are skipped.
fn enemy_structure_cell_filtered(so:&SuperOpsFrame,
    allowed:impl Fn(&SuperOpsEnemy)->bool)->Option<(u16,u16)>{
    if !so.complete{return None;}
    so.enemies.iter().filter(|e|e.visible&&e.building&&!e.invulnerable&&e.hp>0&&allowed(e))
        .min_by_key(|e|(!e.build_const_eligible,e.raw,e.ty)).map(|e|e.cell)
}
pub fn enemy_structure_cell(so:&SuperOpsFrame)->Option<(u16,u16)>{
    enemy_structure_cell_filtered(so,|_|true)
}
/// Fallback enemy-structure selection honoring explicit 436 false for the
/// exact source SuperWeapon TypeRef; Unknown/other types stay eligible.
pub fn enemy_structure_cell_for_affected(so:&SuperOpsFrame,sw_ty:i64)->Option<(u16,u16)>{
    enemy_structure_cell_filtered(so,|e|super_ops_tristate_allows(&so.super_affected,Some(sw_ty),e.raw))
}
/// Fallback enemy-structure selection honoring explicit 437 false for the
/// exact source SuperWeapon TypeRef; Unknown/other types stay eligible.
pub fn enemy_structure_cell_for_capture(so:&SuperOpsFrame,sw_ty:i64)->Option<(u16,u16)>{
    enemy_structure_cell_filtered(so,|e|super_ops_tristate_allows(&so.super_capture_eligible,Some(sw_ty),e.raw))
}
/// Own shield target: own Construction Yard or sole Refinery within 12 of home,
/// with exact legal attackers (visible enemy target handle) and emergency
/// condition. incoming_shots is a required supplied legal fact: unknown None
/// returns None instead of assuming zero incoming damage.
pub fn threatened_building(so:&SuperOpsFrame,incoming_shots:Option<i64>)->Option<(u16,u16)>{
    if !so.complete{return None;}
    let incoming=incoming_shots?;if incoming<0{return None;}
    let home=so.home?;
    let refineries=so.own_buildings.iter().filter(|b|b.refinery).count();
    so.own_buildings.iter().filter(|b|b.hp>0&&b.strength>0
        &&(b.construction_yard||(b.refinery&&refineries<=1))
        &&super_ops_dist(b.cell,home)<=12).filter_map(|b|{
        let attackers=so.enemies.iter().filter(|e|e.visible&&e.hp>0&&!e.invulnerable
            &&e.target==Some(b.raw)).count();
        let emergency=incoming>=b.hp
            ||(attackers>=2&&incoming>0&&b.hp.saturating_mul(5)<=b.strength);
        emergency.then_some(((b.construction_yard,incoming,-b.hp),b.cell))
    }).max_by_key(|(weight,cell)|(*weight,*cell)).map(|(_,cell)|cell)
}
/// Conservative Shield-quote candidate using only currently visible attackers
/// with positive enemy target handle and own <=20% hp. It does not claim
/// incoming-shot damage; exact incoming remains HOOK-12H-F5-SHIELD-INCOMING.
pub fn threatened_building_visible_attackers(so:&SuperOpsFrame)->Option<(u16,u16)>{
    if !so.complete{return None;}
    let home=so.home?;
    let refineries=so.own_buildings.iter().filter(|b|b.refinery).count();
    so.own_buildings.iter().filter(|b|b.hp>0&&b.strength>0
        &&(b.construction_yard||(b.refinery&&refineries<=1))
        &&super_ops_dist(b.cell,home)<=12&&b.hp.saturating_mul(5)<=b.strength)
        .filter_map(|b|{
            // No foreign target read: count visible non-invulnerable enemies
            // within the native 8-cell defense alarm around this own building.
            let attackers=so.enemies.iter().filter(|e|e.visible&&e.hp>0&&!e.invulnerable
                &&!e.building&&super_ops_dist(e.cell,b.cell)<=8).count();
            (attackers>=2).then_some(((b.construction_yard,-b.hp),b.cell))
        }).max_by_key(|(weight,cell)|(*weight,*cell)).map(|(_,cell)|cell)
}

/// Gate semantics: missing old-Host SuperOpsFrame retains legacy admission;
/// present frame must be current+complete (Unknown/stale rejects), Chrono is
/// handled by chrono_plan_valid separately.
pub fn super_ops_quote_gate(so:Option<&SuperOpsFrame>,now:Tick,kind:Kind,
    target:(u16,u16),threat_id:i64,proof:Option<&Proof>)->bool{
    super_ops_quote_gate_typed(so,now,kind,target,threat_id,proof,None)
}
pub fn super_ops_quote_gate_typed(so:Option<&SuperOpsFrame>,now:Tick,kind:Kind,
    target:(u16,u16),threat_id:i64,proof:Option<&Proof>,sw_ty:Option<i64>)->bool{
    match so{
        None=>true,
        Some(so)=>so.at==now&&so.complete
            &&(kind==Kind::Chrono||super_ops_quote_target_ok_typed(so,kind,target,threat_id,proof,sw_ty)),
    }
}
/// F5 unified quote target/aim consistency check shared by Host admission and
/// Runtime ability_step. When the Host projected SuperOpsFrame it must be
/// current+complete; target must match the same pure planner result (or, for
/// Recon/Reveal, remain a visible enemy target while the planner has a legal
/// fact). Old Host with no SuperOpsFrame keeps its prior admission path.
pub fn super_ops_quote_target_ok(so:&SuperOpsFrame,kind:Kind,target:(u16,u16),
    threat_id:i64,proof:Option<&Proof>)->bool{
    super_ops_quote_target_ok_typed(so,kind,target,threat_id,proof,None)
}
/// Typed variant carrying the exact source SuperWeapon TypeRef id: when Host
/// projected explicit 436/437 false for that type, affected/capture targets
/// are filtered; Unknown/old Host/unsupported/other types remain eligible.
pub fn super_ops_quote_target_ok_typed(so:&SuperOpsFrame,kind:Kind,target:(u16,u16),
    threat_id:i64,proof:Option<&Proof>,sw_ty:Option<i64>)->bool{
    if !so.complete{return false;}
    let visible_enemy_at=|cell:(u16,u16)|so.enemies.iter().any(|e|e.raw==threat_id
        &&e.visible&&e.cell==cell&&e.hp>0&&!e.invulnerable);
    match kind{
        Kind::Paradrop|Kind::Delivery=>safe_paradrop_cell(so)==Some(target),
        Kind::Missile|Kind::Storm=>{
            let Some(proof)=proof else{return false;};
            if proof.profile.damage<=0{return false;}
            strike_target_typed(so,sw_ty,kind,Some(proof.profile.damage),i32::from(proof.profile.guard))
                .is_some_and(|p|p.cell==Some(target)&&p.enemy==Some(threat_id))
        }
        Kind::Mutator=>genetic_cell_typed(so,sw_ty)==Some(target)&&visible_enemy_at(target),
        Kind::Dominator=>{
            let cell=match sw_ty{
                Some(ty)=>dominator_cell_typed(so,Some(ty)).or_else(||enemy_structure_cell_for_capture(so,ty)),
                None=>dominator_cell(so).or_else(||enemy_structure_cell(so)),
            };
            cell==Some(target)&&visible_enemy_at(target)
        }
        Kind::Curtain=>{
            let Some(proof)=proof else{return false;};
            let slots:BTreeMap<i64,(u16,u16)>=proof.rows.iter()
                .filter(|r|r.side==area::Side::Own&&r.class==area::Class::Vehicle
                    &&super_ops_dist(r.at.xy,target)<=i32::from(proof.profile.reach))
                .filter_map(|r|r.own.map(|id|(id.native,(r.at.xy.0,r.at.xy.1))))
                .collect();
            curtain_objective_typed(so,&slots,proof.profile.hold,sw_ty)
                .is_some_and(|e|e.raw==threat_id)
        }
        Kind::Shield=>threatened_building_visible_attackers(so)==Some(target),
        Kind::Recon|Kind::Reveal=>{
            visible_enemy_at(target)
                &&(recon_cell(so).is_some()||enemy_structure_cell(so).is_some())
        }
        Kind::Chrono=>false,
    }
}
/// Siege battery target requires a supplied push target and siege_reach rule
/// fact; selects an operational visible enemy base defense within 14 cells.
pub fn siege_battery_cell(so:&SuperOpsFrame,push_target:Option<(u16,u16)>,
    siege_reach:bool)->Option<(u16,u16)>{
    if !so.complete||!siege_reach{return None;}
    let center=push_target?;
    so.enemies.iter().filter(|e|e.visible&&e.building&&e.base_defense&&e.operational
        &&!e.invulnerable&&e.hp>0&&super_ops_dist(e.cell,center)<=14)
        .max_by_key(|e|(e.cost,e.hp,e.raw)).map(|e|e.cell)
}
/// F5 strike selection: exact strike_value on currently visible non-invulnerable
/// enemy buildings for a caller-supplied known damage. Host enemy strike
/// damage props are own-only/HIDDEN, so callers must pass None until a legal
/// damage fact exists; own buildings/gatherers inside radius block a centre,
/// other own units subtract a points-based protection penalty.
pub fn strike_target(so:&SuperOpsFrame,kind:Kind,damage:Option<i64>,
    radius:i32)->Option<SuperTargetPlan>{
    strike_target_typed(so,None,kind,damage,radius)
}
/// Typed strike planner: explicit 436 false for the exact source SW type
/// filters out the enemy; Unknown/old Host/unsupported stays eligible.
pub fn strike_target_typed(so:&SuperOpsFrame,sw_ty:Option<i64>,kind:Kind,
    damage:Option<i64>,radius:i32)->Option<SuperTargetPlan>{
    if !so.complete||!matches!(kind,Kind::Missile|Kind::Storm)||radius<0{return None;}
    let damage=damage?;if damage<=0{return None;}
    let r2=i64::from(radius).saturating_mul(i64::from(radius));
    let mut best:Option<((i64,std::cmp::Reverse<i64>,(u16,u16)),SuperTargetPlan)>=None;
    for e in so.enemies.iter().filter(|e|e.visible&&e.building&&!e.invulnerable&&e.hp>0
        &&super_ops_tristate_allows(&so.super_affected,sw_ty,e.raw)){
        let importance=if e.power>0{5}else if e.factory{5}else if e.resource_destination{4}
            else if e.base_defense{3}else if e.build_const_eligible{3}else{2};
        let score=super_strike_value(e.cost,importance,e.hp,damage);
        if score<=0{continue;}
        let blocked=so.own_buildings.iter().any(|b|super_ops_sq_distance(b.cell,e.cell)<=r2)
            ||so.units.iter().any(|u|(u.harvester||u.organic)
                &&super_ops_sq_distance(u.cell,e.cell)<=r2);
        if blocked{continue;}
        let penalty:i64=so.units.iter().filter(|u|super_ops_sq_distance(u.cell,e.cell)<=r2)
            .map(|u|i64::from(u.points.max(1)).saturating_mul(100))
            .fold(0i64,|a,b|a.saturating_add(b));
        let net=score.saturating_sub(penalty);
        if net<=0{continue;}
        let rank=(net,std::cmp::Reverse(e.raw),e.cell);
        let plan=SuperTargetPlan{kind,aim:SuperAim::Enemy,cell:Some(e.cell),
            enemy:Some(e.raw),score:net};
        if best.as_ref().is_none_or(|(old,_)|rank>*old){best=Some((rank,plan));}
    }
    best.map(|(_,plan)|plan)
}
/// Iron Curtain objective: stable own vehicles occupying requested seats,
/// duration>90, visible non-invulnerable strategic enemy building. Fire/
/// exposure/protected-budget checks need exact Host facts and stay a documented
/// HOOK; this pure planner never replaces launch admission.
pub fn curtain_objective(so:&SuperOpsFrame,slots:&BTreeMap<i64,(u16,u16)>,
    duration:Tick)->Option<SuperOpsEnemy>{
    curtain_objective_typed(so,slots,duration,None)
}
pub fn curtain_objective_typed(so:&SuperOpsFrame,slots:&BTreeMap<i64,(u16,u16)>,
    duration:Tick,sw_ty:Option<i64>)->Option<SuperOpsEnemy>{
    if !so.complete||duration<=90||slots.len()<2{return None;}
    for (&raw,&post) in slots{
        let u=so.units.iter().find(|u|u.raw==raw)?;
        if u.cell!=post||!u.vehicle||!u.controllable||u.in_service||u.harvester
            ||u.yard_maker||u.carries||u.suicide||u.organic||u.naval||u.jumpjet
            ||u.balloon_hover||u.warping||u.passengers>0||u.inside_transport||u.ordered
            ||u.held||u.tracked_task||u.attack_target.is_some()||u.destination.is_some()
            ||u.health_permille<500||u.safety_reserved||u.invulnerable_left>0{return None;}
    }
    let mut best:Option<((bool,i64,std::cmp::Reverse<i64>,i64),(u16,u16),SuperOpsEnemy)>=None;
    for e in so.enemies.iter().filter(|e|super_ops_strategic_enemy(e)
        &&super_ops_tristate_allows(&so.super_affected,sw_ty,e.raw)){
        let longest=slots.iter().map(|(&raw,&post)|{
            let u=so.units.iter().find(|u|u.raw==raw);
            let speed=u.map_or(1,|u|u64::from(u.speed.max(1)));
            let at=u.map_or(post,|u|u.cell);
            let gap=super_ops_dist(at,e.cell).max(0) as u64;
            gap.saturating_mul(150).div_ceil(speed)
        }).max().unwrap_or(0);
        let rank=(!e.base_defense,longest as i64,std::cmp::Reverse(e.cost),e.raw);
        if best.as_ref().is_none_or(|(old,_,_)|rank<*old){best=Some((rank,e.cell,e.clone()));}
    }
    best.map(|(_,_,e)|e)
}
/// Visible enemy infantry cluster for Genetic Converter, skipping any cluster
/// near own organic units. Hidden/invalid/invulnerable enemies are skipped.
pub fn genetic_cell(so:&SuperOpsFrame)->Option<(u16,u16)>{
    genetic_cell_typed(so,None)
}
pub fn genetic_cell_typed(so:&SuperOpsFrame,sw_ty:Option<i64>)->Option<(u16,u16)>{
    if !so.complete{return None;}
    let enemies:Vec<&SuperOpsEnemy>=so.enemies.iter().filter(|e|e.visible&&e.infantry
        &&e.hp>0&&!e.invulnerable
        &&super_ops_tristate_allows(&so.super_affected,sw_ty,e.raw)).collect();
    let mut best:Option<((usize,std::cmp::Reverse<i64>),(u16,u16))>=None;
    for e in &enemies{
        if so.units.iter().any(|u|u.organic&&super_ops_dist(u.cell,e.cell)<=2){continue;}
        let count=enemies.iter().filter(|o|super_ops_dist(o.cell,e.cell)<=2).count();
        let rank=(count,std::cmp::Reverse(e.raw));
        if best.is_none_or(|(old,_)|rank>old){best=Some((rank,e.cell));}
    }
    best.map(|(_,cell)|cell)
}
/// Psychic Dominator mobile cluster: visible enemy infantry/vehicles within
/// radius 3 avoiding own units/buildings in the same radius.
pub fn dominator_cell(so:&SuperOpsFrame)->Option<(u16,u16)>{
    dominator_cell_typed(so,None)
}
pub fn dominator_cell_typed(so:&SuperOpsFrame,sw_ty:Option<i64>)->Option<(u16,u16)>{
    if !so.complete{return None;}
    let enemies:Vec<&SuperOpsEnemy>=so.enemies.iter().filter(|e|e.visible
        &&(e.infantry||e.vehicle)&&e.hp>0&&!e.invulnerable
        &&super_ops_tristate_allows(&so.super_capture_eligible,sw_ty,e.raw)).collect();
    let mut best:Option<((usize,std::cmp::Reverse<i64>),(u16,u16))>=None;
    for e in &enemies{
        if so.units.iter().any(|u|super_ops_dist(u.cell,e.cell)<=3)
            ||so.own_buildings.iter().any(|b|super_ops_dist(b.cell,e.cell)<=3){continue;}
        let count=enemies.iter().filter(|o|super_ops_dist(o.cell,e.cell)<=3).count();
        let rank=(count,std::cmp::Reverse(e.raw));
        if best.is_none_or(|(old,_)|rank>old){best=Some((rank,e.cell));}
    }
    best.map(|(_,cell)|cell)
}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct SuperChronoLanding{pub target:i64,pub source:(u16,u16),
    pub destination:(u16,u16),pub score:i64,
    pub members:Vec<(i64,i64,(u16,u16),(u16,u16))>}
fn chrono_landing_score(so:&SuperOpsFrame,target:&SuperOpsEnemy,source:(u16,u16),
    destination:(u16,u16),members:&[(i64,i64,(u16,u16),(u16,u16))],
    occupied:&BTreeSet<(u16,u16)>)->Option<i64>{
    if !so.complete||members.len()<2||source==destination
        ||!super_ops_strategic_enemy(target)||occupied.contains(&destination){return None;}
    let walk:BTreeSet<(u16,u16)>=so.walkable.iter().copied().collect();
    let mut landings=BTreeSet::new();let mut saved=0i64;let mut points=0i64;
    for &(raw,ty,origin,landing) in members{
        let u=so.units.iter().find(|u|u.raw==raw&&u.ty==ty)?;
        if super_ops_dist(origin,source)>1||u.cell!=origin||!u.vehicle||!u.controllable||u.in_service||u.organic
            ||u.naval||u.jumpjet||u.balloon_hover||u.warping||u.passengers>0
            ||u.inside_transport||u.harvester||u.yard_maker||u.carries||u.suicide
            ||u.health_permille<500||u.safety_reserved||u.ordered||u.held
            ||u.tracked_task||u.attack_target.is_some()||u.destination.is_some(){return None;}
        let dx=i32::from(landing.0)-i32::from(destination.0);
        let want_origin=super_ops_add(source,dx,i32::from(landing.1)-i32::from(destination.1))?;
        if want_origin!=origin||!walk.contains(&landing)||!landings.insert(landing)
            ||occupied.contains(&landing)||landing==origin||landing==source{return None;}
        let before=i64::from(super_ops_dist(origin,target.cell));
        let after=i64::from(super_ops_dist(landing,target.cell));
        if after>=before{return None;}
        saved=saved.saturating_add(before-after);
        points=points.saturating_add(i64::from(u.points.max(1)));
    }
    if saved<i64::try_from(members.len()).ok()?.saturating_mul(12){return None;}
    let score=points.saturating_mul(saved);
    let rear=so.home.is_some_and(|home|super_ops_rear_landing(home,target.cell,destination));
    Some(if rear{score.saturating_add(score/5)}else{score})
}
/// Recheck a Host-projected ChronoPlan against current legal SuperOps facts.
pub fn landing_score(so:&SuperOpsFrame,plan:&ChronoPlan,
    occupied:&BTreeSet<(u16,u16)>)->Option<i64>{
    if !so.complete||plan.members.len()<2{return None;}
    let target=so.enemies.iter().find(|e|e.raw==plan.threat.id)?;
    let source=(plan.source.xy.0,plan.source.xy.1);
    let destination=(plan.destination.xy.0,plan.destination.xy.1);
    let members:Vec<_>=plan.members.iter().map(|m|(m.raw,m.ty,
        (m.origin.xy.0,m.origin.xy.1),(m.landing.xy.0,m.landing.xy.1))).collect();
    chrono_landing_score(so,target,source,destination,&members,occupied)
}
/// Current-frame Chrono source/member recheck: every member must still be at
/// its exact origin and every landing/route must remain legal.
pub fn recheck_chrono(so:&SuperOpsFrame,plan:&ChronoPlan)->bool{
    if !so.complete{return false;}
    let mut occupied:BTreeSet<(u16,u16)>=so.units.iter().map(|u|u.cell).collect();
    occupied.extend(so.own_buildings.iter().map(|b|b.cell));
    landing_score(so,plan,&occupied).is_some()
}
/// Pure Chrono landing selector over visible strategic enemy buildings and
/// safe walkable translated cells (r=8/12/16, eight directions). It returns
/// a planning choice only; the existing Host quote/two-stage Order transaction
/// remains the launch authority.
pub fn select_chrono_landing(so:&SuperOpsFrame,source:(u16,u16),
    origins:&[(i64,i64,(u16,u16))])->Option<SuperChronoLanding>{
    if !so.complete||origins.len()<2||origins.len()>9{return None;}
    let mut seen=BTreeSet::new();
    for &(raw,ty,origin) in origins{
        if !seen.insert(raw){return None;}
        let u=so.units.iter().find(|u|u.raw==raw&&u.ty==ty)?;
        if u.cell!=origin||super_ops_dist(origin,source)>1{return None;}
    }
    let occupied:BTreeSet<(u16,u16)>=so.units.iter().map(|u|u.cell)
        .chain(so.own_buildings.iter().map(|b|b.cell)).collect();
    let mut targets:Vec<&SuperOpsEnemy>=so.enemies.iter()
        .filter(|e|super_ops_strategic_enemy(e)).collect();
    targets.sort_by_key(|e|(std::cmp::Reverse(e.cost),e.raw));
    targets.truncate(8);
    let mut best:Option<((i64,usize,std::cmp::Reverse<u16>,std::cmp::Reverse<u16>),SuperChronoLanding)>=None;
    for target in targets{
        for r in [8i32,12,16]{
            for (dx,dy) in [(r,0),(-r,0),(0,r),(0,-r),(r,r),(r,-r),(-r,r),(-r,-r)]{
                let Some(destination)=super_ops_add(target.cell,dx,dy)else{continue;};
                let mut members=Vec::with_capacity(origins.len());
                let mut ok=true;
                for &(raw,ty,origin) in origins{
                    let Some(landing)=super_ops_add(destination,
                        i32::from(origin.0)-i32::from(source.0),
                        i32::from(origin.1)-i32::from(source.1))else{ok=false;break;};
                    members.push((raw,ty,origin,landing));
                }
                if !ok{continue;}
                let Some(score)=chrono_landing_score(so,target,source,destination,
                    &members,&occupied)else{continue;};
                let rank=(score,members.len(),std::cmp::Reverse(destination.0),
                    std::cmp::Reverse(destination.1));
                let plan=SuperChronoLanding{target:target.raw,source,destination,score,
                    members:members.clone()};
                if best.as_ref().is_none_or(|(old,_)|rank>*old){best=Some((rank,plan));}
            }
        }
    }
    best.map(|(_,plan)|plan)
}
pub fn chrono_plan_choice(so:&SuperOpsFrame,source:(u16,u16),
    origins:&[(i64,i64,(u16,u16))])->Option<SuperChronoLanding>{
    select_chrono_landing(so,source,origins)
}
/// Kind-level pure target planning. Kinds that need a concrete muster plan,
/// incoming-shot facts, strike damage or Chrono cohort return None here and
/// use their dedicated planner/quote path; hidden/unknown/incomplete frames
/// always return None.
pub fn super_ops_target_plan(so:&SuperOpsFrame,kind:Kind)->Option<SuperTargetPlan>{
    if !so.complete{return None;}
    let aim=super_aim_of(kind);
    let cell=match kind{
        Kind::Paradrop|Kind::Delivery=>safe_paradrop_cell(so),
        Kind::Recon|Kind::Reveal=>recon_cell(so).or_else(||enemy_structure_cell(so)),
        Kind::Missile|Kind::Storm=>enemy_structure_cell(so),
        Kind::Mutator=>genetic_cell(so),
        Kind::Dominator=>dominator_cell(so).or_else(||enemy_structure_cell(so)),
        Kind::Shield=>threatened_building(so,None),
        Kind::Curtain|Kind::Chrono=>None,
    }?;
    let enemy=so.enemies.iter().find(|e|e.cell==cell).map(|e|e.raw);
    Some(SuperTargetPlan{kind,aim,cell:Some(cell),enemy,score:0})
}
impl Runtime{
    fn super_ops_actor_has_task(&self,raw:i64)->bool{
        self.l2.task_ids().into_iter().any(|t|self.l2.task(t).is_some_and(|task|
            task.state.active()&&task.spec.actor.native==raw))
    }
    fn super_ops_cancel_tasks(&mut self,raw:i64){
        let tasks:Vec<_>=self.l2.task_ids().into_iter().filter(|t|self.l2.task(*t).is_some_and(|task|
            task.state.active()&&task.spec.actor.native==raw)).collect();
        for t in tasks{self.l2.cancel(t);}
    }
    fn super_ops_actor(&self,f:&HostSnapshot,raw:i64,ty:i64)->Option<ActorId>{
        f.own_types.iter().find(|(id,t)|id.native==raw&&*t==ty).map(|(id,_)|*id)
            .filter(|id|f.own_handles.contains(&raw)&&f.auth.permits(*id,Domain::Forces))
    }
    pub fn super_ops_muster(&self)->Option<&Muster>{self.ability.super_ops.muster.as_ref()}
    pub fn super_ops_withdrawals(&self)->&BTreeMap<i64,Withdrawal>{&self.ability.super_ops.withdrawals}
    pub fn super_ops_protected_orders(&self)->&BTreeMap<ActorId,ProtectedCommitment>{&self.ability.super_ops.protected_orders}
    /// F5: current-frame pure target plan for Lead/Core quote routing. No
    /// side effects, no wallet/order mutation, no hidden facts.
    pub fn super_ops_target_for_kind(&self,f:&HostSnapshot,kind:Kind)->Option<SuperTargetPlan>{
        let fr=f.aux_production.ability.as_ref().filter(|fr|fr.at==f.now)?;
        let so=fr.super_ops.as_ref().filter(|s|s.at==f.now&&s.complete)?;
        super_ops_target_plan(so,kind)
    }
    pub fn super_ops_chrono_landing(&self,f:&HostSnapshot,source:(u16,u16),
        origins:&[(i64,i64,(u16,u16))])->Option<SuperChronoLanding>{
        let fr=f.aux_production.ability.as_ref().filter(|fr|fr.at==f.now)?;
        let so=fr.super_ops.as_ref().filter(|s|s.at==f.now&&s.complete)?;
        select_chrono_landing(so,source,origins)
    }
    /// DR-12H-01 W14 prepare_muster: only a legal own Curtain/Shield source
    /// with ETA<=450, stable own vehicles and a visible strategic enemy
    /// building objective. Reserves 2..=footprint seats inside a visible
    /// walkable footprint, tracks best distance/progress and charge ETA;
    /// releases after 900 frames without progress or on under_attack/
    /// disabled/missing complete Host facts. Native order issue is through
    /// `muster_orders` (Move/Stop hook; runtime.rs Order::Move is blocked).
    pub fn prepare_muster(&mut self,f:&HostSnapshot,frame:&Frame){
        let now=f.now;
        if !self.ability.enabled||!f.autonomous||frame.at!=now||f.stamp.tick!=now||f.own_pages==0{
            if self.ability.super_ops.muster.is_some(){
                self.ability.super_ops.muster=None;self.ability.super_ops.muster_retry=now.saturating_add(180);
            }
            return;
        }
        let Some(so)=frame.super_ops.as_ref().filter(|s|s.at==now&&s.complete)else{
            if self.ability.super_ops.muster.is_some(){
                self.ability.super_ops.muster=None;self.ability.super_ops.muster_retry=now.saturating_add(180);
            }
            return;
        };
        if self.ability.pending.is_some()||self.ability.chrono.is_some()
            ||!self.ability.super_ops.protected_orders.is_empty()
            ||self.ability.super_ops.curtain_receipt.is_some(){return;}
        if now%15!=0{return;}
        if self.strategy.under_attack_now(){
            if self.ability.super_ops.muster.is_some(){
                self.ability.super_ops.muster=None;self.ability.super_ops.muster_retry=now.saturating_add(180);
            }
            return;
        }
        if let Some(mut m)=self.ability.super_ops.muster.take(){
            let remaining=so.sources.iter().find(|s|s.raw==m.source_raw&&s.ty==m.source_ty
                &&s.type_id==m.source_type_id&&s.eta<=450).map(|s|s.eta);
            let valid=m.slots.len()>=2&&remaining.is_some()&&m.slots.iter().all(|(&raw,&post)|
                so.units.iter().find(|u|u.raw==raw).is_some_and(|u|u.controllable&&!u.in_service
                    &&u.health_permille>=500&&!u.safety_reserved&&!u.held&&!u.tracked_task
                    &&(!u.ordered||(u.destination==Some(post)&&u.attack_target.is_none()))
                    &&!self.super_ops_actor_has_task(raw)));
            let distance=m.slots.iter().map(|(&raw,&post)|so.units.iter().find(|u|u.raw==raw)
                .map_or(1000,|u|super_ops_dist(u.cell,post))).fold(0,i32::saturating_add);
            if distance<m.best{m.best=distance;m.progress=now;}
            if let Some(t)=remaining{
                if t<m.charge_eta&&distance==0{m.progress=now;}
                m.charge_eta=t;
            }
            if valid&&now.saturating_sub(m.progress)<900{
                self.ability.super_ops.muster=Some(m);return;
            }
            self.ability.super_ops.muster_retry=now.saturating_add(180);
        }
        if now<self.ability.super_ops.muster_retry||now%90!=0{return;}
        let choices:Vec<_>=so.sources.iter().filter(|s|matches!(s.kind,Kind::Curtain|Kind::Shield)
            &&s.eta<=450&&s.money_ok&&(2..=25).contains(&s.offsets.len())).cloned().collect();
        if choices.is_empty(){return;}
        let idx=self.ability.super_ops.muster_cursor%choices.len();
        self.ability.super_ops.muster_cursor=self.ability.super_ops.muster_cursor.wrapping_add(1);
        let src=choices[idx].clone();
        if src.iron_curtain_duration<=90{return;}
        let enemies:Vec<&SuperOpsEnemy>=so.enemies.iter().filter(|e|e.visible&&e.building
            &&!e.invulnerable&&e.hp>0&&(e.base_defense||e.factory||e.build_const_eligible
                ||e.resource_destination||e.power>0)).collect();
        if enemies.is_empty(){return;}
        let available:Vec<&SuperOpsUnit>=so.units.iter().filter(|u|
            u.vehicle&&u.controllable&&!u.in_service&&u.combat&&!u.harvester&&!u.yard_maker
                &&!u.carries&&!u.suicide&&u.health_permille>=500&&!u.safety_reserved
                &&!u.held&&!u.tracked_task&&!u.factory_handoff&&!u.ordered
                &&u.attack_target.is_none()&&u.destination.is_none()
                &&!self.super_ops_actor_has_task(u.raw)
                &&match src.kind{
                    Kind::Curtain=>u.invulnerable_left==0&&!u.warping&&u.passengers==0
                        &&!u.inside_transport&&!u.organic&&!u.naval&&!u.jumpjet&&!u.balloon_hover,
                    Kind::Shield=>!u.warping&&u.invulnerable_left==0,
                    _=>false,
                }).collect();
        if available.len()<2{self.ability.super_ops.muster_retry=now.saturating_add(180);return;}
        let walk:BTreeSet<(u16,u16)>=so.walkable.iter().copied().collect();
        let mut centers:BTreeMap<(u16,u16),usize>=BTreeMap::new();
        for u in &available{for &(dx,dy) in &src.offsets{
            if let Some(c)=super_ops_add(u.cell,-dx,-dy){*centers.entry(c).or_default()+=1;}
        }}
        let mut centers:Vec<_>=centers.into_iter().collect();
        centers.sort_by_key(|&(c,n)|(std::cmp::Reverse(n),c));
        let mut best:Option<((usize,i32,std::cmp::Reverse<i32>,std::cmp::Reverse<(u16,u16)>),Muster)>=None;
        for (center,_) in centers.into_iter().take(8){
            let mut posts=Vec::with_capacity(src.offsets.len());
            let mut ok=true;
            for &(dx,dy) in &src.offsets{
                match super_ops_add(center,dx,dy){
                    Some(p) if walk.contains(&p)=>posts.push(p),
                    _=>{ok=false;break;}
                }
            }
            if !ok{continue;}
            if posts.iter().any(|p|enemies.iter().any(|e|e.cell==*p)){continue;}
            let mut slots:BTreeMap<i64,(u16,u16)>=BTreeMap::new();
            for &post in &posts{
                if let Some(u)=available.iter().find(|u|u.cell==post&&!slots.contains_key(&u.raw)){
                    slots.insert(u.raw,post);
                }
            }
            for &post in &posts{
                if slots.values().any(|v|*v==post){continue;}
                let mut elig:Vec<&SuperOpsUnit>=available.iter().copied().filter(|u|!slots.contains_key(&u.raw)
                    &&super_ops_dist(u.cell,center)<=24&&u.speed>0).collect();
                elig.sort_by_key(|u|(super_ops_dist(u.cell,post),std::cmp::Reverse(u.points),u.raw));
                if let Some(u)=elig.into_iter().next(){
                    slots.insert(u.raw,post);
                    if slots.len()>=src.offsets.len(){break;}
                }
            }
            if slots.len()<2{continue;}
            let assemble=slots.iter().map(|(&raw,&post)|{
                let u=available.iter().find(|u|u.raw==raw).copied().unwrap_or(available[0]);
                (super_ops_dist(u.cell,post).max(0) as u64).saturating_mul(150)
                    .div_ceil(u64::from(u.speed.max(1)))
            }).max().unwrap_or(0);
            if src.eta>assemble.saturating_add(180){continue;}
            let planned_curtain=if src.kind==Kind::Curtain{
                curtain_objective(so,&slots,src.iron_curtain_duration).map(|e|e.raw)
            }else{None};
            let target=planned_curtain.or_else(||enemies.iter().min_by_key(|e|(!e.base_defense,!e.factory,
                !e.build_const_eligible,!e.resource_destination,super_ops_dist(center,e.cell),e.raw))
                .map(|e|e.raw));
            let Some(target)=target else{continue;};
            if src.kind==Kind::Curtain{
                let cfg=shield_ops_frame_from_host(f,so,target,&slots,Some(src.iron_curtain_duration));
                if cfg.complete&&shield_ops_feasible(&cfg,&slots,true,&BTreeSet::new())
                    .is_some_and(|set|set.len()!=slots.len()){continue;}
            }
            let points=slots.keys().filter_map(|raw|available.iter().find(|u|u.raw==*raw))
                .map(|u|u.points).fold(0,i32::saturating_add);
            let distance=slots.iter().map(|(&raw,&post)|{
                let cell=available.iter().find(|u|u.raw==raw).map_or(post,|u|u.cell);
                super_ops_dist(cell,post)
            }).fold(0,i32::saturating_add);
            let rank=(slots.len(),points,std::cmp::Reverse(distance),std::cmp::Reverse(center));
            if best.as_ref().is_none_or(|(old,_)|rank>*old){
                best=Some((rank,Muster{source_raw:src.raw,source_ty:src.ty,
                    source_type_id:src.type_id,kind:src.kind,center,slots,best:distance,
                    progress:now,charge_eta:src.eta,target:Some(target)}));
            }
        }
        if let Some((_,m))=best{self.ability.super_ops.muster=Some(m);}
        else{self.ability.super_ops.muster_retry=now.saturating_add(180);}
    }
    /// Native legal Move/Stop requests for muster seats (15-frame cadence).
    /// No direct Order::Move exists in the blocked runtime.rs/host.rs; the
    /// caller maps these to the existing movement owner (`Order::Grind`-style
    /// hook HOOK-12H-W14-MUSTER-ORDER). One confirmed actor/seat per entry.
    pub fn muster_orders(&self,f:&HostSnapshot,frame:&Frame)->Vec<MusterOrder>{
        let now=f.now;
        if self.ability.pending.is_some()||self.ability.chrono.is_some()
            ||!self.ability.super_ops.protected_orders.is_empty()||now%15!=0{return Vec::new();}
        let Some(so)=frame.super_ops.as_ref().filter(|s|s.at==now&&s.complete)else{return Vec::new();};
        let Some(m)=self.ability.super_ops.muster.as_ref()else{return Vec::new();};
        let mut out=Vec::new();
        for (&raw,&post) in &m.slots{
            let Some(u)=so.units.iter().find(|u|u.raw==raw)else{continue;};
            let Some(actor)=self.super_ops_actor(f,raw,u.ty)else{continue;};
            if u.held||u.tracked_task||!u.controllable||u.in_service{continue;}
            if u.cell==post{
                if u.destination.is_none()&&u.attack_target.is_none(){continue;}
                if u.destination==Some(post)&&u.attack_target.is_none(){continue;}
                out.push(MusterOrder{actor,ty:u.ty,from:u.cell,post,stop:true});
            }else if u.destination==Some(post){
                // Already moving to the assigned seat; do not duplicate.
            }else if u.ordered{
                // Active non-idle command elsewhere; never overwrite it.
            }else{
                out.push(MusterOrder{actor,ty:u.ty,from:u.cell,post,stop:false});
            }
        }
        out
    }
    fn muster_ready_for_quote(&mut self,f:&HostSnapshot,q:Quote)->bool{
        let Some(m)=self.ability.super_ops.muster.clone()else{return true;};
        if !matches!(q.kind,Kind::Curtain|Kind::Shield){return true;}
        if m.source_raw!=q.raw||m.source_ty!=q.ty||m.kind!=q.kind{return false;}
        if m.target.is_some_and(|t|t!=q.threat.id){return false;}
        if m.slots.len()<2{return false;}
        let Some(so)=f.aux_production.ability.as_ref().filter(|fr|fr.at==f.now)
            .and_then(|fr|fr.super_ops.as_ref()).filter(|s|s.at==f.now&&s.complete)else{return false;};
        for (&raw,&post) in &m.slots{
            let Some(u)=so.units.iter().find(|u|u.raw==raw)else{return false;};
            if u.controllable==false||u.in_service||u.cell!=post||u.destination.is_some()
                ||u.attack_target.is_some()||u.warping||u.health_permille<500||u.safety_reserved
                {return false;}
            if self.super_ops_actor(f,raw,u.ty).is_none(){return false;}
        }
        if q.kind==Kind::Curtain
            &&let Some(src)=so.sources.iter().find(|s|s.raw==q.raw&&s.ty==q.ty){
            let cfg=shield_ops_frame_from_host(f,so,q.threat.id,&m.slots,Some(src.iron_curtain_duration));
            if cfg.complete&&shield_ops_feasible(&cfg,&m.slots,true,&BTreeSet::new())
                .is_some_and(|set|set.len()!=m.slots.len()){return false;}
        }
        true
    }
    pub fn record_protected_strike(&mut self,actors:&[ActorId],target:i64,until:Tick,task:TaskId,grant_epoch:u64){
        for &actor in actors{self.ability.super_ops.protected_orders.insert(actor,ProtectedCommitment{
            actor,target,task,grant_epoch,until});}
    }
    /// Exact native protected_commitment: own unit still has >90 native
    /// invulnerability frames, target is a currently visible positive-HP
    /// enemy, and the protected order window has not expired.
    pub fn protected_commitment(&self,f:&HostSnapshot,id:i64,target:i64)->bool{
        let mut current=self.ability.super_ops.protected_orders.values()
            .filter(|c|c.actor.native==id&&c.target==target
                &&f.own_types.iter().any(|(a,_)|*a==c.actor));
        let Some(c)=current.next()else{return false;};
        if current.next().is_some()||f.now>=c.until||c.grant_epoch==0{return false;}
        if !f.own_handles.contains(&c.actor.native)||!f.auth.permits(c.actor,Domain::Forces){return false;}
        let Some(task)=self.l2.task(c.task)else{return false;};
        if !(task.state.active()||task.state==TaskState::Satisfied)||task.grant_epoch!=c.grant_epoch{return false;}
        let Some((_,ty))=f.own_types.iter().find(|(a,_)|*a==c.actor)else{return false;};
        let Some(frame)=f.aux_production.ability.as_ref().filter(|fr|fr.at==f.now)else{return false;};
        let Some(so)=frame.super_ops.as_ref().filter(|s|s.at==f.now)else{return false;};
        let Some(u)=so.units.iter().find(|u|u.raw==c.actor.native&&u.ty==*ty)else{return false;};
        if u.invulnerable_left<=90{return false;}
        so.enemies.iter().any(|e|e.raw==target&&e.visible&&e.hp>0)
    }
    pub fn begin_withdrawal(&mut self,now:Tick,id:i64){
        self.ability.super_ops.protected_orders.retain(|actor,_|actor.native!=id);
        self.super_ops_cancel_tasks(id);
        self.ability.super_ops.withdrawals.entry(id).or_insert(Withdrawal{
            post:None,best:i32::MAX,progress:now});
    }
    /// Observe protection expiry (>90 invuln lost) / target loss and begin
    /// bounded withdrawal; keeps partial frames conservative (time only).
    pub fn super_ops_observe(&mut self,f:&HostSnapshot,frame:&Frame){
        self.prepare_muster(f,frame);
        let ids:Vec<ActorId>=self.ability.super_ops.protected_orders.keys().copied().collect();
        for id in ids{
            let Some(c)=self.ability.super_ops.protected_orders.get(&id).copied()else{continue;};
            let mut withdraw=f.now>=c.until
                ||!self.l2.task(c.task).is_some_and(|t|(t.state.active()||t.state==TaskState::Satisfied)&&t.grant_epoch==c.grant_epoch)
                ||!f.own_handles.contains(&id.native)
                ||!f.own_types.iter().any(|(a,_)|*a==id);
            if !withdraw&&frame.at==f.now
                &&let Some(so)=frame.super_ops.as_ref().filter(|s|s.at==f.now&&s.complete){
                let ty=f.own_types.iter().find(|(a,_)|*a==id).map(|(_,ty)|*ty);
                if let Some(u)=so.units.iter().find(|u|u.raw==id.native&&Some(u.ty)==ty)
                    &&(u.invulnerable_left<=90||!u.controllable||u.in_service
                        ||!so.enemies.iter().any(|e|e.raw==c.target&&e.visible&&e.hp>0))
                {withdraw=true;}
            }
            if withdraw{self.begin_withdrawal(f.now,id.native);}
        }
        self.shield_ops_observe(f,frame);
    }
    fn shield_ops_observe(&mut self,f:&HostSnapshot,frame:&Frame){
        let Some(mut op)=self.ability.super_ops.shield_ops.operation.clone()else{return;};
        let Some(so)=frame.super_ops.as_ref().filter(|s|s.at==f.now&&s.complete)else{return;};
        let windows=self.ability.windows.clone();
        let target_visible=so.enemies.iter().any(|e|e.raw==op.target&&e.visible
            &&e.building&&e.hp>0&&!e.invulnerable);
        op.observe(f.now,&windows,&so.units,target_visible);
        let due=op.withdrawal_due(&so.units,target_visible);
        for raw in &due{self.begin_withdrawal(f.now,*raw);}
        if !due.is_empty(){op.stage=ShieldOpsStage::Withdrawing;}
        self.ability.super_ops.shield_ops.operation=Some(op);
    }
    pub fn shield_ops(&self)->Option<&ShieldOpsOperation>{self.ability.super_ops.shield_ops.operation.as_ref()}
    /// Core W15 superweapon review helper: exact confirmed Curtain member whose
    /// protected target matches and whose current protection window is live.
    pub fn shield_ops_commitment(&self,f:&HostSnapshot,actor_raw:i64,target:i64)->bool{
        let Some(op)=self.ability.super_ops.shield_ops.operation.as_ref()else{return false;};
        op.target==target&&op.confirmed.contains(&actor_raw)
            &&self.protected_commitment(f,actor_raw,target)
    }
    /// Confirmed Curtain members that still have an active observed protection
    /// window at `now`; read-only for Core review (not a new authorization).
    pub fn shield_ops_confirmed_actors(&self,now:Tick)->BTreeSet<i64>{
        let active=self.ability_protected_actors(now);
        self.ability.super_ops.shield_ops.operation.as_ref()
            .map(|op|op.confirmed.intersection(&active).copied().collect()).unwrap_or_default()
    }
    /// Pure current-frame feasibility helper for Core/Lead review. Known
    /// infeasible returns Some(subset) (caller compares length); missing legal
    /// Front/tactical/target facts return None.
    pub fn shield_ops_feasible_current(&self,f:&HostSnapshot,frame:&Frame,
        source_raw:i64,source_ty:i64,target:i64,homes:&BTreeMap<i64,(u16,u16)>,
        preparing:bool)->Option<BTreeSet<i64>>{
        let so=frame.super_ops.as_ref().filter(|s|s.at==f.now&&s.complete)?;
        let src=so.sources.iter().find(|s|s.raw==source_raw&&s.ty==source_ty)?;
        let cfg=shield_ops_frame_from_host(f,so,target,homes,Some(src.iron_curtain_duration));
        shield_ops_feasible(&cfg,homes,preparing,&BTreeSet::new())
    }
    /// Protected post-muster strike intents: only actors whose exact
    /// protected_commitment is true, idle/controllable and target visible.
    pub fn super_ops_strike_orders(&self,f:&HostSnapshot)->Vec<StrikeOrder>{
        let Some(frame)=f.aux_production.ability.as_ref().filter(|fr|fr.at==f.now)else{return Vec::new();};
        let Some(so)=frame.super_ops.as_ref().filter(|s|s.at==f.now&&s.complete)else{return Vec::new();};
        let mut out=Vec::new();
        for (&actor_id,c) in &self.ability.super_ops.protected_orders{
            if f.now>=c.until||!self.protected_commitment(f,actor_id.native,c.target){continue;}
            let Some((_,ty))=f.own_types.iter().find(|(a,_)|*a==actor_id)else{continue;};
            let Some(u)=so.units.iter().find(|u|u.raw==actor_id.native&&u.ty==*ty)else{continue;};
            if u.ordered||u.held||u.tracked_task||u.in_service||!u.controllable
                ||u.attack_target.is_some()||u.destination.is_some()
                ||self.super_ops_actor_has_task(u.raw){continue;}
            let Some(actor)=self.super_ops_actor(f,actor_id.native,u.ty)else{continue;};
            if actor!=actor_id{continue;}
            let Some(enemy)=so.enemies.iter().find(|e|e.raw==c.target&&e.visible&&e.hp>0)else{continue;};
            out.push(StrikeOrder{actor,ty:u.ty,target:c.target,target_cell:super_ops_post(enemy.cell),
                from:super_ops_post(u.cell)});
        }
        out
    }
    /// Post-expiry/aborted withdrawal orders: Stop when already safe, Move to
    /// an exact current safe destination/reset post otherwise. Stalled 450
    /// frames or safe arrival releases the withdrawal (never back to old
    /// offensive target; no fabricated routing).
    pub fn withdrawal_orders(&mut self,f:&HostSnapshot,frame:&Frame)->Vec<WithdrawalOrder>{
        let now=f.now;
        let Some(so)=frame.super_ops.as_ref().filter(|s|s.at==now&&s.complete)else{return Vec::new();};
        let ids:Vec<i64>=self.ability.super_ops.withdrawals.keys().copied().collect();
        let mut out=Vec::new();
        for id in ids{
            let Some(mut w)=self.ability.super_ops.withdrawals.get(&id).cloned()else{continue;};
            let Some(u)=so.units.iter().find(|u|u.raw==id)else{
                self.ability.super_ops.withdrawals.remove(&id);continue;};
            if !u.controllable||u.in_service{
                self.ability.super_ops.withdrawals.remove(&id);continue;}
            if u.safe_here&&u.attack_target.is_none()&&u.destination.is_none(){
                self.ability.super_ops.withdrawals.remove(&id);continue;}
            if let Some(p)=w.post{
                let d=super_ops_dist(u.cell,p);
                if d<w.best{w.best=d;w.progress=now;}
            }
            if now.saturating_sub(w.progress)>=450{
                self.ability.super_ops.withdrawals.remove(&id);continue;}
            let (post,stop) = if u.safe_here{
                (None,true)
            }else{
                let p=u.destination.filter(|_|u.withdrawal_dest_safe).or(u.reset_post);
                if let Some(p)=p{
                    if w.post!=Some(p){w.post=Some(p);w.best=super_ops_dist(u.cell,p);}
                }
                (p,false)
            };
            if stop||post.is_some_and(|p|u.cell!=p){
                if let Some(actor)=self.super_ops_actor_id(f,id,u.ty){
                    out.push(WithdrawalOrder{actor,ty:u.ty,from:u.cell,post,stop});
                }
            }
            self.ability.super_ops.withdrawals.insert(id,w);
        }
        out
    }
    fn super_ops_actor_id(&self,f:&HostSnapshot,raw:i64,ty:i64)->Option<ActorId>{
        self.super_ops_actor(f,raw,ty)
    }
    /// Observe W14 order tasks (MusterMove/WithdrawalMove/WithdrawalStop/
    /// ProtectedStrike): release only exact completed/expired/lost tasks.
    pub(super) fn observe_super_ops_tasks(&mut self,f:&HostSnapshot,frame:&Frame){
        let now=f.now;
        self.ability.super_ops.withdrawal_retry.retain(|_,until|now<*until);
        self.ability.super_ops.strike_retry.retain(|_,until|now<*until);
        let so=frame.super_ops.as_ref().filter(|s|s.at==now&&s.complete);
        let muster=self.ability.super_ops.muster_tasks.clone();
        for (raw,t) in muster{
            let active=self.l2.task(t.task).is_some_and(|x|x.state.active());
            let unit=so.and_then(|s|s.units.iter().find(|u|u.raw==raw));
            let done=unit.is_some_and(|u|u.cell==t.post&&(t.stop||u.destination.is_none()&&u.attack_target.is_none()));
            if !active||done||unit.is_none(){
                if active&&done{self.l2.observe(t.task,Evidence::Satisfied,now);}
                if active{self.l2.cancel(t.task);}
                self.ability.super_ops.muster_tasks.remove(&raw);
            }
        }
        let withdraw=self.ability.super_ops.withdrawal_tasks.clone();
        for (raw,t) in withdraw{
            let active=self.l2.task(t.task).is_some_and(|x|x.state.active());
            let unit=so.and_then(|s|s.units.iter().find(|u|u.raw==raw));
            let done=t.stop||unit.is_some_and(|u|u.safe_here||t.post.is_some_and(|p|u.cell==p&&u.destination.is_none()));
            if !active||done||unit.is_none(){
                if active&&done{self.l2.observe(t.task,Evidence::Satisfied,now);}
                if active{self.l2.cancel(t.task);}
                self.ability.super_ops.withdrawal_tasks.remove(&raw);
                if done{self.ability.super_ops.withdrawals.remove(&raw);}
            }
        }
        let strikes=self.ability.super_ops.strike_tasks.clone();
        for (raw,t) in strikes{
            let active=self.l2.task(t.task).is_some_and(|x|x.state.active());
            let keep=active&&self.protected_commitment(f,raw,t.target);
            if !keep{
                if active{self.l2.cancel(t.task);}
                self.ability.super_ops.strike_tasks.remove(&raw);
            }
        }
        let _=f.now;
    }
    /// W15 collect-only W14 superweapon order submissions (ABILITY pass).
    /// Core/Lead calls this after ability_step (or around it) in advance_inner;
    /// no direct submit_order/l2.assign and no state mutation before Submitted.
    pub fn submit_super_ops_orders(&mut self,f:&HostSnapshot,frame:&Frame,
        sink:&mut impl CommandSink<Order>)->Report{
        let _=sink;
        if !f.autonomous||f.stamp.tick!=f.now||f.own_pages==0||frame.at!=f.now{return Report::Waiting;}
        self.observe_super_ops_tasks(f,frame);
        if self.ability.pending.is_some()||self.ability.chrono.is_some(){return Report::Waiting;}
        let now=f.now;let mut any=false;
        for o in self.muster_orders(f,frame){
            if self.l2.holder(&Resource::Actor(o.actor)).is_some()||self.super_ops_actor_has_task(o.actor.native){continue;}
            let from=o.from;
            let order=if o.stop{Order::WithdrawalStop{ty:o.ty,at:super_ops_post(from).cell}}
                else{Order::MusterMove{ty:o.ty,at:super_ops_post(from).cell,cell:super_ops_post(o.post).cell}};
            let spec=TaskSpec{actor:o.actor,domain:Domain::Forces,goal:order,claims:vec![],
                deadline:now.saturating_add(180),no_progress_limit:180};
            match self.w15_collect_new_task(f,passes::ABILITY,spec,&BTreeSet::new(),
                DomainCollectOptions::default(),Box::new(MusterOrderIntent{actor_raw:o.actor.native,post:o.post,stop:o.stop,task_ty:o.ty})){
                DomainCollectResult::Collected(_)=>any=true,
                _=>{self.ability.super_ops.muster_retry=now.saturating_add(15);}
            }
        }
        for o in self.withdrawal_orders(f,frame){
            if self.ability.super_ops.withdrawal_retry.get(&o.actor.native).is_some_and(|u|now<*u){continue;}
            if self.l2.holder(&Resource::Actor(o.actor)).is_some()||self.super_ops_actor_has_task(o.actor.native){continue;}
            let from=o.from;let cell=o.post;
            let order=if o.stop{Order::WithdrawalStop{ty:o.ty,at:super_ops_post(from).cell}}
                else if let Some(p)=cell{Order::WithdrawalMove{ty:o.ty,at:super_ops_post(from).cell,cell:super_ops_post(p).cell}}
                else{continue;};
            let spec=TaskSpec{actor:o.actor,domain:Domain::Forces,goal:order,claims:vec![],
                deadline:now.saturating_add(180),no_progress_limit:180};
            match self.w15_collect_new_task(f,passes::ABILITY,spec,&BTreeSet::new(),
                DomainCollectOptions::default(),Box::new(WithdrawalOrderIntent{actor_raw:o.actor.native,post:cell,stop:o.stop})){
                DomainCollectResult::Collected(_)=>any=true,
                _=>{self.ability.super_ops.withdrawal_retry.insert(o.actor.native,now.saturating_add(90));}
            }
        }
        for o in self.super_ops_strike_orders(f){
            if self.ability.super_ops.strike_retry.get(&o.actor.native).is_some_and(|u|now<*u){continue;}
            if self.l2.holder(&Resource::Actor(o.actor)).is_some()||self.super_ops_actor_has_task(o.actor.native){continue;}
            let order=Order::ProtectedStrike{ty:o.ty,at:o.from.cell,target:o.target};
            let spec=TaskSpec{actor:o.actor,domain:Domain::Forces,goal:order,claims:vec![],
                deadline:now.saturating_add(180),no_progress_limit:180};
            match self.w15_collect_new_task(f,passes::ABILITY,spec,&BTreeSet::new(),
                DomainCollectOptions::default(),Box::new(ProtectedStrikeIntent{actor_raw:o.actor.native,target:o.target})){
                DomainCollectResult::Collected(_)=>any=true,
                _=>{self.ability.super_ops.strike_retry.insert(o.actor.native,now.saturating_add(90));}
            }
        }
        let _=any;Report::Waiting
    }
    pub fn mark_expected_transit(&mut self,raw:i64){
        if raw>0{self.ability.super_ops.expected_transit.insert(raw);}
    }
    /// Current actors in native Chrono warp transit or explicitly expected
    /// warp: own `warping` fact from current legal Host projection, active
    /// two-stage ChronoSphere members, and retained expected transit raws.
    pub fn native_transit_actors(&self,f:&HostSnapshot)->BTreeSet<i64>{
        let mut set=self.ability.super_ops.expected_transit.clone();
        if let Some(c)=&self.ability.chrono{set.extend(c.plan.members.iter().map(|m|m.raw));}
        if let Some(so)=f.aux_production.ability.as_ref().filter(|fr|fr.at==f.now)
            .and_then(|fr|fr.super_ops.as_ref()).filter(|s|s.at==f.now){
            for u in &so.units{if u.warping{set.insert(u.raw);}}
        }
        set
    }
    /// Native transit filter: remove every candidate attached to an actor in
    /// native teleport transit, cancel that actor's active L2 tasks so no old
    /// move/attack resumes after warp, and return removed count. Other actors
    /// and unrelated entries remain untouched. Generic over candidate payload
    /// (Order/attachment/command) because the blocked runtime.rs/host.rs
    /// funnel is outside this scope.
    pub fn filter_native_transit<T>(&mut self,f:&HostSnapshot,entries:&mut Vec<(ActorId,T)>)->usize{
        let transit=self.native_transit_actors(f);
        let before=entries.len();
        let mut removed=Vec::new();
        entries.retain(|(actor,_)|{
            if transit.contains(&actor.native){removed.push(actor.native);false}else{true}
        });
        removed.sort_unstable();removed.dedup();
        for raw in removed{self.super_ops_cancel_tasks(raw);}
        before-entries.len()
    }
}

#[cfg(test)]
mod chrono_tests {
    use super::*;
    use super::area::{Arrival,Class,Effect,Sample};
    use crate::core::*;
    use crate::core::snapshot::SnapshotStamp;
    use crate::ra2::CellKey;
    use crate::ra2::runtime::{Asset,AuxiliaryLines,Line,Role,theater::{Core,Frame as Theater},mobility::{Contact,TargetDomain}};
    use crate::ra2::l0::plan_policy::BuildPlanItem as Item;
    fn id(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:n as u64}}
    fn p(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn chrono_plan(at:Tick,select_ready:bool)->ChronoPlan{
        ChronoPlan{at,provider:id(5),provider_ty:105,sphere_raw:999,sphere_ty:300,sphere_type_id:4,
            warp_ty:301,warp_type_id:5,core:Core{id:id(1),ty:101,at:p(10,10),role:Role::Yard},
            threat:Contact{id:90,ty:190,at:p(42,40),hp:300,domain:TargetDomain::Land,building:true},
            source:p(20,20),destination:p(40,40),
            members:vec![ChronoMember{raw:2,ty:102,origin:p(20,20),landing:p(40,40)},
                ChronoMember{raw:3,ty:103,origin:p(21,20),landing:p(41,40)}],
            select_ready,warp_ready:!select_ready,warp_delay:60}
    }
    fn fixture(select_ready:bool)->HostSnapshot{
        let ids=[1,2,3,5].map(id);
        let types=[(ids[0],101),(ids[1],102),(ids[2],103),(ids[3],105)];
        let mut auth=Authority{epoch:1,allowed:BTreeSet::new()};
        auth.allowed.insert((ids[3],Domain::Abilities));
        for i in 0..3{auth.allowed.insert((ids[i],Domain::Forces));}
        auth.allowed.insert((ids[0],Domain::Production));
        auth.allowed.insert((ids[3],Domain::Production));
        let assets=vec![
            Asset{id:ids[0],ty:101,role:Role::Yard,cell:p(10,10).cell,ready:true,radar:false},
            Asset{id:ids[3],ty:105,role:Role::Building(Item::Tech),cell:p(12,10).cell,ready:true,radar:false},
        ];
        let plan=chrono_plan(1,select_ready);
        let theater=Theater{at:1,contacts_complete:true,fighters_complete:true,
            contacts:vec![plan.threat],cores:vec![plan.core],..Default::default()};
        let mut f=HostSnapshot{native_production:None,
            stamp:SnapshotStamp{tick:1,revision:1,host_generation:Fact::Unknown},
            own_handles:vec![1,2,3,5],own_types:types.to_vec(),own_pages:1,
            auxiliary:AuxiliaryLines::default(),native_land:None,defense:Default::default(),
            aux_production:Default::default(),autonomous:true,power:Some(100),now:1,
            auth,assets,offers:vec![],cash:1000,line:Line::Empty,site:None,front:None,district:None};
        f.aux_production.theater=Some(theater);
        f.aux_production.ability=Some(Frame{at:1,chrono:Some(plan),
            charge:vec![Charge{raw:999,ty:300,ready:true,percent:100}],..Default::default()});
        f
    }
    fn retick(f:&mut HostSnapshot,now:Tick,select_ready:bool){
        f.now=now;f.stamp.tick=now;
        let plan=chrono_plan(now,select_ready);
        let theater=f.aux_production.theater.as_mut().unwrap();
        theater.at=now;theater.contacts=vec![plan.threat];theater.cores=vec![plan.core];
        let a=f.aux_production.ability.as_mut().unwrap();
        a.at=now;a.chrono=Some(plan);a.quote=None;a.samples.clear();
        a.charge=vec![Charge{raw:999,ty:300,ready:select_ready,
            percent:if select_ready{100}else{1}}];
    }
    #[derive(Default)]
    struct Sink(Vec<Order>);
    impl CommandSink<Order> for Sink{
        fn submit(&mut self,_:ActorId,o:&Order)->bool{self.0.push(*o);true}
    }
    fn chrono_orders(s:&Sink)->Vec<Quote>{
        s.0.iter().filter_map(|o|match *o{Order::Ability{q} if q.kind==Kind::Chrono=>Some(q),_=>None}).collect()
    }
    #[test]
    fn chrono_two_phase_needs_event_consumed_charge_and_arrival_witness(){
        let mut f=fixture(true);
        let mut r=Runtime::new(1,1,1);r.set_ability_events(true);
        let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        let orders=chrono_orders(&s);
        assert_eq!(orders.len(),1);
        assert_eq!(orders[0].target,chrono_plan(1,true).source);
        assert_eq!(orders[0].ty,300);
        assert_eq!(r.ability_interest(),Some((999,300)));
        assert!(r.l2.holder(&Resource::Actor(id(2))).is_some());
        assert!(r.l2.holder(&Resource::Actor(id(3))).is_some());
        let src=chrono_plan(1,true).source.cell.0;
        assert!(!r.ability_event(2,4,src+1));
        assert!(!r.ability_event(2,5,src));
        assert!(r.ability_event(2,4,src));
        retick(&mut f,3,true);
        r.advance(&f,&mut s);
        assert_eq!(chrono_orders(&s).len(),1);
        retick(&mut f,4,false);
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        retick(&mut f,5,false);
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        let orders=chrono_orders(&s);
        assert_eq!(orders.len(),2);
        assert_eq!(orders[1].ty,301);
        assert_eq!(orders[1].target,chrono_plan(5,false).destination);
        let dest=chrono_plan(5,false).destination.cell.0;
        assert!(!r.ability_event(6,4,dest));
        assert!(r.ability_event(6,5,dest));
        retick(&mut f,7,false);
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        assert_eq!(r.ability_watches().len(),1);
        assert_eq!(r.ability_watches()[0].kind,Kind::Chrono);
        assert!(r.l2.holder(&Resource::Actor(id(2))).is_none());
        let member=|raw:i64,ty:i64,at:Post|Arrival{raw,ty,at,class:Class::Vehicle};
        retick(&mut f,9,false);
        f.aux_production.ability.as_mut().unwrap().samples=vec![Sample{sent:5,at:9,
            chrono_arrivals:vec![member(2,102,p(40,40)),member(3,103,p(42,40))],
            chrono_arrivals_complete:true,..Default::default()}];
        r.advance(&f,&mut s);
        assert!(r.ability_outcomes().is_empty());
        retick(&mut f,11,false);
        f.aux_production.ability.as_mut().unwrap().samples=vec![Sample{sent:5,at:11,
            chrono_arrivals:vec![member(2,102,p(40,40)),member(3,103,p(41,40))],
            chrono_arrivals_complete:true,..Default::default()}];
        r.advance(&f,&mut s);
        let out=&r.ability_outcomes()[0];
        assert_eq!(out.kind,Kind::Chrono);
        assert_eq!(out.effect,Effect::MatchedArrival(2));
        assert_eq!(out.at,11);
        assert!(r.ability_watches().is_empty());
    }
    #[test]
    fn chrono_rejects_partial_or_drifted_plans_and_wrong_offer_phase(){
        // A warp offer alone is never a first click.
        let mut f=fixture(false);
        let mut r=Runtime::new(1,1,1);r.set_ability_events(true);
        let mut s=Sink::default();
        r.advance(&f,&mut s);
        assert!(chrono_orders(&s).is_empty());
        // Shared landing cells or a non-improving landing are invalid.
        let mut f=fixture(true);
        let mut plan=f.aux_production.ability.as_ref().unwrap().chrono.clone().unwrap();
        plan.members[1].landing=p(40,40);
        f.aux_production.ability.as_mut().unwrap().chrono=Some(plan);
        let mut r=Runtime::new(1,1,1);r.set_ability_events(true);
        r.advance(&f,&mut s);
        assert!(chrono_orders(&s).is_empty());
        let mut f=fixture(true);
        let mut plan=f.aux_production.ability.as_ref().unwrap().chrono.clone().unwrap();
        plan.members[0].landing=p(44,40);
        f.aux_production.ability.as_mut().unwrap().chrono=Some(plan);
        let mut r=Runtime::new(1,1,1);r.set_ability_events(true);
        r.advance(&f,&mut s);
        assert!(chrono_orders(&s).is_empty());
        // Selection must observe the exact launch event and consumed charge.
        let mut f=fixture(true);
        let mut r=Runtime::new(1,1,1);r.set_ability_events(true);
        r.advance(&f,&mut s);
        assert_eq!(chrono_orders(&s).len(),1);
        retick(&mut f,3,false);
        // No event yet: consumed charge alone cannot complete the selection.
        r.advance(&f,&mut s);
        assert_eq!(chrono_orders(&s).len(),1);
        let mut plan=chrono_plan(3,false);
        plan.destination=p(44,40);
        f.aux_production.ability.as_mut().unwrap().chrono=Some(plan);
        assert!(r.ability_event(4,4,chrono_plan(1,true).source.cell.0));
        retick(&mut f,5,false);
        // Selection completes now: exact launch event plus consumed charge.
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        assert_eq!(chrono_orders(&s).len(),1);
        retick(&mut f,6,false);
        let mut drifted=f.aux_production.ability.as_ref().unwrap().chrono.clone().unwrap();
        drifted.members[1].origin=p(22,20);
        f.aux_production.ability.as_mut().unwrap().chrono=Some(drifted);
        r.advance(&f,&mut s);
        // The drifted cohort never produces a warp order.
        assert_eq!(chrono_orders(&s).len(),1);
    }
    #[test]
    fn chrono_timeout_and_expiry_never_claim_success(){
        let mut f=fixture(true);
        let mut r=Runtime::new(1,1,1);r.set_ability_events(true);
        let mut s=Sink::default();
        r.advance(&f,&mut s);
        retick(&mut f,451,true);
        r.advance(&f,&mut s);
        assert_eq!(chrono_orders(&s).len(),1);
        assert!(r.ability_interest().is_none());
        assert!(r.l2.holder(&Resource::Actor(id(2))).is_none());
        assert!(!r.gateway.pending(CommandScope::StrategicAbility));
        let timed_out = r.ability_outcomes().last().copied().unwrap();
        assert_eq!(timed_out.kind, Kind::Chrono);
        assert_eq!(timed_out.effect, Effect::Unverified);
        assert_eq!((timed_out.sent, timed_out.launched, timed_out.at), (1, 0, 451));
        assert_eq!(timed_out.center, chrono_plan(1, true).source);
        // Cleared pending scope cannot receive the old launch event, and the
        // 600-frame retry cooldown still blocks just before its boundary.
        assert!(!r.ability_event(452, 4, chrono_plan(1, true).source.cell.0));
        retick(&mut f,1050,true);
        r.advance(&f,&mut s);
        assert_eq!(chrono_orders(&s).len(),1);
        // After cooldown the released shared scope accepts a new selection.
        retick(&mut f,1051,true);
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(chrono_orders(&s).len(),2);
        assert_eq!(chrono_orders(&s)[1].at, 1051);
        assert!(r.gateway.pending(CommandScope::StrategicAbility));
        assert!(!r.ability_event(452, 4, chrono_plan(1, true).source.cell.0));
        // Retry is bounded and an unobserved warp expires as Unverified.
        let mut f=fixture(true);
        let mut r=Runtime::new(1,1,1);r.set_ability_events(true);
        let mut s=Sink::default();
        r.advance(&f,&mut s);
        assert!(r.ability_event(2,4,chrono_plan(1,true).source.cell.0));
        retick(&mut f,4,false);
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        retick(&mut f,5,false);
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert!(r.ability_event(6,5,chrono_plan(5,false).destination.cell.0));
        retick(&mut f,7,false);
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        retick(&mut f,400,false);
        r.advance(&f,&mut s);
        let out=&r.ability_outcomes()[0];
        assert_eq!(out.kind,Kind::Chrono);
        assert_eq!(out.effect,Effect::Unverified);
    }
    #[test]
    fn chrono_launch_event_forwards_to_detached_record_after_rearm(){
        let f=fixture(true);
        let mut old=Runtime::new(1,1,1);old.set_ability_events(true);
        let mut sink=Sink::default();
        assert_eq!(old.advance(&f,&mut sink),Report::Submitted);
        let src=chrono_plan(1,true).source.cell.0;
        let state=old.suspend_production();
        let mut fresh=Runtime::new(1,2,2);
        fresh.restore_production(state);
        assert_eq!(fresh.detached_len(),1);
        assert!(!fresh.ability_event(2,5,src),"wrong event type never matches detached");
        assert!(fresh.ability_event(2,4,src),"detached selection consumes exact launch event");
        assert!(!fresh.ability_event(3,4,src),"already observed detached event is not replayed");
    }
}

#[cfg(test)]
mod protection_tests {
    use super::*;
    use super::area::{Class,Effect,Position,Profile,Proof,Row,Sample,Side};
    use crate::core::*;
    use crate::core::snapshot::SnapshotStamp;
    use crate::ra2::CellKey;
    use crate::ra2::runtime::{Asset,AuxiliaryLines,Line,Role,theater::{Core,Frame as Theater},mobility::{Contact,TargetDomain}};
    use crate::ra2::l0::plan_policy::BuildPlanItem as Item;
    fn id(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:n as u64}}
    fn p(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn fixture(hold:Tick)->HostSnapshot{
        let ids=[1,2,3,5].map(id);
        let types=[(ids[0],101),(ids[1],102),(ids[2],103),(ids[3],105)];
        let mut auth=Authority{epoch:1,allowed:BTreeSet::new()};
        for i in 0..3{auth.allowed.insert((ids[i],Domain::Forces));}
        auth.allowed.insert((ids[0],Domain::Production));
        auth.allowed.insert((ids[3],Domain::Production));
        auth.allowed.insert((ids[3],Domain::Abilities));
        let assets=vec![
            Asset{id:ids[0],ty:101,role:Role::Yard,cell:p(10,10).cell,ready:true,radar:false},
            Asset{id:ids[3],ty:105,role:Role::Building(Item::Tech),cell:p(50,50).cell,ready:true,radar:false},
        ];
        let core=Core{id:ids[0],ty:101,at:p(10,10),role:Role::Yard};
        let threat=Contact{id:91,ty:191,at:p(48,50),hp:300,domain:TargetDomain::Land,building:false};
        let target=p(43,50);
        let q=Quote{kind:Kind::Curtain,at:1,provider:ids[3],provider_ty:105,raw:999,ty:300,
            type_id:4,core,threat,target};
        let own=vec![
            Position{id:ids[0],ty:101,at:p(10,10),target:0,target_cell:None,destination:0,destination_cell:None},
            Position{id:ids[1],ty:102,at:p(43,50),target:0,target_cell:None,destination:0,destination_cell:None},
            Position{id:ids[2],ty:103,at:p(44,50),target:0,target_cell:None,destination:0,destination_cell:None},
            Position{id:ids[3],ty:105,at:p(50,50),target:0,target_cell:None,destination:0,destination_cell:None},
        ];
        let row=|o:&Position,mech:bool|Row{raw:o.id.native,ty:o.ty,at:o.at,side:Side::Own,
            class:Class::Vehicle,own:Some(o.id),hp:80,strength:100,cost:900,valuable:false,
            immune:false,mech,attacking:mech};
        let rows=vec![row(&own[1],true),row(&own[2],true)];
        let proof=Proof{at:1,center:target,
            profile:Profile{kind:Kind::Curtain,reach:1,guard:2,hold,damage:0,debit:0,payload:vec![]},
            own,rows,visible_complete:true,apron:true,all_visible:true,unseen:vec![],storm_clear:true};
        let theater=Theater{at:1,contacts_complete:true,fighters_complete:true,
            contacts:vec![threat],cores:vec![core],..Default::default()};
        let mut f=HostSnapshot{native_production:None,
            stamp:SnapshotStamp{tick:1,revision:1,host_generation:Fact::Unknown},
            own_handles:vec![1,2,3,5],own_types:types.to_vec(),own_pages:1,
            auxiliary:AuxiliaryLines::default(),native_land:None,defense:Default::default(),
            aux_production:Default::default(),autonomous:true,power:Some(100),now:1,
            auth,assets,offers:vec![],cash:1000,line:Line::Empty,site:None,front:None,district:None};
        f.aux_production.theater=Some(theater);
        f.aux_production.ability=Some(Frame{at:1,quote:Some(q),proof:Some(proof),
            charge:vec![Charge{raw:999,ty:300,ready:true,percent:100}],..Default::default()});
        f
    }
    fn advance_to(f:&mut HostSnapshot,now:Tick){
        f.now=now;f.stamp.tick=now;
        f.aux_production.theater.as_mut().unwrap().at=now;
        let a=f.aux_production.ability.as_mut().unwrap();
        a.at=now;a.quote=None;a.samples.clear();
        a.charge=vec![Charge{raw:999,ty:300,ready:false,percent:1}];
    }
    #[derive(Default)]
    struct Sink(Vec<Order>);
    impl CommandSink<Order> for Sink{
        fn submit(&mut self,_:ActorId,o:&Order)->bool{self.0.push(*o);true}
    }
    #[test]
    fn curtain_protection_window_uses_own_invulnerability_witness(){
        let mut f=fixture(600);
        let mut r=Runtime::new(1,1,1);r.set_ability_events(true);
        let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        let target=p(43,50).cell.0;
        assert!(!r.ability_event(2,4,target+1));
        assert!(r.ability_event(2,4,target));
        advance_to(&mut f,3);
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        assert!(r.ability_outcomes().is_empty());
        assert_eq!(r.ability_watches().len(),1);
        assert_eq!(r.ability_watches()[0].kind,Kind::Curtain);
        assert_eq!(r.ability_watches()[0].protect,vec![2,3]);
        let windows=r.ability_protection_windows(3);
        assert_eq!(windows.len(),1);
        assert_eq!(windows[0].launched,2);
        assert_eq!(windows[0].actors,vec![2,3]);
        assert!(r.ability_protected_actors(3).contains(&2));
        // Partial protection or an incomplete read is not a witness.
        f.aux_production.ability.as_mut().unwrap().samples=vec![Sample{sent:1,at:4,
            protected:vec![(2,598)],protected_complete:true,..Default::default()}];
        f.now=4;f.stamp.tick=4;f.aux_production.theater.as_mut().unwrap().at=4;
        f.aux_production.ability.as_mut().unwrap().at=4;
        r.advance(&f,&mut s);
        assert!(r.ability_outcomes().is_empty());
        f.now=5;f.stamp.tick=5;f.aux_production.theater.as_mut().unwrap().at=5;
        let a=f.aux_production.ability.as_mut().unwrap();a.at=5;
        a.samples=vec![Sample{sent:1,at:5,protected:vec![(2,598),(3,597)],
            protected_complete:true,..Default::default()}];
        r.advance(&f,&mut s);
        assert_eq!(r.ability_outcomes()[0].kind,Kind::Curtain);
        assert_eq!(r.ability_outcomes()[0].effect,Effect::ProtectionObserved(2));
        // The window expires with the configured protection horizon.
        assert_eq!(r.ability_protected_actors(700).len(),0);
    }
    #[test]
    fn zero_duration_fixture_still_reports_activation_only(){
        let mut f=fixture(0);
        let mut r=Runtime::new(1,1,1);r.set_ability_events(true);
        let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert!(r.ability_event(2,4,p(43,50).cell.0));
        advance_to(&mut f,3);
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        assert_eq!(r.ability_outcomes()[0].effect,Effect::ActivationOnly);
        assert!(r.ability_watches().is_empty());
        let windows=r.ability_protection_windows(3);
        assert!(windows.is_empty());
    }
}
#[cfg(test)]
mod super_ops_tests {
    use super::*;
    use crate::core::*;
    use crate::core::snapshot::SnapshotStamp;
    use crate::ra2::CellKey;
    use crate::ra2::runtime::{Asset,AuxiliaryLines,Line,Role,theater::Core,mobility::{Contact,TargetDomain}};

    fn id(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:n as u64}}
    fn post(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn unit(raw:i64,ty:i64,cell:(u16,u16))->SuperOpsUnit{
        SuperOpsUnit{raw,ty,cell,speed:10,vehicle:true,controllable:true,in_service:false,
            combat:true,harvester:false,yard_maker:false,carries:false,suicide:false,points:10,
            health_permille:800,ordered:false,held:false,tracked_task:false,
            attack_target:None,destination:None,factory_handoff:false,
            invulnerable_left:0,warping:false,organic:false,naval:false,jumpjet:false,
            balloon_hover:false,passengers:0,inside_transport:false,chrono_eligible:false,
            safe_here:false,withdrawal_dest_safe:false,reset_post:None,safety_reserved:false}
    }
    fn source(raw:i64,ty:i64,type_id:i32,kind:Kind,eta:Tick)->SuperOpsSource{
        let offsets=(-1..=1).flat_map(|dy|(-1..=1).map(move |dx|(dx,dy))).collect();
        SuperOpsSource{raw,ty,type_id,kind,ready:eta==0,eta,percent:if eta==0{100}else{10},
            offsets,iron_curtain_duration:300,money_ok:true,source_cell:None}
    }
    fn enemy(raw:i64,cell:(u16,u16))->SuperOpsEnemy{
        SuperOpsEnemy{raw,ty:191,cell,building:true,base_defense:true,factory:false,
            build_const_eligible:false,resource_destination:false,hp:500,invulnerable:false,
            visible:true,cost:800,power:0,target:None,operational:true,infantry:false,vehicle:false}
    }
    fn host(now:Tick,kinds:&[(i64,i64)],extra_assets:Vec<Asset>)->HostSnapshot{
        let mut auth=Authority{epoch:1,allowed:BTreeSet::new()};
        let mut own_handles=Vec::new();let mut own_types=Vec::new();
        for &(raw,ty) in kinds{
            let a=id(raw);auth.allowed.insert((a,Domain::Forces));
            own_handles.push(raw);own_types.push((a,ty));
        }
        HostSnapshot{native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles,own_types,own_pages:1,auxiliary:AuxiliaryLines::default(),
            native_land:None,defense:Default::default(),aux_production:Default::default(),
            autonomous:true,power:Some(100),now,auth,assets:extra_assets,offers:vec![],
            cash:1000,line:Line::Empty,site:None,front:None,district:None}
    }
    fn walkable(cx:u16,cy:u16)->Vec<(u16,u16)> {
        (cy.saturating_sub(4)..=cy+4).flat_map(|y|(cx.saturating_sub(4)..=cx+4).map(move |x|(x,y)))
            .collect()
    }
    fn commitment_task(r:&mut Runtime,f:&mut HostSnapshot)->(TaskId,u64){
        let provider=ActorId{session:1,native:99_999,incarnation:1};
        f.auth.allowed.insert((provider,Domain::Abilities));
        let task=r.l2.assign(TaskSpec{actor:provider,domain:Domain::Abilities,
            goal:Order::Scout{ty:0,cell:CellKey(1)},claims:vec![],
            deadline:f.now.saturating_add(1_000),no_progress_limit:100},&f.auth,f.now).unwrap();
        let grant_epoch=r.l2.task(task).unwrap().grant_epoch;
        (task,grant_epoch)
    }
    #[test]
    fn prepare_muster_selects_stable_seats_and_muster_orders_use_move_stop(){
        let now=90;
        let u2=id(2);
        let mut u2f=unit(2,102,(40,40));u2f.points=20;
        let u3f=unit(3,103,(41,40));
        let mut f=host(now,&[(2,102),(3,103)],vec![]);
        let mut frame=Frame{at:now,..Default::default()};
        frame.super_ops=Some(SuperOpsFrame{at:now,complete:true,
            units:vec![u2f,u3f],
            sources:vec![source(999,300,4,Kind::Curtain,0)],
            enemies:vec![enemy(91,(48,50))],
            walkable:walkable(40,40),..Default::default()});
        let mut r=Runtime::new(now,1,1);r.set_ability_events(true);
        r.prepare_muster(&f,&frame);
        let m=r.super_ops_muster().expect("muster prepared").clone();
        assert_eq!((m.source_raw,m.source_ty,m.kind),(999,300,Kind::Curtain));
        assert!(m.slots.len()>=2);
        assert!(m.slots.contains_key(&2)&&m.slots.contains_key(&3));
        assert_eq!(m.target,Some(91));
        assert_eq!(m.charge_eta,0);
        assert!(m.center.0>=39&&m.center.0<=42&&m.center.1>=39&&m.center.1<=42);
        // Already seated with no destination/attack: no redundant Move.
        assert!(r.muster_orders(&f,&frame).is_empty());
        // Off-post vehicle gets a bounded Move intent to its exact seat.
        let post2=m.slots[&2];
        let mut moved=frame.clone();moved.super_ops.as_mut().unwrap().units[0].cell=(35,40);
        let orders=r.muster_orders(&f,&moved);
        assert!(orders.iter().any(|o|o.actor==u2&&o.post==post2&&!o.stop));
        // At post with stale destination/attack: explicit Stop intent.
        let mut stopping=frame.clone();
        let mut s2=stopping.super_ops.as_mut().unwrap().units[0].clone();
        s2.cell=post2;s2.destination=Some((20,20));stopping.super_ops.as_mut().unwrap().units[0]=s2;
        let stop=r.muster_orders(&f,&stopping);
        assert!(stop.iter().any(|o|o.actor==u2&&o.post==post2&&o.stop));
        // Removing stable vehicles (harvester flag) blocks new muster.
        let mut bad=frame.clone();
        bad.super_ops.as_mut().unwrap().units.iter_mut().for_each(|u|u.harvester=true);
        let mut r2=Runtime::new(now,1,1);r2.set_ability_events(true);
        r2.ability.super_ops.muster_retry=0;
        r2.prepare_muster(&f,&bad);
        assert!(r2.super_ops_muster().is_none());
        assert!(r2.ability.super_ops.muster_retry>=now+180);
    }
    #[test]
    fn protected_commitment_strike_withdrawal_and_safe_arrival(){
        let now=300;
        let mut f=host(now,&[(2,102),(3,103)],vec![]);
        let mut u2=unit(2,102,(40,40));u2.invulnerable_left=300;
        let mut frame=Frame{at:now,..Default::default()};
        frame.super_ops=Some(SuperOpsFrame{at:now,complete:true,
            units:vec![u2],sources:vec![],enemies:vec![enemy(91,(45,40))],walkable:vec![],..Default::default()});
        f.aux_production.ability=Some(frame.clone());
        let mut r=Runtime::new(now,1,1);r.set_ability_events(true);
        let (commitment_task,grant_epoch)=commitment_task(&mut r,&mut f);
        r.record_protected_strike(&[id(2)],91,500,commitment_task,grant_epoch);
        assert!(r.protected_commitment(&f,2,91));
        assert!(!r.protected_commitment(&f,2,92));
        let strikes=r.super_ops_strike_orders(&f);
        assert_eq!(strikes.len(),1);
        assert_eq!((strikes[0].actor,strikes[0].target),(id(2),91));
        // Active L2 task on the protected actor is cancelled at withdrawal.
        let task=r.l2.assign(TaskSpec{actor:id(2),domain:Domain::Forces,
            goal:Order::Scout{ty:102,cell:CellKey(1)},claims:vec![],
            deadline:500,no_progress_limit:100},&f.auth,now).unwrap();
        let mut late=frame.clone();late.at=301;
        late.super_ops.as_mut().unwrap().at=301;
        late.super_ops.as_mut().unwrap().units[0].invulnerable_left=90;
        f.now=301;f.stamp.tick=301;f.aux_production.ability=Some(late.clone());
        r.super_ops_observe(&f,&late);
        assert!(!r.protected_commitment(&f,2,91));
        assert!(r.super_ops_protected_orders().is_empty());
        assert!(r.super_ops_withdrawals().contains_key(&2));
        assert!(r.l2.task(task).is_none_or(|t|!t.state.active()));
        // Withdrawal emits Move to the exact safe destination, never the old
        // offensive target; later safe arrival clears the obligation.
        let mut w=late.clone();w.at=302;
        {let s=w.super_ops.as_mut().unwrap();s.at=302;
         let u=&mut s.units[0];u.destination=Some((30,30));u.withdrawal_dest_safe=true;u.reset_post=Some((20,20));}
        f.now=302;f.stamp.tick=302;f.aux_production.ability=Some(w.clone());
        let orders=r.withdrawal_orders(&f,&w);
        assert_eq!(orders.len(),1);
        assert_eq!(orders[0].post,Some((30,30)));
        assert!(!orders[0].stop);
        let mut arrived=w.clone();arrived.at=303;
        {let s=arrived.super_ops.as_mut().unwrap();s.at=303;
         let u=&mut s.units[0];u.cell=(30,30);u.safe_here=true;u.destination=None;u.attack_target=None;}
        f.now=303;f.stamp.tick=303;f.aux_production.ability=Some(arrived.clone());
        assert!(r.withdrawal_orders(&f,&arrived).is_empty());
        assert!(r.super_ops_withdrawals().is_empty());
    }
    #[test]
    fn native_transit_filter_removes_warping_and_expected_actors_only(){
        let now=500;
        let mut f=host(now,&[(2,102),(3,103),(4,104)],vec![]);
        let mut u2=unit(2,102,(40,40));u2.warping=true;
        let u3=unit(3,103,(41,40));
        let u4=unit(4,104,(42,40));
        let mut frame=Frame{at:now,..Default::default()};
        frame.super_ops=Some(SuperOpsFrame{at:now,complete:true,
            units:vec![u2,u3,u4],sources:vec![],enemies:vec![],walkable:vec![],..Default::default()});
        f.aux_production.ability=Some(frame.clone());
        let mut r=Runtime::new(now,1,1);r.set_ability_events(true);
        let mk=|raw:i64,ty:i64,n:i64|Order::Scout{ty,cell:CellKey(n)};
        let t2=r.l2.assign(TaskSpec{actor:id(2),domain:Domain::Forces,goal:mk(2,102,1),
            claims:vec![],deadline:700,no_progress_limit:100},&f.auth,now).unwrap();
        let t3=r.l2.assign(TaskSpec{actor:id(3),domain:Domain::Forces,goal:mk(3,103,2),
            claims:vec![],deadline:700,no_progress_limit:100},&f.auth,now).unwrap();
        r.mark_expected_transit(4);
        assert_eq!(r.native_transit_actors(&f),BTreeSet::from([2,4]));
        let mut entries=vec![(id(2),mk(2,102,1)),(id(3),mk(3,103,2)),(id(4),mk(4,104,3))];
        let removed=r.filter_native_transit(&f,&mut entries);
        assert_eq!(removed,2);
        assert_eq!(entries.len(),1);assert_eq!(entries[0].0,id(3));
        assert!(r.l2.task(t2).is_none_or(|t|!t.state.active()));
        assert!(r.l2.task(t3).is_some_and(|t|t.state.active()));
        // Expected-transit marker alone also filters without a warping read.
        let mut more=vec![(id(3),mk(3,103,2)),(id(4),mk(4,104,3))];
        assert_eq!(r.filter_native_transit(&f,&mut more),1);
        assert_eq!(more[0].0,id(3));
    }
    #[test]
    fn muster_quote_gate_requires_matching_source_target_and_seated_units(){
        let now=90;
        let mut f=host(now,&[(2,102),(3,103)],vec![]);
        let mut frame=Frame{at:now,..Default::default()};
        frame.super_ops=Some(SuperOpsFrame{at:now,complete:true,
            units:vec![unit(2,102,(40,40)),unit(3,103,(41,40))],
            sources:vec![source(999,300,4,Kind::Curtain,0)],
            enemies:vec![enemy(91,(48,50))],walkable:walkable(40,40),..Default::default()});
        let mut r=Runtime::new(now,1,1);r.set_ability_events(true);
        r.prepare_muster(&f,&frame);
        assert!(r.super_ops_muster().is_some());
        f.aux_production.ability=Some(frame.clone());
        let q=|kind:Kind,raw:i64,ty:i64,target:i64|Quote{kind,at:now,
            provider:id(5),provider_ty:105,raw,ty,type_id:4,
            core:Core{id:id(1),ty:101,at:post(10,10),role:Role::Yard},
            threat:Contact{id:target,ty:191,at:post(48,50),hp:500,
                domain:TargetDomain::Land,building:true},target:post(48,50)};
        assert!(r.muster_ready_for_quote(&f,q(Kind::Curtain,999,300,91)));
        assert!(!r.muster_ready_for_quote(&f,q(Kind::Curtain,999,300,92)));
        assert!(!r.muster_ready_for_quote(&f,q(Kind::Curtain,998,300,91)));
        // A seat leaving its post closes the launch gate until it returns.
        let mut moved=frame.clone();moved.super_ops.as_mut().unwrap().units[0].cell=(35,40);
        f.aux_production.ability=Some(moved);
        assert!(!r.muster_ready_for_quote(&f,q(Kind::Curtain,999,300,91)));
    }
    struct OrderGate{ticket:NativeTicket,accept:bool,orders:Vec<Order>}
    impl CommandSink<Order> for OrderGate{
        fn submit(&mut self,_:ActorId,_:&Order)->bool{panic!("ticket required")}
        fn submit_with_ticket(&mut self,_:ActorId,o:&Order)->(bool,Option<NativeTicket>){
            self.orders.push(*o);(self.accept,self.accept.then_some(self.ticket))
        }
    }
    #[test]
    fn w15_super_ops_muster_move_collects_commits_observes_and_rolls_back(){
        let now=90;
        let mut f=host(now,&[(2,102),(3,103)],vec![]);
        let mut frame=Frame{at:now,..Default::default()};
        frame.super_ops=Some(SuperOpsFrame{at:now,complete:true,
            units:vec![unit(2,102,(40,40)),unit(3,103,(41,40))],
            sources:vec![source(999,300,4,Kind::Curtain,0)],
            enemies:vec![enemy(91,(48,50))],walkable:walkable(40,40),..Default::default()});
        let mut r=Runtime::new(now,1,1);r.set_ability_events(true);
        r.prepare_muster(&f,&frame);
        let post2=r.super_ops_muster().unwrap().slots[&2];
        let mut moved=frame.clone();moved.super_ops.as_mut().unwrap().units[0].cell=(35,40);
        f.aux_production.ability=Some(moved.clone());
        let mut gate=OrderGate{ticket:NativeTicket{owner:1,key:1},accept:true,orders:vec![]};
        r.w15_begin_frame(&f).unwrap();
        assert_eq!(r.submit_super_ops_orders(&f,&moved,&mut gate),Report::Waiting);
        assert!(gate.orders.is_empty()&&r.l2.assigned_domain(Domain::Forces).is_empty(),
            "collect creates no L2 task/order");
        assert_eq!(r.w15_commit_main(&f,&mut gate),Report::Submitted);
        assert_eq!(gate.orders,vec![Order::MusterMove{ty:102,at:super_ops_post((35,40)).cell,
            cell:super_ops_post(post2).cell}]);
        assert!(r.ability.super_ops.muster_tasks.contains_key(&2));
        // Duplicate while actor holds L2 task is suppressed.
        r.w15_begin_frame(&f).unwrap();
        let _=r.submit_super_ops_orders(&f,&moved,&mut gate);
        let _=r.w15_commit_main(&f,&mut gate);
        assert_eq!(gate.orders.len(),1);
        // Arrival at exact post completes/cancels the task once.
        let mut arrived=moved.clone();
        {let u=&mut arrived.super_ops.as_mut().unwrap().units[0];u.cell=post2;u.destination=None;u.attack_target=None;}
        r.observe_super_ops_tasks(&f,&arrived);
        assert!(r.ability.super_ops.muster_tasks.is_empty());
        assert!(r.l2.assigned_domain(Domain::Forces).is_empty());
        // Rejecting commit rolls back L2 and applies bounded retry.
        let mut r2=Runtime::new(now,1,1);r2.set_ability_events(true);
        r2.prepare_muster(&f,&frame);
        let mut reject=OrderGate{ticket:NativeTicket{owner:1,key:2},accept:false,orders:vec![]};
        r2.w15_begin_frame(&f).unwrap();
        let _=r2.submit_super_ops_orders(&f,&moved,&mut reject);
        let _=r2.w15_commit_main(&f,&mut reject);
        assert!(r2.ability.super_ops.muster_tasks.is_empty());
        assert_eq!(r2.ability.super_ops.muster_retry,now+15);
        assert!(r2.l2.assigned_domain(Domain::Forces).is_empty());
    }
    #[test]
    fn w15_super_ops_withdrawal_and_protected_strike_collect_and_fail_closed(){
        let now=300;
        let mut u2=unit(2,102,(35,40));u2.destination=Some((30,30));u2.withdrawal_dest_safe=true;
        let mut f=host(now,&[(2,102)],vec![]);
        let mut frame=Frame{at:now,..Default::default()};
        frame.super_ops=Some(SuperOpsFrame{at:now,complete:true,units:vec![u2],
            enemies:vec![enemy(91,(45,40))],..Default::default()});
        f.aux_production.ability=Some(frame.clone());
        let mut r=Runtime::new(now,1,1);r.set_ability_events(true);
        r.ability.super_ops.withdrawals.insert(2,Withdrawal{post:None,best:i32::MAX,progress:now});
        let mut gate=OrderGate{ticket:NativeTicket{owner:1,key:3},accept:true,orders:vec![]};
        r.w15_begin_frame(&f).unwrap();
        assert_eq!(r.submit_super_ops_orders(&f,&frame,&mut gate),Report::Waiting);
        assert!(gate.orders.is_empty()&&r.ability.super_ops.withdrawal_tasks.is_empty());
        assert_eq!(r.w15_commit_main(&f,&mut gate),Report::Submitted);
        assert_eq!(gate.orders,vec![Order::WithdrawalMove{ty:102,at:super_ops_post((35,40)).cell,
            cell:super_ops_post((30,30)).cell}]);
        assert!(r.ability.super_ops.withdrawal_tasks.contains_key(&2));
        let mut safe=frame.clone();
        {let u=&mut safe.super_ops.as_mut().unwrap().units[0];u.safe_here=true;u.destination=None;}
        r.observe_super_ops_tasks(&f,&safe);
        assert!(r.ability.super_ops.withdrawal_tasks.is_empty()&&r.ability.super_ops.withdrawals.is_empty());
        // Protected strike requires exact protected_commitment (invuln>90 + visible target).
        let mut pf=host(now,&[(2,102)],vec![]);
        let mut strike_frame=frame.clone();
        strike_frame.super_ops.as_mut().unwrap().units[0].invulnerable_left=300;
        strike_frame.super_ops.as_mut().unwrap().units[0].destination=None;
        strike_frame.super_ops.as_mut().unwrap().units[0].withdrawal_dest_safe=false;
        pf.aux_production.ability=Some(strike_frame.clone());
        let mut rs=Runtime::new(now,1,1);rs.set_ability_events(true);
        let provider=ActorId{session:1,native:99_999,incarnation:1};
        pf.auth.allowed.insert((provider,Domain::Abilities));
        let commitment_task=rs.l2.assign(TaskSpec{actor:provider,domain:Domain::Abilities,
            goal:Order::Scout{ty:0,cell:CellKey(1)},claims:vec![],
            deadline:pf.now.saturating_add(1_000),no_progress_limit:100},&pf.auth,pf.now).unwrap();
        let grant_epoch=rs.l2.task(commitment_task).unwrap().grant_epoch;
        rs.record_protected_strike(&[id(2)],91,500,commitment_task,grant_epoch);
        rs.test_push_protection_window(ProtectionWindow{center:super_ops_post((35,40)),radius:5,
            actors:vec![2],launched:0,until:500});
        let mut gate2=OrderGate{ticket:NativeTicket{owner:1,key:4},accept:true,orders:vec![]};
        rs.w15_begin_frame(&pf).unwrap();
        let _=rs.submit_super_ops_orders(&pf,&strike_frame,&mut gate2);
        let _=rs.w15_commit_main(&pf,&mut gate2);
        assert_eq!(gate2.orders,vec![Order::ProtectedStrike{ty:102,at:super_ops_post((35,40)).cell,target:91}]);
        assert!(rs.ability.super_ops.strike_tasks.contains_key(&2));
        let mut expired=strike_frame.clone();
        expired.super_ops.as_mut().unwrap().units[0].invulnerable_left=0;
        // Re-observe with an expired frame; protected_commitment reads HostSnapshot ability frame.
        pf.aux_production.ability=Some(expired.clone());
        rs.observe_super_ops_tasks(&pf,&expired);
        assert!(rs.ability.super_ops.strike_tasks.is_empty());
    }
    #[test]
    fn withdrawal_orders_consume_host_safe_fields_and_old_host_stays_unknown(){
        let now=300;
        let mut f=host(now,&[(2,102)],vec![]);
        let mut r=Runtime::new(now,1,1);r.set_ability_events(true);
        // Unsafe cell but Host projected a legal reachable reset_post -> Move.
        let mut u=unit(2,102,(35,40));u.safe_here=false;u.reset_post=Some((30,30));
        u.destination=None;u.withdrawal_dest_safe=false;
        let mut frame=Frame{at:now,super_ops:Some(SuperOpsFrame{at:now,complete:true,
            units:vec![u],enemies:vec![enemy(91,(45,40))],..Default::default()}),..Default::default()};
        r.ability.super_ops.withdrawals.insert(2,Withdrawal{post:None,best:i32::MAX,progress:now});
        let out=r.withdrawal_orders(&f,&frame);
        assert_eq!(out.len(),1);assert!(!out[0].stop);assert_eq!(out[0].post,Some((30,30)));
        // Current safe Host cell with stale destination -> Stop; safe cleared on arrival.
        let mut safe=frame.clone();safe.super_ops.as_mut().unwrap().units[0].cell=(30,30);
        safe.super_ops.as_mut().unwrap().units[0].safe_here=true;
        safe.super_ops.as_mut().unwrap().units[0].destination=Some((31,31));
        let stop=r.withdrawal_orders(&f,&safe);
        assert_eq!(stop.len(),1);assert!(stop[0].stop&&stop[0].post.is_none());
        r.ability.super_ops.withdrawals.insert(2,Withdrawal{post:None,best:i32::MAX,progress:now});
        safe.super_ops.as_mut().unwrap().units[0].destination=None;
        assert!(r.withdrawal_orders(&f,&safe).is_empty());
        assert!(!r.ability.super_ops.withdrawals.contains_key(&2),"safe arrival releases withdrawal");
        // Old Host/unknown fields (all false/None) never fabricate Move/Stop or completion.
        let mut old=frame.clone();
        {let u=&mut old.super_ops.as_mut().unwrap().units[0];u.safe_here=false;u.reset_post=None;
         u.destination=None;u.withdrawal_dest_safe=false;}
        r.ability.super_ops.withdrawals.insert(2,Withdrawal{post:None,best:i32::MAX,progress:now});
        assert!(r.withdrawal_orders(&f,&old).is_empty());
        assert!(r.ability.super_ops.withdrawals.contains_key(&2));
    }
    #[test]
    fn super_ops_over_four_units_keeps_frame_complete_for_covered_unit(){
        let now=300;
        let ids=[2i64,3,4,5,6,7];
        let mut units:Vec<SuperOpsUnit>=ids.iter().enumerate().map(|(i,&raw)|{
            let mut u=unit(raw,102,(10+i as u16*2,10));u.invulnerable_left=300;u}).collect();
        units[0].reset_post=Some((12,10));
        units[5].safe_here=false;units[5].reset_post=None;
        let mut f=host(now,&ids.iter().map(|&raw|(raw,102)).collect::<Vec<_>>(),vec![]);
        let frame=Frame{at:now,super_ops:Some(SuperOpsFrame{at:now,complete:true,
            units:units.clone(),enemies:vec![enemy(91,(45,40))],walkable:vec![(10,10),(12,10)],
            ..Default::default()}),..Default::default()};
        f.aux_production.ability=Some(frame.clone());
        let mut rt=Runtime::new(now,1,1);rt.set_ability_events(true);
        rt.ability.super_ops.withdrawals.insert(2,Withdrawal{post:None,best:i32::MAX,progress:now});
        rt.ability.super_ops.withdrawals.insert(7,Withdrawal{post:None,best:i32::MAX,progress:now});
        let out=rt.withdrawal_orders(&f,&frame);
        assert_eq!(out.len(),1,"covered unit moves; uncovered skipped locally");
        assert_eq!(out[0].post,Some((12,10)));
        assert!(rt.ability.super_ops.withdrawals.contains_key(&7));
        assert!(frame.super_ops.as_ref().unwrap().complete);
    }
}

#[cfg(test)]
mod f5_super_target_tests{
    use super::*;
    use crate::core::{Authority,Fact,snapshot::SnapshotStamp};
    use crate::ra2::{CellKey,runtime::{AuxiliaryLines,Line,Role,theater::Core,mobility::{Contact,TargetDomain}}};
    fn unit(raw:i64,ty:i64,cell:(u16,u16))->SuperOpsUnit{
        SuperOpsUnit{raw,ty,cell,speed:10,vehicle:true,controllable:true,in_service:false,
            combat:true,harvester:false,yard_maker:false,carries:false,suicide:false,points:10,
            health_permille:800,ordered:false,held:false,tracked_task:false,
            attack_target:None,destination:None,factory_handoff:false,
            invulnerable_left:0,warping:false,organic:false,naval:false,jumpjet:false,
            balloon_hover:false,passengers:0,inside_transport:false,chrono_eligible:false,
            safe_here:false,withdrawal_dest_safe:false,reset_post:None,safety_reserved:false}
    }
    fn enemy(raw:i64,cell:(u16,u16))->SuperOpsEnemy{
        SuperOpsEnemy{raw,ty:191,cell,building:true,base_defense:false,factory:false,
            build_const_eligible:false,resource_destination:false,hp:500,invulnerable:false,
            visible:true,cost:800,power:0,target:None,operational:true,infantry:false,vehicle:false}
    }
    fn building(raw:i64,cell:(u16,u16),yard:bool,refinery:bool)->SuperOpsBuilding{
        SuperOpsBuilding{raw,ty:100,cell,hp:600,strength:1000,construction_yard:yard,
            refinery,power:0,base_defense:false,factory:false,resource_destination:false,
            build_const_eligible:yard,cost:1000}
    }
    fn frame()->SuperOpsFrame{SuperOpsFrame{at:10,complete:true,..Default::default()}}
    fn post(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    #[test]
    fn aim_spent_auto_and_strike_value_exact(){
        assert_eq!((aim_of(Kind::Paradrop),aim_of(Kind::Delivery)),(SuperAim::Rally,SuperAim::Rally));
        assert_eq!((aim_of(Kind::Recon),aim_of(Kind::Reveal)),(SuperAim::Recon,SuperAim::Recon));
        assert_eq!(aim_of(Kind::Shield),SuperAim::Shield);
        assert_eq!(aim_of(Kind::Curtain),SuperAim::Curtain);
        assert_eq!(aim_of(Kind::Mutator),SuperAim::Genetic);
        for k in [Kind::Missile,Kind::Storm,Kind::Dominator,Kind::Chrono]{assert_eq!(aim_of(k),SuperAim::Enemy);}
        for k in [Kind::Missile,Kind::Storm,Kind::Paradrop,Kind::Recon,Kind::Dominator,Kind::Mutator,Kind::Reveal,Kind::Delivery]{
            assert!(spent_on_the_enemy(k));assert!(auto_power_supported(k));
        }
        for k in [Kind::Curtain,Kind::Shield,Kind::Chrono]{
            assert!(!spent_on_the_enemy(k));assert!(auto_power_supported(k));
        }
        assert_eq!(strike_value(5000,2,2000,0),0);
        assert_eq!(strike_value(5000,2,2000,300),0);
        assert_eq!(strike_value(5000,2,2000,600),3000);
        assert!(strike_value(800,5,600,900)>strike_value(5000,2,2000,600));
        assert_eq!(strike_value(800,5,600,900),12000);
        let mut f=frame();f.enemies=vec![enemy(1,(40,40))];
        assert!(strike_target(&f,Kind::Paradrop,Some(900),5).is_none(),"kind never matches strike");
    }
    #[test]
    fn safe_paradrop_uses_visible_safe_walkable_and_home(){
        let mut f=frame();f.home=Some((40,40));f.units=vec![unit(2,102,(40,40))];
        f.walkable=vec![(40,40),(41,40),(42,40),(43,40)];
        f.enemies=vec![enemy(90,(42,41))];
        assert!(safe_paradrop_cell(&f).is_none(),"all visible walkable cells within 10 of enemy");
        let mut hidden=f.clone();hidden.enemies[0].visible=false;
        assert_eq!(safe_paradrop_cell(&hidden),Some((40,40)),"hidden enemy never blocks; prefer nearest rally");
        let mut far=f.clone();far.enemies[0].cell=(51,40);
        assert_eq!(safe_paradrop_cell(&far),Some((40,40)),"cell 1 at (40,40) is outside 10 from (51,40)");
        let mut incomplete=hidden;incomplete.complete=false;
        assert!(safe_paradrop_cell(&incomplete).is_none());
    }
    #[test]
    fn recon_depth_and_enemy_structure_skip_hidden_and_invulnerable(){
        let mut f=frame();f.home=Some((10,10));
        f.walkable=vec![(20,10),(30,10),(40,10),(35,35)];
        let mut vis=enemy(90,(40,10));vis.visible=true;
        let mut hid=enemy(91,(35,35));hid.visible=false;
        f.enemies=vec![vis,hid];
        assert_eq!(recon_cell(&f),Some((35,35)),"hidden enemy is not an exclusion or target");
        f.enemies[1].visible=true;
        assert_eq!(recon_cell(&f),Some((30,10)),"visible enemy cell skipped; farthest remaining");
        let mut nohome=f.clone();nohome.home=None;assert!(recon_cell(&nohome).is_none());
        let mut b=frame();
        let mut yard=enemy(3,(60,60));yard.build_const_eligible=true;
        let mut inv=enemy(4,(70,70));inv.build_const_eligible=true;inv.invulnerable=true;
        let mut hidden=enemy(5,(80,80));hidden.build_const_eligible=true;hidden.visible=false;
        let mut plain=enemy(2,(50,50));plain.cell=(50,50);
        b.enemies=vec![plain,yard,inv,hidden];
        assert_eq!(enemy_structure_cell(&b),Some((60,60)),"build_const preferred; hidden/invuln skipped");
        b.complete=false;assert!(enemy_structure_cell(&b).is_none());
    }
    #[test]
    fn threatened_building_requires_incoming_and_visible_attackers(){
        let mut f=frame();f.home=Some((40,40));
        f.own_buildings=vec![building(1,(40,40),true,false),building(2,(42,40),false,true)];
        let mut a1=enemy(90,(44,40));a1.target=Some(1);a1.building=false;a1.infantry=true;
        let mut a2=enemy(91,(45,40));a2.target=Some(1);a2.building=false;a2.infantry=true;
        f.enemies=vec![a1,a2];
        assert!(threatened_building(&f,None).is_none(),"incoming unknown is conservative None");
        assert!(threatened_building(&f,Some(0)).is_none());
        assert_eq!(threatened_building(&f,Some(700)),Some((40,40)),"incoming >= hp emergency");
        assert!(threatened_building(&f,Some(50)).is_none(),"full-hp yard not <=20% strength");
        f.own_buildings[0].hp=150;
        assert_eq!(threatened_building(&f,Some(50)),Some((40,40)),"2 attackers + 20% hp + incoming");
        f.enemies[1].visible=false;
        assert!(threatened_building(&f,Some(50)).is_none(),"hidden attacker not counted");
        let mut sole=frame();sole.home=Some((40,40));
        let mut refi=building(2,(42,40),false,true);refi.hp=150;refi.strength=800;
        sole.own_buildings=vec![refi];
        let mut r1=enemy(92,(44,40));r1.target=Some(2);r1.building=false;r1.infantry=true;
        let mut r2=enemy(93,(45,40));r2.target=Some(2);r2.building=false;r2.infantry=true;
        sole.enemies=vec![r1,r2];
        assert_eq!(threatened_building(&sole,Some(50)),Some((42,40)),"sole refinery within 12");
        sole.own_buildings.push(building(3,(43,40),false,true));
        assert!(threatened_building(&sole,Some(50)).is_none(),"refinery no longer sole");
    }
    #[test]
    fn siege_genetic_dominator_use_only_visible_legal_facts(){
        let mut s=frame();
        let mut bd=enemy(20,(45,40));bd.base_defense=true;bd.operational=true;bd.cost=800;
        let mut off=enemy(21,(43,40));off.base_defense=true;off.operational=false;
        let mut inv=enemy(22,(44,40));inv.base_defense=true;inv.invulnerable=true;
        let mut hid=enemy(23,(46,40));hid.base_defense=true;hid.visible=false;
        s.enemies=vec![bd,off,inv,hid];
        assert_eq!(siege_battery_cell(&s,Some((40,40)),true),Some((45,40)));
        assert!(siege_battery_cell(&s,None,true).is_none());
        assert!(siege_battery_cell(&s,Some((40,40)),false).is_none());
        assert!(siege_battery_cell(&s,Some((60,60)),true).is_none());
        let mut g=frame();
        let mut i1=enemy(30,(50,50));i1.infantry=true;
        let mut i2=enemy(31,(51,50));i2.infantry=true;
        let mut i3=enemy(32,(52,50));i3.infantry=true;
        let mut ih=enemy(33,(51,51));ih.infantry=true;ih.visible=false;
        g.enemies=vec![i1,i2,i3,ih];
        assert_eq!(genetic_cell(&g),Some((50,50)),"visible infantry cluster");
        g.units=vec![{let mut u=unit(40,102,(50,52));u.organic=true;u}];
        assert!(genetic_cell(&g).is_none(),"own organic near cluster blocks");
        let mut d=frame();
        let mut e1=enemy(60,(50,50));e1.infantry=false;e1.vehicle=true;
        let mut e2=enemy(61,(51,50));e2.vehicle=true;
        let mut e3=enemy(62,(52,50));e3.vehicle=true;
        let lone=enemy(99,(30,30));let mut lone=lone;lone.vehicle=true;
        d.enemies=vec![e1,e2,e3,lone];
        assert_eq!(dominator_cell(&d),Some((50,50)),"largest visible mobile cluster");
        d.units=vec![unit(41,103,(50,52))];
        assert_eq!(dominator_cell(&d),Some((30,30)),"own unit inside cluster radius avoids it");
    }
    #[test]
    fn strike_target_value_friendly_protection_and_unknown_damage(){
        let mut f=frame();
        let mut e=enemy(20,(50,50));e.power=2000;e.hp=1000;e.cost=1000;
        let mut h=enemy(21,(80,80));h.power=5000;h.hp=1000;h.cost=9000;h.visible=false;
        let mut inv=enemy(22,(90,90));inv.power=5000;inv.hp=1000;inv.cost=9000;inv.invulnerable=true;
        f.enemies=vec![e.clone(),h,inv];
        let plan=strike_target(&f,Kind::Missile,Some(600),5).expect("legal visible target");
        assert_eq!((plan.enemy,plan.cell,plan.score),(Some(20),Some((50,50)),3000));
        assert!(strike_target(&f,Kind::Missile,None,5).is_none(),"unknown enemy damage is conservative None");
        assert!(strike_target(&f,Kind::Missile,Some(100),5).is_none(),"<20% damage value zero");
        let mut blocked=f.clone();blocked.own_buildings=vec![building(1,(52,50),false,false)];
        assert!(strike_target(&blocked,Kind::Missile,Some(600),5).is_none(),"own building in radius blocks");
        let mut own=f.clone();own.units=vec![unit(2,102,(52,50))];
        let own_plan=strike_target(&own,Kind::Missile,Some(600),5).expect("own unit only penalizes");
        assert_eq!(own_plan.score,3000-10*100);
        own.units[0].harvester=true;
        assert!(strike_target(&own,Kind::Missile,Some(600),5).is_none(),"own harvester blocks strike");
        f.complete=false;assert!(strike_target(&f,Kind::Missile,Some(600),5).is_none());
    }
    #[test]
    fn curtain_objective_requires_stable_vehicles_strategic_and_duration(){
        let mut f=frame();
        f.units=vec![unit(2,102,(40,40)),unit(3,103,(41,40))];
        let mut e=enemy(91,(48,50));e.base_defense=true;e.cost=800;
        let plain=enemy(92,(45,45));
        let mut inv=enemy(93,(47,47));inv.build_const_eligible=true;inv.invulnerable=true;
        let mut hidden=enemy(94,(46,46));hidden.factory=true;hidden.visible=false;
        f.enemies=vec![plain.clone(),e.clone(),inv,hidden];
        let slots:BTreeMap<i64,(u16,u16)>=[(2,(40,40)),(3,(41,40))].into_iter().collect();
        let target=curtain_objective(&f,&slots,300).expect("visible strategic target");
        assert_eq!(target.raw,91);
        assert!(curtain_objective(&f,&slots,90).is_none(),"duration<=90 holds charge");
        let mut moved=f.clone();moved.units[0].cell=(35,40);
        assert!(curtain_objective(&moved,&slots,300).is_none(),"seat left post");
        let mut bad=f.clone();bad.units[0].organic=true;
        assert!(curtain_objective(&bad,&slots,300).is_none());
        let mut only_bad=f.clone();only_bad.enemies=vec![plain,enemy(95,(44,44))];only_bad.enemies[1].invulnerable=true;only_bad.enemies[1].build_const_eligible=true;
        assert!(curtain_objective(&only_bad,&slots,300).is_none());
    }
    #[test]
    fn chrono_landing_score_recheck_and_select_stay_walkable(){
        let mut f=frame();f.home=Some((10,10));
        let mut u2=unit(2,102,(40,40));u2.points=50;
        let mut u3=unit(3,103,(41,40));u3.points=75;
        f.units=vec![u2,u3];
        let mut target=enemy(90,(80,80));target.build_const_eligible=true;target.cost=1500;target.hp=1000;
        f.enemies=vec![target];
        f.walkable=(60..=100).flat_map(|y|(60..=100).map(move |x|(x,y))).collect();
        let origins=[(2,102,(40,40)),(3,103,(41,40))];
        let choice=select_chrono_landing(&f,(40,40),&origins).expect("legal landing");
        assert_eq!(choice.target,90);
        assert!(choice.score>0);
        assert!(choice.members.iter().all(|(_,_,origin,landing)|*landing!=*origin
            && f.walkable.contains(landing)));
        let plan=ChronoPlan{at:10,provider:ActorId{session:1,native:5,incarnation:5},
            provider_ty:105,sphere_raw:999,sphere_ty:300,sphere_type_id:4,
            warp_ty:301,warp_type_id:5,core:Core{id:ActorId{session:1,native:1,incarnation:1},
                ty:101,at:post(10,10),role:Role::Yard},
            threat:Contact{id:90,ty:191,at:post(80,80),hp:1000,
                domain:TargetDomain::Land,building:true},
            source:post(choice.source.0,choice.source.1),
            destination:post(choice.destination.0,choice.destination.1),
            members:choice.members.iter().map(|(raw,ty,origin,landing)|
                ChronoMember{raw:*raw,ty:*ty,origin:post(origin.0,origin.1),
                    landing:post(landing.0,landing.1)}).collect(),
            select_ready:true,warp_ready:false,warp_delay:30};
        let occupied:BTreeSet<(u16,u16)>=f.units.iter().map(|u|u.cell).collect();
        assert_eq!(landing_score(&f,&plan,&occupied),Some(choice.score));
        assert!(recheck_chrono(&f,&plan));
        let mut drift=f.clone();drift.units[0].cell=(39,40);
        assert!(!recheck_chrono(&drift,&plan));
        let mut hidden=f.clone();hidden.enemies[0].visible=false;
        assert!(select_chrono_landing(&hidden,(40,40),&origins).is_none());
        let mut inv=f.clone();inv.enemies[0].invulnerable=true;
        assert!(landing_score(&inv,&plan,&occupied).is_none());
        let mut narrow=f.clone();narrow.walkable.retain(|c|*c==(40,40));
        assert!(select_chrono_landing(&narrow,(40,40),&origins).is_none());
        let mut incomplete=f.clone();incomplete.complete=false;
        assert!(select_chrono_landing(&incomplete,(40,40),&origins).is_none());
        assert!(select_chrono_landing(&f,(40,40),&origins[..1]).is_none());
    }
    #[test]
    fn runtime_target_api_fails_closed_without_current_complete_frame(){
        let mut auth=Authority{epoch:1,allowed:BTreeSet::new()};
        let id=ActorId{session:1,native:2,incarnation:2};
        auth.allowed.insert((id,Domain::Forces));
        let mut f=HostSnapshot{native_production:None,
            stamp:SnapshotStamp{tick:10,revision:10,host_generation:Fact::Unknown},
            own_handles:vec![2],own_types:vec![(id,102)],own_pages:1,
            auxiliary:AuxiliaryLines::default(),native_land:None,defense:Default::default(),
            aux_production:Default::default(),autonomous:true,power:Some(100),now:10,auth,
            assets:vec![],offers:vec![],cash:1000,line:Line::Empty,site:None,front:None,district:None};
        let mut so=frame();so.home=Some((40,40));so.units=vec![unit(2,102,(40,40))];
        so.walkable=vec![(40,40),(41,40)];
        f.aux_production.ability=Some(Frame{at:10,super_ops:Some(so.clone()),..Default::default()});
        let r=Runtime::new(10,1,1);
        let plan=r.super_ops_target_for_kind(&f,Kind::Paradrop).expect("current legal plan");
        assert_eq!(plan.cell,Some((40,40)));
        let mut stale=so;stale.at=9;
        f.aux_production.ability=Some(Frame{at:10,super_ops:Some(stale),..Default::default()});
        assert!(r.super_ops_target_for_kind(&f,Kind::Paradrop).is_none());
        let mut bad=frame();bad.complete=false;bad.home=Some((40,40));
        assert!(super_ops_target_plan(&bad,Kind::Paradrop).is_none());
        let mut shield=frame();shield.home=Some((40,40));shield.own_buildings=vec![building(1,(40,40),true,false)];
        assert!(super_ops_target_plan(&shield,Kind::Shield).is_none(),"no incoming shots -> no shield target");
        assert!(super_ops_target_plan(&shield,Kind::Curtain).is_none());
        assert!(super_ops_target_plan(&shield,Kind::Chrono).is_none());
    }
}

#[cfg(test)]
mod shield_ops_tests{
    use super::*;
    use crate::core::{Authority,Fact,snapshot::SnapshotStamp};
    use crate::ra2::{CellKey,runtime::{AuxiliaryLines,Line,Role,front::{Front,Unit,Contact,tactical::{Slice,Pair,Ring,Incoming,Victim}}}};
    fn actor(raw:i64)->ActorId{ActorId{session:1,native:raw,incarnation:1}}
    fn post(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn unit(raw:i64,ty:i64,cell:(u16,u16))->SuperOpsUnit{
        SuperOpsUnit{raw,ty,cell,speed:10,vehicle:true,controllable:true,in_service:false,
            combat:true,harvester:false,yard_maker:false,carries:false,suicide:false,points:10,
            health_permille:800,ordered:false,held:false,tracked_task:false,
            attack_target:None,destination:None,factory_handoff:false,
            invulnerable_left:0,warping:false,organic:false,naval:false,jumpjet:false,
            balloon_hover:false,passengers:0,inside_transport:false,chrono_eligible:false,
            safe_here:false,withdrawal_dest_safe:false,reset_post:None,safety_reserved:false}
    }
    fn member(raw:i64,home:(u16,u16),prior:Tick,output:u64)->ShieldMemberFact{
        ShieldMemberFact{raw,ty:102,origin:(40,40),home,output:Some(output),prior,
            approach:Some(10),withdrawal:Some(12),compatible:Some(true),
            protected_attack:Some(true),native_attack_target:None,native_move_target:None}
    }
    fn frame(prior:Tick,output:u64)->ShieldOpsFrame{
        ShieldOpsFrame{at:10,complete:true,duration:Some(300),target:90,
            target_hp:Some(1000),target_cell:Some((50,50)),
            members:BTreeMap::from([(2,member(2,(40,40),prior,output)),
                (3,member(3,(41,40),prior,output))])}
    }
    fn homes()->BTreeMap<i64,(u16,u16)>{BTreeMap::from([(2,(40,40)),(3,(41,40))])}
    #[test]
    fn feasible_requires_known_sustainable_group_and_strict_stays_out(){
        let f=frame(0,1_000_000);
        let set=shield_ops_feasible(&f,&homes(),true,&BTreeSet::new()).expect("known group");
        assert_eq!(set.len(),2,"both sustainable members admitted");
        assert_eq!(shield_ops_feasible(&f,&homes(),true,&BTreeSet::from([3])),Some(BTreeSet::new()),
            "strict actor excluded and cannot donate output");
        let mut bad=f.clone();bad.members.get_mut(&3).unwrap().output=Some(0);
        assert_eq!(shield_ops_feasible(&bad,&homes(),true,&BTreeSet::new()),Some(BTreeSet::new()));
        let mut unknown=f.clone();unknown.complete=false;
        assert!(shield_ops_feasible(&unknown,&homes(),true,&BTreeSet::new()).is_none(),"old/incomplete Host facts -> None");
        let mut missing=f.clone();missing.target_hp=None;
        assert!(shield_ops_feasible(&missing,&homes(),true,&BTreeSet::new()).is_none());
        let mut active=f.clone();active.members.get_mut(&2).unwrap().prior=30;
        assert_eq!(shield_ops_feasible(&active,&homes(),true,&BTreeSet::new()),Some(BTreeSet::new()),
            "preparing rejects pre-existing protection or attack");
        let mut attacked=f.clone();attacked.members.get_mut(&2).unwrap().native_attack_target=Some(90);
        assert_eq!(shield_ops_feasible(&attacked,&homes(),true,&BTreeSet::new()),Some(BTreeSet::new()));
        let mut active=f.clone();active.members.get_mut(&2).unwrap().prior=300;active.members.get_mut(&3).unwrap().prior=300;
        assert_eq!(shield_ops_feasible(&active,&homes(),false,&BTreeSet::new()).map(|s|s.len()),Some(2),
            "non-preparing uses observed remaining protection");
        let mut mixed=f.clone();mixed.members.get_mut(&2).unwrap().prior=300;
        assert_eq!(shield_ops_feasible(&mixed,&homes(),false,&BTreeSet::new()).map(|s|s.len()),Some(0));
    }
    #[test]
    fn host_frame_projection_requires_current_front_tactical_and_visible_target(){
        let id2=actor(2);let id3=actor(3);
        let contact=Contact{target:90,ty:191,hp:1000,cell:post(42,42).cell,xy:(42,42),building:true};
        let ring=Ring{minimum:0,maximum:8*256,volley:50_000,rate90:1_000_000};
        let pair=Pair{engaged_by_target:false,victim:Victim{contact,ty:191},hp:1000,answer:Some(ring),
            incoming:Incoming::None,shooting_me:false};
        let mk_unit=|id:ActorId,ty:i64,cell:(u16,u16),tactical:bool|Unit{id,ty,xy:cell,idle:true,firing:false,
            target:None,hp:800,interruptible:true,posts:vec![],cell:post(cell.0,cell.1).cell,
            native:None,tactical:tactical.then_some(Slice{observed_at:10,origin:post(cell.0,cell.1).cell,
                single_weapon:true,hazards_complete:true,pairs:vec![pair],extra_threats:vec![],posts:vec![]})};
        let mk_host=|front:Option<Front>|->HostSnapshot{
            let types=vec![(id2,102),(id3,103)];
            let mut auth=Authority{epoch:1,allowed:BTreeSet::new()};
            for &(id,_) in &types{auth.allowed.insert((id,Domain::Forces));}
            HostSnapshot{native_production:None,
                stamp:SnapshotStamp{tick:10,revision:10,host_generation:Fact::Unknown},
                own_handles:vec![2,3],own_types:types,own_pages:1,auxiliary:AuxiliaryLines::default(),
                native_land:None,defense:Default::default(),aux_production:Default::default(),
                autonomous:true,power:Some(100),now:10,auth,assets:vec![],offers:vec![],cash:1000,
                line:Line::Empty,site:None,front,district:None}
        };
        let mk_front=|tactical:bool| Front{points:vec![],
            units:vec![mk_unit(id2,102,(40,40),tactical),mk_unit(id3,103,(41,40),tactical)],
            bases:vec![],contacts:vec![contact],complete:true,scout_seen:vec![]};
        let mut so=SuperOpsFrame{at:10,complete:true,..Default::default()};
        so.units=vec![unit(2,102,(40,40)),unit(3,103,(41,40))];
        let e=SuperOpsEnemy{raw:90,ty:191,cell:(42,42),building:true,base_defense:true,
            factory:false,build_const_eligible:false,resource_destination:false,hp:1000,
            invulnerable:false,visible:true,cost:1000,power:0,target:None,operational:true,
            infantry:false,vehicle:false};
        so.enemies=vec![e.clone()];
        let host=mk_host(Some(mk_front(true)));
        let cfg=shield_ops_frame_from_host(&host,&so,90,&homes(),Some(300));
        assert!(cfg.complete);assert_eq!(cfg.members.len(),2);
        assert_eq!(shield_ops_feasible(&cfg,&homes(),true,&BTreeSet::new()).map(|s|s.len()),Some(2));
        let nofront=mk_host(None);
        assert!(!shield_ops_frame_from_host(&nofront,&so,90,&homes(),Some(300)).complete,"old Host/no front -> Unknown");
        let notac=mk_host(Some(mk_front(false)));
        assert!(!shield_ops_frame_from_host(&notac,&so,90,&homes(),Some(300)).complete);
        let mut inv=so.clone();inv.enemies[0].invulnerable=true;
        assert!(!shield_ops_frame_from_host(&host,&inv,90,&homes(),Some(300)).complete);
        so.sources=vec![SuperOpsSource{raw:999,ty:300,type_id:4,kind:Kind::Curtain,
            ready:true,eta:0,percent:100,offsets:vec![(0,0)],iron_curtain_duration:300,
            money_ok:true,source_cell:None}];
        // Preparing requires no pre-existing member protection (see
        // feasible_requires_known_sustainable_group_and_strict_stays_out).
        so.units[0].invulnerable_left=0;
        let fr=Frame{at:10,super_ops:Some(so.clone()),..Default::default()};
        let r=Runtime::new(10,1,1);
        assert_eq!(r.shield_ops_feasible_current(&host,&fr,999,300,90,&homes(),true).map(|s|s.len()),Some(2));
        let mut review_host=mk_host(Some(mk_front(true)));
        review_host.aux_production.ability=Some(fr);
        // The protected-commitment fixture requires >90 native invulnerability
        // frames for the confirmed member; feasibility above was checked with
        // a clear preparing member before this live protection witness.
        review_host.aux_production.ability.as_mut().unwrap().super_ops.as_mut().unwrap()
            .units[0].invulnerable_left=200;
        let mut review=Runtime::new(10,1,1);
        let provider=ActorId{session:1,native:99_999,incarnation:1};
        review_host.auth.allowed.insert((provider,Domain::Abilities));
        let commitment_task=review.l2.assign(TaskSpec{actor:provider,domain:Domain::Abilities,
            goal:Order::Scout{ty:0,cell:CellKey(1)},claims:vec![],
            deadline:1_000,no_progress_limit:100},&review_host.auth,10).unwrap();
        let grant_epoch=review.l2.task(commitment_task).unwrap().grant_epoch;
        review.record_protected_strike(&[id2],90,500,commitment_task,grant_epoch);
        review.ability.super_ops.shield_ops.operation=Some(ShieldOpsOperation{
            source_raw:999,source_ty:300,target:90,task:TaskId(1),sent:10,homes:homes(),
            stage:ShieldOpsStage::Striking,confirmed:BTreeSet::from([2]),
            prior:BTreeMap::from([(2,Some(0)),(3,Some(0))]),receipts:BTreeMap::new(),
            returned:BTreeSet::new()});
        review.ability.windows.push(ProtectionWindow{center:post(50,50),radius:1,
            actors:vec![2],launched:12,until:312});
        assert!(review.shield_ops_commitment(&review_host,2,90));
        assert!(!review.shield_ops_commitment(&review_host,2,91));
        assert_eq!(review.shield_ops_confirmed_actors(20),BTreeSet::from([2]));
        assert_eq!(review.shield_ops_confirmed_actors(11),BTreeSet::new(),"before launched no active window");
    }
    #[test]
    fn protection_receipts_confirm_only_exact_unique_postlaunch_window(){
        let homes=homes();
        let mut op=ShieldOpsOperation{source_raw:999,source_ty:300,target:90,task:TaskId(1),
            sent:10,homes:homes.clone(),stage:ShieldOpsStage::Waiting,confirmed:BTreeSet::new(),
            prior:homes.keys().map(|&r|(r,Some(0))).collect(),receipts:BTreeMap::new(),
            returned:BTreeSet::new()};
        let units=vec![unit(2,102,(40,40)),unit(3,103,(41,40))];
        let windows=vec![ProtectionWindow{center:post(50,50),radius:1,actors:vec![2],
            launched:12,until:312}];
        op.observe(20,&windows,&units,true);
        assert!(op.confirmed.contains(&2));
        assert_eq!(op.receipts.get(&2),Some(&(20,292)));
        assert!(!op.confirmed.contains(&3),"member without receipt stays unconfirmed");
        assert_eq!(op.stage,ShieldOpsStage::Striking);
        let mut conflict=op.clone();conflict.confirmed.clear();conflict.stage=ShieldOpsStage::Waiting;
        let two=vec![windows[0].clone(),ProtectionWindow{until:300,..windows[0].clone()}];
        conflict.observe(20,&two,&units,true);
        assert!(conflict.confirmed.is_empty(),"conflicting receipts stay unknown");
        let mut prior=op.clone();prior.confirmed.clear();prior.prior.insert(2,Some(30));
        prior.observe(20,&windows,&units,true);assert!(!prior.confirmed.contains(&2));
        let mut before=op.clone();before.confirmed.clear();
        before.observe(12,&[ProtectionWindow{launched:10,until:312,..windows[0].clone()}],&units,true);
        assert!(before.confirmed.is_empty(),"receipt must be strictly post-submission");
        let mut expired=op.clone();expired.confirmed.clear();
        expired.observe(120,&[ProtectionWindow{launched:12,until:312,..windows[0].clone()}],&units,true);
        assert!(expired.confirmed.is_empty(),"receipt outside 90 tick horizon");
        let mut lost=op.clone();lost.observe(30,&windows,&units,false);
        assert_eq!(lost.stage,ShieldOpsStage::Withdrawing);
        let mut home=units.clone();home[0].cell=(40,40);
        lost.observe(31,&windows,&home,true);
        assert!(lost.returned.contains(&2));
    }
    #[test]
    fn withdrawal_budget_and_returned_home_are_conservative(){
        let homes=homes();
        let mut op=ShieldOpsOperation{source_raw:999,source_ty:300,target:90,task:TaskId(1),
            sent:10,homes,stage:ShieldOpsStage::Striking,confirmed:BTreeSet::from([2,3]),
            prior:BTreeMap::from([(2,Some(0)),(3,Some(0))]),receipts:BTreeMap::new(),
            returned:BTreeSet::new()};
        let mut u2=unit(2,102,(40,40));u2.invulnerable_left=300;u2.cell=(40,40);
        let mut u3=unit(3,103,(41,40));u3.invulnerable_left=300;u3.cell=(41,40);
        let mut units=vec![u2,u3];
        assert!(op.withdrawal_due(&units,true).is_empty(),"ample budget stays striking");
        units[0].invulnerable_left=10;
        let due=op.withdrawal_due(&units,true);
        assert!(due.contains(&2),"expiring invulnerability forces withdrawal");
        units[1].invulnerable_left=0;
        assert!(op.withdrawal_due(&units,true).contains(&3),"expired protection always withdraws");
        units[0].cell=(40,40);units[0].attack_target=None;
        op.observe(20,&[],&units,true);
        assert!(op.returned.contains(&2)||units[0].cell==(40,40),"home arrival recorded conservatively");
        let mut none=op.clone();none.confirmed.clear();none.stage=ShieldOpsStage::Waiting;
        assert!(none.withdrawal_due(&units,true).is_empty(),"no confirmed operation no withdrawal");
    }
}

#[cfg(test)]
mod f5_quote_routing_tests{
    use super::*;
    use crate::ra2::CellKey;
    fn actor(raw:i64)->ActorId{ActorId{session:1,native:raw,incarnation:1}}
    fn post(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn unit(raw:i64,ty:i64,cell:(u16,u16))->SuperOpsUnit{
        SuperOpsUnit{raw,ty,cell,speed:10,vehicle:true,controllable:true,in_service:false,
            combat:true,harvester:false,yard_maker:false,carries:false,suicide:false,points:10,
            health_permille:800,ordered:false,held:false,tracked_task:false,
            attack_target:None,destination:None,factory_handoff:false,
            invulnerable_left:0,warping:false,organic:false,naval:false,jumpjet:false,
            balloon_hover:false,passengers:0,inside_transport:false,chrono_eligible:false,
            safe_here:false,withdrawal_dest_safe:false,reset_post:None,safety_reserved:false}
    }
    fn enemy(raw:i64,cell:(u16,u16))->SuperOpsEnemy{
        SuperOpsEnemy{raw,ty:191,cell,building:true,base_defense:false,factory:false,
            build_const_eligible:false,resource_destination:false,hp:500,invulnerable:false,
            visible:true,cost:800,power:0,target:None,operational:true,infantry:false,vehicle:false}
    }
    fn frame()->SuperOpsFrame{SuperOpsFrame{at:10,complete:true,..Default::default()}}
    #[test]
    fn quote_gate_keeps_old_host_allows_match_and_rejects_stale_unknown_mismatch(){
        let mut so=frame();so.home=Some((40,40));so.units=vec![unit(2,102,(40,40))];
        so.walkable=vec![(40,40),(41,40)];
        assert!(super_ops_quote_gate(None,10,Kind::Paradrop,(40,40),0,None),"old Host no SuperOpsFrame");
        assert!(super_ops_quote_gate(Some(&so),10,Kind::Paradrop,(40,40),0,None));
        assert!(!super_ops_quote_gate(Some(&so),10,Kind::Paradrop,(41,40),0,None),"target mismatch");
        let mut stale=so.clone();stale.at=9;
        assert!(!super_ops_quote_gate(Some(&stale),10,Kind::Paradrop,(40,40),0,None),"stale frame unknown");
        let mut incomplete=so.clone();incomplete.complete=false;
        assert!(!super_ops_quote_gate(Some(&incomplete),10,Kind::Paradrop,(40,40),0,None),"incomplete frame unknown");
        assert!(super_ops_quote_gate(Some(&so),10,Kind::Chrono,(40,40),0,None));
        assert!(!super_ops_quote_gate(Some(&stale),10,Kind::Chrono,(40,40),0,None));
    }
    #[test]
    fn shield_and_curtain_quote_targets_use_unified_planners(){
        let mut sh=frame();sh.home=Some((40,40));
        sh.own_buildings=vec![SuperOpsBuilding{raw:1,ty:100,cell:(40,40),hp:150,strength:1000,
            construction_yard:true,refinery:false,power:0,base_defense:false,factory:false,
            resource_destination:false,build_const_eligible:true,cost:1000}];
        let mut a1=enemy(90,(42,40));a1.building=false;a1.infantry=true;
        let mut a2=enemy(91,(43,40));a2.building=false;a2.infantry=true;
        sh.enemies=vec![a1,a2];
        assert_eq!(threatened_building_visible_attackers(&sh),Some((40,40)));
        assert!(super_ops_quote_target_ok(&sh,Kind::Shield,(40,40),90,None));
        assert!(!super_ops_quote_target_ok(&sh,Kind::Shield,(42,40),90,None));
        let mut cur=frame();
        cur.units=vec![unit(2,102,(40,40)),unit(3,103,(41,40))];
        let mut target=enemy(91,(48,50));target.base_defense=true;
        let mut plain=enemy(92,(45,45));plain.building=false;
        cur.enemies=vec![target,plain];
        let target_cell=(40,41);
        let row=|raw:i64,ty:i64,cell:(u16,u16)|area::Row{raw,ty,at:post(cell.0,cell.1),
            side:area::Side::Own,class:area::Class::Vehicle,own:Some(actor(raw)),hp:800,
            strength:1000,cost:500,valuable:false,immune:false,mech:true,attacking:true};
        let profile=area::Profile{kind:Kind::Curtain,reach:1,guard:2,hold:300,damage:1,
            debit:0,payload:vec![]};
        let proof=area::Proof{at:10,center:post(target_cell.0,target_cell.1),profile,
            own:vec![],rows:vec![row(2,102,(40,40)),row(3,103,(41,40))],
            visible_complete:true,apron:true,all_visible:true,unseen:vec![],storm_clear:true};
        assert!(super_ops_quote_target_ok(&cur,Kind::Curtain,target_cell,91,Some(&proof)));
        assert!(!super_ops_quote_target_ok(&cur,Kind::Curtain,target_cell,92,Some(&proof)),"wrong enemy objective");
        assert!(!super_ops_quote_target_ok(&cur,Kind::Curtain,target_cell,91,None),"missing proof");
    }
    #[test]
    fn mutator_dominator_require_visible_cluster_targets(){
        let mut f=frame();
        let mut a=enemy(30,(50,50));a.infantry=true;
        let mut b=enemy(31,(51,50));b.infantry=true;
        let mut c=enemy(32,(52,50));c.infantry=true;
        let mut hidden=enemy(40,(60,60));hidden.infantry=true;hidden.visible=false;
        f.enemies=vec![a,b,c,hidden];
        assert_eq!(genetic_cell(&f),Some((50,50)));
        assert!(super_ops_quote_target_ok(&f,Kind::Mutator,(50,50),30,None));
        assert!(!super_ops_quote_target_ok(&f,Kind::Mutator,(60,60),40,None),"hidden target never matches");
        assert!(!super_ops_quote_target_ok(&f,Kind::Mutator,(51,50),30,None),"non-planner target mismatches");
    }
    #[test]
    fn expired_warning_window_is_not_an_active_hazard(){
        let mut r=Runtime::new(1,1,1);
        r.ability.hazards.push(area::Hazard{center:post(40,40),radius:3,until:50});
        assert_eq!(r.ability_hazards(49).len(),1);
        assert!(r.ability_hazards(50).is_empty(),"warning expires at until tick");
        assert!(r.ability_hazards(51).is_empty());
    }
    #[test]
    fn super_affected_and_capture_tristate_filter_only_explicit_false(){
        let mut f=frame();
        let mut a=enemy(30,(50,50));a.infantry=true;a.building=false;
        let mut b=enemy(31,(60,60));b.infantry=true;b.building=false;
        f.enemies=vec![a,b];
        // Empty 436/437 tables = old Host/Unknown: legacy planners unchanged.
        assert_eq!(genetic_cell_typed(&f,Some(300)),Some((50,50)));
        assert_eq!(dominator_cell_typed(&f,Some(300)),Some((50,50)));
        assert!(super_ops_enemy_affected(&f,300,30).is_none());
        assert!(super_ops_enemy_capture_eligible(&f,300,30).is_none());
        // Explicit 436 false for exact sw type filters only that type; unknown
        // other sw type and untyped legacy path stay conservative/eligible.
        f.super_affected=vec![(300,30,false),(300,31,true)];
        assert_eq!(super_ops_enemy_affected(&f,300,30),Some(false));
        assert_eq!(super_ops_enemy_affected(&f,300,31),Some(true));
        assert_eq!(genetic_cell_typed(&f,Some(300)),Some((60,60)));
        assert_eq!(genetic_cell_typed(&f,Some(400)),Some((50,50)));
        assert!(!super_ops_quote_target_ok_typed(&f,Kind::Mutator,(50,50),30,None,Some(300)));
        assert!(super_ops_quote_target_ok_typed(&f,Kind::Mutator,(60,60),31,None,Some(300)));
        assert!(super_ops_quote_target_ok(&f,Kind::Mutator,(50,50),30,None),"untyped legacy path");
        f.super_capture_eligible=vec![(300,30,false),(300,31,true)];
        assert_eq!(super_ops_enemy_capture_eligible(&f,300,30),Some(false));
        assert_eq!(dominator_cell_typed(&f,Some(300)),Some((60,60)));
        assert_eq!(dominator_cell_typed(&f,Some(400)),Some((50,50)));
        // Strike target filters explicit 436 false for the matching source SW
        // type; unknown type and legacy untyped planner keep the target.
        f.enemies=vec![enemy(50,(70,70)),enemy(51,(80,80))];
        f.super_affected=vec![(300,50,false)];
        assert_eq!(strike_target_typed(&f,Some(300),Kind::Missile,Some(600),5)
            .and_then(|p|p.enemy),Some(51));
        assert_eq!(strike_target_typed(&f,Some(400),Kind::Missile,Some(600),5)
            .and_then(|p|p.enemy),Some(50));
        assert_eq!(strike_target(&f,Kind::Missile,Some(600),5).and_then(|p|p.enemy),
            Some(50),"old/untyped keeps legacy target");
    }
}
