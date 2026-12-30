//! M13 bounded economic observation. Wallet changes are NET cash only;
//! they never become an earned-income estimate or a spending authorization.
use super::{HostSnapshot,Order,Report,Runtime,Role,service::District,
    maintenance::{AssetOrder,MinerAvoid}};
use crate::{core::*,ra2::{CellKey,l0::mining::{self,ore_rank,RaidDistricts}}};
use std::collections::{BTreeMap,BTreeSet,VecDeque};
use super::w15::passes;
use super::w15_runtime::{DomainCollectOptions,DomainCollectResult,DomainCommitOutcome,DomainIntent};

const WINDOW:Tick=450;
const SAMPLE_GAP:Tick=45;
const STALL:Tick=300;
const COOLDOWN:Tick=450;

#[derive(Default)]
pub struct WalletTrend{samples:VecDeque<(Tick,i64)>}
impl WalletTrend{
    pub fn sample(&mut self,now:Tick,cash:i64){
        if cash<0{self.samples.clear();return;}
        if let Some(&(last,_))=self.samples.back(){
            if now==last{return;}
            if now<last||now-last>SAMPLE_GAP{self.samples.clear();}
        }
        self.samples.push_back((now,cash));
        while self.samples.front().is_some_and(|(at,_)|now.saturating_sub(*at)>WINDOW){
            self.samples.pop_front();
        }
        while self.samples.len()>64{self.samples.pop_front();}
    }
    fn span(&self,now:Tick)->Option<(Tick,i64,i64)>{
        let &(end,cash)=self.samples.back()?;
        let &(start,before)=self.samples.front()?;
        if now!=end||end.saturating_sub(start)<WINDOW/2{return None;}
        Some((end-start,before,cash))
    }
    pub fn net_delta(&self,now:Tick)->Option<i64>{
        let (_,before,cash)=self.span(now)?;
        Some(cash.saturating_sub(before))
    }
    /// Extra cushion only in an observed net drawdown, never adds predicted
    /// revenue to the wallet. Half-window buffer capped at 2,000 and 1/4 cash.
    pub fn cushion(&self,now:Tick)->i64{
        let Some((span,before,cash))=self.span(now)else{return 0;};
        let drop=before.saturating_sub(cash).max(0);
        drop.saturating_mul(225).checked_div(span as i64).unwrap_or(0).min(2000).min(cash/4)
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct MinerSample{
    pub id:ActorId,pub ty:i64,pub at:CellKey,pub stalled:bool,
    pub cargo:i64,
    pub destination:i64,
    pub distance:Option<u32>,
}
/// Currently visible enemy that can damage a miner (host-filtered by rule).
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct MinerThreat{pub id:i64,pub xy:(u16,u16)}
/// Legal walkable non-ore staging cell beside an owned bay, for one miner type.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct StandbyPost{pub ty:i64,pub cell:CellKey,pub xy:(u16,u16)}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SlaveMobileFact{
    pub id:ActorId,pub ty:i64,pub into:i64,pub at:CellKey,pub xy:(u16,u16),
    pub destination:Option<CellKey>,pub destination_xy:Option<(u16,u16)>,
    pub avoid:bool,pub ordered:bool,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SlaveDeployedFact{
    pub id:ActorId,pub ty:i64,pub at:CellKey,pub xy:(u16,u16),
    pub mobile_ty:i64,pub orderable:bool,pub can_repack:bool,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SlavePatchFact{
    pub cell:(u16,u16),pub stock:u32,pub buildable:bool,pub hostile:bool,pub enemy_clear:bool,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SlaveSiteFact{
    pub cell:(u16,u16),pub buildable:bool,pub walkable:bool,pub deploy_admits:bool,
    pub route_safe:bool,pub enemy_clear:bool,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SlavePurchaseFact{
    pub producer:ActorId,pub producer_ty:i64,pub cell:CellKey,pub xy:(u16,u16),
    pub ty:i64,pub into:i64,pub cost:i64,
}
/// Host projection of owned Enslaves= mobile refineries (native
/// mobile_slave_refinery), deployed Enslaves= resource buildings, known ore
/// patches/sites around them and a rule-gated purchase quote. Facts only; the
/// Runtime's L3 SlaveBook chooses sticky Move/Deploy/Undeploy and the native
/// command/effect settlement lives in runtime/maintenance.rs.
#[derive(Clone,Debug,Default)]
pub struct SlaveFrame{
    pub at:Tick,pub scan:i32,
    pub mobiles:Vec<SlaveMobileFact>,
    pub deployed:Vec<SlaveDeployedFact>,
    pub patches:Vec<SlavePatchFact>,
    pub sites:Vec<SlaveSiteFact>,
    pub serviced:Vec<(u16,u16)>,
    pub purchase:Option<SlavePurchaseFact>,
    pub vehicle_ready:Option<i64>,
    pub vehicle_empty:bool,
    /// Rule/ore/refinery-derived total mobile+deployed slave miner target
    /// (0 = no current seam demand). Not a fixed one-unit quota.
    pub target:usize,
    /// False when the Host's full-ring site scan was budget/entry truncated;
    /// supplied candidates remain real preflight facts, never fabricated.
    pub sites_complete:bool,
}
/// Exact own-object GrinderRefund(331) quote projected by the Host for the
/// current frame plus the rule-derived static traits needed to evaluate the
/// native controlled-prize recycling policy. This is a quote only: without a
/// real native grinder command entry no recycle is submitted or credited.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct GrinderQuoteFact{
    pub id:ActorId,pub ty:i64,pub refund:i64,
    pub controlled_by_own:bool,
    pub category:crate::ra2::l0::policy::recycle_policy::RecycleCategory,
    pub fighter:bool,
    pub health_permille:u16,
    pub valuable_role:bool,
    /// Rule-derived static exclusions (harvester/engineer/agent/spawned/
    /// deployable yard-maker etc.) already applied conservatively by Host.
    pub static_eligible:bool,
}
#[derive(Clone,Debug,Default)]
pub struct GrinderFrame{pub at:Tick,pub quotes:Vec<GrinderQuoteFact>}
/// Exact own-seat GrinderRefund(1069) actual-credit event. Separate from
/// the 331 quote cache: a quote never proves a credit and this fact never
/// authorizes/reopens a command. `refund` is the exact credited i32
/// (negative allowed when native Cost_Of is negative; zero is not emitted),
/// `source` is 0=Victim, 1=Cargo, 2=Parasite.
#[derive(Clone,Copy,Debug,Default,PartialEq,Eq,PartialOrd,Ord)]
pub struct GrinderRefundFact {
    pub at:Tick,
    pub victim:i64,
    pub victim_ty:i64,
    pub refund:i64,
    pub source:i64,
}
pub const MAX_GRINDER_REFUND_FACTS:usize=64;
/// One own unit candidate for the native recycle.rs controlled-prize chain.
/// All eligibility inputs are Host-projected legal own-object/rule facts;
/// the Runtime adds its own ordered/tracked/authority exclusions and runs
/// the migrated `recycle_policy::choose_recycle` admission.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct GrinderRecycleUnitFact {
    pub id:ActorId,pub ty:i64,pub cell:CellKey,pub xy:(u16,u16),
    pub refund:i64,
    pub category:crate::ra2::l0::policy::recycle_policy::RecycleCategory,
    pub controllable:bool,pub in_service:bool,pub inside_transport:bool,
    pub yard_maker:bool,pub harvester:bool,pub engineer:bool,pub spy:bool,
    pub resource_gatherer:bool,pub spawned:bool,
    pub controlled_by_own:bool,pub fighter:bool,pub health_permille:u16,
    pub valuable_role:bool,
}
/// One own healthy building whose rule has `Grinding=yes`.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct GrinderRecycleSiteFact {
    pub id:ActorId,pub ty:i64,pub cell:CellKey,pub xy:(u16,u16),
    pub orderable:bool,pub grinding:bool,
}
/// Host-projected pair facts for one unit/grinder combination. `native_accept_by`
/// is the exact GrinderAcceptBy(382) pair answer: Some(true) accepted,
/// Some(false) refused, None Unknown/old Host/Copilot Unsupported. The
/// existential GrinderEnterAvailable(377) is never used to fabricate this
/// specific admission.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct GrinderRecyclePairFact {
    pub unit:ActorId,pub unit_ty:i64,pub grinder:ActorId,pub grinder_ty:i64,
    pub distance_squared:u64,pub reachable:bool,pub native_accept_by:Option<bool>,
    pub safe_post:bool,pub enemy_near_unit:bool,pub enemy_near_grinder:bool,
}
#[derive(Clone,Debug,Default)]
pub struct GrinderRecycleFrame {
    pub at:Tick,
    /// False when the bounded visible-enemy/site/pair scan was truncated or
    /// any required legal projection was unavailable; Runtime does not plan.
    pub complete:bool,
    pub units:Vec<GrinderRecycleUnitFact>,
    pub sites:Vec<GrinderRecycleSiteFact>,
    pub pairs:Vec<GrinderRecyclePairFact>,
}
/// Exact selected opportunity. The native command is `Command::Enter` at the
/// grinder raw handle (Grinding rule maps it to MissionType::Eaten); until
/// Lead/Core add `Order::Grind` this planner type is the merge-ready bridge.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct GrinderRecyclePlan {
    pub at:Tick,
    pub actor:ActorId,pub actor_ty:i64,
    pub grinder:ActorId,pub grinder_ty:i64,
    pub from:CellKey,pub destination:CellKey,
    pub from_xy:(u16,u16),pub destination_xy:(u16,u16),
    pub refund:i64,
}
/// One optional visible-neutral-vehicle mind-control option (native
/// recycle.rs L46-74). native_can_control is the exact
/// CanControlNeutralBy(383) pair answer: Some(true) admitted, Some(false)
/// public refusal, None Unknown/old Host. Err/Unknown never authorizes.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct NeutralControlPairFact {
    pub controller:ActorId,pub controller_ty:i64,
    pub from:CellKey,pub from_xy:(u16,u16),
    pub target:i64,pub target_ty:i64,pub target_cell:CellKey,pub target_xy:(u16,u16),
    pub distance_squared:u64,
    pub controllable:bool,pub in_service:bool,pub current_attack:bool,
    pub visible_neutral_vehicle:bool,
    pub mind_control_reach_cells:Option<i32>,
    pub safe_post:bool,pub enemy_near_target:bool,
    pub native_can_control:Option<bool>,
}
#[derive(Clone,Debug,Default)]
pub struct NeutralControlFrame {
    pub at:Tick,pub complete:bool,pub pairs:Vec<NeutralControlPairFact>,
}
/// Selected mind-control opportunity. Native action is Attack on target
/// (Goal::Attack/TrackedKind::Attack); Runtime/Host wiring is tracked in
/// HOOK-12H-01-NEUTRAL-ORDER until the blocked runtime.rs/host.rs Order/
/// autonomous Attack mapping is merged.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct NeutralControlPlan {
    pub at:Tick,
    pub controller:ActorId,pub controller_ty:i64,
    pub target:i64,pub target_ty:i64,
    pub target_cell:CellKey,pub target_xy:(u16,u16),
    pub from:CellKey,pub from_xy:(u16,u16),
    pub distance_squared:u64,
}
/// Host-projected opening-wave state and legal line-vehicle candidates from
/// l0::mobilization_policy. Default feature policy is disabled; Runtime still
/// consumes the state/candidates through Roster::plan when projected.
/// Host-projected legal visibility/weapon-reach witness for raid-district
/// early review. bounds=declared map extent (cells outside skipped); visible
/// cells are currently Revealed within the bounded local scan; enemies are
/// currently visible objects with observed_weapon_ranges (cells). complete
/// false never clears a district.
#[derive(Clone,Debug,Default)]
pub struct RaidReviewFrame{
    pub at:Tick,
    pub complete:bool,
    pub bounds:Option<(u16,u16)>,
    pub visible_cells:Vec<(u16,u16)>,
    pub enemies:Vec<((u16,u16),i32)>,
}
#[derive(Clone,Debug,Default)]
pub struct MobilizationFrame{
    pub state:crate::ra2::l0::mobilization_policy::MobilizationState,
    pub candidates:Vec<crate::ra2::l0::mobilization_policy::MobilizationCandidate>,
}
#[derive(Clone,Debug,Default)]
pub struct Frame{
    pub at:Tick,
    /// Positive owned online periodic-cash rule capability, not earned money.
    pub alternate_income:bool,
    pub miners:Vec<MinerSample>,
    pub ore_observations:Vec<crate::ra2::l0::ore::OreObservation>,
    pub miner_threats:Vec<MinerThreat>,
    /// True only when the Host completed a bounded visible ground-threat
    /// scan with no budget/page/rule truncation. Old Host frames default false;
    /// an empty list is safe only when this is positively true.
    pub miner_threats_complete:bool,
    pub standby:Vec<StandbyPost>,
    /// Host-projected reversible escapes for currently threatened trucks,
    /// bounded to at most two miners per frame by the Runtime.
    pub miner_avoids:Vec<MinerAvoid>,
    pub slave:Option<SlaveFrame>,
    /// Own units still held by a factory contact/tether (factory_handoff);
    /// tuple = (unit raw, producer raw). Absence of this frame is unknown, not
    /// proof of handoff release.
    pub handoffs:Vec<(i64,i64)>,
    /// Exact own GrinderRefund quotes for the current frame (native
    /// recycle.rs worth_recycling/asset-value consumption only; no grind
    /// command is inferred from a quote).
    pub grinder:Option<GrinderFrame>,
    /// DR-12H-01 controlled-prize recycle facts: own grinder sites, own
    /// controlled unit facts, route/reach/enemy/safe/382-admission pairs.
    pub grinder_recycle:Option<GrinderRecycleFrame>,
    /// DR-12H-01 optional visible-neutral-vehicle mind-control facts using
    /// exact CanControlNeutralBy(383) pairs and legal visible neutral list.
    pub neutral_control:Option<NeutralControlFrame>,
    /// H-09 real net-earned observation from Host earned(House) (wallet plus
    /// cumulative spending, never a fabricated income estimate). None when
    /// the Host/adapter has no such fact (old Host/Copilot); never inferred
    /// from wallet deltas or rules.
    pub earned:Option<i64>,
    /// W06-4 mobilization policy projection (state + line-vehicle candidates).
    pub mobilization:Option<MobilizationFrame>,
    /// W04/AP-ECO-02 raid-district review witness (visible cells + observed
    /// enemy weapon reaches) for early clear after two separated samples.
    pub raid_review:Option<RaidReviewFrame>,
    /// F19: own remote construction-yard emergency pack facts (threshold,
    /// UndeployOrigin, can_repack, exit reach/safety, visible attackers).
    pub yard_pack:Option<super::expansion::YardPackFrame>,
    /// F17: own factory primary/selectable/same-group facts and optional
    /// combat/engineer route facts for regional output routing.
    pub regional_production:Option<super::production::RegionalProductionFrame>,
}
struct MinerEscapeIntent{q:MinerAvoid,sent:Tick}
impl DomainIntent for MinerEscapeIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        if let DomainCommitOutcome::Submitted{task,..}=outcome{
            let actor=self.q.miner.id;
            rt.economy_ops.avoid_pending.insert(actor,AvoidPending{task:*task,sent:self.sent,q:self.q});
            rt.economy_ops.avoid_until.insert(actor,f.now.saturating_add(mining::MINER_ESCAPE_FRAMES));
            rt.economy_ops.raids.note_raid(f.now,self.q.from.xy);
            rt.economy_ops.rejected_fields.insert(actor,
                (self.q.from.xy,f.now.saturating_add(900)));
        }
    }
}
struct RecoverHarvestIntent{actor:ActorId,source:MinerSample,sent:Tick,target:CellKey,
    target_distance:u32}
impl DomainIntent for RecoverHarvestIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        if let DomainCommitOutcome::Submitted{task,..}=outcome{
            rt.economy_ops.pending.insert(self.actor,Retry{task:*task,source:self.source,
                sent:self.sent,target:self.target,target_distance:self.target_distance});
        }
        rt.economy_ops.retry.insert(self.actor,f.now.saturating_add(COOLDOWN));
    }
}
/// AP022 progress: cargo change or a new closest approach to the SAME
/// destination. A destination change alone never proves progress.
#[derive(Clone, Copy)]
struct Progress {
    sample: MinerSample,
    best: Option<u32>,
    last: Tick,
    seen: Tick,
}
impl Progress {
    fn new(s: MinerSample, now: Tick) -> Self {
        Self { sample:s,best:s.distance,last:now,seen:now }
    }
    fn observe(&mut self,s:MinerSample,now:Tick) {
        if now <= self.seen { return; }
        if s.id!=self.sample.id || s.ty!=self.sample.ty || now-self.seen>SAMPLE_GAP {
            *self=Self::new(s,now);return;
        }
        let same=s.destination!=0 && s.destination==self.sample.destination;
        if s.cargo!=self.sample.cargo || same && s.distance.zip(self.best).is_some_and(|(d,b)|d<b) {
            self.last=now;
        }
        self.best=if same {
            match (self.best,s.distance) {
                (Some(a),Some(b))=>Some(a.min(b)),
                (_,b)=>b,
            }
        }else{s.distance};
        self.sample=s;
        self.seen=now;
    }
}
#[derive(Clone,Copy)]
struct Stall{sample:MinerSample,since:Tick,last:Tick}
#[derive(Clone,Copy)]
struct Retry{task:TaskId,source:MinerSample,sent:Tick,target:CellKey,target_distance:u32}
#[derive(Clone,Copy)]
struct AvoidPending{task:TaskId,sent:Tick,q:MinerAvoid}
#[derive(Clone,Copy)]
struct GrinderPending{plan:GrinderRecyclePlan,task:TaskId,revision:u64,sent:Tick}
#[derive(Clone,Copy)]
struct NeutralPending{plan:NeutralControlPlan,task:TaskId,revision:u64,sent:Tick}
struct GrindIntent{plan:GrinderRecyclePlan}
impl DomainIntent for GrindIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,revision,..}=>{
                rt.economy_ops.grinder_pending=Some(GrinderPending{plan:self.plan,
                    task:*task,revision:*revision,sent:f.now});
                rt.grinder_recycle_submitted(f.now);
            }
            DomainCommitOutcome::Dropped{..}=>{}
            _=>{
                rt.economy_ops.grinder_pending=None;
                rt.grinder_recycle_submitted(f.now);
            }
        }
    }
}
struct NeutralIntent{plan:NeutralControlPlan}
impl DomainIntent for NeutralIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,revision,..}=>{
                rt.economy_ops.neutral_pending=Some(NeutralPending{plan:self.plan,
                    task:*task,revision:*revision,sent:f.now});
                rt.neutral_control_submitted(f.now);
            }
            DomainCommitOutcome::Dropped{..}=>{}
            _=>{
                rt.economy_ops.neutral_pending=None;
                rt.neutral_control_submitted(f.now);
            }
        }
    }
}
#[derive(Default)]
pub(super) struct State{
    pub wallet:WalletTrend,
    pub ore_memory:crate::ra2::l0::ore::OreMemory,
    progress:BTreeMap<ActorId,Progress>,
    stalled:BTreeMap<ActorId,Stall>,
    retry:BTreeMap<ActorId,Tick>,
    pending:BTreeMap<ActorId,Retry>,
    pub dispatched:BTreeMap<ActorId,Tick>,
    raids:RaidDistricts,
    handoffs:BTreeMap<i64,i64>,
    handoff_at:Tick,
    grinder:BTreeMap<ActorId,GrinderQuoteFact>,
    grinder_at:Tick,
    earned:Option<i64>,
    earned_at:Tick,
    avoid_until:BTreeMap<ActorId,Tick>,
    avoid_pending:BTreeMap<ActorId,AvoidPending>,
    rejected_fields:BTreeMap<ActorId,((u16,u16),Tick)>,
    grinder_pending:Option<GrinderPending>,
    neutral_pending:Option<NeutralPending>,
}
impl State{
    pub(super) fn observe_miners(&mut self,f:&HostSnapshot){
        if let Some(e)=f.aux_production.economy.as_ref().filter(|e|e.at==f.now){
            self.handoffs=e.handoffs.iter().copied().collect();
            self.handoff_at=f.now;
            self.earned=e.earned;
            self.earned_at=f.now;
        }else{
            if f.now>self.handoff_at{
                self.handoffs.clear();self.handoff_at=0;
            }
            self.earned=None;self.earned_at=0;
        }
        if let Some(g)=f.aux_production.economy.as_ref().filter(|e|e.at==f.now)
            .and_then(|e|e.grinder.as_ref()).filter(|g|g.at==f.now)
        {
            let mut next=BTreeMap::new();
            for q in g.quotes.iter().take(64){
                if q.refund<0
                    ||!matches!(q.category,crate::ra2::l0::policy::recycle_policy::RecycleCategory::Infantry
                        |crate::ra2::l0::policy::recycle_policy::RecycleCategory::Vehicle)
                    ||!f.own_handles.contains(&q.id.native)
                    ||!f.own_types.contains(&(q.id,q.ty)){continue;}
                next.insert(q.id,*q);
            }
            self.grinder=next;self.grinder_at=f.now;
        }else if f.now>self.grinder_at{
            self.grinder.clear();self.grinder_at=0;
        }
        self.raids.expire(f.now);
        if f.now % mining::RAID_REVIEW_TERM == 0
            && let Some(r)=f.aux_production.economy.as_ref().filter(|e|e.at==f.now)
                .and_then(|e|e.raid_review.as_ref())
                .filter(|r|r.at==f.now&&r.complete)
            && let Some(bounds)=r.bounds
        {
            let visible:std::collections::BTreeSet<(u16,u16)>=
                r.visible_cells.iter().copied().collect();
            let radius=mining::RAID_RADIUS+2;
            let enemies=&r.enemies;
            self.raids.review(f.now,mining::RAID_REVIEW_QUOTA,&mut |district|{
                let mut seen=0usize;
                let mut covered=true;
                for dy in -radius..=radius{
                    for dx in -radius..=radius{
                        let (Ok(x),Ok(y))=(u16::try_from(i32::from(district.0)+dx),
                            u16::try_from(i32::from(district.1)+dy))else{continue;};
                        if x>=bounds.0||y>=bounds.1{continue;}
                        seen+=1;
                        if !visible.contains(&(x,y)){covered=false;}
                    }
                }
                if !covered||seen==0{return (false,false);}
                let clear=!enemies.iter().any(|&((at,reach))|
                    mining::cell_distance(at,district)<=radius.saturating_add(reach));
                (true,clear)
            });
        }
        self.avoid_until.retain(|id,until|
            f.now<*until&&f.own_types.iter().any(|(a,_)|a==id));
        self.rejected_fields.retain(|id,(_,until)|
            f.now<*until&&f.own_types.iter().any(|(a,_)|a==id));
        self.dispatched.retain(|id,sent| {
            self.pending.get(id).is_some_and(|p|p.sent==*sent)
            && f.aux_production.economy.as_ref().filter(|e|e.at==f.now)
                .is_some_and(|e|e.miners.iter().any(|s|s.id==*id && f.own_types.contains(&(s.id,s.ty))))
        });
        let Some(frame)=f.aux_production.economy.as_ref().filter(|e|e.at==f.now)else{
            self.stalled.clear();self.progress.clear();return;
        };
        self.ore_memory.observe(f.now,&frame.ore_observations);
        let old=std::mem::take(&mut self.stalled);
        let mut old_progress=std::mem::take(&mut self.progress);
        for &s in &frame.miners{
            if s.cargo<0 || !f.own_handles.contains(&s.id.native)
                || !f.own_types.contains(&(s.id,s.ty))
                || !f.assets.iter().any(|a|a.id==s.id&&a.ty==s.ty&&a.role==Role::Truck&&a.cell==s.at)
                || !f.auth.permits(s.id,Domain::Forces) {continue;}
            let mut progress=old_progress.remove(&s.id).unwrap_or_else(||Progress::new(s,f.now));
            progress.observe(s,f.now);
            self.progress.insert(s.id,progress);
            if !s.stalled||s.cargo!=0||s.destination!=0 {continue;}
            let since=old.get(&s.id).filter(|p|p.sample==s&&f.now>=p.last&&f.now-p.last<=SAMPLE_GAP).map_or(f.now,|p|p.since);
            self.stalled.insert(s.id,Stall{sample:s,since,last:f.now});
        }
        self.retry.retain(|id,until| f.now<=*until&&f.own_types.iter().any(|(a,_)|a==id));
    }
}
impl Runtime{
    pub fn ore_memory(&self)->&crate::ra2::l0::ore::OreMemory{&self.economy_ops.ore_memory}
    /// Duration since last witnessed mining progress, not proof of a stall.
    pub fn miner_no_progress(&self,id:ActorId,now:Tick)->Option<Tick>{
        let p=self.economy_ops.progress.get(&id)?;
        (now>=p.seen&&now-p.seen<=SAMPLE_GAP).then(||now.saturating_sub(p.last))
    }
    pub fn wallet_net_delta(&self,now:Tick)->Option<i64>{self.economy_ops.wallet.net_delta(now)}
    /// H-09 exact real net-earned observation from the current Host frame
    /// (wallet plus cumulative spending, net earned). None for stale frames or
    /// Host/adapter Unsupported; never derived from wallet deltas or rules.
    pub fn earned_net(&self,now:Tick)->Option<i64>{
        (self.economy_ops.earned_at==now).then_some(self.economy_ops.earned).flatten()
    }
    pub(super) fn cash_cushion(&self,f:&HostSnapshot)->i64{
        if !f.autonomous||self.strategy.recovery_spending(){0}else{
            let base=self.economy_ops.wallet.cushion(f.now);
            // H-09: a real positive earned observation distinguishes spending
            // drawdown from failing income. Unknown/old-Host/negative keeps
            // the legacy wallet-delta cushion unchanged (never fabricated).
            let earned_positive=self.earned_net(f.now).is_some_and(|e|e>0);
            if !earned_positive&&self.conserve_extra_miner(f)&&self.wallet_net_delta(f.now).is_some_and(|d|d<0){
                base.max((f.cash.max(0)/8).min(1000))
            }else{base}
        }
    }
    /// Sector memory from currently visible attacks on ordinary trucks. It is
    /// scheduling hazard evidence only; it never authorizes attacks on unseen
    /// actors and expires without being treated as clearance.
    /// Some(None) when the current economy frame proves no handoff/tether on
    /// this raw object; Some(Some(producer)) while factory-held; None when no
    /// current frame exists (unknown, never positive handoff_ready).
    pub fn handoff_state(&self,raw:i64,now:Tick)->Option<Option<i64>>{
        if self.economy_ops.handoff_at!=now{return None;}
        Some(self.economy_ops.handoffs.get(&raw).copied())
    }
    pub fn mining_raid_at(&self,xy:(u16,u16))->bool{self.economy_ops.raids.raid_at(xy)}
    /// Exact current-frame own GrinderRefund quote (native GetRefund
    /// full=false). Absence/stale frame is unknown, never a zero estimate.
    pub fn grinder_refund_quote(&self,id:ActorId,now:Tick)->Option<i64>{
        if self.economy_ops.grinder_at!=now{return None;}
        let q=self.economy_ops.grinder.get(&id)?;
        (q.refund>=0).then_some(q.refund)
    }
    /// Same exact quote consumed as a unit asset-value observation.
    pub fn grinder_asset_value(&self,id:ActorId,now:Tick)->Option<i64>{
        self.grinder_refund_quote(id,now)
    }
    /// Controlled-prize recycling policy consumption of the exact quote using
    /// the native worth_recycling predicate (refund>=80, valuable role kept,
    /// healthy fighters kept). Some((refund,worth)); None when no current
    /// host quote proves a value. Never a command/credit claim.
    pub fn grinder_recycle_value(&self,id:ActorId,now:Tick)->Option<(i64,bool)>{
        if self.economy_ops.grinder_at!=now{return None;}
        let q=self.economy_ops.grinder.get(&id)?;
        if q.refund<0{return None;}
        let refund=i32::try_from(q.refund).ok()?;
        let worth=q.static_eligible
            &&crate::ra2::l0::policy::recycle_policy::worth_recycling(
                q.controlled_by_own,refund,q.fighter,q.health_permille,q.valuable_role);
        Some((q.refund,worth))
    }
    /// Exact own-seat GrinderRefund(1069) actual-credit acceptance.
    /// Returns true only for a newly accepted valid tuple; never conflates
    /// the 331 quote cache with a credit, never revives a task or changes
    /// any reserve/attempt. Events older than runtime `started` and
    /// out-of-range payloads are rejected; duplicates are searched across
    /// active and detached ledgers so the same event is recorded once.
    pub fn grinder_refund_credited(&mut self,at:Tick,victim:i64,victim_ty:i64,
        refund:i64,source:i64)->bool{
        if at==0||at<self.started||victim<=0||victim_ty<=0||refund==0
            ||refund<i64::from(i32::MIN)||refund>i64::from(i32::MAX)
            ||!(0..=2).contains(&source){return false;}
        let fact=GrinderRefundFact{at,victim,victim_ty,refund,source};
        if self.recovered.has_grinder_refund(&fact){return false;}
        if self.detached.iter().any(|s|s.has_grinder_refund(&fact)){return false;}
        self.recovered.record_grinder_refund(fact)
    }
    /// Current-session accepted GrinderRefund(1069) facts in acceptance
    /// order (bounded, latest retained). Detached old-session facts are
    /// excluded and exposed separately, so they never masquerade as current.
    pub fn grinder_refund_facts(&self)->&[GrinderRefundFact]{
        self.recovered.grinder_refund_facts()
    }
    /// Read-only detached historical refund facts (including nested
    /// SuspendedProduction archives), never merged into active credits.
    pub fn detached_grinder_refund_facts(&self)->Vec<GrinderRefundFact>{
        let mut out=Vec::new();
        for record in &self.detached{
            for fact in record.all_grinder_refund_facts(){
                if !out.contains(&fact){out.push(fact);}
            }
        }
        out
    }
    /// Exact execution-settlement lookup: only a source=0 Victim credit for
    /// the planned actor/type at a tick strictly after the sent attempt
    /// confirms the recycle. Cargo/parasite credits are recorded in the
    /// ledger but do not by themselves settle the victim command.
    pub fn grinder_refund_settles(&self,plan:&GrinderRecyclePlan,sent:Tick)
        ->Option<GrinderRefundFact>{
        self.recovered.grinder_refund_facts().iter().skip(self.recovered.grinder_refund_restored())
            .copied().find(|f|
            f.source==0&&f.victim==plan.actor.native&&f.victim_ty==plan.actor_ty
                &&f.at>sent&&f.refund!=0)
    }
    pub fn grinder_recycle_after(&self)->Tick{self.recovered.grinder_recycle_after()}
    /// Record a submitted recycle attempt: one opportunity at a time and
    /// GRIND_RETRY=150 frame cooldown from native recycle.rs.
    pub fn grinder_recycle_submitted(&mut self,now:Tick){
        self.recovered.set_grinder_recycle_after(now.saturating_add(
            crate::ra2::l0::policy::recycle_policy::GRIND_RETRY_FRAMES));
    }
    /// Record an issued optional neutral mind-control action (240 frames).
    pub fn grinder_recycle_control_submitted(&mut self,now:Tick){
        self.recovered.set_grinder_recycle_after(now.saturating_add(
            crate::ra2::l0::policy::recycle_policy::CONTROL_RETRY_FRAMES));
    }
    /// Native recycle.rs planner over Host-projected legal facts: emergency
    /// base defense pauses; one confirmed opportunity per GRIND_RETRY; own
    /// controlled prize only (refund>=80, exclusions, fighter health, valuable
    /// roles), own Grinding building, <=44 squared route, exact
    /// GrinderAcceptBy(382) Some(true), reachable, safe_post and no visible
    /// enemy within 9 cells of unit or grinder. Unknown/old Host Unsupported
    /// (None) never admits; quotes never authorize a command.
    pub fn grinder_recycle_plan(&self,f:&HostSnapshot)->Option<GrinderRecyclePlan>{
        use crate::ra2::l0::policy::recycle_policy::{
            GrinderFacts,RecyclePairFacts,RecycleUnitFacts,choose_recycle};
        if !f.autonomous||f.stamp.tick!=f.now||f.own_pages==0||self.economy_ops.grinder_pending.is_some(){return None;}
        if self.strategy.under_attack_now()
            ||f.now<self.recovered.grinder_recycle_after(){return None;}
        let fr=f.aux_production.economy.as_ref().filter(|e|e.at==f.now)?
            .grinder_recycle.as_ref().filter(|g|g.at==f.now&&g.complete)?;
        let mut pairs=Vec::new();
        for p in &fr.pairs{
            if p.native_accept_by!=Some(true){continue;}
            let Some(u)=fr.units.iter().find(|u|u.id==p.unit&&u.ty==p.unit_ty)else{continue;};
            let Some(s)=fr.sites.iter().find(|s|s.id==p.grinder&&s.ty==p.grinder_ty)else{continue;};
            if !s.grinding||!s.orderable||u.cell.0==0||s.cell.0==0{continue;}
            if !f.own_handles.contains(&u.id.native)||!f.own_types.contains(&(u.id,u.ty))
                ||!f.own_handles.contains(&s.id.native)||!f.own_types.contains(&(s.id,s.ty))
                ||!f.auth.permits(u.id,Domain::Forces)
                ||!f.auth.permits(s.id,Domain::Production){continue;}
            let (Ok(actor),Ok(grinder))=(u64::try_from(u.id.native),u64::try_from(s.id.native))else{continue;};
            let dx=u64::from(u.xy.0.abs_diff(s.xy.0));
            let dy=u64::from(u.xy.1.abs_diff(s.xy.1));
            let distance_squared=dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy));
            if distance_squared!=p.distance_squared{continue;}
            let ordered_this_frame=self.gateway.last(u.id).is_some_and(|a|a.tick==f.now);
            let tracked_task=self.l2.assigned_domain(Domain::Forces).iter().any(|(a,_)|*a==u.id)
                ||self.l2.assigned_domain(Domain::Production).iter().any(|(a,_)|*a==u.id);
            let tracked_hold=self.l2.holder(&Resource::Actor(u.id)).is_some();
            let refund=i32::try_from(u.refund).unwrap_or(if u.refund<0{i32::MIN}else{i32::MAX});
            pairs.push(RecyclePairFacts{
                unit:RecycleUnitFacts{actor,cell:u.xy,controllable:u.controllable,
                    in_service:u.in_service,ordered_this_frame,tracked_task,tracked_hold,
                    inside_transport:u.inside_transport,controlled_by_own_controller:u.controlled_by_own,
                    category:u.category,yard_maker:u.yard_maker,harvester:u.harvester,
                    engineer:u.engineer,spy:u.spy,resource_gatherer:u.resource_gatherer,
                    spawned:u.spawned,refund,fighter:u.fighter,
                    health_permille:u.health_permille,valuable_role:u.valuable_role},
                grinder:GrinderFacts{entity:grinder,cell:s.xy,orderable:s.orderable,grinding:s.grinding},
                distance_squared,reachable:p.reachable,
                native_grind_cursor:p.native_accept_by==Some(true),safe_post:p.safe_post,
                enemy_near_unit:p.enemy_near_unit,enemy_near_grinder:p.enemy_near_grinder});
        }
        let choice=choose_recycle(&pairs)?;
        let actor=pairs.iter().find(|p|p.unit.actor==choice.actor
            &&p.grinder.entity==choice.grinder)?.unit;
        let grinder=pairs.iter().find(|p|p.unit.actor==choice.actor
            &&p.grinder.entity==choice.grinder)?.grinder;
        let u=fr.units.iter().find(|u|u.id.native as u64==actor.actor)?;
        let s=fr.sites.iter().find(|s|s.id.native as u64==grinder.entity)?;
        Some(GrinderRecyclePlan{at:f.now,actor:u.id,actor_ty:u.ty,
            grinder:s.id,grinder_ty:s.ty,from:u.cell,destination:s.cell,
            from_xy:u.xy,destination_xy:s.xy,refund:choice.refund as i64})
    }
    /// Native recycle.rs optional neutral mind-control planner: only at
    /// tick%240==0, only under `recycle_after`/base-defense pause, max one
    /// controller/target choice; requires exact
    /// CanControlNeutralBy(383)==Some(true) (Ok(false) refused, None/Err
    /// Unknown skipped, never treated as permission), distance<=min(reach,10)^2,
    /// visible-unarmed-neutral flag, no current attack/tracked/OOO service,
    /// safe_post and no visible enemy within 10 cells (enemy_near_target).
    pub fn neutral_control_plan(&self,f:&HostSnapshot)->Option<NeutralControlPlan>{
        use crate::ra2::l0::policy::recycle_policy::{NeutralControlPair,choose_neutral_control};
        if !f.autonomous||f.stamp.tick!=f.now||f.own_pages==0||self.economy_ops.neutral_pending.is_some()
            ||f.now%crate::ra2::l0::policy::recycle_policy::CONTROL_RETRY_FRAMES!=0{return None;}
        if self.strategy.under_attack_now()
            ||f.now<self.recovered.grinder_recycle_after(){return None;}
        let fr=f.aux_production.economy.as_ref().filter(|e|e.at==f.now)?
            .neutral_control.as_ref().filter(|n|n.at==f.now&&n.complete)?;
        let mut pairs=Vec::new();
        for (order,p) in fr.pairs.iter().enumerate(){
            if p.native_can_control!=Some(true)||p.target<=0||p.target_ty<=0{continue;}
            if p.controller.native<=0||!p.visible_neutral_vehicle{continue;}
            if p.target_cell.0==0||!p.safe_post||p.enemy_near_target{continue;}
            if !f.own_handles.contains(&p.controller.native)
                ||!f.own_types.contains(&(p.controller,p.controller_ty))
                ||!f.auth.permits(p.controller,Domain::Forces){continue;}
            let (Ok(controller),Ok(target))=(u64::try_from(p.controller.native),u64::try_from(p.target))else{continue;};
            let dx=u64::from(p.from_xy.0.abs_diff(p.target_xy.0));
            let dy=u64::from(p.from_xy.1.abs_diff(p.target_xy.1));
            let d2=dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy));
            if d2!=p.distance_squared{continue;}
            let Some(reach)=p.mind_control_reach_cells else{continue;};
            if reach<=0{continue;}
            let bound=u64::try_from(reach.min(10)).unwrap_or(10);
            if d2>bound.saturating_mul(bound){continue;}
            let ordered_this_frame=self.gateway.last(p.controller).is_some_and(|a|a.tick==f.now);
            let tracked_task=self.l2.assigned_domain(Domain::Forces).iter().any(|(a,_)|*a==p.controller)
                ||self.l2.assigned_domain(Domain::Production).iter().any(|(a,_)|*a==p.controller);
            let tracked_hold=self.l2.holder(&Resource::Actor(p.controller)).is_some();
            pairs.push(NeutralControlPair{controller_order:order,controller,target,
                target_cell:p.target_xy,distance_squared:d2,controllable:p.controllable,
                in_service:p.in_service,ordered_this_frame,tracked_hold,
                current_attack:p.current_attack,tracked_task,
                mind_control_reach_cells:Some(reach),visible_neutral_vehicle:true,
                safe_post:p.safe_post,enemy_near_target:p.enemy_near_target,
                native_can_control:p.native_can_control==Some(true)});
        }
        let choice=choose_neutral_control(&pairs)?;
        let p=fr.pairs.iter().find(|p|p.controller.native as u64==choice.controller
            &&u64::try_from(p.target).ok()==Some(choice.target))?;
        Some(NeutralControlPlan{at:f.now,controller:p.controller,controller_ty:p.controller_ty,
            target:p.target,target_ty:p.target_ty,target_cell:p.target_cell,target_xy:p.target_xy,
            from:p.from,from_xy:p.from_xy,distance_squared:p.distance_squared})
    }
    pub fn neutral_control_submitted(&mut self,now:Tick){
        self.grinder_recycle_control_submitted(now);
    }
    /// F16/Round18: W15 collect-only Grinder recycle submission. The selected
    /// plan is already legal Host own/visible/pair evidence; only Submitted
    /// callback records pending+cooldown. No direct l2.assign/submit_order.
    pub fn start_grinder_recycle(&mut self,f:&HostSnapshot,sink:&mut impl CommandSink<Order>)->Report{
        if !f.autonomous||f.stamp.tick!=f.now||f.own_pages==0{return Report::Waiting;}
        self.observe_grinder_ops(f);
        if self.economy_ops.grinder_pending.is_some(){return Report::Waiting;}
        let Some(plan)=self.grinder_recycle_plan(f)else{return Report::Waiting;};
        if !f.own_handles.contains(&plan.actor.native)||!f.own_types.contains(&(plan.actor,plan.actor_ty))
            ||!f.auth.permits(plan.actor,Domain::Forces)||!f.own_handles.contains(&plan.grinder.native)
            ||!f.own_types.contains(&(plan.grinder,plan.grinder_ty)){return Report::Waiting;}
        let order=Order::Grind{ty:plan.actor_ty,at:plan.from,target:plan.grinder.native};
        let spec=TaskSpec{actor:plan.actor,domain:Domain::Forces,goal:order,claims:vec![],
            deadline:f.now.saturating_add(150),no_progress_limit:150};
        match self.w15_collect_new_task(f,passes::RUNTIME_STEP,spec,&BTreeSet::new(),
            DomainCollectOptions::default(),Box::new(GrindIntent{plan})){
            DomainCollectResult::Collected(_)=>Report::Waiting,
            DomainCollectResult::Deferred=>Report::Waiting,
            DomainCollectResult::Rejected=>{self.grinder_recycle_submitted(f.now);Report::Waiting}
        }
    }
    /// F16/Round18: W15 collect-only optional neutral-vehicle mind control.
    pub fn start_neutral_control(&mut self,f:&HostSnapshot,sink:&mut impl CommandSink<Order>)->Report{
        if !f.autonomous||f.stamp.tick!=f.now||f.own_pages==0{return Report::Waiting;}
        self.observe_grinder_ops(f);
        if self.economy_ops.neutral_pending.is_some(){return Report::Waiting;}
        let Some(plan)=self.neutral_control_plan(f)else{return Report::Waiting;};
        if !f.own_handles.contains(&plan.controller.native)||!f.own_types.contains(&(plan.controller,plan.controller_ty))
            ||!f.auth.permits(plan.controller,Domain::Forces)||plan.target<=0||plan.target_ty<=0{
            return Report::Waiting;}
        let order=Order::NeutralControl{ty:plan.controller_ty,at:plan.from,target:plan.target};
        let spec=TaskSpec{actor:plan.controller,domain:Domain::Forces,goal:order,claims:vec![],
            deadline:f.now.saturating_add(480),no_progress_limit:480};
        match self.w15_collect_new_task(f,passes::RUNTIME_STEP,spec,&BTreeSet::new(),
            DomainCollectOptions::default(),Box::new(NeutralIntent{plan})){
            DomainCollectResult::Collected(_)=>Report::Waiting,
            DomainCollectResult::Deferred=>Report::Waiting,
            DomainCollectResult::Rejected=>{self.neutral_control_submitted(f.now);Report::Waiting}
        }
    }
    /// Settle exact grinder refund facts and clean timeout/authority-lost tasks.
    /// Read-only HostSnapshot; called by start_* and intended for advance_inner.
    pub fn observe_grinder_ops(&mut self,f:&HostSnapshot)->bool{
        let mut changed=false;
        if let Some(p)=self.economy_ops.grinder_pending{
            let active=self.l2.task(p.task).is_some_and(|t|t.state.active()&&t.revision==p.revision);
            if !active{self.economy_ops.grinder_pending=None;changed=true;}
            else if let Some(_fact)=self.grinder_refund_settles(&p.plan,p.sent){
                self.l2.observe(p.task,Evidence::Satisfied,f.now);
                self.l2.cancel(p.task);
                self.economy_ops.grinder_pending=None;
                self.grinder_recycle_submitted(f.now);changed=true;
            }else if !f.own_handles.contains(&p.plan.actor.native)
                ||!f.own_types.contains(&(p.plan.actor,p.plan.actor_ty))
                ||!f.auth.permits(p.plan.actor,Domain::Forces)
                ||f.now.saturating_sub(p.sent)>=600{
                self.l2.cancel(p.task);
                self.economy_ops.grinder_pending=None;
                self.grinder_recycle_submitted(f.now);changed=true;
            }
        }
        if let Some(p)=self.economy_ops.neutral_pending{
            let active=self.l2.task(p.task).is_some_and(|t|t.state.active()&&t.revision==p.revision);
            if !active{self.economy_ops.neutral_pending=None;changed=true;}
            else if f.own_handles.contains(&p.plan.target){
                self.l2.observe(p.task,Evidence::Satisfied,f.now);
                self.l2.cancel(p.task);
                self.economy_ops.neutral_pending=None;
                self.neutral_control_submitted(f.now);changed=true;
            }else if !f.own_handles.contains(&p.plan.controller.native)
                ||!f.own_types.contains(&(p.plan.controller,p.plan.controller_ty))
                ||!f.auth.permits(p.plan.controller,Domain::Forces)
                ||f.now.saturating_sub(p.sent)>=480{
                self.l2.cancel(p.task);
                self.economy_ops.neutral_pending=None;
                self.neutral_control_submitted(f.now);changed=true;
            }
        }
        changed
    }
    pub fn miner_field_rejected(&self,id:ActorId,xy:(u16,u16),now:Tick)->bool{
        self.economy_ops.rejected_fields.get(&id).is_some_and(|&(at,until)|
            now<until&&(at.0.abs_diff(xy.0).max(at.1.abs_diff(xy.1))<=8))
    }
    pub fn miner_avoiding(&self,id:ActorId,now:Tick)->bool{
        self.economy_ops.avoid_until.get(&id).is_some_and(|until|now<*until)
    }
    /// Shared field eligibility for ordinary miner dispatch/recovery: a field
    /// in a remembered raid district, near a recently rejected field, or while
    /// the miner is inside its avoidance lease is never selected.
    pub fn miner_field_allowed(&self,id:ActorId,xy:(u16,u16),now:Tick)->bool{
        !self.mining_raid_at(xy)&&!self.miner_field_rejected(id,xy,now)
            &&!self.miner_avoiding(id,now)
    }
    fn submit_miner_escape(&mut self,f:&HostSnapshot,q:MinerAvoid,
        sink:&mut impl CommandSink<Order>)->Option<Report>
    {
        let actor=q.miner.id;
        let order=Order::Asset{a:AssetOrder::AvoidMiner(q)};
        let spec=TaskSpec{actor,domain:Domain::Forces,goal:order,claims:vec![],
            deadline:f.now.saturating_add(mining::MINER_ESCAPE_FRAMES),
            no_progress_limit:mining::MINER_ESCAPE_FRAMES};
        let opts=DomainCollectOptions::default();
        let _=sink;
        match self.w15_collect_new_task(f,passes::SERVICE,spec,&BTreeSet::new(),opts,
            Box::new(MinerEscapeIntent{q,sent:f.now})){
            DomainCollectResult::Collected(_)=>Some(Report::Waiting),
            _=>None,
        }
    }
    /// Exact settlement of miner escapes: refusal dispatch, observed arrival at
    /// the safe post (cell or destination within two cells), loss of identity/
    /// authority, or the 210-frame native avoidance lease. An unproven escape
    /// is never reported as arrival; no field harvest resumes inside its lease.
    fn settle_miner_escapes(&mut self,f:&HostSnapshot,frame:&Frame)->bool{
        let mut changed=false;
        let ids:Vec<_>=self.economy_ops.avoid_pending.keys().copied().collect();
        for id in ids{
            let Some(p)=self.economy_ops.avoid_pending.get(&id).copied() else{continue;};
            let q=p.q;
            let order=Order::Asset{a:AssetOrder::AvoidMiner(q)};
            let scope=AssetOrder::AvoidMiner(q).scope();
            let Some((attempt_task,attempt_action,attempt_tick,revision,owner,dispatch))=
                self.gateway.pending_attempt(scope).and_then(|a|
                    self.gateway.pending_actor(scope).map(|owner|
                        (a.task,a.action,a.tick,a.revision,owner,a.dispatch)))else{
                self.economy_ops.avoid_pending.remove(&id);
                self.l2.cancel(p.task);changed=true;continue;
            };
            if attempt_task!=p.task||attempt_action!=order||attempt_tick!=p.sent{continue;}
            if dispatch.is_some_and(|r|r.fully_refused()&&r.requested==1&&f.now>=r.tick)
                &&self.gateway.settle_refused_checked(scope,p.task,revision,owner,&order,f.now)
            {
                self.economy_ops.avoid_pending.remove(&id);
                self.l2.cancel(p.task);changed=true;continue;
            }
            let sample=frame.miners.iter().find(|s|s.id==id&&s.ty==q.miner.ty);
            let alive=f.own_types.contains(&(id,q.miner.ty))&&f.own_handles.contains(&id.native);
            let arrived=f.now>p.sent&&sample.is_some_and(|s|
                s.at==q.post.cell||(s.destination==q.post.cell.0&&s.distance.is_some_and(|d|d<=2)));
            if arrived&&self.gateway.effect_checked_observed(scope,p.task,revision,owner,&order,f.now,f.now){
                self.economy_ops.avoid_pending.remove(&id);
                self.l2.observe(p.task,Evidence::Satisfied,f.now);
                self.l2.cancel(p.task);changed=true;continue;
            }
            let timed_out=f.now.saturating_sub(p.sent)>=mining::MINER_ESCAPE_FRAMES;
            if !alive||!f.auth.permits(id,Domain::Forces)||timed_out{
                // F4: retire the unresolved shared scope (TimedOutUnknown
                // archive + ticket/scope release) so the same actor can be
                // submitted again after the escape lease expires. settle_lost
                // already clears a terminal-lost attempt; retire_timeout is
                // an idempotent cleanup if it remains pending.
                if !alive&&dispatch.is_some_and(|r|r.requested==1&&r.tick<=f.now
                        &&(r.fully_applied()||r.fully_refused()))
                {
                    let _=self.gateway.settle_lost_checked(scope,p.task,revision,owner,&order,f.now);
                }
                self.gateway.retire_timeout(scope);
                self.economy_ops.avoid_pending.remove(&id);
                self.l2.cancel(p.task);changed=true;
            }
        }
        changed
    }
    pub fn stalled_miners(&self,now:Tick)->Vec<ActorId>{
        self.economy_ops.stalled.values().filter(|p|now>=p.last&&now-p.last<=SAMPLE_GAP
            &&now.saturating_sub(p.since)>=STALL&&self.economy_ops.retry.get(&p.sample.id).is_none_or(|t|now>=*t))
            .map(|p|p.sample.id).collect()
    }
    /// F13/AP-ECO-02: consume the shared L0 mining danger helpers for every
    /// Host-supplied escape quote. A nonempty current threat list requires
    /// the miner to be in real harm at `from` AND `post` to be chosen by
    /// `safe_miner_post`; stale/unsafe/unknown quotes are refused. A legacy
    /// frame with no threat list keeps the Host quote contract (Host still
    /// derives it with `miner_in_danger`), so old fixtures remain valid.
    fn miner_avoid_shared_gate(q:&MinerAvoid,frame:&Frame)->bool{
        if !frame.miner_threats_complete{return false;}
        if frame.miner_threats.is_empty(){return true;}
        let danger=frame.miner_threats.iter().any(|t|mining::miner_in_danger(
            mining::MinerThreat{id:t.id,xy:t.xy,harms:true},q.from.xy));
        if !danger{return false;}
        let threats:Vec<(u16,u16)>=frame.miner_threats.iter().map(|t|t.xy).collect();
        mining::safe_miner_post(q.from.xy,&[(q.post.xy.0,q.post.xy.1)],&threats)==Some(q.post.xy)
    }

    /// Reversible recovery only for continuous empty, motionless, off-ore
    /// native Harvest with no destination. Incomplete observations reset the
    /// timer; no loaded miner, no speculative path or hostile diversion.
    pub(super) fn recover_miner(&mut self,f:&HostSnapshot,d:&District,sink:&mut impl CommandSink<Order>)->Report{
        let Some(frame)=f.aux_production.economy.as_ref().filter(|e|e.at==f.now)else{return Report::Waiting;};
        let now=f.now;
        let escaped=self.settle_miner_escapes(f,frame);
        let mut issued=0usize;
        for q in frame.miner_avoids.iter().copied().take(4){
            if issued>=mining::MINER_ESCAPE_PER_FRAME{break;}
            if !Self::miner_avoid_shared_gate(&q,frame){continue;}
            if !q.valid(f)||!f.auth.permits(q.miner.id,Domain::Forces){continue;}
            if self.economy_ops.avoid_pending.contains_key(&q.miner.id)
                ||self.economy_ops.avoid_until.get(&q.miner.id).is_some_and(|until|now<*until)
                ||self.gateway.pending(AssetOrder::AvoidMiner(q).scope())
                ||self.specialist_blocked().contains(&q.miner.id.native){continue;}
            if self.submit_miner_escape(f,q,sink).is_some(){
                issued+=1;
            }
        }
        if issued>0{return Report::Waiting;}
        self.economy_ops.pending.retain(|id,p|{
            let sample=frame.miners.iter().find(|s|s.id==*id&&s.ty==p.source.ty);
            let progress=sample.is_some_and(|s| f.now>p.sent
                && f.own_types.contains(&(s.id,s.ty))
                && f.assets.iter().any(|a|a.id==s.id&&a.ty==s.ty&&a.cell==s.at&&a.role==Role::Truck)
                && ((s.at==p.target && s.cargo>p.source.cargo)
                    || (s.destination==p.target.0 && s.distance.is_some_and(|d|d<p.target_distance))));
            if progress{self.l2.observe(p.task,Evidence::Satisfied,now);return false;}
            if !f.auth.permits(*id,Domain::Forces)||now.saturating_sub(p.sent)>=180{
                self.l2.cancel(p.task);return false;
            }
            true
        });
        for id in self.stalled_miners(now){
            if self.economy_ops.pending.contains_key(&id)||self.miner_avoiding(id,now)
                ||!f.auth.permits(id,Domain::Forces){continue;}
            let Some(s)=frame.miners.iter().find(|s|s.id==id&&s.stalled).copied()else{continue;};
            if !f.assets.iter().any(|a|a.id==id&&a.ty==s.ty&&a.role==Role::Truck&&a.cell==s.at){continue;}
            let Some((from,fields))=d.fields.get(&id)else{continue;};
            let Some(field)=fields.iter()
                .filter(|p|p.cell!=s.at&&self.miner_field_allowed(id,p.xy,now))
                .min_by_key(|p|ore_rank(*from,p.xy,p.haul,p.workers))else{continue;};
            let order=Order::RecoverHarvest{ty:s.ty,at:s.at,cell:field.cell};
            let spec=TaskSpec{actor:id,domain:Domain::Forces,goal:order,
                claims:vec![],deadline:now.saturating_add(180),no_progress_limit:180};
            let distance=u32::from(from.0.abs_diff(field.xy.0).max(from.1.abs_diff(field.xy.1)));
            let opts=DomainCollectOptions::default();
            match self.w15_collect_new_task(f,passes::SERVICE,spec,&BTreeSet::new(),opts,
                Box::new(RecoverHarvestIntent{actor:id,source:s,sent:now,
                    target:field.cell,target_distance:distance})){
                DomainCollectResult::Collected(_)=>return Report::Waiting,
                _=>{self.economy_ops.retry.insert(id,now.saturating_add(COOLDOWN));}
            }
        }
        if escaped{Report::Observed}else{Report::Waiting}
    }
}

#[cfg(test)]
mod round06_progress_tests {
    use super::*;
    fn sample()->MinerSample{
        MinerSample{id:ActorId{session:1,native:3,incarnation:1},ty:7,
            at:CellKey(10),stalled:false,cargo:0,destination:40,distance:Some(10)}
    }
    #[test]
    fn retarget_is_not_progress_but_new_closest_approach_and_cargo_are(){
        let mut s=sample();
        let mut p=Progress::new(s,1);
        s.destination=41;s.distance=Some(4);
        p.observe(s,16);assert_eq!(p.last,1);
        s.distance=Some(3);p.observe(s,31);assert_eq!(p.last,31);
        s.distance=Some(5);p.observe(s,46);assert_eq!(p.last,31);
        s.distance=Some(4);p.observe(s,61);assert_eq!(p.last,31);
        s.cargo=1;p.observe(s,76);assert_eq!(p.last,76);
    }
    #[test]
    fn missing_interval_and_new_incarnation_reset_progress_evidence(){
        let mut s=sample();let mut p=Progress::new(s,1);
        p.observe(s,60);assert_eq!(p.last,60);
        s.id.incarnation+=1;p.observe(s,75);assert_eq!(p.last,75);
    }
}

#[cfg(test)]
mod round21_miner_escape_tests {
    use super::*;
    use crate::core::{Authority, CommandSink, Fact, NativeDispatchReceipt, NativeDispatchState, NativeTicket, snapshot::SnapshotStamp};
    use crate::ra2::runtime::{Asset, Line, service, reinforce, front::rotation::Post};

    struct Sink{ticket:NativeTicket,orders:Vec<Order>}
    impl CommandSink<Order> for Sink{
        fn submit(&mut self,_:ActorId,_:&Order)->bool{panic!("ticket required")}
        fn submit_with_ticket(&mut self,_:ActorId,order:&Order)->(bool,Option<NativeTicket>){
            self.orders.push(*order);
            let mut t=self.ticket;t.key=t.key.wrapping_add(1);
            let _=t; (true,Some(self.ticket))
        }
    }
    fn district()->District{
        District{vehicle:Line::Empty,roster:Some(reinforce::Roster{infantry:Line::Empty,
            reserve:Some(0),mobile:vec![],choices:vec![],matchup:None,held_tiers:Some([[0;3];2]),
            native_products:vec![]}),truck:None,fields:Default::default(),working:vec![],
            ore:None,bay_waiting:None}
    }
    fn snapshot(now:Tick,miner:ActorId,cell:CellKey,auth:Authority,frame:Frame)->HostSnapshot{
        let mut aux=super::super::aux_production::Frame::default();
        aux.economy=Some(frame);
        let asset=Asset{id:miner,ty:50,role:Role::Truck,cell,ready:true,radar:false};
        HostSnapshot{native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:vec![miner.native],own_types:vec![(miner,50)],
            auxiliary:Default::default(),native_land:None,defense:Default::default(),
            aux_production:aux,own_pages:1,autonomous:true,power:Some(100),now,auth,
            assets:vec![asset],offers:vec![],cash:5000,line:Line::Empty,site:None,front:None,
            district:Some(district())}
    }
    fn frame(now:Tick,miner:ActorId,at:CellKey,post:CellKey,quote:bool)->Frame{
        let q=MinerAvoid{tick:now,miner:crate::ra2::runtime::specialist::Identity{id:miner,ty:50},
            from:Post{cell:at,xy:(at.x(),at.y())},
            post:Post{cell:post,xy:(post.x(),post.y())}};
        Frame{at:now,miners:vec![MinerSample{id:miner,ty:50,at,stalled:false,
                cargo:0,destination:0,distance:None}],
            miner_avoids:if quote{vec![q]}else{vec![]},miner_threats_complete:true,..Default::default()}
    }
    #[test]
    fn threatened_miner_submits_escape_then_arrival_observes_effect() {
        let miner=ActorId{session:1,native:700,incarnation:1};
        let auth=Authority{epoch:1,allowed:[(miner,Domain::Forces)].into()};
        let from=CellKey::at(20,20);
        let post=CellKey::at(26,20);
        let mut r=Runtime::new(30,1,1);
        let f=snapshot(30,miner,from,auth.clone(),frame(30,miner,from,post,true));
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:7},orders:vec![]};
        r.w15_begin_frame(&f).unwrap();
        assert_eq!(r.recover_miner(&f,&district(),&mut sink),Report::Waiting);
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert!(matches!(sink.orders.as_slice(),[Order::Asset{a:AssetOrder::AvoidMiner(q)}]
            if q.miner.id==miner&&q.post.cell==post));
        assert!(r.miner_avoiding(miner,31));
        assert!(r.gateway.dispatch_receipt(NativeDispatchReceipt{
            ticket:NativeTicket{owner:100,key:7},tick:40,
            state:NativeDispatchState::ReceiverResults,requested:1,applied:1,
            refused:0,product_entity:None}).is_some(),"escape command dispatched");
        assert!(r.mining_raid_at((20,20)));
        assert!(r.miner_field_rejected(miner,(20,20),31));
        // Same quote during the 210-frame avoidance lease is not re-issued.
        let f2=snapshot(45,miner,from,auth.clone(),frame(45,miner,from,post,true));
        let mut sink2=Sink{ticket:NativeTicket{owner:100,key:8},orders:vec![]};
        assert_eq!(r.recover_miner(&f2,&district(),&mut sink2),Report::Waiting);
        assert!(sink2.orders.is_empty());
        // Destination at the post within two cells (or exact post cell) settles.
        let mut arrived=frame(60,miner,from,post,false);
        arrived.miners[0].destination=post.0;
        arrived.miners[0].distance=Some(1);
        let f3=snapshot(60,miner,from,auth,arrived);
        assert_eq!(r.recover_miner(&f3,&district(),&mut sink2),Report::Observed);
        assert!(r.economy_ops.avoid_pending.is_empty());
        assert!(!r.gateway.pending(AssetOrder::AvoidMiner(MinerAvoid{tick:30,
            miner:crate::ra2::runtime::specialist::Identity{id:miner,ty:50},
            from:Post{cell:from,xy:(20,20)},post:Post{cell:post,xy:(26,20)}}).scope()));
    }
    #[test]
    fn stalled_recovery_field_filter_excludes_raid_rejected_and_avoiding() {
        let miner=ActorId{session:1,native:702,incarnation:1};
        let mut r=Runtime::new(30,1,1);
        assert!(r.miner_field_allowed(miner,(20,20),30));
        r.economy_ops.raids.note_raid(30,(20,20));
        assert!(!r.miner_field_allowed(miner,(20,20),30));
        assert!(r.miner_field_allowed(miner,(60,60),30));
        r.economy_ops.rejected_fields.insert(miner,((40,40),500));
        assert!(!r.miner_field_allowed(miner,(48,40),30));
        assert!(r.miner_field_allowed(miner,(49,40),30));
        assert!(r.miner_field_allowed(miner,(40,40),500));
        r.economy_ops.avoid_until.insert(miner,200);
        assert!(!r.miner_field_allowed(miner,(60,60),31));
        assert!(r.miner_field_allowed(miner,(60,60),200));
    }
    #[test]
    fn invalid_escape_quote_and_wrong_authority_are_not_submitted() {
        let miner=ActorId{session:1,native:701,incarnation:1};
        let auth=Authority{epoch:1,allowed:[(miner,Domain::Production)].into()};
        let from=CellKey::at(20,20);
        let post=CellKey::at(26,20);
        let mut r=Runtime::new(30,1,1);
        let f=snapshot(30,miner,from,auth,frame(30,miner,from,post,true));
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:9},orders:vec![]};
        assert_eq!(r.recover_miner(&f,&district(),&mut sink),Report::Waiting);
        assert!(sink.orders.is_empty());
        assert!(r.economy_ops.avoid_pending.is_empty());
        // A non-truck identity is rejected by MinerAvoid::valid.
        let auth_forces=Authority{epoch:1,allowed:[(miner,Domain::Forces)].into()};
        let mut bad=frame(30,miner,from,post,true);
        bad.miner_avoids[0].miner.ty=51;
        let f2=snapshot(30,miner,from,auth_forces,bad);
        assert_eq!(r.recover_miner(&f2,&district(),&mut sink),Report::Waiting);
        assert!(sink.orders.is_empty());
    }
    #[test]
    fn grinder_quotes_require_current_frame_and_exact_own_unit_refund_policy() {
        use crate::ra2::l0::policy::recycle_policy::RecycleCategory;
        let miner=ActorId{session:1,native:730,incarnation:1};
        let healthy=ActorId{session:1,native:731,incarnation:1};
        let valuable=ActorId{session:1,native:732,incarnation:1};
        let cheap=ActorId{session:1,native:733,incarnation:1};
        let ghost=ActorId{session:1,native:734,incarnation:1};
        let auth=Authority{epoch:1,allowed:[(miner,Domain::Forces)].into()};
        let q=|id:ActorId,refund:i64,controlled:bool,fighter:bool,hp:u16,valuable:bool,eligible:bool|{
            GrinderQuoteFact{id,ty:50,refund,controlled_by_own:controlled,
                category:RecycleCategory::Vehicle,fighter,health_permille:hp,
                valuable_role:valuable,static_eligible:eligible}
        };
        let mut fr=frame(30,miner,CellKey::at(20,20),CellKey::at(26,20),false);
        fr.grinder=Some(GrinderFrame{at:30,quotes:vec![
            q(miner,250,true,false,900,false,true),
            q(healthy,400,true,true,900,false,true),
            q(valuable,400,true,false,200,true,true),
            q(cheap,50,true,false,900,false,true),
            q(miner,250,false,false,900,false,true), // conflicting duplicate later overwrites policy->false? avoid duplicate in separate frame
            q(ghost,400,true,false,900,false,true),
        ]});
        // Avoid ambiguous duplicate for miner: keep one exact quote.
        if let Some(g)=fr.grinder.as_mut(){g.quotes.retain(|x|!(x.id==miner&&!x.controlled_by_own));}
        let mut f=snapshot(30,miner,CellKey::at(20,20),auth.clone(),fr);
        for id in [healthy,valuable,cheap]{
            f.own_handles.push(id.native);f.own_types.push((id,50));
        }
        // ghost remains absent from own_handles/own_types below.
        let mut r=Runtime::new(30,1,1);
        r.economy_ops.observe_miners(&f);
        assert_eq!(r.grinder_refund_quote(miner,30),Some(250));
        assert_eq!(r.grinder_asset_value(miner,30),Some(250));
        assert_eq!(r.grinder_recycle_value(miner,30),Some((250,true)));
        assert_eq!(r.grinder_recycle_value(healthy,30),Some((400,false)),
            "healthy fighter kept");
        assert_eq!(r.grinder_recycle_value(valuable,30),Some((400,false)),
            "valuable role kept even badly damaged");
        assert_eq!(r.grinder_recycle_value(cheap,30),Some((50,false)),
            "refund below MIN_REFUND never worth recycling");
        assert_eq!(r.grinder_refund_quote(ghost,30),None,
            "quote for a non-own object is rejected");
        // Non-current frame: stale tick returns unknown, no cached quote.
        let mut stale=frame(31,miner,CellKey::at(20,20),CellKey::at(26,20),false);
        stale.grinder=Some(GrinderFrame{at:30,quotes:vec![q(miner,250,true,false,900,false,true)]});
        let f2=snapshot(31,miner,CellKey::at(20,20),auth,stale);
        r.economy_ops.observe_miners(&f2);
        assert_eq!(r.grinder_refund_quote(miner,31),None);
        assert_eq!(r.grinder_refund_quote(miner,30),None);
        assert_eq!(r.grinder_recycle_value(miner,31),None);
    }

    #[test]
    fn earned_observation_is_current_frame_only_and_never_inferred() {
        let miner=ActorId{session:1,native:740,incarnation:1};
        let auth=Authority{epoch:1,allowed:[(miner,Domain::Forces)].into()};
        let mut fr=frame(30,miner,CellKey::at(20,20),CellKey::at(26,20),false);
        fr.earned=Some(350);
        let f=snapshot(30,miner,CellKey::at(20,20),auth.clone(),fr);
        let mut r=Runtime::new(30,1,1);
        r.economy_ops.observe_miners(&f);
        assert_eq!(r.earned_net(30),Some(350));
        // Stale tick/frame without earned observation is Unknown, never 0.
        let f2=snapshot(31,miner,CellKey::at(20,20),auth.clone(),
            frame(31,miner,CellKey::at(20,20),CellKey::at(26,20),false));
        r.economy_ops.observe_miners(&f2);
        assert_eq!(r.earned_net(31),None);
        assert_eq!(r.earned_net(30),None);
        // Negative real net earned is preserved honestly (not clamped/guessed).
        let mut fr3=frame(32,miner,CellKey::at(20,20),CellKey::at(26,20),false);
        fr3.earned=Some(-50);
        let f3=snapshot(32,miner,CellKey::at(20,20),auth,fr3);
        r.economy_ops.observe_miners(&f3);
        assert_eq!(r.earned_net(32),Some(-50));
    }

    #[test]
    fn slave_miner_avoidance_requires_forces_and_production_and_uses_real_post() {
        let miner=ActorId{session:1,native:750,incarnation:1};
        let from=CellKey::at(20,20);
        let post=CellKey::at(26,20);
        let mut both=Authority{epoch:1,..Default::default()};
        both.allowed.insert((miner,Domain::Forces));
        both.allowed.insert((miner,Domain::Production));
        let mut f=snapshot(30,miner,from,both,frame(30,miner,from,post,true));
        f.assets[0].role=Role::SlaveMiner(91);
        let mut r=Runtime::new(30,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:11},orders:vec![]};
        r.w15_begin_frame(&f).unwrap();
        assert_eq!(r.recover_miner(&f,&district(),&mut sink),Report::Waiting);
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert!(matches!(sink.orders.as_slice(),[Order::Asset{a:AssetOrder::AvoidMiner(q)}]
            if q.miner.id==miner&&q.post.cell==post));
        // SlaveMiner lacks Production authority: quote is invalid, no submit.
        let forces=Authority{epoch:1,allowed:[(miner,Domain::Forces)].into()};
        let mut f2=snapshot(30,miner,from,forces,frame(30,miner,from,post,true));
        f2.assets[0].role=Role::SlaveMiner(91);
        let mut r2=Runtime::new(30,1,1);
        let mut sink2=Sink{ticket:NativeTicket{owner:100,key:12},orders:vec![]};
        assert_eq!(r2.recover_miner(&f2,&district(),&mut sink2),Report::Waiting);
        assert!(sink2.orders.is_empty());
    }

    #[test]
    fn raid_review_witness_clears_only_after_two_separated_full_visible_covers() {
        use crate::ra2::runtime::economy_ops::RaidReviewFrame;
        let miner=ActorId{session:1,native:760,incarnation:1};
        let auth=Authority{epoch:1,allowed:[(miner,Domain::Forces)].into()};
        let review=|complete:bool,missing:Option<(u16,u16)>,enemy:Option<((u16,u16),i32)>|{
            let mut cells=Vec::new();
            for y in 32..=52u16{for x in 32..=52u16{
                if missing!=Some((x,y)){cells.push((x,y));}
            }}
            RaidReviewFrame{at:0,complete,bounds:Some((64,64)),visible_cells:cells,
                enemies:enemy.into_iter().collect()}
        };
        let run=|rt:&mut Runtime,r:&mut RaidReviewFrame,now:Tick|{
            r.at=now;
            let mut fr=frame(now,miner,CellKey::at(20,20),CellKey::at(26,20),false);
            fr.raid_review=Some(r.clone());
            let f=snapshot(now,miner,CellKey::at(20,20),auth.clone(),fr);
            rt.economy_ops.observe_miners(&f);
        };
        // Positive: full visible cover, no enemy reach; two samples >=120
        // frames apart reopen the district before its 3600-frame lease.
        let mut r=Runtime::new(30,1,1);
        r.economy_ops.raids.note_raid(100,(40,40));
        assert!(r.mining_raid_at((42,42)));
        let mut ok=review(true,None,None);
        run(&mut r,&mut ok,240);assert!(r.mining_raid_at((42,42)),"one clear sample is not enough");
        run(&mut r,&mut ok,360);assert!(!r.mining_raid_at((42,42)),"two separated clear samples reopen");
        // Negative: missing one cell, hidden/incomplete frame, or enemy reach
        // covering the district never clears.
        for rframe in [
            review(true,Some((42,42)),None),
            review(false,None,None),
            review(true,None,Some(((50,42),8))),
        ]{
            let mut d=Runtime::new(30,1,1);
            d.economy_ops.raids.note_raid(100,(40,40));
            let mut first=rframe.clone();
            run(&mut d,&mut first,240);
            let mut second=rframe.clone();
            run(&mut d,&mut second,360);
            assert!(d.mining_raid_at((42,42)),"negative witness must keep district");
        }
    }

    #[test]
    fn timed_out_miner_escape_retires_scope_and_allows_resubmission() {
        let miner=ActorId{session:1,native:761,incarnation:1};
        let auth=Authority{epoch:1,allowed:[(miner,Domain::Forces)].into()};
        let from=CellKey::at(20,20);
        let post=CellKey::at(26,20);
        let mut r=Runtime::new(30,1,1);
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:21},orders:vec![]};
        let f30=snapshot(30,miner,from,auth.clone(),frame(30,miner,from,post,true));
        r.w15_begin_frame(&f30).unwrap();
        assert_eq!(r.recover_miner(&f30,&district(),&mut sink),Report::Waiting);
        assert_eq!(r.w15_commit_main(&f30,&mut sink),Report::Submitted);
        let old_task=r.economy_ops.avoid_pending.get(&miner).unwrap().task;
        let scope=AssetOrder::AvoidMiner(r.economy_ops.avoid_pending.get(&miner).unwrap().q).scope();
        assert!(r.gateway.pending(scope));
        // At the 210-frame escape lease timeout with no arrival: scope must be
        // retired (not left TimedOutUnknown pending), pending/task cleaned.
        let f240=snapshot(240,miner,from,auth.clone(),frame(240,miner,from,post,false));
        assert!(r.recover_miner(&f240,&district(),&mut sink)!=Report::Submitted);
        assert!(!r.gateway.pending(scope),"retired timed-out scope is not pending");
        assert!(!r.economy_ops.avoid_pending.contains_key(&miner));
        assert!(!r.l2.task(old_task).is_some_and(|t|t.state.active()));
        // After lease expiry a later avoid for the same actor submits cleanly.
        sink.ticket=NativeTicket{owner:100,key:22};
        let f241=snapshot(241,miner,from,auth.clone(),frame(241,miner,from,post,true));
        r.w15_begin_frame(&f241).unwrap();
        assert_eq!(r.recover_miner(&f241,&district(),&mut sink),Report::Waiting);
        assert_eq!(r.w15_commit_main(&f241,&mut sink),Report::Submitted);
        assert_eq!(sink.orders.len(),2);
        assert!(r.gateway.pending(scope));
    }

}


#[cfg(test)]
mod grinder_recycle_tests {
    use super::*;
    use crate::core::{Authority, Domain, Fact, snapshot::SnapshotStamp};
    use crate::ra2::l0::policy::recycle_policy::RecycleCategory;
    use crate::ra2::{CellKey, l0::plan_policy::BuildPlanItem as Item,
        runtime::{Asset, AuxiliaryLines, Line, Role}};

    fn host(now:Tick,unit:ActorId,grinder:ActorId,frame:Frame)->HostSnapshot {
        let mut aux=super::super::aux_production::Frame::default();
        aux.economy=Some(frame);
        HostSnapshot{native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:vec![unit.native,grinder.native],
            own_types:vec![(unit,50),(grinder,40)],
            auxiliary:AuxiliaryLines::default(),native_land:None,defense:Default::default(),
            aux_production:aux,own_pages:1,autonomous:true,power:Some(100),now,
            auth:Authority{epoch:1,allowed:[(unit,Domain::Forces),(grinder,Domain::Production)].into()},
            assets:vec![Asset{id:grinder,ty:40,role:Role::Building(Item::Power),
                cell:CellKey(12),ready:true,radar:false}],
            offers:vec![],cash:5000,line:Line::Empty,site:None,front:None,district:None}
    }
    fn unit(id:ActorId)->GrinderRecycleUnitFact {
        GrinderRecycleUnitFact{id,ty:50,cell:CellKey(10),xy:(10,10),refund:250,
            category:RecycleCategory::Vehicle,controllable:true,in_service:false,
            inside_transport:false,yard_maker:false,harvester:false,engineer:false,
            spy:false,resource_gatherer:false,spawned:false,controlled_by_own:true,
            fighter:false,health_permille:900,valuable_role:false}
    }
    fn site(id:ActorId)->GrinderRecycleSiteFact {
        GrinderRecycleSiteFact{id,ty:40,cell:CellKey(12),xy:(12,10),
            orderable:true,grinding:true}
    }
    fn pair(u:ActorId,g:ActorId)->GrinderRecyclePairFact {
        GrinderRecyclePairFact{unit:u,unit_ty:50,grinder:g,grinder_ty:40,
            distance_squared:4,reachable:true,native_accept_by:Some(true),
            safe_post:true,enemy_near_unit:false,enemy_near_grinder:false}
    }
    fn frame(now:Tick,u:ActorId,g:ActorId)->Frame {
        Frame{at:now,grinder_recycle:Some(GrinderRecycleFrame{at:now,complete:true,
            units:vec![unit(u)],sites:vec![site(g)],pairs:vec![pair(u,g)]}),
            ..Default::default()}
    }
    #[test]
    fn grinder_recycle_plan_consumes_exact_pair_and_recycle_filters(){
        let now=30;
        let u=ActorId{session:1,native:50,incarnation:1};
        let g=ActorId{session:1,native:40,incarnation:1};
        let mut r=Runtime::new(30,1,1);
        let f=host(now,u,g,frame(now,u,g));
        let p=r.grinder_recycle_plan(&f).expect("exact positive pair admits");
        assert_eq!((p.actor,p.actor_ty,p.grinder,p.grinder_ty),(u,50,g,40));
        assert_eq!(p.refund,250);
        assert_eq!((p.from,p.destination),(CellKey(10),CellKey(12)));
        // Unknown/old Host 382 (None) or explicit refusal never admits; no
        // existential 377 shortcut exists in the pair facts.
        for admission in [None,Some(false)]{
            let mut fr=frame(now,u,g);
            fr.grinder_recycle.as_mut().unwrap().pairs[0].native_accept_by=admission;
            assert!(r.grinder_recycle_plan(&host(now,u,g,fr)).is_none());
        }
        // Route/safety/acceptance gates.
        let cases:[fn(&mut Frame);5]=[
            |fr:&mut Frame|fr.grinder_recycle.as_mut().unwrap().pairs[0].reachable=false,
            |fr:&mut Frame|fr.grinder_recycle.as_mut().unwrap().pairs[0].safe_post=false,
            |fr:&mut Frame|fr.grinder_recycle.as_mut().unwrap().pairs[0].enemy_near_unit=true,
            |fr:&mut Frame|fr.grinder_recycle.as_mut().unwrap().pairs[0].enemy_near_grinder=true,
            |fr:&mut Frame|fr.grinder_recycle.as_mut().unwrap().complete=false,
        ];
        for mutate in cases{
            let mut fr=frame(now,u,g);mutate(&mut fr);
            assert!(r.grinder_recycle_plan(&host(now,u,g,fr)).is_none());
        }
        // Refund >=80, healthy fighter kept, valuable/support/exclusions kept.
        let cases2:[fn(&mut Frame);12]=[
            |fr:&mut Frame|fr.grinder_recycle.as_mut().unwrap().units[0].refund=79,
            |fr:&mut Frame|{let x=&mut fr.grinder_recycle.as_mut().unwrap().units[0];x.fighter=true;x.health_permille=800;},
            |fr:&mut Frame|fr.grinder_recycle.as_mut().unwrap().units[0].valuable_role=true,
            |fr:&mut Frame|fr.grinder_recycle.as_mut().unwrap().units[0].controlled_by_own=false,
            |fr:&mut Frame|fr.grinder_recycle.as_mut().unwrap().units[0].yard_maker=true,
            |fr:&mut Frame|fr.grinder_recycle.as_mut().unwrap().units[0].harvester=true,
            |fr:&mut Frame|fr.grinder_recycle.as_mut().unwrap().units[0].engineer=true,
            |fr:&mut Frame|fr.grinder_recycle.as_mut().unwrap().units[0].spy=true,
            |fr:&mut Frame|fr.grinder_recycle.as_mut().unwrap().units[0].resource_gatherer=true,
            |fr:&mut Frame|fr.grinder_recycle.as_mut().unwrap().units[0].spawned=true,
            |fr:&mut Frame|fr.grinder_recycle.as_mut().unwrap().units[0].inside_transport=true,
            |fr:&mut Frame|fr.grinder_recycle.as_mut().unwrap().units[0].in_service=true,
        ];
        for mutate in cases2{
            let mut fr=frame(now,u,g);mutate(&mut fr);
            assert!(r.grinder_recycle_plan(&host(now,u,g,fr)).is_none());
        }
        // Boundary positives: refund 80 and damaged fighter hp300 still admit.
        let mut low=frame(now,u,g);
        low.grinder_recycle.as_mut().unwrap().units[0].refund=80;
        low.grinder_recycle.as_mut().unwrap().units[0].fighter=true;
        low.grinder_recycle.as_mut().unwrap().units[0].health_permille=300;
        assert!(r.grinder_recycle_plan(&host(now,u,g,low)).is_some());
        // >44 cells route and forged distance mismatch are rejected.
        let mut far=frame(now,u,g);
        let gr=far.grinder_recycle.as_mut().unwrap();
        gr.sites[0].xy=(56,10);gr.sites[0].cell=CellKey(12);
        gr.pairs[0].distance_squared=46*46;
        assert!(r.grinder_recycle_plan(&host(now,u,g,far)).is_none());
        // One opportunity at a time: GRIND_RETRY=150 after submission.
        r.grinder_recycle_submitted(30);
        assert_eq!(r.grinder_recycle_after(),180);
        assert!(r.grinder_recycle_plan(&host(30,u,g,frame(30,u,g))).is_none());
        assert!(r.grinder_recycle_plan(&host(179,u,g,frame(179,u,g))).is_none());
        assert!(r.grinder_recycle_plan(&host(180,u,g,frame(180,u,g))).is_some());
    }
    #[test]
    fn grinder_refund_event_validation_dedupe_quote_separation_and_settlement(){
        let u=ActorId{session:1,native:50,incarnation:1};
        let g=ActorId{session:1,native:40,incarnation:1};
        let now=30;
        let mut r=Runtime::new(30,1,1);
        let f=host(now,u,g,frame(now,u,g));
        let plan=r.grinder_recycle_plan(&f).unwrap();
        // A 331 quote/plan alone is not an actual credit.
        assert!(r.grinder_refund_facts().is_empty());
        assert!(r.grinder_refund_settles(&plan,30).is_none());
        // Invalid payloads/old ticks/out-of-range are rejected unchanged.
        for args in [(0,50,50,250,0),(29,50,50,250,0),(30,0,50,250,0),
            (30,50,0,250,0),(30,50,50,0,0),(30,50,50,i64::from(i32::MAX)+1,0),
            (30,50,50,i64::from(i32::MIN)-1,0),(30,50,50,250,-1),(30,50,50,250,3)]{
            assert!(!r.grinder_refund_credited(args.0,args.1,args.2,args.3,args.4));
        }
        // Cargo/parasite credits are recorded but do not settle the victim.
        assert!(r.grinder_refund_credited(31,50,50,120,1));
        assert!(r.grinder_refund_settles(&plan,30).is_none());
        // Exact victim credit (negative native refund allowed too) settles.
        assert!(r.grinder_refund_credited(32,50,50,250,0));
        assert_eq!(r.grinder_refund_settles(&plan,30),Some(GrinderRefundFact{
            at:32,victim:50,victim_ty:50,refund:250,source:0}));
        assert!(r.grinder_refund_credited(33,50,50,-25,2));
        assert_eq!(r.grinder_refund_facts().len(),3);
        assert_eq!(r.grinder_refund_facts()[2].refund,-25);
        assert_eq!(r.grinder_refund_facts(),&[
            GrinderRefundFact{at:31,victim:50,victim_ty:50,refund:120,source:1},
            GrinderRefundFact{at:32,victim:50,victim_ty:50,refund:250,source:0},
            GrinderRefundFact{at:33,victim:50,victim_ty:50,refund:-25,source:2}][..]);
        // Exact tuple duplicate no double count.
        assert!(!r.grinder_refund_credited(32,50,50,250,0));
        assert!(!r.grinder_refund_credited(31,50,50,120,1));
        assert_eq!(r.grinder_refund_facts().len(),3);
    }
    #[test]
    fn grinder_refund_suspend_restore_and_detached_session_isolation(){
        let u=ActorId{session:1,native:50,incarnation:1};
        let g=ActorId{session:1,native:40,incarnation:1};
        let mut r=Runtime::new(30,1,1);
        let mut suspended=r.suspend_production();
        // Host forwards an event into the suspended origin ledger.
        assert!(!suspended.grinder_refund_credited(29,50,50,250,0));
        assert!(!suspended.grinder_refund_credited(40,50,50,0,0));
        assert!(suspended.grinder_refund_credited(40,50,50,250,0));
        assert!(!suspended.grinder_refund_credited(40,50,50,250,0));
        assert_eq!(suspended.grinder_refund_facts().len(),1);
        // Compatible restore makes the retained fact visible and still deduped.
        let mut same=Runtime::new(30,1,1);
        same.restore_production(suspended);
        assert_eq!(same.grinder_refund_facts().len(),1);
        assert_eq!(same.grinder_refund_facts()[0].victim,50);
        assert!(!same.grinder_refund_credited(40,50,50,250,0));
        assert!(same.grinder_refund_credited(41,50,50,275,0));
        assert_eq!(same.grinder_refund_facts().len(),2);
        // Incompatible restore keeps old facts only in detached history;
        // they do not masquerade as current-session credits and duplicates
        // are still rejected across active+detached.
        let suspended=same.suspend_production();
        let mut other=Runtime::new(30,2,2);
        other.restore_production(suspended);
        assert!(other.grinder_refund_facts().is_empty());
        assert_eq!(other.detached_grinder_refund_facts().len(),2);
        assert!(!other.grinder_refund_credited(40,50,50,250,0));
        assert!(!other.grinder_refund_credited(41,50,50,275,0));
        assert!(other.grinder_refund_credited(50,50,50,300,0));
        assert_eq!(other.grinder_refund_facts().len(),1);
        assert_eq!(other.grinder_refund_facts()[0].refund,300);
        // Bounded ledger keeps at most MAX_GRINDER_REFUND_FACTS, newest last.
        for i in 0..(MAX_GRINDER_REFUND_FACTS as u64+5){
            assert!(other.grinder_refund_credited(60+i,60,60,100+i as i64,0));
        }
        assert_eq!(other.grinder_refund_facts().len(),MAX_GRINDER_REFUND_FACTS);
        assert_eq!(other.grinder_refund_facts().last().unwrap().refund,
            100+MAX_GRINDER_REFUND_FACTS as i64+4);
        // Planner works on the remaining runtime with host fixture too.
        let f=host(30,u,g,frame(30,u,g));
        assert!(Runtime::new(30,1,1).grinder_recycle_plan(&f).is_some());
    }
    #[test]
    fn neutral_control_plan_requires_383_and_safety(){
        let u=ActorId{session:1,native:50,incarnation:1};
        let g=ActorId{session:1,native:40,incarnation:1};
        let target=70i64;
        let pair=|now:Tick|NeutralControlPairFact{controller:u,controller_ty:50,
            from:CellKey(10),from_xy:(10,10),target,target_ty:60,
            target_cell:CellKey(14),target_xy:(14,10),distance_squared:16,
            controllable:true,in_service:false,current_attack:false,
            visible_neutral_vehicle:true,mind_control_reach_cells:Some(6),
            safe_post:true,enemy_near_target:false,native_can_control:Some(true)};
        let nf=|now:Tick,p:NeutralControlPairFact|Frame{at:now,
            neutral_control:Some(NeutralControlFrame{at:now,complete:true,pairs:vec![p]}),
            ..Default::default()};
        let mut r=Runtime::new(240,1,1);
        let f=host(240,u,g,nf(240,pair(240)));
        let p=r.neutral_control_plan(&f).expect("exact 383 pair at 240");
        assert_eq!((p.controller,p.target,p.target_ty,p.distance_squared),(u,target,60,16));
        // Not on the 240 cadence, and Unknown/refused 383 never authorizes.
        let off=host(225,u,g,nf(225,pair(225)));
        assert!(r.neutral_control_plan(&off).is_none());
        for admission in [None,Some(false)]{
            let mut q=pair(240);q.native_can_control=admission;
            assert!(r.neutral_control_plan(&host(240,u,g,nf(240,q))).is_none());
        }
        // Safety/state gates.
        let cases3:[fn(&mut NeutralControlPairFact);7]=[
            |q:&mut NeutralControlPairFact|q.current_attack=true,
            |q:&mut NeutralControlPairFact|q.in_service=true,
            |q:&mut NeutralControlPairFact|q.controllable=false,
            |q:&mut NeutralControlPairFact|q.visible_neutral_vehicle=false,
            |q:&mut NeutralControlPairFact|q.safe_post=false,
            |q:&mut NeutralControlPairFact|q.enemy_near_target=true,
            |q:&mut NeutralControlPairFact|{q.target_xy=(20,10);q.distance_squared=100;},
        ];
        for mutate in cases3{
            let mut q=pair(240);mutate(&mut q);
            assert!(r.neutral_control_plan(&host(240,u,g,nf(240,q))).is_none());
        }
        // One optional control action sets recycle_after=now+240.
        r.neutral_control_submitted(240);
        assert_eq!(r.grinder_recycle_after(),480);
        assert!(r.neutral_control_plan(&host(240,u,g,nf(240,pair(240)))).is_none());
        assert!(r.neutral_control_plan(&host(480,u,g,nf(480,pair(480)))).is_some());
    }
    struct Gate{ticket:NativeTicket,accept:bool,orders:Vec<Order>}
    impl CommandSink<Order> for Gate{
        fn submit(&mut self,_:ActorId,_:&Order)->bool{panic!("ticket required")}
        fn submit_with_ticket(&mut self,_:ActorId,o:&Order)->(bool,Option<NativeTicket>){
            self.orders.push(*o);(self.accept,self.accept.then_some(self.ticket))
        }
    }
    #[test]
    fn grinder_w15_collect_commit_refund_settle_timeout_and_revoke(){
        let u=ActorId{session:1,native:50,incarnation:1};
        let g=ActorId{session:1,native:40,incarnation:1};
        let f=host(30,u,g,frame(30,u,g));
        let mut r=Runtime::new(30,1,1);
        let mut gate=Gate{ticket:NativeTicket{owner:100,key:1},accept:true,orders:vec![]};
        r.w15_begin_frame(&f).unwrap();
        assert_eq!(r.start_grinder_recycle(&f,&mut gate),Report::Waiting);
        assert!(gate.orders.is_empty()&&r.economy_ops.grinder_pending.is_none(),"collect has no side effect");
        assert_eq!(r.w15_commit_main(&f,&mut gate),Report::Submitted);
        assert_eq!(gate.orders,vec![Order::Grind{ty:50,at:CellKey(10),target:40}]);
        let p=r.economy_ops.grinder_pending.expect("Submitted callback records pending once");
        assert_eq!(r.grinder_recycle_after(),180);
        // Duplicate while pending is suppressed and does not submit twice.
        r.w15_begin_frame(&host(30,u,g,frame(30,u,g))).unwrap();
        let _=r.start_grinder_recycle(&host(30,u,g,frame(30,u,g)),&mut gate);
        let _=r.w15_commit_main(&host(30,u,g,frame(30,u,g)),&mut gate);
        assert_eq!(gate.orders.len(),1);
        // Exact refund fact (later tick, matching victim/type/source0) settles.
        assert!(r.grinder_refund_credited(31,50,50,250,0));
        assert!(r.observe_grinder_ops(&host(35,u,g,frame(30,u,g))));
        assert!(r.economy_ops.grinder_pending.is_none());
        assert!(r.l2.task(p.task).is_none_or(|t|!t.state.active()));
        // Rejecting commit rolls back L2 and applies retry; no lane record.
        let mut r2=Runtime::new(30,1,1);
        let mut reject=Gate{ticket:NativeTicket{owner:100,key:2},accept:false,orders:vec![]};
        r2.w15_begin_frame(&f).unwrap();
        let _=r2.start_grinder_recycle(&f,&mut reject);
        let _=r2.w15_commit_main(&f,&mut reject);
        assert!(r2.economy_ops.grinder_pending.is_none());
        assert!(r2.l2.task_ids().into_iter().all(|t|r2.l2.task(t).is_none_or(|x|!x.state.active()||x.spec.actor!=u)));
        assert_eq!(r2.grinder_recycle_after(),180,"failure sets retry, not success");
        assert!(r2.grinder_recycle_plan(&host(30,u,g,frame(30,u,g))).is_none());
        // Timeout clears task, retains ledger and retry; late refund no longer
        // settles an unmatched pending attempt.
        let mut r3=Runtime::new(30,1,1);
        let mut gate3=Gate{ticket:NativeTicket{owner:100,key:3},accept:true,orders:vec![]};
        r3.w15_begin_frame(&f).unwrap();
        let _=r3.start_grinder_recycle(&f,&mut gate3);
        let _=r3.w15_commit_main(&f,&mut gate3);
        let p3=r3.economy_ops.grinder_pending.unwrap();
        assert!(r3.observe_grinder_ops(&host(631,u,g,frame(30,u,g))));
        assert!(r3.economy_ops.grinder_pending.is_none());
        assert!(r3.l2.task(p3.task).is_none_or(|t|!t.state.active()));
        assert!(r3.grinder_refund_credited(700,50,50,250,0));
        let _=r3.observe_grinder_ops(&host(701,u,g,frame(30,u,g)));
        assert!(r3.economy_ops.grinder_pending.is_none());
        assert!(r3.grinder_refund_facts().iter().any(|x|x.victim==50&&x.at==700));
        // Authority revocation cancels the active task without crediting.
        let mut r4=Runtime::new(30,1,1);
        let mut gate4=Gate{ticket:NativeTicket{owner:100,key:4},accept:true,orders:vec![]};
        r4.w15_begin_frame(&f).unwrap();
        let _=r4.start_grinder_recycle(&f,&mut gate4);
        let _=r4.w15_commit_main(&f,&mut gate4);
        let p4=r4.economy_ops.grinder_pending.unwrap();
        let mut revoked=host(40,u,g,frame(30,u,g));revoked.auth.allowed.remove(&(u,Domain::Forces));
        assert!(r4.observe_grinder_ops(&revoked));
        assert!(r4.economy_ops.grinder_pending.is_none()&&r4.l2.task(p4.task).is_none_or(|t|!t.state.active()));
    }
    #[test]
    fn neutral_control_w15_collect_commit_settles_on_own_target_and_rejects_cleanup(){
        let u=ActorId{session:1,native:50,incarnation:1};
        let g=ActorId{session:1,native:40,incarnation:1};
        let pair=NeutralControlPairFact{controller:u,controller_ty:50,from:CellKey(10),from_xy:(10,10),
            target:70,target_ty:60,target_cell:CellKey(14),target_xy:(14,10),distance_squared:16,
            controllable:true,in_service:false,current_attack:false,visible_neutral_vehicle:true,
            mind_control_reach_cells:Some(6),safe_post:true,enemy_near_target:false,
            native_can_control:Some(true)};
        let nf=|now:Tick|Frame{at:now,neutral_control:Some(NeutralControlFrame{at:now,complete:true,pairs:vec![pair]}),..Default::default()};
        let f=host(240,u,g,nf(240));
        let mut r=Runtime::new(240,1,1);
        let mut gate=Gate{ticket:NativeTicket{owner:100,key:5},accept:true,orders:vec![]};
        r.w15_begin_frame(&f).unwrap();
        assert_eq!(r.start_neutral_control(&f,&mut gate),Report::Waiting);
        assert!(gate.orders.is_empty()&&r.economy_ops.neutral_pending.is_none());
        assert_eq!(r.w15_commit_main(&f,&mut gate),Report::Submitted);
        assert_eq!(gate.orders,vec![Order::NeutralControl{ty:50,at:CellKey(10),target:70}]);
        let p=r.economy_ops.neutral_pending.expect("callback pending");
        assert_eq!(r.grinder_recycle_after(),480);
        let mut owned=host(245,u,g,nf(240));owned.own_handles.push(70);
        assert!(r.observe_grinder_ops(&owned));
        assert!(r.economy_ops.neutral_pending.is_none());
        assert!(r.l2.task(p.task).is_none_or(|t|!t.state.active()));
        // Rejected commit has no pending task and sets control retry.
        let mut r2=Runtime::new(240,1,1);
        let mut reject=Gate{ticket:NativeTicket{owner:100,key:6},accept:false,orders:vec![]};
        r2.w15_begin_frame(&f).unwrap();
        let _=r2.start_neutral_control(&f,&mut reject);
        let _=r2.w15_commit_main(&f,&mut reject);
        assert!(r2.economy_ops.neutral_pending.is_none());
        assert!(r2.l2.task_ids().into_iter().all(|t|r2.l2.task(t).is_none_or(|x|!x.state.active()||x.spec.actor!=u)));
        assert_eq!(r2.grinder_recycle_after(),480);
    }
}


#[cfg(test)]
mod miner_shared_helper_tests{
    use super::*;
    use crate::core::{Authority,Fact,snapshot::SnapshotStamp};
    use crate::ra2::{CellKey,runtime::{Asset,AuxiliaryLines,Line,reinforce,front::rotation::Post}};
    fn avoid(miner:ActorId,from:(u16,u16),post:(u16,u16))->MinerAvoid{
        MinerAvoid{tick:30,miner:crate::ra2::runtime::specialist::Identity{id:miner,ty:50},
            from:Post{cell:CellKey::at(from.0,from.1),xy:from},
            post:Post{cell:CellKey::at(post.0,post.1),xy:post}}
    }
    #[test]
    fn shared_l0_gate_uses_squared_danger_radius_and_safe_post(){
        let m=ActorId{session:1,native:700,incarnation:1};
        let q=avoid(m,(20,20),(40,20));
        let th=|x,y|MinerThreat{id:900,xy:(x,y)};
        let legacy=Frame{at:30,miner_avoids:vec![q],..Default::default()};
        assert!(!Runtime::miner_avoid_shared_gate(&q,&legacy),"old Host/unknown completeness never proves empty safe");
        let complete=Frame{at:30,miner_threats_complete:true,miner_avoids:vec![q],..Default::default()};
        assert!(Runtime::miner_avoid_shared_gate(&q,&complete),"complete bounded empty scan is safe");
        let danger=Frame{at:30,miner_threats_complete:true,miner_threats:vec![th(25,20)],miner_avoids:vec![q],..Default::default()};
        assert!(Runtime::miner_avoid_shared_gate(&q,&danger));
        // Threat at (26,26): Chebyshev 6 but squared 72 > 64, so the
        // shared native miner_in_danger radius does not mark danger.
        let outside=Frame{at:30,miner_threats_complete:true,miner_threats:vec![th(26,26)],miner_avoids:vec![q],..Default::default()};
        assert!(!Runtime::miner_avoid_shared_gate(&q,&outside));
        // Threat at (25,20) makes post (27,25) inside squared radius 8.
        let unsafe_post=avoid(m,(20,20),(27,25));
        let f=Frame{at:30,miner_threats_complete:true,miner_threats:vec![th(25,20)],miner_avoids:vec![unsafe_post],..Default::default()};
        assert!(!Runtime::miner_avoid_shared_gate(&unsafe_post,&f));
        // Exact 8-cell post boundary is unsafe; 9 cells is safe.
        let boundary=avoid(m,(20,20),(28,20));
        let f=Frame{at:30,miner_threats_complete:true,miner_threats:vec![th(20,20)],miner_avoids:vec![boundary],..Default::default()};
        assert!(!Runtime::miner_avoid_shared_gate(&boundary,&f));
        let safe=avoid(m,(20,20),(29,20));
        let f=Frame{at:30,miner_threats_complete:true,miner_threats:vec![th(20,20)],miner_avoids:vec![safe],..Default::default()};
        assert!(Runtime::miner_avoid_shared_gate(&safe,&f));
        // Partial/truncated scan with a listed threat is still never safe.
        let partial=Frame{at:30,miner_threats_complete:false,miner_threats:vec![th(20,20)],miner_avoids:vec![safe],..Default::default()};
        assert!(!Runtime::miner_avoid_shared_gate(&safe,&partial));
    }
    struct Sink{ticket:NativeTicket,orders:Vec<Order>}
    impl CommandSink<Order> for Sink{
        fn submit(&mut self,_:ActorId,_:&Order)->bool{false}
        fn submit_with_ticket(&mut self,_:ActorId,action:&Order)->(bool,Option<NativeTicket>){
            self.orders.push(*action);(true,Some(self.ticket))
        }
    }
    fn district()->District{
        District{vehicle:Line::Empty,roster:Some(reinforce::Roster{infantry:Line::Empty,reserve:Some(0),
            mobile:vec![],choices:vec![],matchup:None,held_tiers:Some([[0;3];2]),native_products:vec![]}),
            truck:None,fields:Default::default(),working:vec![],ore:None,bay_waiting:None}
    }
    fn host(now:Tick,miner:ActorId,from:CellKey,auth:Authority,mut frame:Frame)->HostSnapshot{
        let mut aux=super::super::aux_production::Frame::default();
        aux.economy=Some(frame);
        HostSnapshot{native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:vec![miner.native],own_types:vec![(miner,50)],auxiliary:AuxiliaryLines::default(),
            native_land:None,defense:Default::default(),aux_production:aux,own_pages:1,autonomous:true,
            power:Some(100),now,auth,
            assets:vec![Asset{id:miner,ty:50,role:Role::Truck,cell:from,ready:true,radar:false}],
            offers:vec![],cash:5000,line:Line::Empty,site:None,front:None,district:Some(district())}
    }
    #[test]
    fn recover_miner_consumes_shared_helper_for_positive_and_negative_cases(){
        let miner=ActorId{session:1,native:701,incarnation:1};
        let auth=Authority{epoch:1,allowed:[(miner,Domain::Forces)].into()};
        let from=CellKey::at(20,20);
        let post=CellKey::at(29,20);
        let q=avoid(miner,(20,20),(29,20));
        let make=||Frame{at:30,miners:vec![MinerSample{id:miner,ty:50,at:from,stalled:false,
            cargo:0,destination:0,distance:None}],miner_threats:vec![MinerThreat{id:900,xy:(20,20)}],
            miner_avoids:vec![q],miner_threats_complete:true,..Default::default()};
        let mut r=Runtime::new(30,1,1);
        let f=host(30,miner,from,auth.clone(),make());
        let mut sink=Sink{ticket:NativeTicket{owner:100,key:71},orders:vec![]};
        r.w15_begin_frame(&f).unwrap();
        assert_eq!(r.recover_miner(&f,&district(),&mut sink),Report::Waiting);
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert!(matches!(sink.orders.as_slice(),[Order::Asset{a:AssetOrder::AvoidMiner(q)}] if q.post.cell==post));
        // Old Host/partial threat scan (complete=false) never proves safety,
        // even when the quote matches and threat list is empty.
        let mut r0=Runtime::new(30,1,1);
        let mut old=make();old.miner_threats_complete=false;old.miner_threats.clear();
        let f0=host(30,miner,from,auth.clone(),old);
        let mut sink0=Sink{ticket:NativeTicket{owner:100,key:73},orders:vec![]};
        assert_eq!(r0.recover_miner(&f0,&district(),&mut sink0),Report::Waiting);
        assert!(sink0.orders.is_empty());
        // Same quote with a threat covering the post is refused before
        // submitting, even though the Host quote struct still matches.
        let mut r2=Runtime::new(30,1,1);
        let mut bad=make();
        bad.miner_threats=vec![MinerThreat{id:900,xy:(20,20)},MinerThreat{id:901,xy:(25,20)}];
        let f2=host(30,miner,from,auth,bad);
        let mut sink2=Sink{ticket:NativeTicket{owner:100,key:72},orders:vec![]};
        assert_eq!(r2.recover_miner(&f2,&district(),&mut sink2),Report::Waiting);
        assert!(sink2.orders.is_empty());
    }
}
