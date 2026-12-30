//! Bounded, paid vehicle depot visit plus own-building maintenance and
//! holdless asset disposal. Contact, health change and departure are observed
//! separately from command submission; no hidden dock slot, repair switch,
//! sale refund or captured-building provenance is assumed.
use super::{HostSnapshot,Order,Report,Role,Runtime,front::rotation::Post,
    specialist::Identity,mobility::distance};
use crate::{core::*,ra2::{CellKey,l0::plan_policy::BuildPlanItem as Item}};
use std::collections::{BTreeMap,BTreeSet};
use super::w15::passes;
use super::w15_runtime::{DomainCollectOptions,DomainCollectResult,DomainCommitOutcome,DomainIntent};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Quote{
    pub tick:Tick,pub patient:Identity,pub from:Post,pub hp:i64,pub strength:i64,
    pub depot:Identity,pub location:Post,pub reserve:i64,pub backup:Option<Identity>,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Observation{
    pub tick:Tick,pub patient:Identity,pub depot:Identity,pub at:Post,
    pub hp:i64,pub strength:i64,pub entering:bool,pub directed:bool,
    /// Positive current native radio/tether/queued-mission witness at both ends.
    pub service_clear:bool,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct BuildingProbe{
    pub tick:Tick,pub building:Identity,pub cell:Post,
    pub hp:i64,pub strength:i64,pub under_construction:bool,pub selling:bool,
    /// Authoritative own-building repair switch (Prop 330) when the Host can
    /// read it; None (unsupported/unreadable) never attributes an effect.
    pub repair_switch:Option<bool>,
}
/// Host-projected building repair quote. `reserve` is the same conservative
/// full-visit bound used for paid vehicle repairs; `priority` is the native
/// core-repair priority (last yard..power) and `targeted` requires a currently
/// visible enemy whose native target is this building.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct BuildingRepair{
    pub tick:Tick,pub building:Identity,pub cell:Post,
    pub hp:i64,pub strength:i64,pub reserve:i64,pub priority:Option<u8>,pub targeted:bool,
    /// Repair switch observed at quote time (Some(false) required to prove a
    /// later 0->1 transition); None falls back to Unconfirmed, never Satisfied.
    pub switch_before:Option<bool>,
    /// Exact native own_repair_quote cost (Host RepairQuoteCost, Prop 332) when
    /// the standard Host supports it; None keeps the legacy full-visit bound.
    pub quote_cost:Option<i64>,
}
impl BuildingRepair{
    pub fn valid(self,f:&HostSnapshot)->bool{
        self.tick==f.now&&f.stamp.tick==f.now&&f.own_pages>0
            &&self.hp>0&&self.strength>0&&self.hp<self.strength
            &&self.reserve>0&&self.cell.cell.0!=0
            &&self.quote_cost.is_none_or(|c|c>=0&&self.reserve>=c.max(1))
            &&f.own_types.contains(&(self.building.id,self.building.ty))
            &&f.own_handles.contains(&self.building.id.native)
            &&f.auth.permits(self.building.id,Domain::Production)
            &&f.assets.iter().any(|a|a.id==self.building.id&&a.ty==self.building.ty
                &&a.cell==self.cell.cell&&a.ready&&matches!(a.role,Role::Building(_)|Role::Yard))
    }
}
/// Host-projected cold sale candidate. Only a currently owned, ready defense
/// structure that the current house's rules cannot own is projected; runtime
/// still requires the native distance/health/threat conditions and bounds each
/// building to three attempts.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SaleQuote{
    pub tick:Tick,pub building:Identity,pub cell:Post,
    pub hp:i64,pub strength:i64,pub distance:i32,pub threatened:bool,
}
impl SaleQuote{
    pub fn valid(self,f:&HostSnapshot)->bool{
        self.tick==f.now&&f.stamp.tick==f.now&&f.own_pages>0
            &&self.hp>0&&self.strength>0&&self.hp<self.strength
            &&self.cell.cell.0!=0&&self.distance>crate::ra2::l0::policy::asset_policy::HOLDLESS_CELLS
            &&self.threatened
            &&f.own_types.contains(&(self.building.id,self.building.ty))
            &&f.own_handles.contains(&self.building.id.native)
            &&f.auth.permits(self.building.id,Domain::Production)
            &&f.assets.iter().any(|a|a.id==self.building.id&&a.ty==self.building.ty
                &&a.cell==self.cell.cell&&a.ready&&a.role==Role::Building(Item::Defense))
    }
}
/// Guest nuclear sale proposal backed by raw own-building centre-hit damage
/// and current warning/facility witnesses. Runtime rechecks guest policy. Sale
/// completion/refund still requires exact Sold/SaleRefund + dispatch + census.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct StrikeSaleQuote{
    pub tick:Tick,pub building:Identity,pub cell:Post,
    pub hp:i64,pub strength:i64,pub forecast_damage:i32,
    pub facility:crate::ra2::l0::policy::asset_policy::StrikeFacility,
}
impl StrikeSaleQuote{
    pub fn policy_valid(self, frame:&Frame)->bool{
        use crate::ra2::l0::policy::asset_policy::{StrikeSite,nuclear_sale_candidate};
        let target=StrikeSite{actor:self.building.id,cell:self.cell.xy,facility:self.facility};
        frame.strike_sites.contains(&target)
            &&nuclear_sale_candidate(target,self.hp,self.strength,self.forecast_damage,
                frame.strike_warnings.as_deref(),&frame.strike_sites)
    }
    pub fn valid(self,f:&HostSnapshot)->bool{
        self.tick==f.now&&f.stamp.tick==f.now&&f.own_pages>0
            &&self.hp>0&&self.strength>0&&self.cell.cell.0!=0
            &&f.aux_production.maintenance.as_ref().filter(|m|m.at==f.now)
                .is_some_and(|m|self.policy_valid(m))
            &&f.own_types.contains(&(self.building.id,self.building.ty))
            &&f.own_handles.contains(&self.building.id.native)
            &&f.auth.permits(self.building.id,Domain::Production)
            &&f.assets.iter().any(|a|a.id==self.building.id&&a.ty==self.building.ty
                &&a.cell==self.cell.cell&&a.ready&&matches!(a.role,Role::Building(_)|Role::Yard))
    }
}
/// Reversible miner escape Move projected by the Host from current visible
/// threats and a walkable standby post beside an owned bay. Covers ordinary
/// ResourceGatherer trucks and Enslaves= mobile slave refineries (the latter
/// require both forces and production authority for their lifecycle). It is
/// carried by the asset service only to reuse the guarded per-actor Gateway
/// attempt; the native command is Move (host.rs hook maps it to Order::move_to).
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct MinerAvoid{
    pub tick:Tick,pub miner:Identity,pub from:Post,pub post:Post,
}
impl MinerAvoid{
    pub fn valid(self,f:&HostSnapshot)->bool{
        self.tick==f.now&&f.stamp.tick==f.now&&f.own_pages>0
            &&self.from.cell.0!=0&&self.post.cell.0!=0&&self.from!=self.post
            &&(1..=64).contains(&distance(self.from,self.post))
            &&f.own_types.contains(&(self.miner.id,self.miner.ty))
            &&f.own_handles.contains(&self.miner.id.native)
            &&f.auth.permits(self.miner.id,Domain::Forces)
            &&f.assets.iter().any(|a|a.id==self.miner.id&&a.ty==self.miner.ty
                &&a.cell==self.from.cell&&match a.role{
                    Role::Truck=>true,
                    Role::SlaveMiner(_)=>f.auth.permits(self.miner.id,Domain::Production),
                    _=>false,
                })
    }
}
/// Native Enslaves= mobile-refinery lifecycle commands carried on the asset
/// service so the single guarded Gateway attempt and exact effect settlement
/// cover Move, Deploy, Undeploy and Queue/Take purchase phases.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SlaveMove{pub tick:Tick,pub miner:Identity,pub from:Post,pub post:Post}
impl SlaveMove{
    pub fn valid(self,f:&HostSnapshot)->bool{
        self.tick==f.now&&f.stamp.tick==f.now&&f.own_pages>0
            &&self.from.cell.0!=0&&self.post.cell.0!=0&&self.from!=self.post
            &&(1..=64).contains(&distance(self.from,self.post))
            &&f.own_types.contains(&(self.miner.id,self.miner.ty))
            &&f.own_handles.contains(&self.miner.id.native)
            &&f.auth.permits(self.miner.id,Domain::Forces)
            &&f.auth.permits(self.miner.id,Domain::Production)
            &&f.assets.iter().any(|a|a.id==self.miner.id&&a.ty==self.miner.ty
                &&matches!(a.role,Role::SlaveMiner(_))&&a.cell==self.from.cell)
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SlaveDeploy{pub tick:Tick,pub miner:Identity,pub into:i64,pub at:Post}
impl SlaveDeploy{
    pub fn valid(self,f:&HostSnapshot)->bool{
        self.tick==f.now&&f.stamp.tick==f.now&&f.own_pages>0
            &&self.at.cell.0!=0&&self.into>0
            &&f.own_types.contains(&(self.miner.id,self.miner.ty))
            &&f.own_handles.contains(&self.miner.id.native)
            &&f.auth.permits(self.miner.id,Domain::Forces)
            &&f.auth.permits(self.miner.id,Domain::Production)
            &&f.assets.iter().any(|a|a.id==self.miner.id&&a.ty==self.miner.ty
                &&a.role==Role::SlaveMiner(self.into)&&a.cell==self.at.cell)
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SlaveUndeploy{pub tick:Tick,pub building:Identity,pub mobile_ty:i64,pub cell:Post}
impl SlaveUndeploy{
    pub fn valid(self,f:&HostSnapshot)->bool{
        self.tick==f.now&&f.stamp.tick==f.now&&f.own_pages>0
            &&self.cell.cell.0!=0&&self.mobile_ty>0
            &&f.own_types.contains(&(self.building.id,self.building.ty))
            &&f.own_handles.contains(&self.building.id.native)
            &&f.auth.permits(self.building.id,Domain::Production)
            &&f.assets.iter().any(|a|a.id==self.building.id&&a.ty==self.building.ty
                &&a.cell==self.cell.cell&&a.ready&&a.role==Role::Building(Item::Refinery))
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SlaveBuy{
    pub tick:Tick,pub producer:Identity,pub cell:Post,
    pub ty:i64,pub into:i64,pub cost:i64,pub take:bool,
}
impl SlaveBuy{
    pub fn valid(self,f:&HostSnapshot)->bool{
        self.tick==f.now&&f.stamp.tick==f.now&&f.own_pages>0
            &&self.cell.cell.0!=0&&self.ty>0&&self.into>0&&self.cost>0
            &&f.own_types.contains(&(self.producer.id,self.producer.ty))
            &&f.own_handles.contains(&self.producer.id.native)
            &&f.auth.permits(self.producer.id,Domain::Production)
            &&f.assets.iter().any(|a|a.id==self.producer.id&&a.ty==self.producer.ty
                &&a.cell==self.cell.cell&&a.ready&&a.role==Role::Building(Item::Weapons))
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum AssetOrder{
    RepairBuilding(BuildingRepair),
    SellBuilding(SaleQuote),
    AvoidMiner(MinerAvoid),
    SlaveMove(SlaveMove),
    SlaveDeploy(SlaveDeploy),
    SlaveUndeploy(SlaveUndeploy),
    SlaveBuy(SlaveBuy),
}
impl AssetOrder{
    pub fn actor(self)->Identity{
        match self{
            Self::RepairBuilding(q)=>q.building,Self::SellBuilding(q)=>q.building,
            Self::AvoidMiner(q)=>q.miner,Self::SlaveMove(q)=>q.miner,
            Self::SlaveDeploy(q)=>q.miner,Self::SlaveUndeploy(q)=>q.building,
            Self::SlaveBuy(q)=>q.producer,
        }
    }
    pub fn reserve(self)->i64{
        match self{
            Self::RepairBuilding(q)=>q.reserve,
            Self::SlaveBuy(q) if !q.take=>q.cost,
            _=>0,
        }
    }
    pub fn tick(self)->Tick{
        match self{
            Self::RepairBuilding(q)=>q.tick,Self::SellBuilding(q)=>q.tick,
            Self::AvoidMiner(q)=>q.tick,Self::SlaveMove(q)=>q.tick,
            Self::SlaveDeploy(q)=>q.tick,Self::SlaveUndeploy(q)=>q.tick,
            Self::SlaveBuy(q)=>q.tick,
        }
    }
    /// Unique per-building scope using the negative raw handle. Native handles
    /// are positive, so this never collides with an actor's infantry pose
    /// scope, while a timed-out toggle still blocks only that same building.
    pub(super) fn scope(self)->CommandScope{
        CommandScope::InfantryPose(self.actor().id.native.checked_neg().unwrap_or(0))
    }
}
#[derive(Clone,Debug,Default)]
pub struct Frame{
    pub at:Tick,pub quote:Option<Quote>,pub observation:Option<Observation>,
    pub probes:Vec<BuildingProbe>,pub repairs:Vec<BuildingRepair>,pub sales:Vec<SaleQuote>,
    /// Guest nuclear sale proposals; raw public evidence is independently
    /// rechecked by policy_valid and port admission.
    pub strike_sales:Vec<StrikeSaleQuote>,
    pub strike_warnings:Option<Vec<crate::ra2::l0::policy::asset_policy::StrikeWarning>>,
    pub strike_sites:Vec<crate::ra2::l0::policy::asset_policy::StrikeSite>,
}
#[derive(Clone)]
pub(super) struct AssetPending{pub order:AssetOrder,task:TaskId,sent:Tick,pub detached:bool,
    pub switch_before:Option<bool>,pub before:BTreeSet<i64>}
/// Conservative outcome history for asset attempts whose native effect cannot
/// be attributed from current legal facts (sale refund/owner-change witness is
/// not yet exposed; repair needs dispatch+switch+hp evidence).
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum AssetOutcome{
    UnconfirmedSale{at:Tick,actor:ActorId},
    UnconfirmedRepair{at:Tick,actor:ActorId},
    UnconfirmedSlaveDeploy{at:Tick,actor:ActorId},
    UnconfirmedSlaveUndeploy{at:Tick,actor:ActorId},
    UnconfirmedSlaveBuy{at:Tick,actor:ActorId},
}
/// Exact own-seat native sale fact (SDK Sold/SaleRefund decode, same refund at
/// the same site). Sold and SaleRefund are the same fact, never two credits.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SaleEvidence{
    pub at:Tick,pub raw:i64,pub ty:i64,pub refund:i64,pub unit:bool,
}
/// Exact own-seat RepairToggled(1068) fact from a real native ToggleRepair
/// flip. Used for F4 attribution without inferring from hp changes.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct RepairToggleFact{
    pub at:Tick,pub raw:i64,pub ty:i64,pub on:bool,pub previous:bool,
}
/// Same-house asset obligations survive Runtime suspension with the production
/// ledger. A timed-out/unknown toggle is never re-asked for that raw handle;
/// refusal or an observed health rise releases the next bounded attempt.
#[derive(Default)]
pub(super) struct AssetState{
    whole:BTreeSet<(ActorId,i64)>,
    repairing:BTreeMap<ActorId,Tick>,
    healing:BTreeMap<ActorId,Tick>,
    attempts:BTreeMap<ActorId,u32>,
    retry:BTreeMap<ActorId,Tick>,
    pub(super) pending:Option<AssetPending>,
    sale_at:Tick,
    last_hp:BTreeMap<ActorId,(i64,Tick)>,
    outcomes:Vec<AssetOutcome>,
    sales:Vec<SaleEvidence>,
    repair_toggles:Vec<RepairToggleFact>,
    repair_toggle_feed_seen:bool,
    slave:crate::ra2::l0::mining::SlaveBook,
    slave_ready:Option<SlaveBuy>,
    slave_ready_since:Tick,
    slave_buy_retry:Tick,
    /// Conservative SlaveMiner fleet delivery quantity: distinct current
    /// producer holders for in-flight purchases and distinct delivered fleet
    /// actors; a lost holder releases capacity without consuming quantity.
    slave_delivery:crate::ra2::l0::policy::delivery_policy::DeliveryProgress,
    slave_delivery_target:usize,
}
impl AssetState{
    pub(super) fn reserved(&self)->i64{self.pending.as_ref().map_or(0,|p|p.order.reserve())}
    fn sync_slave_delivery(&mut self,target:usize,live:&BTreeSet<u64>){
        if self.slave_delivery_target!=target{
            self.slave_delivery=crate::ra2::l0::policy::delivery_policy::DeliveryProgress::new(target);
            self.slave_delivery_target=target;
            for &id in live {
                if self.slave_delivery.observe_holder(id){self.slave_delivery.observe_delivery(id);}
            }
        }
    }
    fn slave_delivery_holder(&mut self,producer:u64)->bool{self.slave_delivery.observe_holder(producer)}
    fn slave_delivery_lost(&mut self,producer:u64){self.slave_delivery.lose_holder(producer);}
    fn slave_delivery_done(&mut self,producer:u64)->bool{self.slave_delivery.observe_delivery(producer)}
    pub(super) fn slave_delivery_counts(&self)->(usize,usize){
        (self.slave_delivery.remaining(),self.slave_delivery.delivered())
    }
    fn record_outcome(&mut self,o:AssetOutcome){
        if self.outcomes.len()>=16{self.outcomes.remove(0);}
        self.outcomes.push(o);
    }
    pub(super) fn record_sale(&mut self,at:Tick,raw:i64,ty:i64,refund:i64,unit:bool)->bool{
        if at==0||raw<=0||ty<=0||refund<0{return false;}
        // Sold and SaleRefund decode to the same site/payload/refund; keep one
        // fact (earliest tick) rather than double-crediting or duplicating.
        if let Some(old)=self.sales.iter_mut().find(|e|e.raw==raw&&e.ty==ty&&e.refund==refund&&e.unit==unit){
            if at<old.at{old.at=at;}
            return true;
        }
        if self.sales.len()>=32{self.sales.remove(0);}
        self.sales.push(SaleEvidence{at,raw,ty,refund,unit});
        true
    }
    pub(super) fn record_repair_toggle(&mut self,at:Tick,raw:i64,ty:i64,on:bool,previous:bool)->bool{
        if at==0||raw<=0||ty<=0||on==previous{return false;}
        self.repair_toggle_feed_seen=true;
        if let Some(old)=self.repair_toggles.iter_mut().find(|e|e.raw==raw&&e.ty==ty&&e.at==at&&e.on==on&&e.previous==previous){
            let _=old;
            return true;
        }
        if self.repair_toggles.len()>=32{self.repair_toggles.remove(0);}
        self.repair_toggles.push(RepairToggleFact{at,raw,ty,on,previous});
        true
    }
    fn matching_repair_toggle(&self,raw:i64,ty:i64,sent:Tick,not_before:Tick,now:Tick)
        ->Option<RepairToggleFact>{
        self.repair_toggles.iter().copied().filter(|e|e.raw==raw&&e.ty==ty&&e.on&&!e.previous
            &&e.at>sent&&e.at>=not_before&&e.at<=now).min_by_key(|e|(e.at,e.raw))
    }
    fn matching_sale(&self,raw:i64,ty:i64,sent:Tick,now:Tick)->Option<SaleEvidence>{
        self.sales.iter().copied().filter(|e|!e.unit&&e.raw==raw&&e.ty==ty
            &&e.refund>=0&&e.at>sent&&e.at<=now)
            .min_by_key(|e|(e.at,e.raw))
    }
    fn observe_probes(&mut self,now:Tick,probes:&[BuildingProbe]){
        for p in probes{
            if p.strength<=0||p.hp<=0||p.hp>p.strength{continue;}
            if p.hp>=p.strength&&!p.under_construction&&!p.selling{
                self.whole.insert((p.building.id,p.building.ty));
                self.repairing.remove(&p.building.id);
                self.healing.remove(&p.building.id);
            }
            if let Some(&(prev,at))=self.last_hp.get(&p.building.id)
                && now>at&&p.hp>prev&&!p.under_construction&&!p.selling
            {
                self.healing.insert(p.building.id,now.saturating_add(240));
            }
            self.last_hp.insert(p.building.id,(p.hp,now));
        }
    }
}
/// Host-projected slave facts for the current frame (never stale frames).
fn slave_frame(f:&HostSnapshot)->Option<&super::economy_ops::SlaveFrame>{
    f.aux_production.economy.as_ref().filter(|e|e.at==f.now).and_then(|e|e.slave.as_ref())
}
/// Recall/retreat recipient: nearest Host-projected safe standby post for
/// this mobile type, never the unit's current cell. Standby posts are built
/// by Host from visible threats/walkable cells beside owned bays.
/// W10-3 StructureRisk consumption: a current Host ground_ops frame that
/// places this exact own building under a visible projectile's known/partial/
/// unknown coverage blocks new repair/sale spending. Absent/stale frame or no
/// risk record leaves the existing gates unchanged; this is NOT a superweapon
/// strike forecast (native sell_doomed_strike_building still needs Host
/// public strike warnings and guest sale policy, tracked in HOOK H13).
fn structure_risked(f:&HostSnapshot,id:ActorId,ty:i64)->bool{
    f.aux_production.ground_ops.as_ref().filter(|g|g.at==f.now)
        .is_some_and(|g|g.structures.iter().any(|s|s.id==id&&s.ty==ty
            &&(s.covered||s.partial||s.unknown)))
}
fn actor_key(native:i64)->u64{u64::try_from(native).unwrap_or(0)}
fn slave_standby(frame:&super::economy_ops::Frame,ty:i64,at:CellKey,xy:(u16,u16))->Option<Post>{
    frame.standby.iter()
        .filter(|p|p.ty==ty&&p.cell.0!=at.0&&(p.xy.0,p.xy.1)!=xy)
        .min_by_key(|p|(xy.0.abs_diff(p.xy.0).max(xy.1.abs_diff(p.xy.1)),p.cell.0))
        .map(|p|Post{cell:p.cell,xy:p.xy})
}
/// Upper estimate for a full-health-length visit. Native stock uses integer
/// Strength/RepairStep and charges at least 1; Phobos may use fractional
/// steps. Round up with a 1-credit margin for native float truncation.
/// Ongoing new damage can exceed this bound; new orders avoid observed threats.
pub fn repair_reserve(strength:i64,price:i64,step:i64,percent_bp:i64)->Option<i64>{
    if strength<=0||price<=0||step<=0||step>strength||!(1..=10000).contains(&percent_bp){return None;}
    let denominator=(strength/step).checked_mul(10000)?;
    let charge=price.checked_mul(percent_bp)?.checked_add(denominator-1)?.checked_div(denominator)?.checked_add(1)?;
    let visits=strength.checked_add(step-1)?.checked_div(step)?;
    charge.checked_mul(visits)
}
impl Quote{
    pub fn valid(self,f:&HostSnapshot)->bool{
        self.tick==f.now&&f.stamp.tick==f.now&&f.own_pages>0
            &&self.hp>0&&self.strength>0&&self.hp.saturating_mul(5)<=self.strength.saturating_mul(3)
            &&self.reserve>0&&self.from.cell.0!=0&&self.location.cell.0!=0
            &&self.patient.id!=self.depot.id&&(1..=6).contains(&distance(self.from,self.location))
            &&f.own_types.contains(&(self.patient.id,self.patient.ty))&&f.own_handles.contains(&self.patient.id.native)
            &&f.own_types.contains(&(self.depot.id,self.depot.ty))&&f.own_handles.contains(&self.depot.id.native)
            &&f.auth.permits(self.patient.id,Domain::Forces)&&f.auth.permits(self.depot.id,Domain::Production)
            &&(!f.assets.iter().any(|a|a.id==self.patient.id&&a.role==Role::Truck)
                ||self.backup.is_some_and(|b|b.id!=self.patient.id&&f.assets.iter().any(|a|a.id==b.id&&a.ty==b.ty&&a.role==Role::Truck)))
            &&f.assets.iter().any(|a|a.id==self.depot.id&&a.ty==self.depot.ty&&a.role==Role::Building(Item::Repair)
                &&a.cell==self.location.cell&&a.ready)
            &&f.aux_production.theater.as_ref().is_some_and(|t|t.at==f.now&&t.contacts_complete&&t.contacts.iter()
                .all(|c|distance(c.at,self.location)>18&&distance(c.at,self.from)>18))
    }
}
#[derive(Clone,Copy)]
pub(super) struct Pending{
    pub q:Quote,task:TaskId,sent:Tick,contact:bool,healed_near:Option<Post>,pub detached:bool,
}
#[derive(Clone,Copy,Debug)]
enum AssetAfter{
    None,StrikeSale{building:ActorId},RepairBuilding{building:ActorId},ColdSale{building:ActorId},
    SlaveReady{actor:u64},SlaveBuy{actor:u64},SlaveMove{actor:u64},SlaveDeploy{actor:u64},
    SlaveUndeploy,SlaveStandDown,
}
struct VehicleRepairIntent{q:Quote,sent:Tick}
impl DomainIntent for VehicleRepairIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,_f:&HostSnapshot,outcome:&DomainCommitOutcome){
        if let DomainCommitOutcome::Submitted{task,..}=outcome{
            rt.recovered.repair=Some(Pending{q:self.q,task:*task,sent:self.sent,
                contact:false,healed_near:None,detached:false});
        }
    }
}
struct AssetIntent{order:AssetOrder,sent:Tick,before:BTreeSet<i64>,
    switch_before:Option<bool>,after:AssetAfter}
impl DomainIntent for AssetIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                rt.recovered.assets.pending=Some(AssetPending{order:self.order,task:*task,
                    sent:self.sent,detached:false,switch_before:self.switch_before,
                    before:self.before.clone()});
                match self.after{
                    AssetAfter::StrikeSale{building}|AssetAfter::ColdSale{building}=>{
                        let gap=if matches!(self.after,AssetAfter::StrikeSale{..}){30}
                            else{crate::ra2::l0::policy::asset_policy::SALE_GAP_FRAMES};
                        rt.recovered.assets.sale_at=f.now.saturating_add(gap);
                        *rt.recovered.assets.attempts.entry(building).or_default()+=1;
                    }
                    AssetAfter::RepairBuilding{building}=>{
                        rt.recovered.assets.repairing.insert(building,
                            f.now.saturating_add(crate::ra2::l0::policy::asset_policy::REPAIR_REARM_FRAMES));
                    }
                    AssetAfter::SlaveReady{actor}|AssetAfter::SlaveBuy{actor}=>{
                        rt.recovered.assets.slave_delivery_holder(actor);
                    }
                    AssetAfter::SlaveUndeploy=>{rt.recovered.assets.slave.note_pack(f.now);}
                    _=>{}
                }
            }
            _=>match self.after{
                AssetAfter::StrikeSale{building}|AssetAfter::ColdSale{building}
                    |AssetAfter::RepairBuilding{building}=>{
                    rt.recovered.assets.retry.insert(building,f.now.saturating_add(120));
                }
                AssetAfter::SlaveReady{..}=>{rt.recovered.assets.slave_buy_retry=f.now.saturating_add(120);}
                AssetAfter::SlaveBuy{..}=>{rt.recovered.assets.slave_buy_retry=f.now.saturating_add(240);}
                AssetAfter::SlaveMove{actor}|AssetAfter::SlaveDeploy{actor}=>{
                    rt.recovered.assets.slave.forget(actor);
                }
                _=>{}
            },
        }
    }
}
/// DR-12H-08: bounded vehicle-repair service attempt lifetime (same bound
/// as the submitted L2 task deadline). Timeout retires only the execution
/// scope and preserves the quoted reserve as an unresolved obligation.
pub const VEHICLE_REPAIR_TIMEOUT_FRAMES:u64=3600;
impl Runtime{
    pub fn asset_outcomes(&self)->&[AssetOutcome]{&self.recovered.assets.outcomes}
    /// Exact own-seat Sold/SaleRefund fact forwarded by the adapter. Records
    /// evidence only; attribution still requires the exact pending attempt,
    /// applied dispatch and a complete later census showing the building gone.
    pub fn sale_event(&mut self,at:Tick,raw:i64,ty:i64,refund:i64,unit:bool)->bool{
        self.recovered.assets.record_sale(at,raw,ty,refund,unit)
            || self.detached.iter_mut().any(|s| s.sale_event(at,raw,ty,refund,unit))
    }
    pub fn repair_toggled(&mut self,at:Tick,raw:i64,ty:i64,on:bool,previous:bool)->bool{
        self.recovered.assets.record_repair_toggle(at,raw,ty,on,previous)
            || self.detached.iter_mut().any(|s| s.repair_toggled(at,raw,ty,on,previous))
    }
    pub fn repair_interest(&self)->Option<Quote>{self.recovered.repair.map(|p|p.q)}
    /// After suspension the old task token is evidence only. A later matching
    /// raw/type scene may settle a previously witnessed service, not regrant.
    pub(super) fn observe_repair(&mut self,f:&HostSnapshot)->bool{
        let asset=self.observe_assets(f);
        let vehicle=self.observe_vehicle_repair(f);
        asset||vehicle
    }
    fn observe_vehicle_repair(&mut self,f:&HostSnapshot)->bool{
        let Some(mut p)=self.recovered.repair else{return false;};
        let q=p.q;let scope=CommandScope::VehicleRepair;
        // DR-12H-08: complete current census + authority loss or bounded
        // timeout retires only this execution scope. The historical attempt/
        // ticket remains archived as TimedOutUnknown; the quoted reserve is
        // preserved as a real unresolved obligation (not silently dropped),
        // and late observations/refusals cannot revive the retired task.
        let complete=f.stamp.tick==f.now&&f.own_pages>0&&f.now>p.sent;
        let own_patient=f.own_types.contains(&(q.patient.id,q.patient.ty))
            &&f.own_handles.contains(&q.patient.id.native);
        let own_depot=f.own_types.contains(&(q.depot.id,q.depot.ty))
            &&f.own_handles.contains(&q.depot.id.native);
        let permitted=own_patient&&own_depot
            &&f.auth.permits(q.patient.id,Domain::Forces)
            &&f.auth.permits(q.depot.id,Domain::Production);
        let timed_out=f.now.saturating_sub(p.sent)>=VEHICLE_REPAIR_TIMEOUT_FRAMES;
        if complete&&(!permitted||timed_out){
            self.gateway.retire_timeout(scope);
            self.recovered.archive_operation_reserve(q.reserve);
            self.recovered.repair=None;
            if f.now>p.sent{
                self.recovered.assets.record_outcome(AssetOutcome::UnconfirmedRepair{at:f.now,actor:q.patient.id});
            }
            if !p.detached{self.l2.cancel(p.task);}
            return true;
        }
        let Some(o)=f.aux_production.maintenance.as_ref().filter(|m|m.at==f.now).and_then(|m|m.observation)else{return false;};
        let order=Order::RepairVehicle{q};
        if !f.complete_after(p.sent)||o.tick!=f.now||o.patient.id.native!=q.patient.id.native||o.patient.ty!=q.patient.ty
            ||o.depot.id.native!=q.depot.id.native||o.depot.ty!=q.depot.ty||o.strength!=q.strength
            ||!f.own_types.contains(&(o.patient.id,o.patient.ty))||!f.own_types.contains(&(o.depot.id,o.depot.ty))
            ||!f.own_handles.contains(&o.patient.id.native)||!f.own_handles.contains(&o.depot.id.native)
            ||o.patient.id.session!=self.session||o.depot.id.session!=self.session
            ||(!p.detached&&(o.patient!=q.patient||o.depot!=q.depot))
            ||o.hp<=0||o.hp>o.strength{return false;}
        let Some((revision,owner))=self.gateway.pending_attempt(scope)
            .filter(|a|a.task==p.task&&a.action==order&&a.tick==p.sent)
            .and_then(|a|self.gateway.pending_actor(scope).map(|owner|(a.revision,owner)))else{return false;};
        // Exact single-receiver refusal plus positive cleared service links
        // retires an untouched obligation, including after same-house rearm.
        // Current raw/type witnesses after rearm are NOT renewed authority.
        // A missing observation, prior contact or uncertain receipt retains debt.
        if !p.contact && p.healed_near.is_none()
            && o.service_clear && !o.entering && !o.directed
            && self.gateway.settle_refused_checked(scope,p.task,revision,owner,&order,f.now) {
            self.recovered.repair=None;
            if !p.detached{self.l2.cancel(p.task);}
            return true;
        }
        let near=distance(o.at,q.location)<=3;
        // New contact can only be learned on the original continuous
        // identity. A retired obligation can use positive pre-rearm witness.
        if !p.detached&&o.patient==q.patient&&o.depot==q.depot&&near&&(o.entering||o.directed){p.contact=true;}
        if p.contact&&near&&o.hp>q.hp&&(o.entering||o.directed||p.healed_near.is_none()){p.healed_near=Some(o.at);}
        self.recovered.repair=Some(p);
        if !p.contact||p.healed_near.is_none_or(|at|at.cell==o.at.cell)
            ||o.hp!=o.strength||o.entering||o.directed
            ||(f.native_production.is_some()&&!o.service_clear){return false;}
        if !self.gateway.effect_checked_observed(scope,p.task,revision,owner,&order,f.now,f.now){return false;}
        self.recovered.repair=None;
        if !p.detached&&q.patient.id.session==self.session{
            self.l2.observe(p.task,Evidence::Satisfied,f.now);
            self.l2.cancel(p.task);
        }
        true
    }
    pub(super) fn start_repair(&mut self,f:&HostSnapshot,sink:&mut impl CommandSink<Order>)->Report{
        if !f.autonomous{return Report::Waiting;}
        let vehicle=self.start_vehicle_repair(f,sink);
        if vehicle==Report::Submitted{return vehicle;}
        let asset=self.start_asset(f,sink);
        if asset==Report::Submitted{asset}else{vehicle}
    }
    fn start_vehicle_repair(&mut self,f:&HostSnapshot,sink:&mut impl CommandSink<Order>)->Report{
        if self.recovered.repair.is_some()||self.gateway.pending(CommandScope::VehicleRepair)
            ||self.spending_quarantined(f)||self.strategy.recovery_spending(){return Report::Waiting;}
        let Some(q)=f.aux_production.maintenance.as_ref().filter(|m|m.at==f.now).and_then(|m|m.quote)else{return Report::Waiting;};
        let Some(floor)=f.district.as_ref().and_then(|d|d.roster.as_ref()).and_then(|r|r.reserve)else{return Report::Waiting;};
        let free=f.cash.saturating_sub(super::production::committed_with_native(self.spending_commitment(f),f)).saturating_sub(self.yard_hold).saturating_sub(floor).saturating_sub(self.cash_cushion(f));
        if !q.valid(f)||free<q.reserve.saturating_add(1000)||self.specialist_blocked().contains(&q.patient.id.native){return Report::Waiting;}
        let order=Order::RepairVehicle{q};
        let spec=TaskSpec{actor:q.patient.id,domain:Domain::Forces,goal:order,
            claims:vec![Resource::Shared("house.repair_depot".into())],
            deadline:f.now.saturating_add(3600),no_progress_limit:3600};
        let mut opts=DomainCollectOptions::default();opts.provisional_budget=q.reserve;
        let _=self.w15_collect_new_task(f,passes::REPAIR,spec,&BTreeSet::new(),opts,
            Box::new(VehicleRepairIntent{q,sent:f.now}));
        let _=sink;Report::Waiting
    }
    /// Exact settlement of the single pending asset order against the retained
    /// Gateway attempt. Refusal, effect, authority loss and bounded timeout
    /// are distinct; an unproven toggle never retries the same raw handle.
    fn observe_assets(&mut self,f:&HostSnapshot)->bool{
        let frame=f.aux_production.maintenance.as_ref().filter(|m|m.at==f.now);
        if let Some(m)=frame{
            let live:BTreeSet<(ActorId,i64)>=f.own_types.iter().copied().collect();
            self.recovered.assets.whole.retain(|k|live.contains(k));
            self.recovered.assets.last_hp.retain(|id,_|live.iter().any(|(a,_)|a==id));
            self.recovered.assets.attempts.retain(|id,_|live.iter().any(|(a,_)|a==id));
            self.recovered.assets.observe_probes(f.now,&m.probes);
        }
        let Some(p)=self.recovered.assets.pending.clone() else{return false;};
        let actor=p.order.actor();
        let order=Order::Asset{a:p.order};
        let scope=p.order.scope();
        let Some((attempt_task,attempt_action,attempt_tick,revision,owner,dispatch))=
            self.gateway.pending_attempt(scope).and_then(|a|
                self.gateway.pending_actor(scope).map(|owner|
                    (a.task,a.action,a.tick,a.revision,owner,a.dispatch)))else{
            let reserve=p.order.reserve();
            if reserve>0{self.recovered.archive_operation_reserve(reserve);}
            self.recovered.assets.pending=None;
            if !p.detached{self.l2.cancel(p.task);}
            return false;
        };
        if attempt_task!=p.task||attempt_action!=order||attempt_tick!=p.sent{return false;}
        if dispatch.is_some_and(|r|r.fully_refused()&&r.requested==1&&f.now>=r.tick)
            &&self.gateway.settle_refused_checked(scope,p.task,revision,owner,&order,f.now)
        {
            self.recovered.assets.pending=None;
            if !p.detached{self.l2.cancel(p.task);}
            match p.order{
                AssetOrder::RepairBuilding(q)=>{self.recovered.assets.repairing.insert(q.building.id,f.now.saturating_add(120));}
                AssetOrder::SellBuilding(q)=>{self.recovered.assets.retry.insert(q.building.id,f.now.saturating_add(120));}
                AssetOrder::AvoidMiner(_)=>{}
                AssetOrder::SlaveBuy(q)=>{
                    self.recovered.assets.slave_buy_retry=f.now.saturating_add(600);
                    self.recovered.assets.slave_ready=None;
                    let _=q;
                }
                AssetOrder::SlaveMove(_)|AssetOrder::SlaveDeploy(_)|AssetOrder::SlaveUndeploy(_)=>{}
            }
            return true;
        }
        let alive=f.own_types.contains(&(actor.id,actor.ty))&&f.own_handles.contains(&actor.id.native);
        let domain=match p.order{
            AssetOrder::AvoidMiner(_)|AssetOrder::SlaveMove(_)|AssetOrder::SlaveDeploy(_)=>Domain::Forces,
            _=>Domain::Production,
        };
        let permitted=f.now>p.sent&&alive&&f.auth.permits(actor.id,domain);
        match p.order{
            AssetOrder::SellBuilding(q)=>{
                let fact=self.recovered.assets.matching_sale(q.building.id.native,
                    q.building.ty,p.sent,f.now);
                let dispatch_applied=dispatch.is_some_and(|r|r.requested==1
                    &&r.fully_applied()&&r.tick<=f.now);
                if !alive&&f.complete_after(p.sent){
                    // F2 positive path: exact Sold/SaleRefund fact for this
                    // building/type with positive refund strictly after this
                    // attempt + our dispatch fully applied + complete census
                    // showing the building gone. Destruction/capture/player
                    // sale without our applied command never reaches this.
                    if fact.is_some()&&dispatch_applied
                        &&self.gateway.effect_checked_observed(scope,p.task,revision,owner,&order,f.now,f.now)
                    {
                        self.recovered.assets.pending=None;
                        if !p.detached{
                            self.l2.observe(p.task,Evidence::Satisfied,f.now);
                            self.l2.cancel(p.task);
                        }
                        return true;
                    }
                    if dispatch.is_some_and(|r|r.requested==1&&r.tick<=f.now
                            &&(r.fully_applied()||r.fully_refused()))
                        &&self.gateway.settle_lost_checked(scope,p.task,revision,owner,&order,f.now)
                    { } else { self.gateway.retire_timeout(scope); }
                    let reserve=p.order.reserve();
                    if reserve>0{self.recovered.archive_operation_reserve(reserve);}
                    self.recovered.assets.pending=None;
                    self.recovered.assets.record_outcome(AssetOutcome::UnconfirmedSale{at:f.now,actor:actor.id});
                    if !p.detached{self.l2.cancel(p.task);}
                    return true;
                }
                if !permitted||f.now.saturating_sub(p.sent)>=300{
                    let lost = !alive&&dispatch.is_some_and(|r|r.requested==1&&r.tick<=f.now
                            &&(r.fully_applied()||r.fully_refused()))
                        &&self.gateway.settle_lost_checked(scope,p.task,revision,owner,&order,f.now);
                    if !lost { self.gateway.retire_timeout(scope); }
                    let reserve=p.order.reserve();
                    if reserve>0{self.recovered.archive_operation_reserve(reserve);}
                    self.recovered.assets.pending=None;
                    // F2: timeout, permission loss and incomplete/lost-objective
                    // branches consistently report an unknown sale outcome.
                    if f.now > p.sent {
                        self.recovered.assets.record_outcome(AssetOutcome::UnconfirmedSale{at:f.now,actor:actor.id});
                    }
                    if !p.detached{self.l2.cancel(p.task);}
                    return true;
                }
            }
            AssetOrder::AvoidMiner(_)=>{}
            AssetOrder::RepairBuilding(q)=>{
                let probe=frame.and_then(|m|m.probes.iter().find(|r|r.building==q.building&&r.cell==q.cell));
                let improved=probe.is_some_and(|r|r.hp>q.hp);
                let switch_now=probe.and_then(|r|r.repair_switch);
                // F4: require attributable evidence: dispatch fully applied for
                // this exact attempt + own-building repair switch 0 -> 1 since
                // the quote + observed hp rise. An arbitrary hp rise (other
                // healing/player action) is never treated as this command's
                // effect; it stays pending and retires as UnconfirmedRepair.
                let switched_on=p.switch_before==Some(false)&&switch_now==Some(true);
                // F4: exact command-caused toggle witness must not predate this
                // attempt's dispatch receipt; auto-repair events without an
                // issuer remain a residual ambiguity tracked in HOOK H18.
                let exact_toggle=dispatch.and_then(|r|self.recovered.assets
                    .matching_repair_toggle(q.building.id.native,q.building.ty,p.sent,r.tick,f.now));
                let toggle_proof=if self.recovered.assets.repair_toggle_feed_seen{
                    exact_toggle.is_some()
                }else{
                    switched_on
                };
                let dispatch_applied=dispatch.is_some_and(|r|r.requested==1&&r.fully_applied()&&r.tick<=f.now);
                if improved&&toggle_proof&&dispatch_applied
                    &&self.gateway.effect_checked_observed(scope,p.task,revision,owner,&order,f.now,f.now)
                {
                    self.recovered.assets.pending=None;
                    self.recovered.assets.healing.insert(q.building.id,f.now.saturating_add(240));
                    if !p.detached{
                        self.l2.observe(p.task,Evidence::Satisfied,f.now);
                        self.l2.cancel(p.task);
                    }
                    return true;
                }
                if !permitted||f.now.saturating_sub(p.sent)>=600{
                    let observed=improved||switch_now==Some(true);
                    if !alive&&dispatch.is_some_and(|r|r.requested==1&&r.tick<=f.now
                            &&(r.fully_applied()||r.fully_refused()))
                        &&self.gateway.settle_lost_checked(scope,p.task,revision,owner,&order,f.now)
                    { } else { self.gateway.retire_timeout(scope); }
                    let reserve=p.order.reserve();
                    if reserve>0{self.recovered.archive_operation_reserve(reserve);}
                    self.recovered.assets.pending=None;
                    if observed||!alive{
                        self.recovered.assets.record_outcome(AssetOutcome::UnconfirmedRepair{at:f.now,actor:actor.id});
                    }
                    if !p.detached{self.l2.cancel(p.task);}
                    return true;
                }
            }
            AssetOrder::SlaveMove(q)=>{
                let sf=slave_frame(f);
                let sample=sf.and_then(|sl|sl.mobiles.iter().find(|m|m.id==q.miner.id&&m.ty==q.miner.ty));
                let arrived=f.now>p.sent&&sample.is_some_and(|m|m.at==q.post.cell
                    ||m.xy==q.post.xy);
                if arrived&&self.gateway.effect_checked_observed(scope,p.task,revision,owner,&order,f.now,f.now){
                    self.recovered.assets.pending=None;
                    if !p.detached{
                        self.l2.observe(p.task,Evidence::Satisfied,f.now);
                        self.l2.cancel(p.task);
                    }
                    return true;
                }
                if !permitted||f.now.saturating_sub(p.sent)>=crate::ra2::l0::mining::MINER_ESCAPE_FRAMES{
                    self.gateway.retire_timeout(scope);
                    let reserve=p.order.reserve();
                    if reserve>0{self.recovered.archive_operation_reserve(reserve);}
                    self.recovered.assets.pending=None;
                    if !p.detached{self.l2.cancel(p.task);}
                    return true;
                }
            }
            AssetOrder::SlaveDeploy(q)=>{
                let sf=slave_frame(f);
                let target=sf.and_then(|sl|{
                    let mut rows=sl.deployed.iter().filter(|d|d.ty==q.into&&d.mobile_ty==q.miner.ty
                        &&!p.before.contains(&d.id.native)&&f.own_handles.contains(&d.id.native)
                        &&f.own_types.contains(&(d.id,d.ty))
                        &&d.xy.0.abs_diff(q.at.xy.0).max(d.xy.1.abs_diff(q.at.xy.1))<=2);
                    match (rows.next(),rows.next()){(Some(d),None)=>Some(*d),_=>None}
                });
                let exact=target.is_some_and(|d|self.deployed_fact(q.miner.id.native)
                    .is_some_and(|(at,became,deployed)|at>p.sent&&deployed&&became==Some(d.id.native)));
                if !alive&&f.complete_after(p.sent)&&target.is_some()&&exact
                    &&self.gateway.effect_checked_observed(scope,p.task,revision,owner,&order,f.now,f.now)
                {
                    self.recovered.assets.pending=None;
                    if !p.detached{
                        self.l2.observe(p.task,Evidence::Satisfied,f.now);
                        self.l2.cancel(p.task);
                    }
                    return true;
                }
                if !permitted||f.now.saturating_sub(p.sent)>=300{
                    if !alive&&dispatch.is_some_and(|r|r.requested==1&&r.tick<=f.now
                            &&(r.fully_applied()||r.fully_refused()))
                        &&self.gateway.settle_lost_checked(scope,p.task,revision,owner,&order,f.now)
                    { } else { self.gateway.retire_timeout(scope); }
                    let reserve=p.order.reserve();
                    if reserve>0{self.recovered.archive_operation_reserve(reserve);}
                    self.recovered.assets.pending=None;
                    self.recovered.assets.record_outcome(AssetOutcome::UnconfirmedSlaveDeploy{
                        at:f.now,actor:q.miner.id});
                    if !p.detached{self.l2.cancel(p.task);}
                    return true;
                }
            }
            AssetOrder::SlaveUndeploy(q)=>{
                let building_alive=f.own_types.contains(&(q.building.id,q.building.ty))
                    &&f.own_handles.contains(&q.building.id.native);
                let mut new_mobile=f.own_types.iter().filter(|(id,ty)|*ty==q.mobile_ty
                    &&f.own_handles.contains(&id.native)&&!p.before.contains(&id.native));
                let new_id=match (new_mobile.next(),new_mobile.next()){
                    (Some((id,_)),None)=>Some(id.native),_=>None,
                };
                let born=new_id.is_some_and(|raw|self.born_fact(raw)
                    .is_some_and(|(at,producer)|at>p.sent
                        &&producer.is_none_or(|pr|pr==q.building.id.native)));
                if !building_alive&&f.complete_after(p.sent)&&new_id.is_some()&&born
                    &&self.gateway.effect_checked_observed(scope,p.task,revision,owner,&order,f.now,f.now)
                {
                    self.recovered.assets.pending=None;
                    self.recovered.assets.slave.note_pack(f.now);
                    if !p.detached{
                        self.l2.observe(p.task,Evidence::Satisfied,f.now);
                        self.l2.cancel(p.task);
                    }
                    return true;
                }
                if !permitted||f.now.saturating_sub(p.sent)>=300{
                    if !building_alive&&dispatch.is_some_and(|r|r.requested==1&&r.tick<=f.now
                            &&(r.fully_applied()||r.fully_refused()))
                        &&self.gateway.settle_lost_checked(scope,p.task,revision,owner,&order,f.now)
                    { } else { self.gateway.retire_timeout(scope); }
                    let reserve=p.order.reserve();
                    if reserve>0{self.recovered.archive_operation_reserve(reserve);}
                    self.recovered.assets.pending=None;
                    if f.now>p.sent{
                        self.recovered.assets.record_outcome(AssetOutcome::UnconfirmedSlaveUndeploy{
                            at:f.now,actor:q.building.id});
                    }
                    if !p.detached{self.l2.cancel(p.task);}
                    return true;
                }
            }
            AssetOrder::SlaveBuy(q)=>{
                let sf=slave_frame(f);
                let dispatch_applied=dispatch.is_some_and(|r|r.requested==1
                    &&r.fully_applied()&&r.tick<=f.now);
                if !q.take{
                    let ready=sf.is_some_and(|sl|sl.vehicle_ready==Some(q.ty));
                    if ready&&dispatch_applied
                        &&self.gateway.effect_checked_observed(scope,p.task,revision,owner,&order,f.now,f.now)
                    {
                        self.recovered.assets.pending=None;
                        self.recovered.assets.slave_ready=Some(SlaveBuy{take:true,..q});
                        self.recovered.assets.slave_ready_since=f.now;
                        if !p.detached{
                            self.l2.observe(p.task,Evidence::Satisfied,f.now);
                            self.l2.cancel(p.task);
                        }
                        return true;
                    }
                    if !permitted||f.now.saturating_sub(p.sent)>=900{
                        if dispatch.is_some_and(|r|r.requested==1&&r.tick<=f.now
                                &&(r.fully_applied()||r.fully_refused()))
                            &&self.gateway.settle_lost_checked(scope,p.task,revision,owner,&order,f.now)
                        { } else { self.gateway.retire_timeout(scope); }
                        self.recovered.assets.slave_delivery_lost(actor_key(q.producer.id.native));
                        let reserve=p.order.reserve();
                        if reserve>0{self.recovered.archive_operation_reserve(reserve);}
                        self.recovered.assets.pending=None;
                        self.recovered.assets.slave_ready=None;
                        self.recovered.assets.slave_buy_retry=f.now.saturating_add(600);
                        if f.now>p.sent{
                            self.recovered.assets.record_outcome(AssetOutcome::UnconfirmedSlaveBuy{
                                at:f.now,actor:q.producer.id});
                        }
                        if !p.detached{self.l2.cancel(p.task);}
                        return true;
                    }
                }else{
                    let mut new_unit=f.own_types.iter().filter(|(id,ty)|*ty==q.ty
                        &&f.own_handles.contains(&id.native)&&!p.before.contains(&id.native));
                    let new_id=match (new_unit.next(),new_unit.next()){
                        (Some((id,_)),None)=>Some(id.native),_=>None,
                    };
                    let born=new_id.is_some_and(|raw|self.born_fact(raw)
                        .is_some_and(|(at,producer)|at>p.sent
                            &&producer.is_none_or(|pr|pr==q.producer.id.native)));
                    if f.complete_after(p.sent)&&new_id.is_some()&&born&&dispatch_applied
                        &&self.gateway.effect_checked_observed(scope,p.task,revision,owner,&order,f.now,f.now)
                    {
                        self.recovered.assets.slave_delivery_done(actor_key(q.producer.id.native));
                        self.recovered.assets.pending=None;
                        self.recovered.assets.slave_ready=None;
                        if !p.detached{
                            self.l2.observe(p.task,Evidence::Satisfied,f.now);
                            self.l2.cancel(p.task);
                        }
                        return true;
                    }
                    if !permitted||f.now.saturating_sub(p.sent)>=300{
                        if dispatch.is_some_and(|r|r.requested==1&&r.tick<=f.now
                                &&(r.fully_applied()||r.fully_refused()))
                            &&self.gateway.settle_lost_checked(scope,p.task,revision,owner,&order,f.now)
                        { } else { self.gateway.retire_timeout(scope); }
                        self.recovered.assets.slave_delivery_lost(actor_key(q.producer.id.native));
                        let reserve=p.order.reserve();
                        if reserve>0{self.recovered.archive_operation_reserve(reserve);}
                        self.recovered.assets.pending=None;
                        self.recovered.assets.slave_ready=None;
                        self.recovered.assets.slave_buy_retry=f.now.saturating_add(600);
                        if f.now>p.sent{
                            self.recovered.assets.record_outcome(AssetOutcome::UnconfirmedSlaveBuy{
                                at:f.now,actor:q.producer.id});
                        }
                        if !p.detached{self.l2.cancel(p.task);}
                        return true;
                    }
                }
            }
        }
        false
    }
    /// Submit one native asset order through the retained Gateway attempt.
    /// The caller records its bounded rearm/attempt bookkeeping only on an
    /// accepted transport attempt, never on a local refusal.
    fn submit_asset(&mut self,f:&HostSnapshot,order:Order,actor:ActorId,domain:Domain,
        after:AssetAfter,sink:&mut impl CommandSink<Order>)->Option<Report>
    {
        let a=match order{Order::Asset{a}=>a,_=>return None};
        if a.actor().id!=actor||a.tick()!=f.now{return None;}
        let spec=TaskSpec{actor,domain,goal:order,
            claims:vec![Resource::Shared("house.asset_service".into())],
            deadline:f.now.saturating_add(1800),no_progress_limit:1800};
        let mut opts=DomainCollectOptions::default();opts.provisional_budget=a.reserve();
        let before=f.own_handles.iter().copied().collect();
        let switch_before=match a{AssetOrder::RepairBuilding(q)=>q.switch_before,_=>None};
        match self.w15_collect_new_task(f,passes::REPAIR,spec,&BTreeSet::new(),opts,
            Box::new(AssetIntent{order:a,sent:f.now,before,switch_before,after})){
            DomainCollectResult::Collected(_)=>{let _=sink;Some(Report::Waiting)}
            _=>None,
        }
    }
    fn start_asset(&mut self,f:&HostSnapshot,sink:&mut impl CommandSink<Order>)->Report{
        use crate::ra2::l0::policy::asset_policy as policy;
        if f.stamp.tick!=f.now||f.own_pages==0||self.spending_quarantined(f)||self.strategy.recovery_spending()
            ||self.recovered.assets.pending.is_some(){return Report::Waiting;}
        // E-01: Enslaves= mobile-refinery lifecycle runs on the same guarded
        // asset service every frame, independent of the maintenance review phase.
        if let Some(sf)=slave_frame(f){
            let r=self.start_slave(f,sf,sink);
            if r==Report::Submitted{return r;}
        }
        let Some(m)=f.aux_production.maintenance.as_ref().filter(|m|m.at==f.now)else{return Report::Waiting;};
        // W05 nuclear doomed-strike sale: persisted positive forecasts
        // with current Guest auth/authority and asset identity, prioritized
        // ahead of ordinary repair/sale work and bounded by sale caps.
        let mut strikes:Vec<_>=m.strike_sales.iter().copied().filter(|s|{
            f.now%5==0&&s.valid(f)&&!self.specialist_blocked().contains(&s.building.id.native)
                &&f.now>=self.recovered.assets.sale_at
                &&self.recovered.assets.attempts.get(&s.building.id).copied().unwrap_or(0)==0
                &&f.now>=self.recovered.assets.retry.get(&s.building.id).copied().unwrap_or(0)
        }).collect();
        strikes.sort_by_key(|s|(std::cmp::Reverse(s.forecast_damage),s.building.id));
        if let Some(s)=strikes.first().copied(){
            let q=SaleQuote{tick:s.tick,building:s.building,cell:s.cell,hp:s.hp,
                strength:s.strength,distance:0,threatened:false};
            let order=Order::Asset{a:AssetOrder::SellBuilding(q)};
            if self.submit_asset(f,order,s.building.id,Domain::Production,
                AssetAfter::StrikeSale{building:s.building.id},sink).is_some(){
                return Report::Waiting;
            }
            self.recovered.assets.retry.insert(s.building.id,f.now.saturating_add(120));
        }
        let Some(floor)=f.district.as_ref().and_then(|d|d.roster.as_ref()).and_then(|r|r.reserve)else{return Report::Waiting;};
        let free=f.cash.saturating_sub(super::production::committed_with_native(self.spending_commitment(f),f)).saturating_sub(self.yard_hold)
            .saturating_sub(floor).saturating_sub(self.cash_cushion(f));
        let mut repairs:Vec<_>=m.repairs.iter().copied().filter(|q|{
            q.valid(f)&&!self.specialist_blocked().contains(&q.building.id.native)
                &&f.now>=self.recovered.assets.repairing.get(&q.building.id).copied().unwrap_or(0)
                &&f.now>=self.recovered.assets.healing.get(&q.building.id).copied().unwrap_or(0)
                &&!self.recovered.assets.retry.get(&q.building.id).is_some_and(|until|f.now<*until)
                &&policy::repair_ready(policy::repair_permille(q.hp,q.strength).unwrap_or(1000),
                    self.recovered.assets.whole.contains(&(q.building.id,q.building.ty)),q.targeted,q.priority)
                &&free>=q.reserve.saturating_add(1000)
                &&q.quote_cost.is_none_or(|c|c>=0&&q.switch_before==Some(false)&&free>=c
                    &&q.reserve>=c.max(1))
                &&!structure_risked(f,q.building.id,q.building.ty)
        }).collect();
        repairs.sort_by_key(|q|(q.priority.unwrap_or(5),
            policy::repair_permille(q.hp,q.strength).unwrap_or(1000),q.building.id));
        if let Some(q)=repairs.first().copied(){
            let order=Order::Asset{a:AssetOrder::RepairBuilding(q)};
            if self.submit_asset(f,order,q.building.id,Domain::Production,
                AssetAfter::RepairBuilding{building:q.building.id},sink).is_some(){
                return Report::Waiting;
            }
            self.recovered.assets.retry.insert(q.building.id,f.now.saturating_add(120));
            return Report::Waiting;
        }
        let mut sales:Vec<_>=m.sales.iter().copied().filter(|q|{
            q.valid(f)&&!self.specialist_blocked().contains(&q.building.id.native)
                &&f.now>=self.recovered.assets.sale_at
                &&self.recovered.assets.attempts.get(&q.building.id).copied().unwrap_or(0)<policy::SALE_ATTEMPTS
                &&f.now>=self.recovered.assets.retry.get(&q.building.id).copied().unwrap_or(0)
                &&policy::sale_eligible(q.distance,policy::repair_permille(q.hp,q.strength).unwrap_or(1000),false,q.threatened)
                &&!structure_risked(f,q.building.id,q.building.ty)
        }).collect();
        sales.sort_by_key(|q|(q.distance,q.building.id));
        if let Some(q)=sales.first().copied(){
            let order=Order::Asset{a:AssetOrder::SellBuilding(q)};
            if self.submit_asset(f,order,q.building.id,Domain::Production,
                AssetAfter::ColdSale{building:q.building.id},sink).is_some(){
                return Report::Waiting;
            }
            self.recovered.assets.retry.insert(q.building.id,f.now.saturating_add(120));
        }
        Report::Waiting
    }
    /// Conservative SlaveMiner delivery quantity (remaining, delivered).
    pub fn slave_delivery_progress(&self)->(usize,usize){self.recovered.assets.slave_delivery_counts()}
    fn start_slave(&mut self,f:&HostSnapshot,sf:&super::economy_ops::SlaveFrame,
        sink:&mut impl CommandSink<Order>)->Report{
        use crate::ra2::l0::mining as m;
        // Conservative fleet delivery quantity: distinct live mobile/deployed
        // actors count as delivered toward the current target; a target
        // change starts a new bounded batch instead of reusing old counts.
        let fleet_live:BTreeSet<u64>=sf.mobiles.iter().map(|x|actor_key(x.id.native))
            .chain(sf.deployed.iter().map(|d|actor_key(d.id.native))).collect();
        self.recovered.assets.sync_slave_delivery(sf.target,&fleet_live);
        // Ready-product TakeProduct handoff first.
        if let Some(mut ready)=self.recovered.assets.slave_ready{
            if f.now.saturating_sub(self.recovered.assets.slave_ready_since)>=600{
                self.recovered.assets.slave_ready=None;
            }else if sf.vehicle_ready==Some(ready.ty){
                ready.tick=f.now;ready.take=true;
                let order=Order::Asset{a:AssetOrder::SlaveBuy(ready)};
                if self.submit_asset(f,order,ready.producer.id,Domain::Production,
                    AssetAfter::SlaveReady{actor:actor_key(ready.producer.id.native)},sink).is_some(){
                    return Report::Waiting;
                }
                self.recovered.assets.slave_buy_retry=f.now.saturating_add(120);
                return Report::Waiting;
            }
        }
        let live:BTreeSet<u64>=sf.mobiles.iter().map(|x|actor_key(x.id.native)).collect();
        self.recovered.assets.slave.prune(&live);
        // Rule/ore/refinery-derived target (mobile + deployed). Buy only while
        // the active Enslaves= fleet is below demand and no product is ready
        // for TakeProduct; funds reserved through AssetOrder.
        let slave_active=sf.mobiles.len().saturating_add(sf.deployed.len());
        if slave_active<sf.target&&sf.vehicle_ready.is_none()
            &&self.recovered.assets.slave_ready.is_none()
            &&f.now>=self.recovered.assets.slave_buy_retry
            &&let Some(p)=sf.purchase
            &&p.cost>0&&p.ty>0&&p.into>0
        {
            let floor=f.district.as_ref().and_then(|d|d.roster.as_ref()).and_then(|r|r.reserve).unwrap_or(0);
            let free=f.cash.saturating_sub(super::production::committed_with_native(self.spending_commitment(f),f)).saturating_sub(self.yard_hold)
                .saturating_sub(floor).saturating_sub(self.cash_cushion(f));
            if free>=p.cost.saturating_add(1000){
                let q=SlaveBuy{tick:f.now,producer:Identity{id:p.producer,ty:p.producer_ty},
                    cell:Post{cell:p.cell,xy:p.xy},ty:p.ty,into:p.into,cost:p.cost,take:false};
                let order=Order::Asset{a:AssetOrder::SlaveBuy(q)};
                if self.submit_asset(f,order,p.producer,Domain::Production,
                    AssetAfter::SlaveBuy{actor:actor_key(p.producer.native)},sink).is_some(){
                    return Report::Waiting;
                }
                self.recovered.assets.slave_buy_retry=f.now.saturating_add(240);
                return Report::Waiting;
            }
        }
        let patches:Vec<m::SlavePatch>=sf.patches.iter().map(|p|m::SlavePatch{
            cell:p.cell,stock:p.stock,buildable:p.buildable,hostile:p.hostile,enemy_clear:p.enemy_clear,
        }).collect();
        let sites:Vec<m::SlaveSiteCandidate>=sf.sites.iter().map(|s|m::SlaveSiteCandidate{
            cell:s.cell,buildable:s.buildable,walkable:s.walkable,deploy_admits:s.deploy_admits,
            route_safe:s.route_safe,enemy_clear:s.enemy_clear,
        }).collect();
        let committed=self.recovered.assets.slave.committed_sites();
        let rejected=self.recovered.assets.slave.rejected_sites(f.now);
        for mob in sf.mobiles.iter().take(6){
            let avoid=mob.avoid||self.miner_avoiding(mob.id,f.now);
            let candidate=m::slave_work_site(mob.xy,sf.scan,&patches,&sf.serviced,
                &committed,&rejected,&sites);
            // Precompute raid status for the only sites `step` can query
            // (the current committed site and the candidate) so the closures
            // do not borrow all of `self` while the slave book is mutated.
            let raided:BTreeSet<(u16,u16)>=committed.iter().chain(candidate.iter()).copied()
                .filter(|site|self.mining_raid_at(*site)).collect();
            let site_safe=|site:(u16,u16)|sf.sites.iter().any(|s|s.cell==site
                &&s.route_safe&&!raided.contains(&site));
            let deploy_ok=|site:(u16,u16)|sf.sites.iter().any(|s|s.cell==site
                &&s.buildable&&s.walkable&&s.deploy_admits&&s.enemy_clear
                &&!raided.contains(&site));
            let decision=self.recovered.assets.slave.step(f.now,actor_key(mob.id.native),mob.xy,
                mob.destination_xy,candidate,avoid,mob.ordered,site_safe,deploy_ok);
            match decision{
                Some(m::SlaveCommand::Move{site})=>{
                    if site==mob.xy{continue;}
                    let post=Post{cell:CellKey::at(site.0,site.1),xy:site};
                    let q=SlaveMove{tick:f.now,miner:Identity{id:mob.id,ty:mob.ty},
                        from:Post{cell:mob.at,xy:mob.xy},post};
                    let order=Order::Asset{a:AssetOrder::SlaveMove(q)};
                    match self.submit_asset(f,order,mob.id,Domain::Forces,
                        AssetAfter::SlaveMove{actor:actor_key(mob.id.native)},sink){
                        Some(_)=>return Report::Waiting,
                        None=>self.recovered.assets.slave.forget(actor_key(mob.id.native)),
                    }
                }
                Some(m::SlaveCommand::Deploy{site})=>{
                    let at=Post{cell:CellKey::at(site.0,site.1),xy:site};
                    let q=SlaveDeploy{tick:f.now,miner:Identity{id:mob.id,ty:mob.ty},
                        into:mob.into,at};
                    let order=Order::Asset{a:AssetOrder::SlaveDeploy(q)};
                    match self.submit_asset(f,order,mob.id,Domain::Forces,
                        AssetAfter::SlaveDeploy{actor:actor_key(mob.id.native)},sink){
                        Some(_)=>return Report::Waiting,
                        None=>self.recovered.assets.slave.forget(actor_key(mob.id.native)),
                    }
                }
                Some(m::SlaveCommand::StandDown{site:_})=>{
                    // Recall/retreat: the unsafe or stalled plot is already
                    // rejected by SlaveBook. Return to the nearest Host-proven
                    // safe standby post for this mobile type when available;
                    // otherwise remain idle until a new safe plot is observed.
                    let standby=f.aux_production.economy.as_ref()
                        .filter(|e|e.at==f.now)
                        .and_then(|e|slave_standby(e,mob.ty,mob.at,mob.xy));
                    if let Some(post)=standby{
                        let q=SlaveMove{tick:f.now,miner:Identity{id:mob.id,ty:mob.ty},
                            from:Post{cell:mob.at,xy:mob.xy},post};
                        let order=Order::Asset{a:AssetOrder::SlaveMove(q)};
                        if self.submit_asset(f,order,mob.id,Domain::Forces,
                            AssetAfter::SlaveStandDown,sink).is_some(){
                            return Report::Waiting;
                        }
                    }
                }
                _=>{}
            }
        }
        if f.now>=self.recovered.assets.slave.pack_after{
            for d in sf.deployed.iter().take(6){
                let local=self.ore_memory().nearby(f.now,d.xy,sf.scan,64).len() as u32;
                let mine=m::DeployedSlaveMine{id:actor_key(d.id.native),orderable:d.orderable,
                    controllable:true,hand:false,resource_destination:true,enslaves:true,
                    undeploys_into_mobile_slave:d.mobile_ty>0,can_repack:d.can_repack};
                if self.recovered.assets.slave.pack_candidate(f.now,mine,sf.scan,local,
                    &patches,d.xy).is_some()
                {
                    let q=SlaveUndeploy{tick:f.now,building:Identity{id:d.id,ty:d.ty},
                        mobile_ty:d.mobile_ty,cell:Post{cell:d.at,xy:d.xy}};
                    let order=Order::Asset{a:AssetOrder::SlaveUndeploy(q)};
                    if self.submit_asset(f,order,d.id,Domain::Production,AssetAfter::SlaveUndeploy,sink).is_some(){
                        return Report::Waiting;
                    }
                }
            }
        }
        Report::Waiting
    }
}

#[cfg(test)]
impl Runtime {
    /// Test helper: run the collect-only asset/repair pass inside one W15
    /// main frame and commit it, mirroring `Runtime::advance`.
    fn start_repair_w15(&mut self,f:&HostSnapshot,sink:&mut impl CommandSink<Order>)->Report{
        if self.w15_begin_frame(f).is_err(){return Report::Waiting;}
        let collected=Runtime::start_repair(self,f,sink);
        let committed=self.w15_commit_main(f,sink);
        if committed==Report::Submitted{Report::Submitted}else{collected}
    }
}

#[cfg(test)]
mod asset_repair_sale_tests {
    use super::*;
    use crate::core::{Authority, CommandSink, Fact, NativeTicket,
        NativeDispatchReceipt, NativeDispatchState, snapshot::SnapshotStamp};
    use crate::ra2::{CellKey, runtime::{Asset, Line, service, reinforce}};
    use crate::ra2::l0::policy::asset_policy as policy;

    struct Sink { ticket: NativeTicket, orders: Vec<Order> }
    impl CommandSink<Order> for Sink {
        fn submit(&mut self,_:ActorId,_:&Order)->bool { panic!("ticket required") }
        fn submit_with_ticket(&mut self,actor:ActorId,order:&Order)->(bool,Option<NativeTicket>) {
            self.orders.push(*order);
            let mut t=self.ticket;
            t.key=t.key.wrapping_add(1);
            (true,Some(t))
        }
    }
    pub(super) fn snapshot(now:Tick, auth:Authority, assets:Vec<Asset>, frame:Option<Frame>)->HostSnapshot {
        let mut aux=super::super::aux_production::Frame::default();
        aux.maintenance=frame;
        HostSnapshot{
            native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:assets.iter().map(|a|a.id.native).collect(),
            own_types:assets.iter().map(|a|(a.id,a.ty)).collect(),
            auxiliary:Default::default(),
            native_land:None,defense:Default::default(),
            aux_production:aux,own_pages:1,autonomous:true,power:Some(100),
            now,auth,assets,offers:vec![],cash:6000,line:Line::Empty,site:None,front:None,
            district:Some(service::District{vehicle:Line::Empty,
                roster:Some(reinforce::Roster{infantry:Line::Empty,reserve:Some(300),
                    mobile:vec![],choices:vec![],matchup:None,held_tiers:Some([[0;3];2]),
                    native_products:vec![]}),
                truck:None,fields:Default::default(),working:vec![],ore:None,bay_waiting:None}),
        }
    }
    pub(super) fn auth(actor:ActorId)->Authority {
        Authority{epoch:1,allowed:[(actor,Domain::Production)].into()}
    }
    pub(super) fn repair_frame(now:Tick, b:Identity, cell:Post, hp:i64, targeted:bool)->Frame {
        Frame{at:now,
            probes:vec![BuildingProbe{tick:now,building:b,cell,hp,strength:1000,
                under_construction:false,selling:false,repair_switch:Some(false)}],
            repairs:vec![BuildingRepair{tick:now,building:b,cell,hp,strength:1000,
                reserve:300,priority:Some(4),targeted,switch_before:Some(false),
                quote_cost:None}],
            ..Default::default()}
    }

    #[test]
    fn repair_needs_whole_history_or_targeted_core_then_observes_health_rise() {
        let id=ActorId{session:1,native:700,incarnation:1};
        let im=|x:i64|Asset{id:ActorId{session:1,native:x,incarnation:1},ty:50,
            role:Role::Building(Item::Power),cell:CellKey::at(10,10),ready:true,radar:false};
        let b=Asset{id,ty:50,role:Role::Building(Item::Power),cell:CellKey::at(10,10),ready:true,radar:false};
        let cell=Post{cell:CellKey::at(10,10),xy:(10,10)};
        let ident=Identity{id,ty:50};
        let mut r=Runtime::new(30,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        // Not yet observed whole and not targeted core: no wrench.
        let f=snapshot(30,auth(id),vec![b.clone()],Some(repair_frame(30,ident,cell,500,false)));
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Waiting);
        assert!(sink.orders.is_empty());
        // A complete observation of full health records the ever-whole history.
        let mut full=repair_frame(45,ident,cell,1000,false);
        full.repairs.clear();
        let f=snapshot(45,auth(id),vec![b.clone()],Some(full));
        assert!(!r.observe_repair(&f));
        // Damaged again: the wrench is submitted once through the Gateway scope.
        let f=snapshot(60,auth(id),vec![b.clone()],Some(repair_frame(60,ident,cell,500,false)));
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Submitted);
        assert!(matches!(sink.orders.as_slice(),[Order::Asset{a:AssetOrder::RepairBuilding(q)}]
            if q.building==ident&&q.reserve==300));
        assert_eq!(r.recovered.assets.reserved(),300);
        assert!(r.gateway.pending(CommandScope::InfantryPose(-700)));
        // F4: a bare hp rise without dispatch+switch evidence is NOT effect.
        let mut no_switch=repair_frame(75,ident,cell,600,false);
        no_switch.probes[0].repair_switch=Some(true);
        let f_no_dispatch=snapshot(75,auth(id),vec![b.clone()],Some(no_switch));
        assert!(!r.observe_repair(&f_no_dispatch));
        assert!(r.recovered.assets.pending.is_some());
        assert!(r.gateway.pending(CommandScope::InfantryPose(-700)));
        // Exact dispatch fully_applied + switch 0->1 + hp rise confirms.
        assert!(r.gateway.dispatch_receipt(NativeDispatchReceipt{
            ticket:NativeTicket{owner:100,key:2},tick:65,
            state:NativeDispatchState::ReceiverResults,requested:1,applied:1,
            refused:0,product_entity:None}).is_some());
        let mut switched=repair_frame(76,ident,cell,600,false);
        switched.probes[0].repair_switch=Some(true);
        let f=snapshot(76,auth(id),vec![b.clone()],Some(switched));
        assert!(r.observe_repair(&f));
        assert!(r.recovered.assets.pending.is_none());
        assert!(!r.gateway.pending(CommandScope::InfantryPose(-700)));
        assert_eq!(r.recovered.assets.reserved(),0);
        assert!(!r.asset_outcomes().iter().any(|o|matches!(o,AssetOutcome::UnconfirmedRepair{..})));
        let _=im(1);
    }

    #[test]
    fn repair_rejects_insufficient_free_cash_and_targeted_priority_is_bounded() {
        let id=ActorId{session:1,native:701,incarnation:1};
        let b=Asset{id,ty:50,role:Role::Building(Item::Power),cell:CellKey::at(10,10),ready:true,radar:false};
        let cell=Post{cell:CellKey::at(10,10),xy:(10,10)};
        let ident=Identity{id,ty:50};
        let mut r=Runtime::new(30,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        // Target a non-core building with no core priority: early pass refuses.
        let mut q=repair_frame(30,ident,cell,500,true);
        q.repairs[0].priority=None;
        let f0=snapshot(30,auth(id),vec![b.clone()],Some(q));
        assert_eq!(r.start_repair_w15(&f0,&mut sink),Report::Waiting);
        // Targeted core priority bypasses ever-whole history.
        let f1=snapshot(61,auth(id),vec![b.clone()],Some(repair_frame(61,ident,cell,500,true)));
        assert_eq!(r.start_repair_w15(&f1,&mut sink),Report::Submitted);
        let mut low=snapshot(200,auth(id),vec![b.clone()],Some(repair_frame(200,ident,cell,500,true)));
        low.cash=1000; // free after 300 reserve floor < 300 reserve + 1000 margin
        let mut r2=Runtime::new(200,1,1);
        r2.recovered.assets.whole.insert((id,50));
        assert_eq!(r2.start_repair_w15(&low,&mut sink),Report::Waiting);
    }

    #[test]
    fn repair_switch_without_dispatch_or_wrong_switch_stays_unconfirmed() {
        let id=ActorId{session:1,native:703,incarnation:1};
        let b=Asset{id,ty:50,role:Role::Building(Item::Power),cell:CellKey::at(10,10),ready:true,radar:false};
        let cell=Post{cell:CellKey::at(10,10),xy:(10,10)};
        let ident=Identity{id,ty:50};
        let mut r=Runtime::new(30,1,1);
        r.recovered.assets.whole.insert((id,50));
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        let f=snapshot(60,auth(id),vec![b.clone()],Some(repair_frame(60,ident,cell,500,false)));
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Submitted);
        // hp rises and switch is on, but no dispatch receipt for this attempt:
        // cannot attribute -> not Satisfied, pending retained.
        let mut switched=repair_frame(90,ident,cell,700,false);
        switched.probes[0].repair_switch=Some(true);
        let f=snapshot(90,auth(id),vec![b.clone()],Some(switched));
        assert!(!r.observe_repair(&f));
        assert!(r.recovered.assets.pending.is_some());
        // Even with dispatch fully_applied, a switch that stays off cannot
        // prove this ToggleRepair opened repair: still not Satisfied.
        let mut r2=Runtime::new(30,1,1);
        r2.recovered.assets.whole.insert((id,50));
        assert_eq!(r2.start_repair_w15(&snapshot(60,auth(id),vec![b.clone()],Some(repair_frame(60,ident,cell,500,false))),&mut sink),Report::Submitted);
        assert!(r2.gateway.dispatch_receipt(NativeDispatchReceipt{
            ticket:NativeTicket{owner:100,key:2},tick:65,
            state:NativeDispatchState::ReceiverResults,requested:1,applied:1,
            refused:0,product_entity:None}).is_some());
        let mut off=repair_frame(90,ident,cell,700,false);
        off.probes[0].repair_switch=Some(false);
        assert!(!r2.observe_repair(&snapshot(90,auth(id),vec![b.clone()],Some(off))));
        // Timeout (sent 60 + 600) retires conservatively as UnconfirmedRepair.
        let mut late=repair_frame(700,ident,cell,700,false);
        late.probes[0].repair_switch=Some(true);
        let f=snapshot(700,auth(id),vec![b.clone()],Some(late));
        assert!(r.observe_repair(&f));
        assert!(r.recovered.assets.pending.is_none());
        assert!(matches!(r.asset_outcomes().last(),Some(AssetOutcome::UnconfirmedRepair{actor,..}) if *actor==id));
    }
    #[test]
    fn sale_positive_requires_exact_sold_fact_applied_dispatch_and_census_gone() {
        let yard=ActorId{session:1,native:710,incarnation:1};
        let def=ActorId{session:1,native:711,incarnation:1};
        let assets=vec![
            Asset{id:yard,ty:80,role:Role::Yard,cell:CellKey::at(10,10),ready:true,radar:false},
            Asset{id:def,ty:90,role:Role::Building(Item::Defense),cell:CellKey::at(60,10),ready:true,radar:false},
        ];
        let ident=Identity{id:def,ty:90};
        let cell=Post{cell:CellKey::at(60,10),xy:(60,10)};
        let quote=SaleQuote{tick:30,building:ident,cell,hp:100,strength:1000,distance:50,threatened:true};
        let mut a=Authority{epoch:1,..Default::default()};a.allowed.insert((def,Domain::Production));
        let frame=Frame{at:30,sales:vec![quote],probes:vec![BuildingProbe{tick:30,building:ident,
            cell,hp:100,strength:1000,under_construction:false,selling:false,repair_switch:Some(false)}],
            ..Default::default()};
        let f=snapshot(30,a.clone(),assets.clone(),Some(frame));
        let mut r=Runtime::new(30,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Submitted);
        let task=r.recovered.assets.pending.as_ref().map(|p|p.task).unwrap();
        let mut gone=a.clone();gone.allowed.remove(&(def,Domain::Production));
        let f2=snapshot(60,gone,vec![assets[0].clone()],None);
        // Exact sale fact but no applied dispatch: cannot attribute -> Unconfirmed.
        assert!(r.sale_event(45,def.native,90,250,false));
        assert!(r.sale_event(45,def.native,90,250,false),"Sold/SaleRefund dedupe");
        assert!(r.observe_repair(&f2));
        assert!(r.recovered.assets.pending.is_none());
        assert!(matches!(r.asset_outcomes().last(),Some(AssetOutcome::UnconfirmedSale{actor,..}) if *actor==def));
        let mut r2=Runtime::new(30,1,1);
        let mut sink2=Sink{ticket:NativeTicket{owner:100,key:2},orders:vec![]};
        assert_eq!(r2.start_repair_w15(&f,&mut sink2),Report::Submitted);
        assert!(r2.gateway.dispatch_receipt(NativeDispatchReceipt{
            ticket:NativeTicket{owner:100,key:3},tick:35,
            state:NativeDispatchState::ReceiverResults,requested:1,applied:1,
            refused:0,product_entity:None}).is_some());
        // Wrong type / zero refund / not-after-sent facts are ignored (frame
        // still shows the building, so nothing settles).
        assert!(r2.sale_event(45,def.native,91,250,false));
        assert!(r2.sale_event(45,def.native,90,0,false));
        assert!(r2.sale_event(20,def.native,90,250,false));
        let alive=snapshot(50,a.clone(),assets.clone(),None);
        assert!(!r2.observe_repair(&alive));
        assert!(r2.recovered.assets.pending.is_some());
        assert!(r2.sale_event(45,def.native,90,250,false));
        assert!(r2.observe_repair(&f2));
        assert!(r2.recovered.assets.pending.is_none());
        assert!(!r2.asset_outcomes().iter().any(|o|matches!(o,AssetOutcome::UnconfirmedSale{..})));
    }
    #[test]
    fn sale_requires_all_conditions_effect_and_attempt_cap() {
        let yard=ActorId{session:1,native:710,incarnation:1};
        let def=ActorId{session:1,native:711,incarnation:1};
        let assets=vec![
            Asset{id:yard,ty:80,role:Role::Yard,cell:CellKey::at(10,10),ready:true,radar:false},
            Asset{id:def,ty:90,role:Role::Building(Item::Defense),cell:CellKey::at(60,10),ready:true,radar:false},
        ];
        let ident=Identity{id:def,ty:90};
        let cell=Post{cell:CellKey::at(60,10),xy:(60,10)};
        let quote=SaleQuote{tick:30,building:ident,cell,hp:100,strength:1000,distance:50,threatened:true};
        let mut low=quote;
        low.tick=30; // unchanged quote validates only while the defense asset exists
        let mut a=Authority::default();
        a.epoch=1;
        a.allowed.insert((def,Domain::Production));
        let mut frame=Frame{at:30,sales:vec![quote],..Default::default()};
        frame.probes.push(BuildingProbe{tick:30,building:ident,cell,hp:100,strength:1000,
            under_construction:false,selling:false,repair_switch:Some(false)});
        let f=snapshot(30,a.clone(),assets.clone(),Some(frame.clone()));
        let mut r=Runtime::new(30,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        // A holdless quote is valid at distance 50 / 100 permille only.
        assert!(quote.valid(&f));
        assert!(!SaleQuote{distance:policy::HOLDLESS_CELLS,..quote}.valid(&f));
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Submitted);
        assert!(matches!(sink.orders.as_slice(),[Order::Asset{a:AssetOrder::SellBuilding(q)}] if *q==quote));
        assert_eq!(r.recovered.assets.attempts.get(&def),Some(&1));
        assert!(r.recovered.assets.sale_at>=30+policy::SALE_GAP_FRAMES);
        let task=r.recovered.assets.pending.as_ref().map(|p|p.task).unwrap();
        // F2: disappearance in a complete census (could be destroyed/captured/
        // player-sold) without native sale/refund witness is Unconfirmed, never
        // Satisfied; the task is cancelled and history records the outcome.
        let mut gone=a.clone();
        gone.allowed.remove(&(def,Domain::Production));
        let f2=snapshot(80,gone,vec![assets[0].clone()],None);
        assert!(r.observe_repair(&f2));
        assert!(r.recovered.assets.pending.is_none());
        assert_eq!(r.recovered.assets.reserved(),0);
        assert!(!r.l2.task(task).is_some_and(|t|t.state.active()));
        assert!(matches!(r.asset_outcomes().last(),Some(AssetOutcome::UnconfirmedSale{actor,..}) if *actor==def));
        assert!(!r.asset_outcomes().iter().any(|o|matches!(o,AssetOutcome::UnconfirmedRepair{..})));
        // Nothing in the quote is sufficient when the per-building cap is met.
        let mut r2=Runtime::new(200,1,1);
        r2.recovered.assets.attempts.insert(def,policy::SALE_ATTEMPTS);
        let mut frame2=Frame{at:200,sales:vec![SaleQuote{tick:200,..quote}],..Default::default()};
        frame2.probes=frame.probes.clone();
        for p in frame2.probes.iter_mut(){p.tick=200;}
        let f3=snapshot(200,a.clone(),assets.clone(),Some(frame2));
        let mut sink2=Sink{ticket:NativeTicket{owner:100,key:9},orders:vec![]};
        assert_eq!(r2.start_repair_w15(&f3,&mut sink2),Report::Waiting);
        assert!(sink2.orders.is_empty());
        let _=low; let _=ident;
    }
    #[test]
    fn timed_out_building_repair_preserves_quote_reserve_and_ignores_late_health() {
        let id=ActorId{session:1,native:730,incarnation:1};
        let b=Asset{id,ty:50,role:Role::Building(Item::Power),cell:CellKey::at(10,10),ready:true,radar:false};
        let cell=Post{cell:CellKey::at(10,10),xy:(10,10)};
        let ident=Identity{id,ty:50};
        let mut r=Runtime::new(30,1,1);
        r.recovered.assets.whole.insert((id,50));
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        let f=snapshot(60,auth(id),vec![b.clone()],Some(repair_frame(60,ident,cell,500,false)));
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Submitted);
        assert_eq!(r.committed(),300);
        // Timeout (sent+600) without a proven toggle/health effect retires the
        // active attempt as UnconfirmedRepair but keeps the quoted reserve as
        // an unresolved obligation (DR-12H-08: timeout is not failure/no-op).
        let timeout=660;
        let f_to=snapshot(timeout,auth(id),vec![b.clone()],None);
        assert!(r.observe_repair(&f_to));
        assert!(r.recovered.assets.pending.is_none());
        assert_eq!(r.committed(),300,"unconfirmed building repair reserve preserved");
        // A late healed/switch frame after retirement cannot revive or settle
        // the historical attempt or release the preserved reserve.
        let late=700;
        let mut switched=repair_frame(late,ident,cell,700,false);
        switched.probes[0].repair_switch=Some(true);
        let f_late=snapshot(late,auth(id),vec![b.clone()],Some(switched));
        assert!(!r.observe_repair(&f_late));
        assert_eq!(r.committed(),300);
    }

}

#[cfg(test)]
mod slave_asset_tests {
    use super::*;
    use crate::core::{Authority, CommandSink, Fact, NativeDispatchReceipt, NativeDispatchState,
        NativeTicket, snapshot::SnapshotStamp};
    use crate::ra2::{CellKey, runtime::{Asset, AuxiliaryLines, Line, service, reinforce,
        economy_ops::{Frame as EconFrame, SlaveFrame, SlavePurchaseFact},
        maintenance::Identity}};
    use super::asset_repair_sale_tests::{auth, repair_frame, snapshot};
    use crate::ra2::runtime::front::rotation::Post;
    struct Sink{ticket:NativeTicket,orders:Vec<Order>}
    impl CommandSink<Order> for Sink{
        fn submit(&mut self,_:ActorId,_:&Order)->bool{panic!("ticket required")}
        fn submit_with_ticket(&mut self,_:ActorId,order:&Order)->(bool,Option<NativeTicket>){
            self.orders.push(*order);(true,Some(self.ticket))
        }
    }
    fn slave_snapshot(now:Tick,factory:ActorId,econ:EconFrame)->HostSnapshot{
        let mut a=Authority{epoch:1,..Default::default()};
        a.allowed.insert((factory,Domain::Production));
        let assets=vec![Asset{id:factory,ty:50,role:Role::Building(Item::Weapons),
            cell:CellKey::at(20,20),ready:true,radar:false}];
        let mut aux=AuxiliaryLines::default();
        aux.defense=Line::Empty;aux.naval=Line::Empty;aux.aircraft=Line::Empty;
        let mut ap=super::super::aux_production::Frame::default();
        ap.economy=Some(econ);
        HostSnapshot{native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:vec![factory.native],
            own_types:vec![(factory,50)],
            auxiliary:aux,native_land:Some((Line::Empty,Line::Empty)),
            defense:Default::default(),aux_production:ap,own_pages:1,autonomous:true,
            power:Some(100),now,auth:a,assets,offers:vec![],cash:9000,line:Line::Empty,
            site:None,front:None,
            district:Some(service::District{vehicle:Line::Empty,
                roster:Some(reinforce::Roster{infantry:Line::Empty,reserve:Some(300),
                    mobile:vec![],choices:vec![],matchup:None,held_tiers:Some([[0;3];2]),
                    native_products:vec![]}),
                truck:None,fields:Default::default(),working:vec![],ore:None,bay_waiting:None})}
    }
    fn slave(now:Tick,vehicle_ready:Option<i64>)->SlaveFrame{
        SlaveFrame{at:now,scan:8,vehicle_ready,vehicle_empty:vehicle_ready.is_none(),
            target:1,sites_complete:true,
            purchase:Some(SlavePurchaseFact{producer:ActorId{session:1,native:705,incarnation:1},
                producer_ty:50,cell:CellKey::at(20,20),xy:(20,20),ty:90,into:91,cost:800}),
            ..Default::default()}
    }
    #[test]
    fn slave_buy_queue_ready_then_take_uses_dispatch_and_birth() {
        let factory=ActorId{session:1,native:705,incarnation:1};
        let new=ActorId{session:1,native:901,incarnation:1};
        let mut r=Runtime::new(30,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        let f=slave_snapshot(30,factory,EconFrame{at:30,slave:Some(slave(30,None)),..Default::default()});
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Submitted);
        assert!(matches!(sink.orders.as_slice(),[Order::Asset{a:AssetOrder::SlaveBuy(q)}]
            if !q.take&&q.ty==90&&q.producer.id==factory));
        assert_eq!(r.recovered.assets.reserved(),800);
        // Refusal path must not release a paid/satisfied claim.
        assert!(r.gateway.dispatch_receipt(NativeDispatchReceipt{
            ticket:NativeTicket{owner:100,key:1},tick:35,
            state:NativeDispatchState::ReceiverResults,requested:1,applied:1,
            refused:0,product_entity:None}).is_some());
        let f=slave_snapshot(40,factory,EconFrame{at:40,slave:Some(slave(40,Some(90))),..Default::default()});
        assert!(r.observe_repair(&f));
        assert!(r.recovered.assets.slave_ready.is_some_and(|q|q.take&&q.ty==90));
        assert!(r.recovered.assets.pending.is_none());
        // Take phase: native Ready(90) + fully applied dispatch + unique new
        // unit of the quoted type + exact Birth after sent.
        let mut sink2=Sink{ticket:NativeTicket{owner:100,key:2},orders:vec![]};
        let f=slave_snapshot(41,factory,EconFrame{at:41,slave:Some(slave(41,Some(90))),..Default::default()});
        assert_eq!(r.start_repair_w15(&f,&mut sink2),Report::Submitted);
        assert!(matches!(sink2.orders.as_slice(),[Order::Asset{a:AssetOrder::SlaveBuy(q)}] if q.take));
        assert!(r.gateway.dispatch_receipt(NativeDispatchReceipt{
            ticket:NativeTicket{owner:100,key:2},tick:42,
            state:NativeDispatchState::ReceiverResults,requested:1,applied:1,
            refused:0,product_entity:None}).is_some());
        let mut f=slave_snapshot(50,factory,EconFrame{at:50,slave:Some(SlaveFrame{at:50,scan:8,..Default::default()}),..Default::default()});
        f.own_handles.push(new.native);
        f.own_types.push((new,90));
        f.assets.push(Asset{id:new,ty:90,role:Role::SlaveMiner(91),
            cell:CellKey::at(40,40),ready:true,radar:false});
        assert!(r.object_born(45,new.native,Some(factory.native)));
        assert!(r.observe_repair(&f));
        assert!(r.recovered.assets.pending.is_none());
        assert!(r.recovered.assets.slave_ready.is_none());
        assert!(!r.asset_outcomes().iter().any(|o|matches!(o,AssetOutcome::UnconfirmedSlaveBuy{..})));
    }
    #[test]
    fn slave_buy_without_dispatch_or_birth_stays_unconfirmed() {
        let factory=ActorId{session:1,native:705,incarnation:1};
        let new=ActorId{session:1,native:902,incarnation:1};
        let mut r=Runtime::new(30,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        let f=slave_snapshot(30,factory,EconFrame{at:30,slave:Some(slave(30,None)),..Default::default()});
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Submitted);
        // No dispatch receipt yet: Ready line alone cannot settle the queue phase.
        let f=slave_snapshot(40,factory,EconFrame{at:40,slave:Some(slave(40,Some(90))),..Default::default()});
        assert!(!r.observe_repair(&f));
        assert!(r.recovered.assets.pending.is_some());
        // Timeout without dispatch retires as UnconfirmedSlaveBuy.
        let f=slave_snapshot(1000,factory,EconFrame{at:1000,slave:Some(SlaveFrame{at:1000,scan:8,..Default::default()}),..Default::default()});
        assert!(r.observe_repair(&f));
        assert!(matches!(r.asset_outcomes().last(),
            Some(AssetOutcome::UnconfirmedSlaveBuy{actor,..}) if *actor==factory));
        let _=(new,Identity{id:new,ty:90},Post{cell:CellKey::at(1,1),xy:(1,1)});
    }
    #[test]
    fn repair_feed_positive_requires_exact_on_toggle_dispatched_applied_and_hp_rise() {
        let id=ActorId{session:1,native:720,incarnation:1};
        let b=Asset{id,ty:50,role:Role::Building(Item::Power),cell:CellKey::at(10,10),ready:true,radar:false};
        let cell=Post{cell:CellKey::at(10,10),xy:(10,10)};
        let ident=Identity{id,ty:50};
        let mut r=Runtime::new(30,1,1);
        r.recovered.assets.whole.insert((id,50));
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        let f=snapshot(60,auth(id),vec![b.clone()],Some(repair_frame(60,ident,cell,500,false)));
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Submitted);
        assert!(r.gateway.dispatch_receipt(NativeDispatchReceipt{
            ticket:NativeTicket{owner:100,key:1},tick:65,
            state:NativeDispatchState::ReceiverResults,requested:1,applied:1,
            refused:0,product_entity:None}).is_some());
        // Real own-seat RepairToggled(on=true, previous=false) after sent.
        assert!(r.repair_toggled(70,id.native,50,true,false));
        assert!(r.repair_toggled(70,id.native,50,true,false),"duplicate idempotent");
        let mut healed=repair_frame(90,ident,cell,650,false);
        healed.probes[0].repair_switch=Some(true);
        let fh=snapshot(90,auth(id),vec![b.clone()],Some(healed));
        assert!(r.observe_repair(&fh));
        assert!(r.recovered.assets.pending.is_none());
        assert!(!r.gateway.pending(CommandScope::InfantryPose(-720)));
        assert!(!r.asset_outcomes().iter().any(|o|matches!(o,AssetOutcome::UnconfirmedRepair{..})));
    }
    #[test]
    fn repair_feed_missing_toggle_hp_only_auto_stop_wrong_type_or_old_tick_stays_unconfirmed() {
        let id=ActorId{session:1,native:721,incarnation:1};
        let b=Asset{id,ty:50,role:Role::Building(Item::Power),cell:CellKey::at(10,10),ready:true,radar:false};
        let cell=Post{cell:CellKey::at(10,10),xy:(10,10)};
        let ident=Identity{id,ty:50};
        let start=|r:&mut Runtime,sink:&mut Sink|{
            r.recovered.assets.whole.insert((id,50));
            let f=snapshot(60,auth(id),vec![b.clone()],Some(repair_frame(60,ident,cell,500,false)));
            assert_eq!(r.start_repair_w15(&f,sink),Report::Submitted);
            assert!(r.gateway.dispatch_receipt(NativeDispatchReceipt{
                ticket:NativeTicket{owner:100,key:1},tick:65,
                state:NativeDispatchState::ReceiverResults,requested:1,applied:1,
                refused:0,product_entity:None}).is_some());
        };
        let expire=|r:&mut Runtime|{
            let late=repair_frame(700,ident,cell,700,false);
            assert!(r.observe_repair(&snapshot(700,auth(id),vec![b.clone()],Some(late))));
            assert!(r.recovered.assets.pending.is_none());
            assert!(matches!(r.asset_outcomes().last(),
                Some(AssetOutcome::UnconfirmedRepair{actor,..}) if *actor==id));
        };
        // (a) Feed exists but no toggle for this building; hp rise + switch on
        // + applied dispatch still cannot attribute the effect.
        let mut r=Runtime::new(30,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        start(&mut r,&mut sink);
        assert!(r.repair_toggled(70,999,50,true,false));
        let mut hp=repair_frame(90,ident,cell,700,false);
        hp.probes[0].repair_switch=Some(true);
        assert!(!r.observe_repair(&snapshot(90,auth(id),vec![b.clone()],Some(hp))));
        assert!(r.recovered.assets.pending.is_some());
        expire(&mut r);
        // (a2) Auto-stop with no event (switch drops to off, hp rise): only
        // an off probe without any exact on-toggle stays unattributed.
        let mut r=Runtime::new(30,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        start(&mut r,&mut sink);
        assert!(r.repair_toggled(70,998,50,true,false));
        let mut hp=repair_frame(90,ident,cell,700,false);
        hp.probes[0].repair_switch=Some(false);
        assert!(!r.observe_repair(&snapshot(90,auth(id),vec![b.clone()],Some(hp))));
        assert!(r.recovered.assets.pending.is_some());
        expire(&mut r);
        // (b) Auto-stop emits no ToggleRepair event: an observed off toggle
        // (on=false, previous=true) and hp rise never prove our toggle began.
        let mut r=Runtime::new(30,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        start(&mut r,&mut sink);
        assert!(r.repair_toggled(70,id.native,50,false,true));
        let mut hp=repair_frame(90,ident,cell,700,false);
        hp.probes[0].repair_switch=Some(false);
        assert!(!r.observe_repair(&snapshot(90,auth(id),vec![b.clone()],Some(hp))));
        assert!(r.recovered.assets.pending.is_some());
        expire(&mut r);
        // (c) Exact raw but wrong type id: never matches.
        let mut r=Runtime::new(30,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        start(&mut r,&mut sink);
        assert!(r.repair_toggled(70,id.native,51,true,false));
        let mut hp=repair_frame(90,ident,cell,700,false);
        hp.probes[0].repair_switch=Some(true);
        assert!(!r.observe_repair(&snapshot(90,auth(id),vec![b.clone()],Some(hp))));
        expire(&mut r);
        // (d) Exact raw/type but tick == sent (not strictly after): ignored.
        let mut r=Runtime::new(30,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        start(&mut r,&mut sink);
        assert!(r.repair_toggled(60,id.native,50,true,false));
        let mut hp=repair_frame(90,ident,cell,700,false);
        hp.probes[0].repair_switch=Some(true);
        assert!(!r.observe_repair(&snapshot(90,auth(id),vec![b.clone()],Some(hp))));
        expire(&mut r);
    }
    #[test]
    fn exact_repair_quote_cost_validates_and_requires_off_switch_for_admission() {
        let id=ActorId{session:1,native:722,incarnation:1};
        let b=Asset{id,ty:50,role:Role::Building(Item::Power),cell:CellKey::at(10,10),ready:true,radar:false};
        let cell=Post{cell:CellKey::at(10,10),xy:(10,10)};
        let ident=Identity{id,ty:50};
        let exact_frame=|switch_on:bool|{
            let mut q=repair_frame(60,ident,cell,500,false);
            q.probes[0].repair_switch=Some(switch_on);
            q.repairs[0].reserve=123;q.repairs[0].quote_cost=Some(123);
            q.repairs[0].switch_before=Some(switch_on);
            q
        };
        let f=snapshot(60,auth(id),vec![b.clone()],Some(exact_frame(false)));
        let mut q=exact_frame(false).repairs[0];
        assert!(q.valid(&f));
        let mut bad=q;bad.reserve=100;
        assert!(!bad.valid(&f),"reserve below exact quote is invalid");
        let mut bad=q;bad.quote_cost=Some(-1);
        assert!(!bad.valid(&f),"negative quote is invalid");
        // Exact quote with switch already on never starts a new ToggleRepair.
        let mut r0=Runtime::new(30,1,1);
        r0.recovered.assets.whole.insert((id,50));
        let mut sink0=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        assert_eq!(r0.start_repair_w15(&snapshot(60,auth(id),vec![b.clone()],Some(exact_frame(true))),&mut sink0),Report::Waiting);
        assert!(sink0.orders.is_empty());
        // Positive: exact quote + off switch enters the real asset submission.
        let mut r=Runtime::new(30,1,1);
        r.recovered.assets.whole.insert((id,50));
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Submitted);
        assert!(matches!(sink.orders.as_slice(),[Order::Asset{a:AssetOrder::RepairBuilding(q)}]
            if q.quote_cost==Some(123)&&q.reserve==123&&q.switch_before==Some(false)));
    }

    #[test]
    fn slave_target_allows_multi_purchase_and_active_fleet_suppresses_extra_queue() {
        let factory=ActorId{session:1,native:705,incarnation:1};
        // Target 2 with zero active: one real queue submission is admitted.
        let mut sf=slave(30,None);sf.target=2;
        let mut r=Runtime::new(30,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        let f=slave_snapshot(30,factory,EconFrame{at:30,slave:Some(sf.clone()),..Default::default()});
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Submitted);
        assert!(matches!(sink.orders.as_slice(),[Order::Asset{a:AssetOrder::SlaveBuy(q)}] if !q.take&&q.ty==90));
        assert_eq!(r.recovered.assets.reserved(),800);
        assert_eq!(r.committed_for(&f),800,"slave purchase reserve committed once");
        // Target 1 with one active mobile: no second purchase while active>=target.
        let mobile=ActorId{session:1,native:901,incarnation:1};
        let mut sf1=slave(40,None);sf1.target=1;
        sf1.mobiles.push(crate::ra2::runtime::economy_ops::SlaveMobileFact{
            id:mobile,ty:90,into:91,at:CellKey::at(30,30),xy:(30,30),
            destination:None,destination_xy:None,avoid:false,ordered:false});
        let mut f1=slave_snapshot(40,factory,EconFrame{at:40,slave:Some(sf1),..Default::default()});
        f1.own_handles.push(mobile.native);f1.own_types.push((mobile,90));
        let mut r1=Runtime::new(40,1,1);
        let mut sink1=Sink{ticket:NativeTicket{owner:100,key:2},orders:vec![]};
        assert_eq!(r1.start_repair_w15(&f1,&mut sink1),Report::Waiting);
        assert!(sink1.orders.is_empty(),"active fleet at target never queues another");
    }

    #[test]
    fn slave_management_reaches_fourth_mobile_beyond_old_take_three_cap() {
        let factory=ActorId{session:1,native:705,incarnation:1};
        let mobiles:Vec<ActorId>=(1..=4i64).map(|i|ActorId{session:1,native:900+i,incarnation:1}).collect();
        let mut sf=slave(30,None);
        sf.target=4;sf.vehicle_ready=None;sf.vehicle_empty=true;sf.purchase=None;
        for (i,id) in mobiles.iter().enumerate() {
            sf.mobiles.push(crate::ra2::runtime::economy_ops::SlaveMobileFact{
                id:*id,ty:90,into:91,at:CellKey::at(30+i as u16,30),xy:(30+i as u16,30),
                destination:None,destination_xy:None,avoid:i<3,ordered:false});
        }
        sf.patches.push(crate::ra2::runtime::economy_ops::SlavePatchFact{
            cell:(41,41),stock:10,buildable:true,hostile:false,enemy_clear:true});
        sf.sites.push(crate::ra2::runtime::economy_ops::SlaveSiteFact{
            cell:(41,41),buildable:true,walkable:true,deploy_admits:true,route_safe:true,enemy_clear:true});
        let mut f=slave_snapshot(30,factory,EconFrame{at:30,slave:Some(sf),..Default::default()});
        for id in &mobiles {
            f.own_handles.push(id.native);f.own_types.push((*id,90));
            f.auth.allowed.insert((*id,Domain::Forces));
        }
        let mut r=Runtime::new(30,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Submitted);
        assert!(matches!(sink.orders.as_slice(),
            [Order::Asset{a:AssetOrder::SlaveMove(q)}]
            if q.miner.id==mobiles[3]&&q.post.xy==(41,41)));
    }

    #[test]
    fn stand_down_recall_selects_nearest_safe_post_for_mobile_type() {
        let mut econ=crate::ra2::runtime::economy_ops::Frame::default();
        econ.standby=vec![
            crate::ra2::runtime::economy_ops::StandbyPost{ty:90,cell:CellKey::at(30,30),xy:(30,30)},
            crate::ra2::runtime::economy_ops::StandbyPost{ty:90,cell:CellKey::at(22,22),xy:(22,22)},
            crate::ra2::runtime::economy_ops::StandbyPost{ty:91,cell:CellKey::at(21,21),xy:(21,21)},
        ];
        assert_eq!(slave_standby(&econ,90,CellKey::at(40,40),(40,40)),
            Some(Post{cell:CellKey::at(30,30),xy:(30,30)}));
        // Current cell is never selected as a retreat destination.
        assert_eq!(slave_standby(&econ,90,CellKey::at(30,30),(30,30)),
            Some(Post{cell:CellKey::at(22,22),xy:(22,22)}));
        assert_eq!(slave_standby(&econ,92,CellKey::at(40,40),(40,40)),None);
    }
    #[test]
    fn repair_reservation_is_committed_once_not_doubled() {
        let id=ActorId{session:1,native:725,incarnation:1};
        let b=Asset{id,ty:50,role:Role::Building(Item::Power),cell:CellKey::at(10,10),ready:true,radar:false};
        let cell=Post{cell:CellKey::at(10,10),xy:(10,10)};
        let ident=Identity{id,ty:50};
        let mut r=Runtime::new(30,1,1);
        r.recovered.assets.whole.insert((id,50));
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        let f=snapshot(60,auth(id),vec![b],Some(repair_frame(60,ident,cell,500,false)));
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Submitted);
        assert_eq!(r.recovered.assets.reserved(),300);
        assert_eq!(r.committed_for(&f),300,"repair reserve committed exactly once");
    }

    #[test]
    fn structure_risk_gates_repair_and_sale_actions() {
        use crate::ra2::runtime::ground_ops::{Frame as GroundFrame,StructureRisk};
        let def=ActorId{session:1,native:727,incarnation:1};
        let yard=ActorId{session:1,native:728,incarnation:1};
        let cell=Post{cell:CellKey::at(10,10),xy:(10,10)};
        let ident=Identity{id:def,ty:50};
        let b=Asset{id:def,ty:50,role:Role::Building(Item::Power),cell:CellKey::at(10,10),ready:true,radar:false};
        let risk=|now:Tick,covered:bool,partial:bool,unknown:bool| GroundFrame{at:now,
            structures:vec![StructureRisk{id:def,ty:50,at:cell,covered,partial,unknown,
                known_hits:u16::from(covered),unknown_near:u16::from(unknown)}],..Default::default()};
        // Repair gate: visible projectile coverage/unknown blocks new repair;
        // same frame without risk (or stale risk frame) submits normally.
        let mut r=Runtime::new(30,1,1);
        r.recovered.assets.whole.insert((def,50));
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        let mut f=snapshot(60,auth(def),vec![b.clone()],Some(repair_frame(60,ident,cell,500,false)));
        f.aux_production.ground_ops=Some(risk(60,true,false,false));
        assert!(structure_risked(&f,def,50));
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Waiting);
        assert!(sink.orders.is_empty());
        let mut unknown=snapshot(60,auth(def),vec![b.clone()],Some(repair_frame(60,ident,cell,500,false)));
        unknown.aux_production.ground_ops=Some(risk(60,false,true,true));
        assert!(structure_risked(&unknown,def,50));
        let mut stale=snapshot(60,auth(def),vec![b.clone()],Some(repair_frame(60,ident,cell,500,false)));
        stale.aux_production.ground_ops=Some(risk(59,true,false,false));
        assert!(!structure_risked(&stale,def,50),"stale risk frame is not current");
        let mut clear=snapshot(60,auth(def),vec![b.clone()],Some(repair_frame(60,ident,cell,500,false)));
        clear.aux_production.ground_ops=Some(risk(60,false,false,false));
        assert!(!structure_risked(&clear,def,50));
        let f_clear=snapshot(60,auth(def),vec![b.clone()],Some(repair_frame(60,ident,cell,500,false)));
        assert_eq!(r.start_repair_w15(&f_clear,&mut sink),Report::Submitted);
        // Sale gate: covered building is not sold while risk current; clear
        // frame allows the existing cold-sale admission.
        let assets=vec![
            Asset{id:yard,ty:80,role:Role::Yard,cell:CellKey::at(20,20),ready:true,radar:false},
            Asset{id:def,ty:90,role:Role::Building(Item::Defense),cell:CellKey::at(60,10),ready:true,radar:false},
        ];
        let sid=Identity{id:def,ty:90};
        let scell=Post{cell:CellKey::at(60,10),xy:(60,10)};
        let q=SaleQuote{tick:30,building:sid,cell:scell,hp:100,strength:1000,distance:50,threatened:true};
        let mut a=Authority{epoch:1,..Default::default()};a.allowed.insert((def,Domain::Production));
        let base=Frame{at:30,sales:vec![q],probes:vec![BuildingProbe{tick:30,building:sid,
            cell:scell,hp:100,strength:1000,under_construction:false,selling:false,
            repair_switch:Some(false)}],..Default::default()};
        let mut r2=Runtime::new(30,1,1);
        let mut sink2=Sink{ticket:NativeTicket{owner:100,key:2},orders:vec![]};
        let mut f_risk=snapshot(30,a.clone(),assets.clone(),Some(base.clone()));
        f_risk.aux_production.ground_ops=Some(GroundFrame{at:30,
            structures:vec![StructureRisk{id:def,ty:90,at:scell,covered:true,partial:false,
                unknown:false,known_hits:1,unknown_near:0}],..Default::default()});
        assert_eq!(r2.start_repair_w15(&f_risk,&mut sink2),Report::Waiting);
        assert!(sink2.orders.is_empty());
        let f_clear2=snapshot(30,a,assets,Some(base));
        assert_eq!(r2.start_repair_w15(&f_clear2,&mut sink2),Report::Submitted);
    }

    #[test]
    fn nuclear_strike_forecast_sale_requires_guest_auth_threshold_and_current_frame() {
        let def=ActorId{session:1,native:729,incarnation:1};
        let assets=vec![Asset{id:def,ty:90,role:Role::Building(Item::Defense),
            cell:CellKey::at(50,10),ready:true,radar:false}];
        let ident=Identity{id:def,ty:90};
        let cell=Post{cell:CellKey::at(50,10),xy:(50,10)};
        let strike=|damage:i32|StrikeSaleQuote{tick:30,building:ident,cell,hp:900,strength:1000,
            forecast_damage:damage,facility:Default::default()};
        let frame=|s:StrikeSaleQuote|Frame{at:30,strike_sales:vec![s],
            strike_warnings:Some(vec![crate::ra2::l0::policy::asset_policy::StrikeWarning{cell:cell.xy,kinds:1,radius:5}]),
            strike_sites:vec![crate::ra2::l0::policy::asset_policy::StrikeSite{actor:ident.id,cell:cell.xy,facility:Default::default()}],
            probes:vec![BuildingProbe{tick:30,building:ident,cell,hp:900,strength:1000,
                under_construction:false,selling:false,repair_switch:Some(false)}],..Default::default()};
        let auth=Authority{epoch:1,allowed:[(def,Domain::Production)].into()};
        let mut r=Runtime::new(30,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:31},orders:vec![]};
        let f=snapshot(30,auth.clone(),assets.clone(),Some(frame(strike(1300))));
        assert!(strike(1300).valid(&f));
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Submitted);
        assert!(matches!(sink.orders.as_slice(),[Order::Asset{a:AssetOrder::SellBuilding(q)}]
            if q.building==ident&&q.cell==cell&&q.hp==900&&q.strength==1000));
        let low=snapshot(30,auth.clone(),assets.clone(),Some(frame(strike(1200))));
        assert!(!strike(1200).valid(&low));
        let none=snapshot(30,auth.clone(),assets.clone(),Some(Frame{at:30,..Default::default()}));
        assert!(none.aux_production.maintenance.as_ref().unwrap().strike_sales.is_empty());
        let mut stale=strike(1300);stale.tick=29;
        let stale_f=snapshot(30,auth.clone(),assets.clone(),Some(Frame{at:30,strike_sales:vec![stale],
            probes:frame(strike(1300)).probes,..Default::default()}));
        assert!(!stale.valid(&stale_f));
        let gone=Authority{epoch:1,..Default::default()};
        let noauth=snapshot(30,gone,assets,Some(frame(strike(1300))));
        assert!(!strike(1300).valid(&noauth));
        let mut r2=Runtime::new(30,1,1);
        let mut sink2=Sink{ticket:NativeTicket{owner:100,key:32},orders:vec![]};
        assert_eq!(r2.start_repair_w15(&noauth,&mut sink2),Report::Waiting);
        assert!(sink2.orders.is_empty());
    }

    #[test]
    fn strike_sale_precedes_normal_sale_and_invalid_strike_falls_back() {
        let def1=ActorId{session:1,native:730,incarnation:1};
        let def2=ActorId{session:1,native:731,incarnation:1};
        let assets=vec![
            Asset{id:def1,ty:90,role:Role::Building(Item::Defense),cell:CellKey::at(50,10),ready:true,radar:false},
            Asset{id:def2,ty:91,role:Role::Building(Item::Defense),cell:CellKey::at(70,10),ready:true,radar:false},
        ];
        let i1=Identity{id:def1,ty:90};let i2=Identity{id:def2,ty:91};
        let c1=Post{cell:CellKey::at(50,10),xy:(50,10)};let c2=Post{cell:CellKey::at(70,10),xy:(70,10)};
        let normal=SaleQuote{tick:30,building:i1,cell:c1,hp:100,strength:1000,distance:50,threatened:true};
        let strike=|damage:i32|StrikeSaleQuote{tick:30,building:i2,cell:c2,hp:900,strength:1000,forecast_damage:damage,facility:Default::default()};
        let mut auth=Authority{epoch:1,..Default::default()};
        auth.allowed.insert((def1,Domain::Production));auth.allowed.insert((def2,Domain::Production));
        let frame=|s:StrikeSaleQuote|Frame{at:30,sales:vec![normal],strike_sales:vec![s],
            strike_warnings:Some(vec![crate::ra2::l0::policy::asset_policy::StrikeWarning{cell:c2.xy,kinds:1,radius:5}]),
            strike_sites:vec![crate::ra2::l0::policy::asset_policy::StrikeSite{actor:i2.id,cell:c2.xy,facility:Default::default()}],..Default::default()};
        // Both valid: strike sale is prioritized over normal cold sale.
        let f=snapshot(30,auth.clone(),assets.clone(),Some(frame(strike(1300))));
        let mut r=Runtime::new(30,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:41},orders:vec![]};
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Submitted);
        assert!(matches!(sink.orders.as_slice(),[Order::Asset{a:AssetOrder::SellBuilding(q)}]
            if q.building==i2&&q.cell==c2&&q.distance==0));
        // Invalid strike (below 125% threshold) does not block normal sale.
        let f2=snapshot(30,auth,assets,Some(frame(strike(1200))));
        let mut r2=Runtime::new(30,1,1);
        let mut sink2=Sink{ticket:NativeTicket{owner:100,key:42},orders:vec![]};
        assert_eq!(r2.start_repair_w15(&f2,&mut sink2),Report::Submitted);
        assert!(matches!(sink2.orders.as_slice(),[Order::Asset{a:AssetOrder::SellBuilding(q)}]
            if q.building==i1&&q.cell==c1&&q.distance==50));
    }

    #[test]
    fn repair_feed_toggle_before_dispatch_receipt_is_not_command_attribution() {
        let id=ActorId{session:1,native:723,incarnation:1};
        let b=Asset{id,ty:50,role:Role::Building(Item::Power),cell:CellKey::at(10,10),ready:true,radar:false};
        let cell=Post{cell:CellKey::at(10,10),xy:(10,10)};
        let ident=Identity{id,ty:50};
        let mut r=Runtime::new(30,1,1);
        r.recovered.assets.whole.insert((id,50));
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        let f=snapshot(60,auth(id),vec![b.clone()],Some(repair_frame(60,ident,cell,500,false)));
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Submitted);
        // A toggle fact at 62 is after sent 60 but before this command's
        // dispatch receipt at 65: cannot be attributed to this command.
        assert!(r.repair_toggled(62,id.native,50,true,false));
        assert!(r.gateway.dispatch_receipt(NativeDispatchReceipt{
            ticket:NativeTicket{owner:100,key:1},tick:65,
            state:NativeDispatchState::ReceiverResults,requested:1,applied:1,
            refused:0,product_entity:None}).is_some());
        let mut healed=repair_frame(90,ident,cell,650,false);
        healed.probes[0].repair_switch=Some(true);
        assert!(!r.observe_repair(&snapshot(90,auth(id),vec![b.clone()],Some(healed))));
        assert!(r.recovered.assets.pending.is_some());
        let late=repair_frame(700,ident,cell,700,false);
        assert!(r.observe_repair(&snapshot(700,auth(id),vec![b.clone()],Some(late))));
        assert!(matches!(r.asset_outcomes().last(),Some(AssetOutcome::UnconfirmedRepair{actor,..}) if *actor==id));
    }

    #[test]
    fn slave_delivery_tracks_multi_holder_and_lost_holder_conservatively() {
        let mut state = AssetState::default();
        let live = BTreeSet::from([10u64]);
        state.sync_slave_delivery(3, &live);
        assert_eq!(state.slave_delivery_counts(), (2, 1));
        assert!(state.slave_delivery_holder(100));
        assert!(state.slave_delivery_holder(101));
        assert!(!state.slave_delivery_holder(102), "held quota bounded by remaining");
        state.slave_delivery_lost(100);
        assert!(state.slave_delivery_holder(102), "lost holder releases capacity");
        assert!(state.slave_delivery_done(101));
        assert!(state.slave_delivery_done(102));
        assert_eq!(state.slave_delivery_counts(), (0, 3));
        assert!(!state.slave_delivery_done(101), "duplicate delivery counts once");
        // A changed fleet target starts a new bounded batch; current live
        // fleet actors are counted once as delivered toward that target.
        state.sync_slave_delivery(4, &live);
        assert_eq!(state.slave_delivery_counts(), (3, 1));
    }

    #[test]
    fn slave_buy_timeout_preserves_cost_reserve_and_ignores_late_ready() {
        let factory=ActorId{session:1,native:705,incarnation:1};
        let mut r=Runtime::new(30,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        let f=slave_snapshot(30,factory,EconFrame{at:30,slave:Some(slave(30,None)),..Default::default()});
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Submitted);
        assert_eq!(r.committed(),800);
        // Timeout without dispatch/birth retires as UnconfirmedSlaveBuy; the
        // quoted purchase cost stays reserved as an unresolved obligation.
        let f_to=slave_snapshot(1000,factory,EconFrame{at:1000,slave:Some(SlaveFrame{at:1000,scan:8,..Default::default()}),..Default::default()});
        assert!(r.observe_repair(&f_to));
        assert!(r.recovered.assets.pending.is_none());
        assert_eq!(r.committed(),800,"unconfirmed slave buy cost preserved");
        // A late Ready frame after retirement cannot revive/settle the attempt
        // or release its reserved cost.
        let f_late=slave_snapshot(1100,factory,EconFrame{at:1100,slave:Some(slave(1100,Some(90))),..Default::default()});
        assert!(!r.observe_repair(&f_late));
        assert_eq!(r.committed(),800);
    }

}

#[cfg(test)]
mod vehicle_repair_timeout_tests {
    use super::*;
    use crate::core::{AttemptState, Authority, CommandSink, Domain, Fact, NativeTicket,
        NativeDispatchReceipt, NativeDispatchState, snapshot::SnapshotStamp};
    use crate::ra2::{CellKey, runtime::{Asset, Line, reinforce, service, theater}};

    struct Sink { ticket: NativeTicket, orders: Vec<Order> }
    impl CommandSink<Order> for Sink {
        fn submit(&mut self,_:ActorId,_:&Order)->bool { panic!("ticket required") }
        fn submit_with_ticket(&mut self,_:ActorId,order:&Order)->(bool,Option<NativeTicket>) {
            self.orders.push(*order);
            let mut t=self.ticket;
            t.key=t.key.wrapping_add(1);
            (true,Some(t))
        }
    }
    fn snapshot(now:Tick, auth:Authority, patient:Identity, depot:Identity, q:Quote)->HostSnapshot {
        let mut aux=super::super::aux_production::Frame::default();
        aux.theater=Some(theater::Frame{at:now,contacts_complete:true,fighters_complete:true,..Default::default()});
        aux.maintenance=Some(Frame{at:now,quote:Some(q),observation:None,..Default::default()});
        HostSnapshot{
            native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:vec![patient.id.native,depot.id.native],
            own_types:vec![(patient.id,patient.ty),(depot.id,depot.ty)],
            auxiliary:Default::default(),
            native_land:None,defense:Default::default(),
            aux_production:aux,own_pages:1,autonomous:true,power:Some(100),
            now,auth,
            assets:vec![Asset{id:depot.id,ty:depot.ty,role:Role::Building(Item::Repair),
                cell:CellKey(12),ready:true,radar:false}],
            offers:vec![],cash:6000,line:Line::Empty,site:None,front:None,
            district:Some(service::District{vehicle:Line::Empty,
                roster:Some(reinforce::Roster{infantry:Line::Empty,reserve:Some(0),
                    mobile:vec![],choices:vec![],matchup:None,held_tiers:Some([[0;3];2]),
                    native_products:vec![]}),
                truck:None,fields:Default::default(),working:vec![],ore:None,bay_waiting:None}),
        }
    }
    fn fixture() -> (Identity,Identity,Authority,Quote) {
        let patient=ActorId{session:1,native:50,incarnation:50};
        let depot=ActorId{session:1,native:40,incarnation:40};
        let mut auth=Authority{epoch:1,..Default::default()};
        auth.allowed.insert((patient,Domain::Forces));
        auth.allowed.insert((depot,Domain::Production));
        let q=Quote{tick:10,patient:Identity{id:patient,ty:50},
            from:Post{cell:CellKey(10),xy:(10,10)},hp:200,strength:400,
            depot:Identity{id:depot,ty:40},
            location:Post{cell:CellKey(12),xy:(12,10)},reserve:320,backup:None};
        (q.patient,q.depot,auth,q)
    }
    fn late_frame(now:Tick, auth:Authority, patient:Identity, depot:Identity, q:Quote)->HostSnapshot {
        let mut f=snapshot(now,auth,patient,depot,q);
        f.aux_production.maintenance=Some(Frame{at:now,quote:None,
            observation:Some(Observation{tick:now,patient:q.patient,depot:q.depot,
                at:q.location,hp:q.strength,strength:q.strength,entering:false,directed:false,
                service_clear:true}),..Default::default()});
        f
    }
    #[test]
    fn timed_out_vehicle_repair_retires_scope_preserves_reserve_and_rejects_late_evidence() {
        let (patient,depot,auth,q)=fixture();
        let mut r=Runtime::new(1,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        let f=snapshot(10,auth.clone(),patient,depot,q);
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Submitted);
        assert!(matches!(sink.orders.as_slice(),[Order::RepairVehicle{q:quote}] if *quote==q));
        assert_eq!(r.committed(),320);
        let dispatched_ticket=r.gateway.last(patient.id)
            .and_then(|a|a.native_ticket).expect("submitted repair ticket");
        let timeout_at=10+VEHICLE_REPAIR_TIMEOUT_FRAMES;
        let mut timed_out=snapshot(timeout_at,auth.clone(),patient,depot,q);
        timed_out.aux_production.maintenance=Some(Frame{at:timeout_at,quote:None,observation:None,..Default::default()});
        assert!(r.observe_repair(&timed_out),"timeout retires the active repair attempt");
        assert!(r.repair_interest().is_none());
        assert!(!r.gateway.pending(CommandScope::VehicleRepair));
        assert_eq!(r.gateway.archived_state(patient.id),Some(AttemptState::TimedOutUnknown));
        assert!(r.gateway.archived().iter().rev().any(|(id,a)|
            *id==patient.id&&a.state==AttemptState::TimedOutUnknown
                &&a.native_ticket==Some(dispatched_ticket)),
            "historical attempt identity and ticket are preserved as TimedOutUnknown");
        assert_eq!(r.committed(),320,"quoted reserve is preserved as unresolved obligation");
        assert_eq!(r.committed_for(&timed_out),320);
        assert!(matches!(r.asset_outcomes().last(),Some(AssetOutcome::UnconfirmedRepair{actor,..}) if *actor==patient.id));
        // A late receiver receipt for the retired ticket is historical evidence
        // only; it must not settle the active budget or revive the task.
        assert!(r.gateway.dispatch_receipt(NativeDispatchReceipt{
            ticket:dispatched_ticket,tick:timeout_at+1,
            state:NativeDispatchState::ReceiverResults,requested:1,applied:1,
            refused:0,product_entity:None}).is_none());
        assert_eq!(r.committed(),320);
        assert!(r.repair_interest().is_none());
        // A late healed observation cannot attribute to the retired attempt or
        // release its reserve.
        let late=late_frame(timeout_at+2,auth.clone(),patient,depot,q);
        assert!(!r.observe_repair(&late));
        assert_eq!(r.committed(),320);
        assert!(r.repair_interest().is_none());
        // Suspending into another session keeps the historical TimedOutUnknown
        // attempt and the unresolved reserve in detached recovery (never
        // silently dropped or granted to the current session).
        let suspended=r.suspend_production();
        let mut n=Runtime::new(2,2,2);
        n.restore_production(suspended);
        assert_eq!(n.detached_len(),1);
        assert_eq!(n.detached_reserved(),320);
        assert_eq!(n.detached_attempt_state(patient.id),Some(AttemptState::TimedOutUnknown));
        assert_eq!(n.committed(),0);
        assert!(!n.active_pending(CommandScope::VehicleRepair));
    }
    #[test]
    fn revoked_vehicle_repair_authorization_retires_without_reviving_on_regrant() {
        let (patient,depot,auth,q)=fixture();
        let mut r=Runtime::new(1,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:1},orders:vec![]};
        let f=snapshot(10,auth.clone(),patient,depot,q);
        assert_eq!(r.start_repair_w15(&f,&mut sink),Report::Submitted);
        assert_eq!(r.committed(),320);
        let mut revoked=auth.clone();
        revoked.allowed.remove(&(patient.id,Domain::Forces));
        let f_lost=snapshot(20,revoked,patient,depot,q);
        assert!(r.observe_repair(&f_lost),"authority loss retires the execution scope");
        assert!(r.repair_interest().is_none());
        assert!(!r.gateway.pending(CommandScope::VehicleRepair));
        assert_eq!(r.committed(),320);
        assert_eq!(r.gateway.archived_state(patient.id),Some(AttemptState::TimedOutUnknown));
        // Re-granting the same authority later must not re-execute or allow a
        // late witness to settle the retired historical attempt.
        let late=late_frame(25,auth,patient,depot,q);
        assert!(!r.observe_repair(&late));
        assert_eq!(r.committed(),320);
        assert!(r.repair_interest().is_none());
    }
}
