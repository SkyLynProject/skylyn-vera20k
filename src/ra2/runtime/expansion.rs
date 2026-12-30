//! M09: objective-bound MCV purchase and local expansion. No speculative
//! deployment/hidden route. A paid product is not a deployed yard.
use super::{HostSnapshot,Order,Report,Role,Runtime,front::rotation::Post,mobility as m};
use crate::{core::*,ra2::{CellKey,l0::plan_policy::BuildPlanItem as Item}};
use super::{Line,reinforce::Product,service::District};
use std::collections::{BTreeMap,BTreeSet};
use super::w15::passes;
use super::w15_runtime::{DomainCollectOptions,DomainCollectResult,DomainCommitOutcome,DomainIntent};

/// Native `assist/expand.rs::EXPANSION_DEPLOY_RETRY_FRAMES`: a recovery
/// maker deployment retry is actor-local and short (15 frames) after a
/// terminal failed deployment attempt, rather than the full search cadence.
pub const EXPANSION_DEPLOY_RETRY_FRAMES: u64 = 15;
pub fn expansion_retry_due(now: u64, previous: Option<u64>) -> bool {
    previous.is_none_or(|at| now.saturating_sub(at) >= EXPANSION_DEPLOY_RETRY_FRAMES)
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Plot{pub actor:ActorId,pub ty:i64,pub into:i64,pub goal:Post,pub origin:Post,pub size:(u16,u16)}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Action{pub plot:Plot,pub from:Post,pub post:Option<Post>}
#[derive(Clone,Debug)]
pub struct Quote{pub at:Tick,pub action:Action,pub ore:Vec<Post>}
impl Quote{
    pub fn stock(&self)->u32{self.ore.iter().map(|p|p.cell).collect::<BTreeSet<_>>().len().try_into().unwrap_or(u32::MAX)}
    pub fn valid(&self,f:&HostSnapshot)->bool{
        let a=self.action;let p=a.plot;
        self.at==f.now&&f.stamp.tick==f.now&&self.stock()>=16&&(3..=4).contains(&p.size.0)&&(3..=4).contains(&p.size.1)
            &&f.assets.iter().any(|a|a.role==Role::Yard&&a.ready)
            &&f.assets.iter().any(|u|u.id==p.actor&&u.ty==p.ty&&u.role==Role::Maker(p.into)&&u.ready&&u.cell==a.from.cell)
            &&f.auth.permits(p.actor,Domain::Forces)
            &&(a.post.is_some()||f.auth.permits(p.actor,Domain::Production))
            &&f.own_types.contains(&(p.actor,p.ty))
            &&f.aux_production.theater.as_ref().is_some_and(|t|t.at==f.now&&t.contacts_complete&&t.defense().is_none()
                &&t.contacts.iter().all(|c|m::distance(c.at,p.goal)>16)
                &&f.assets.iter().filter(|a|a.ready&&matches!(a.role,Role::Yard|Role::Building(Item::Refinery)))
                    .all(|a|t.cores.iter().any(|c|c.id==a.id&&c.live(f)&&m::distance(c.at,p.goal)>(if a.role==Role::Yard{24}else{16})))
                &&self.ore.iter().all(|ore|m::distance(*ore,p.goal)<=9&&t.cores.iter().all(|c|match c.role{
                    Role::Yard=>m::distance(c.at,*ore)>24,Role::Building(Item::Refinery)=>m::distance(c.at,*ore)>16,_=>true})))
            &&a.post.map_or(a.from==p.goal,|s|(1..=4).contains(&m::distance(a.from,s))&&m::distance(s,p.goal)<m::distance(a.from,p.goal))
    }
}
/// A current positive ore-and-terrain quote, not a physical MCV yet. The
/// production source is a lease anchor; the native engine chooses a factory.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Site{pub goal:Post,pub origin:Post,pub size:(u16,u16)}
#[derive(Clone,Debug)]
pub struct Recruit{
    pub at:Tick,pub source:ActorId,pub source_ty:i64,pub ty:i64,pub into:i64,pub cost:i64,
    pub site:Site,pub access:Post,pub ore:Vec<Post>,
}
impl Recruit{
    pub fn stock(&self)->u32{self.ore.iter().map(|p|p.cell).collect::<BTreeSet<_>>().len().try_into().unwrap_or(u32::MAX)}
    pub fn valid(&self,f:&HostSnapshot)->bool{
        let p=self.site;
        self.at==f.now&&f.stamp.tick==f.now&&self.cost>0&&self.ty!=0&&self.into!=0&&self.stock()>=16
            &&(3..=4).contains(&p.size.0)&&(3..=4).contains(&p.size.1)
            &&m::distance(self.access,p.goal)<=48
            &&f.assets.iter().any(|a|a.ready&&a.role==Role::Yard&&a.ty==self.into)
            &&f.assets.iter().all(|a|!matches!(a.role,Role::Maker(_)))
            &&f.assets.iter().any(|a|a.ready&&a.id==self.source&&a.ty==self.source_ty&&a.role==Role::Building(Item::Weapons))
            &&f.own_types.contains(&(self.source,self.source_ty))&&f.auth.permits(self.source,Domain::Production)
            &&f.aux_production.theater.as_ref().is_some_and(|t|t.at==f.now&&t.contacts_complete&&t.defense().is_none()
                &&t.contacts.iter().all(|c|m::distance(c.at,p.goal)>16&&!f.own_handles.contains(&c.id))
                &&f.assets.iter().filter(|a|a.ready&&matches!(a.role,Role::Yard|Role::Building(Item::Refinery)))
                    .all(|a|t.cores.iter().any(|c|c.id==a.id&&c.live(f)&&m::distance(c.at,p.goal)>(if a.role==Role::Yard{24}else{16})))
                &&self.ore.iter().all(|ore|m::distance(*ore,p.goal)<=9&&t.cores.iter().all(|c|match c.role{
                    Role::Yard=>m::distance(c.at,*ore)>24,Role::Building(Item::Refinery)=>m::distance(c.at,*ore)>16,_=>true})))
    }
}
/// Emergency replacement of the last construction yard. No remote
/// expansion site or discretionary 7000-credit reserve is implied.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct RecoveryMaker {
    pub at:Tick,pub source:ActorId,pub source_ty:i64,
    pub ty:i64,pub into:i64,pub cost:i64,
}
impl RecoveryMaker {
    pub fn valid(self,f:&HostSnapshot)->bool{
        f.autonomous&&self.at==f.now&&f.stamp.tick==f.now&&f.own_pages>0
            &&self.ty>0&&self.into>0&&self.cost>0
            &&!f.assets.iter().any(|a|matches!(a.role,Role::Yard|Role::Maker(_)))
            &&f.assets.iter().any(|a|a.id==self.source&&a.ty==self.source_ty
                &&a.ready&&a.role==Role::Building(Item::Weapons))
            &&f.own_handles.contains(&self.source.native)
            &&f.own_types.contains(&(self.source,self.source_ty))
            &&f.auth.permits(self.source,Domain::Production)
            &&f.native_line(CommandScope::Vehicle)==Line::Empty
    }
}
/// F19 AP022 asset_recovery.rs::pack retry/result windows.
pub const YARD_PACK_RETRY_FRAMES:Tick=450;
pub const YARD_PACK_RESULT_WINDOW:Tick=600;
/// One own construction-yard row with only legal Host facts. `foreign` is the
/// Host 432 public rules/type/country `foreign_yard` predicate for this exact
/// own yard (old Host/Unavailable keeps false as unknown priority fallback); it
/// is not captured provenance. `captured` is false unless a lawful capture
/// provenance exists (currently none in Host; see
/// HOOK-12H-F19-CAPTURED-PROVENANCE); emergency packing still uses the native
/// damage/attacker threshold via `should_pack_captured_yard`.
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct YardPackFact{
    pub id:ActorId,pub ty:i64,pub cell:CellKey,pub xy:(u16,u16),
    pub construction_yard:bool,pub orderable:bool,pub hand_controlled:bool,
    pub can_repack_yard:bool,pub origin_known:bool,pub origin:(u16,u16),
    pub maker_ty:i64,pub makes_a_yard:bool,
    pub anchor_exists:bool,pub anchor_yard:bool,pub anchor:Option<(u16,u16)>,
    pub remote:bool,pub isolated_home:bool,
    pub health_permille:u16,pub visible_attackers:usize,
    pub exit_route_safe:bool,pub exit_post:Option<(u16,u16)>,
    pub foreign:bool,pub captured:bool,
}
#[derive(Clone,Debug,Default)]
pub struct YardPackFrame{
    pub at:Tick,pub complete:bool,pub own_yards:usize,pub yards:Vec<YardPackFact>,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct YardPackPlan{
    pub at:Tick,pub yard:ActorId,pub yard_ty:i64,pub maker_ty:i64,
    pub origin:(u16,u16),pub anchor:Option<(u16,u16)>,pub post:(u16,u16),
    pub captured:bool,pub emergency:bool,pub foreign:bool,pub home_distance:i32,
}
#[derive(Clone)]
struct RecruitDuty{quote:Recruit,sent:Tick,before:Vec<i64>}
#[derive(Clone)]
struct Duty{task:TaskId,action:Action,order:Order,sent:Tick,before:Vec<ActorId>,restored:bool}
#[derive(Clone)]
struct YardPackDuty{plan:YardPackPlan,sent:Tick,before:Vec<i64>,attempt:Option<u64>}
struct YardPackIntent{plan:YardPackPlan}
impl DomainIntent for YardPackIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                rt.expansion.yard_pack=Some(YardPackDuty{plan:self.plan,sent:f.now,
                    before:f.own_handles.clone(),attempt:None});
                rt.yard_pack_reconcile(f.now,true);
                rt.bind_pack_attempt(self.plan.yard.native,f.now,task.0);
            }
            DomainCommitOutcome::Dropped{..}=>{}
            _=>{
                rt.expansion.yard_pack=None;
                rt.expansion.yard_pack_retry.insert(self.plan.yard.native,
                    f.now.saturating_add(YARD_PACK_RETRY_FRAMES));
            }
        }
    }
}
struct ExpansionIntent{action:Action,sent:Tick,before:Vec<ActorId>}
impl DomainIntent for ExpansionIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,_f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                let p=self.action.plot;
                rt.expansion.plot.get_or_insert((p,self.sent));
                rt.expansion.active=Some(Duty{task:*task,action:self.action,
                    order:Order::Expansion{a:self.action},sent:self.sent,
                    before:self.before.clone(),restored:false});
            }
            _=>{rt.expansion.retry=_f.now.saturating_add(180);}
        }
    }
}
#[derive(Default)]
pub(super) struct State{plot:Option<(Plot,Tick)>,active:Option<Duty>,recruit:Option<RecruitDuty>,retry:Tick,
    yard_pack:Option<YardPackDuty>,yard_pack_retry:BTreeMap<i64,Tick>}
/// Detached observation-only record. Old task tokens may match the
/// retained Gateway; never use them against a new Coordinator.
#[derive(Default)]
pub(super) struct Recovery{deployment:Option<Duty>,recruit:Option<RecruitDuty>,retry:Tick,
    yard_pack:Option<YardPackDuty>,yard_pack_retry:BTreeMap<i64,Tick>}
impl State{
    pub(super) fn suspend(&mut self)->Recovery{
        let deployment=self.active.take().filter(|d|d.action.post.is_none()).map(|mut d|{d.restored=true;d});
        Recovery{deployment,recruit:self.recruit.take(),retry:self.retry,
            yard_pack:self.yard_pack.take(),yard_pack_retry:std::mem::take(&mut self.yard_pack_retry)}
    }
    pub(super) fn restore(&mut self,r:Recovery){self.active=r.deployment;self.recruit=r.recruit;self.retry=r.retry;
        self.yard_pack=r.yard_pack;self.yard_pack_retry=r.yard_pack_retry;}
}
impl Runtime{
    pub fn expansion_recruit_allowed(&self,now:Tick)->bool{
        now>=self.expansion.retry&&!self.recovered.initial_pending()&&self.expansion.active.is_none()&&self.expansion.recruit.is_none()
            &&self.expansion.yard_pack.is_none()
            &&self.expansion_plot(now).is_none()&&!self.gateway.pending(CommandScope::Vehicle)
            &&!self.service.has_lane(CommandScope::Vehicle)&&!self.theater.alarm(now)
    }
    pub fn yard_pack_pending(&self)->Option<YardPackPlan>{
        self.expansion.yard_pack.as_ref().map(|d|d.plan)
    }
    pub fn yard_pack_retry_blocked(&self,id:i64,now:Tick)->bool{
        self.expansion.yard_pack_retry.get(&id).is_some_and(|until|now<*until)
    }
    /// F19 admission: consume L0 `should_pack_captured_yard` / `pack_admitted`
    /// with Host current-frame own-yard, visible-attacker, UndeployOrigin,
    /// can_repack_yard and reach facts. Never claims success or submits here.
    pub fn yard_pack_plan(&self,f:&HostSnapshot)->Option<YardPackPlan>{
        if !f.autonomous||f.stamp.tick!=f.now||f.own_pages==0||self.recovered.initial_pending(){return None;}
        if self.expansion.yard_pack.is_some(){return None;}
        let frame=f.aux_production.economy.as_ref()?.yard_pack.as_ref()?;
        if frame.at!=f.now||!frame.complete||frame.own_yards<=1{return None;}
        let live_yards=f.assets.iter().filter(|a|a.role==Role::Yard&&a.ready&&f.own_handles.contains(&a.id.native)).count();
        if live_yards!=frame.own_yards||live_yards<=1{return None;}
        let now=f.now;
        let captured_sites:BTreeSet<i64>=self.specialist.captured_sites(now).into_iter().map(|s|s.id.native).collect();
        let mut best:Option<((bool,bool,i32,i64),YardPackPlan)>=None;
        for y in &frame.yards{
            if !f.own_handles.contains(&y.id.native)||!f.own_types.contains(&(y.id,y.ty)){continue;}
            if !f.auth.permits(y.id,Domain::Production){continue;}
            let Some(post)=y.exit_post else{continue;};
            let Some(anchor)=y.anchor else{continue;};
            let captured=y.captured||captured_sites.contains(&y.id.native);
            let emergency=crate::ra2::l0::policy::asset_policy::should_pack_captured_yard(
                y.health_permille,y.visible_attackers);
            let pending_commit=self.expansion.active.is_some()||self.expansion.recruit.is_some()
                ||self.expansion.plot.is_some_and(|(p,_)|p.actor==y.id)
                ||self.gateway.pending(CommandScope::Building)
                ||self.gateway.pending(CommandScope::Deployment(y.id.native))
                ||self.l2.holder(&Resource::Actor(y.id)).is_some();
            let tracked_admits=!self.gateway.pending(CommandScope::Deployment(y.id.native))
                &&self.l2.holder(&Resource::Actor(y.id)).is_none();
            let retry_blocked=self.expansion.yard_pack_retry.get(&y.id.native).is_some_and(|until|now<*until);
            let facts=crate::ra2::l0::policy::asset_policy::PackFacts{
                pending_pack:false,own_yards:frame.own_yards,construction_yard:y.construction_yard,
                hand_controlled:y.hand_controlled,orderable:y.orderable,
                can_repack_yard:y.can_repack_yard,retry_blocked,yard_committed:pending_commit,
                anchor_exists:y.anchor_exists,anchor_yard:y.anchor_yard,remote:y.remote,
                captured,emergency,isolated_home:y.isolated_home,
                undeploys_into_makes_yard:y.makes_a_yard,origin_known:y.origin_known,
                exit_route_safe:y.exit_route_safe&&y.exit_post.is_some(),tracked_admits};
            if !crate::ra2::l0::policy::asset_policy::pack_admitted(facts){continue;}
            let home_distance=i32::from(y.xy.0.abs_diff(anchor.0).max(y.xy.1.abs_diff(anchor.1)));
            let key=(!emergency,!y.foreign,home_distance,y.id.native);
            let plan=YardPackPlan{at:now,yard:y.id,yard_ty:y.ty,maker_ty:y.maker_ty,
                origin:y.origin,anchor:Some(anchor),post,captured,emergency,foreign:y.foreign,
                home_distance};
            if best.as_ref().is_none_or(|(old,_)|key<*old){best=Some((key,plan));}
        }
        best.map(|(_,plan)|plan)
    }
    /// Serialize one emergency pack proposal. The caller/Host order hook must
    /// submit `UndeployBuilding{yard}`, then call reconcile/bind and let
    /// observe verify the exact new maker; this function never mutates Host.
    /// F19/Round18: W15 collect-only PackYard submission from the F19 planner.
    /// Collect creates no pending/owner mutation; Submitted callback binds the
    /// pending duty/attempt, failure retries after 450 ticks, and yard_pack_observe
    /// verifies exact disappearance+new maker+Birth. No direct l2.assign/submit.
    pub fn start_yard_pack(&mut self,f:&HostSnapshot,sink:&mut impl CommandSink<Order>)->Report{
        if !f.autonomous||f.stamp.tick!=f.now||f.own_pages==0{return Report::Waiting;}
        self.yard_pack_observe(f);
        if self.expansion.yard_pack.is_some(){return Report::Waiting;}
        let Some(plan)=self.yard_pack_plan(f)else{return Report::Waiting;};
        let Some(asset)=f.assets.iter().find(|a|a.id==plan.yard&&a.ty==plan.yard_ty)else{
            return Report::Waiting;};
        if !f.own_handles.contains(&plan.yard.native)||!f.own_types.contains(&(plan.yard,plan.yard_ty))
            ||!f.auth.permits(plan.yard,Domain::Production){return Report::Waiting;}
        let order=Order::PackYard{ty:plan.yard_ty,at:asset.cell};
        let spec=TaskSpec{actor:plan.yard,domain:Domain::Production,goal:order,claims:vec![],
            deadline:f.now.saturating_add(YARD_PACK_RESULT_WINDOW),
            no_progress_limit:YARD_PACK_RESULT_WINDOW};
        match self.w15_collect_new_task(f,passes::EXPANSION,spec,&BTreeSet::new(),
            DomainCollectOptions::default(),Box::new(YardPackIntent{plan})){
            DomainCollectResult::Collected(_)=>Report::Waiting,
            DomainCollectResult::Deferred=>Report::Waiting,
            DomainCollectResult::Rejected=>{
                self.expansion.yard_pack_retry.insert(plan.yard.native,
                    f.now.saturating_add(YARD_PACK_RETRY_FRAMES));Report::Waiting
            }
        }
    }
    pub fn yard_pack_propose(&mut self,f:&HostSnapshot)->Option<YardPackPlan>{
        if self.expansion.yard_pack.is_some(){return None;}
        let plan=self.yard_pack_plan(f)?;
        let before=f.own_handles.clone();
        self.expansion.yard_pack=Some(YardPackDuty{plan,sent:f.now,before,attempt:None});
        Some(plan)
    }
    fn fail_yard_pack(&mut self,now:Tick,yard:i64){
        if self.expansion.yard_pack.take().is_some(){
            self.expansion.yard_pack_retry.insert(yard,now.saturating_add(YARD_PACK_RETRY_FRAMES));
        }
    }
    pub fn yard_pack_reconcile(&mut self,now:Tick,submitted:bool){
        if !submitted&&self.expansion.yard_pack.as_ref().is_some_and(|d|d.sent==now)
            &&let Some(d)=self.expansion.yard_pack.take(){
            self.expansion.yard_pack_retry.insert(d.plan.yard.native,
                now.saturating_add(YARD_PACK_RETRY_FRAMES));
        }
    }
    pub fn yard_pack_rejected(&mut self,now:Tick,yard:i64){
        if self.expansion.yard_pack.as_ref().is_some_and(|d|d.plan.yard.native==yard){
            self.fail_yard_pack(now,yard);
        }
    }
    pub fn bind_pack_attempt(&mut self,yard:i64,issued_at:Tick,attempt:u64)->bool{
        if let Some(d)=self.expansion.yard_pack.as_mut()
            &&d.plan.yard.native==yard&&d.sent==issued_at&&d.attempt.is_none(){
            d.attempt=Some(attempt);return true;
        }
        false
    }
    /// Exact-nonce success: yard gone from current complete census, unique
    /// new own maker of quoted type, later own Birth with producer None or the
    /// packed yard, and a bound native attempt. Disappearance alone or an old
    /// Birth tick is never success; failures retry after YARD_PACK_RETRY_FRAMES.
    pub(super) fn yard_pack_observe(&mut self,f:&HostSnapshot){
        let now=f.now;
        self.expansion.yard_pack_retry.retain(|_,until|now<*until);
        let Some(d)=self.expansion.yard_pack.clone()else{return;};
        let Some(frame)=f.aux_production.economy.as_ref().and_then(|e|e.yard_pack.as_ref())
            .filter(|y|y.at==now&&y.complete)else{
            if f.stamp.tick==now&&!f.auth.permits(d.plan.yard,Domain::Production){
                self.fail_yard_pack(now,d.plan.yard.native);
            }else if now.saturating_sub(d.sent)>=YARD_PACK_RESULT_WINDOW{
                // Persistent missing economy frame must not hold expansion_step
                // forever after a pack was admitted.
                self.fail_yard_pack(now,d.plan.yard.native);
            }
            return;
        };
        if now<=d.sent{return;}
        if !f.auth.permits(d.plan.yard,Domain::Production){self.fail_yard_pack(now,d.plan.yard.native);return;}
        let yard_owned=f.own_handles.contains(&d.plan.yard.native)
            &&f.own_types.iter().any(|(id,ty)|*id==d.plan.yard&&*ty==d.plan.yard_ty);
        if let Some(row)=frame.yards.iter().find(|y|y.id==d.plan.yard&&y.ty==d.plan.yard_ty){
            if row.hand_controlled||now.saturating_sub(d.sent)>=YARD_PACK_RESULT_WINDOW{
                self.fail_yard_pack(now,d.plan.yard.native);
            }
            return;
        }
        if yard_owned{
            if now.saturating_sub(d.sent)>=YARD_PACK_RESULT_WINDOW{self.fail_yard_pack(now,d.plan.yard.native);}
            return;
        }
        let candidates:Vec<i64>=f.assets.iter().filter(|a|a.ready&&a.ty==d.plan.maker_ty
            &&a.role==Role::Maker(d.plan.yard_ty)&&!d.before.contains(&a.id.native)
            &&f.own_handles.contains(&a.id.native)&&f.own_types.contains(&(a.id,a.ty)))
            .map(|a|a.id.native).collect();
        let unique=match crate::ra2::l0::asset_recovery_policy::match_new_maker(
            candidates.iter().copied().filter_map(|raw|u64::try_from(raw).ok())){
            crate::ra2::l0::asset_recovery_policy::MakerMatch::Unique(id)=>i64::try_from(id).ok(),
            _=>None,};
        let confirmed=unique.filter(|raw|d.attempt.is_some()&&f.own_pages>0&&self.born_fact(*raw)
            .is_some_and(|(at,producer)|at>d.sent&&producer.is_none_or(|p|p==d.plan.yard.native)));
        if confirmed.is_some(){self.expansion.yard_pack=None;return;}
        if now.saturating_sub(d.sent)>=YARD_PACK_RESULT_WINDOW{self.fail_yard_pack(now,d.plan.yard.native);}
    }
    pub(super) fn choose_maker(&self,f:&HostSnapshot,d:&District)->Option<(super::Asset,Recruit)>{
        if !f.autonomous||!self.expansion_recruit_allowed(f.now)||!self.strategy.may_expand()
            ||self.strategy.recovery_spending()||self.spending_quarantined(f)||d.vehicle!=Line::Empty
            ||!self.service.retry_due(CommandScope::Vehicle,f.now){return None;}
        let q=f.aux_production.expansion_recruit.as_ref().filter(|q|q.valid(f))?;
        let r=d.roster.as_ref()?;
        let bays=f.assets.iter().filter(|a|a.ready&&a.role==Role::Building(Item::Refinery)).count();
        if bays==0||r.mobile.iter().filter(|(id,ty,k)|matches!(k,Product::Infantry|Product::Armor)&&f.own_types.contains(&(*id,*ty))).count()<6||f.assets.iter().filter(|a|a.role==Role::Truck).count()<
            self.ore_evidence(f).map_or(bays.saturating_mul(2),|o|o.targets(bays).harvesters.max(bays.saturating_mul(2))){return None;}
        let source=Product::Maker.producer(f)?;
        if source.id!=q.source||source.ty!=q.source_ty||self.l2.holder(&Resource::Actor(source.id)).is_some(){return None;}
        let free=f.cash.saturating_sub(super::production::committed_with_native(self.spending_commitment(f),f)).saturating_sub(self.yard_hold).saturating_sub(self.cash_cushion(f)).checked_sub(r.reserve?)?;
        if free.saturating_sub(q.cost)<7000{return None;}
        Some((source,q.clone()))
    }
    pub(super) fn expansion_ordered(&mut self,q:Recruit,f:&HostSnapshot){
        self.expansion.recruit=Some(RecruitDuty{quote:q,sent:f.now,before:f.own_handles.clone()});
    }
    pub(super) fn observe_recruit(&mut self,f:&HostSnapshot){
        let Some(d)=self.expansion.recruit.as_ref()else{return;};
        if f.now<=d.sent||f.native_line(CommandScope::Vehicle)!=Line::Empty{return;}
        let q=&d.quote;
        let new:Vec<_>=f.assets.iter().filter(|a|a.ty==q.ty&&a.role==Role::Maker(q.into)
            &&!d.before.contains(&a.id.native)&&f.own_types.contains(&(a.id,a.ty))).collect();
        let unique=match crate::ra2::l0::asset_recovery_policy::match_new_maker(
            new.iter().filter_map(|a|u64::try_from(a.id.native).ok()))
        {
            crate::ra2::l0::asset_recovery_policy::MakerMatch::Unique(id)=>
                new.into_iter().find(|a|u64::try_from(a.id.native).ok()==Some(id)),
            _=>None,
        };
        // Exact Birth witness: tick strictly after this attempt, producer
        // matching the quoted source when Host supplied one. A Birth tick at
        // or before sent (old task/fact) can never revive or confirm a duty.
        // A missing/foreign birth still falls through to the 7200 timeout
        // retry, which is not success and grants no plot permission.
        let confirmed=unique.filter(|a|self.born_fact(a.id.native).is_some_and(|(at,producer)|
            at>d.sent&&producer.is_none_or(|p|p==q.source.native)));
        if let Some(a)=confirmed{
            // Old source/plot quote grants no movement permission. The host
            // must now re-survey the same site from the actual new actor.
            if f.now-d.sent<=7200{
                let p=q.site;
                self.expansion.plot=Some((Plot{actor:a.id,ty:a.ty,into:q.into,goal:p.goal,origin:p.origin,size:p.size},f.now));
            }
            self.expansion.recruit=None;
        }else if !self.gateway.pending(CommandScope::Vehicle)&&!self.service.has_lane(CommandScope::Vehicle)
            &&f.now-d.sent>7200{self.expansion.recruit=None;self.expansion.retry=f.now.saturating_add(300);}
    }
    pub fn expansion_plot(&self,now:Tick)->Option<Plot>{self.expansion.plot.filter(|(_,t)|now>=*t&&now-*t<=2400).map(|(p,_)|p)}
    pub(super) fn expansion_step(&mut self,f:&HostSnapshot,allow:bool,sink:&mut impl CommandSink<Order>)->(Report,bool){
        if !f.autonomous||f.stamp.tick!=f.now{return(Report::Waiting,false);}
        self.yard_pack_observe(f);
        if self.expansion.yard_pack.is_some(){return(Report::Waiting,false);}
        let now=f.now;
        if let Some(d)=self.expansion.active.clone(){
            let a=d.action;let p=a.plot;let scope=CommandScope::Deployment(p.actor.native);
            let present=f.own_handles.contains(&p.actor.native);
            if let Some(post)=a.post{
                let arrived=now>d.sent&&f.assets.iter().any(|u|u.id==p.actor&&u.ty==p.ty&&u.cell==post.cell&&u.ready);
                let e=if arrived{Evidence::Satisfied}else if !present{Evidence::Impossible}else{Evidence::Unknown};
                if arrived{self.gateway.observe_reversible(p.actor,d.task,1,&d.order,now);}
                self.l2.observe(d.task,e,now);
                if !self.l2.task(d.task).is_some_and(|t|t.state.active()){
                    self.expansion.active=None;self.l2.cancel(d.task);
                    self.expansion.retry=now.saturating_add(if arrived{EXPANSION_DEPLOY_RETRY_FRAMES}else{300});
                    if !arrived{self.expansion.plot=None;}
                }
                return(if arrived{Report::Observed}else{Report::Waiting},false);
            }
            // Deployment completion requires original maker absent AND a
            // genuinely new ready yard of exact type at native NW origin.
            let mut new_yard=f.assets.iter().filter(|u|u.role==Role::Yard&&u.ready&&u.ty==p.into
                &&u.cell==p.origin.cell&&!d.before.contains(&u.id)&&!d.before.iter().any(|old|old.native==u.id.native));
            let new_id=match (new_yard.next(),new_yard.next()){
                (Some(u),None)=>Some(u.id.native),_=>None,
            };
            // Exact Deployed witness for the original maker: strictly later
            // than this attempt, deployed=true, and became the unique new Yard
            // observed in the complete census. Timeout is never success.
            let yard=new_id.is_some_and(|new_id|self.deployed_fact(p.actor.native)
                .is_some_and(|(at,became,deployed)|at>d.sent&&deployed&&became==Some(new_id)));
            let Some((revision,owner))=self.gateway.pending_attempt(scope).and_then(|a|
                (a.task==d.task&&a.action==d.order&&a.tick==d.sent)
                    .then_some(a.revision).zip(self.gateway.pending_actor(scope)))else{
                if now>=d.sent.saturating_add(900){
                    self.gateway.retire_timeout(scope);
                    if !d.restored{self.l2.cancel(d.task);}
                    self.expansion.active=None;
                    self.expansion.retry=now.saturating_add(300);
                }
                return(Report::Waiting,false);
            };
            if now>d.sent&&!present&&yard&&self.gateway.effect_checked_observed(scope,d.task,revision,owner,&d.order,now,now){
                if !d.restored{self.l2.observe(d.task,Evidence::Satisfied,now);}
                self.expansion.active=None;self.expansion.plot=None;
                self.expansion.retry=now.saturating_add(1800);return(Report::Observed,false);
            }
            if now>=d.sent.saturating_add(900){
                self.gateway.retire_timeout(scope);
                if !d.restored{self.l2.cancel(d.task);}
                self.expansion.active=None;
                self.expansion.retry=now.saturating_add(300);
            }
            return(Report::Waiting,false);
        }
        if self.expansion.plot.is_some_and(|(_,t)|now.saturating_sub(t)>2400){self.expansion.plot=None;self.expansion.retry=now.saturating_add(300);}
        if !allow||self.recovered.initial_pending()||now<self.expansion.retry||!self.strategy.may_expand()||self.strategy.recovery_spending()
            ||self.theater.alarm(now)||f.cash.saturating_sub(super::production::committed_with_native(self.spending_commitment(f),f))<7000{return(Report::Waiting,false);}
        let Some(q)=f.aux_production.expansion.as_ref().filter(|q|q.valid(f))else{return(Report::Waiting,false);};
        let a=q.action;let p=a.plot;
        if self.expansion_plot(now).is_some_and(|old|old!=p)||p.actor.session!=self.session
            ||self.gateway.pending(CommandScope::Deployment(p.actor.native)){return(Report::Waiting,false);}
        let order=Order::Expansion{a};let claims=a.post.map_or_else(Vec::new,|post|vec![Resource::Shared(format!("combat.post:{}",post.cell.0))]);
        let spec=TaskSpec{actor:p.actor,domain:Domain::Forces,goal:order,claims,
            deadline:now.saturating_add(if a.post.is_some(){300}else{900}),
            no_progress_limit:if a.post.is_some(){180}else{900}};
        let before=f.assets.iter().filter(|a|a.role==Role::Yard).map(|a|a.id).collect();
        let opts=DomainCollectOptions::default();
        match self.w15_collect_new_task(f,passes::EXPANSION,spec,&BTreeSet::new(),opts,
            Box::new(ExpansionIntent{action:a,sent:now,before})){
            DomainCollectResult::Collected(_)=>(Report::Waiting,true),
            DomainCollectResult::Deferred=>(Report::Waiting,false),
            DomainCollectResult::Rejected=>{self.expansion.retry=now.saturating_add(180);(Report::Waiting,false)}
        }
        // sink belongs to the unified W15 commit; retained as a parameter.
        // let _=sink;
    }
}

#[cfg(test)]
mod born_deployed_tests {
    use super::*;
    use crate::core::{Authority, Fact, snapshot::SnapshotStamp};
    use crate::ra2::{CellKey, runtime::{Asset,AuxiliaryLines,Line,front::rotation::Post}};
    fn snapshot(now:Tick,assets:Vec<Asset>,ty:i64,raw:i64)->HostSnapshot{
        let id=ActorId{session:1,native:raw,incarnation:1};
        let mut a=Authority::default();a.epoch=1;
        a.allowed.insert((id,Domain::Forces));
        HostSnapshot{
            native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:vec![raw],own_types:vec![(id,ty)],
            auxiliary:AuxiliaryLines{defense:Line::Empty,naval:Line::Empty,aircraft:Line::Empty},
            native_land:Some((Line::Empty,Line::Empty)),defense:Default::default(),
            aux_production:Default::default(),own_pages:1,autonomous:true,power:Some(100),
            now,auth:a,assets,offers:vec![],cash:9000,line:Line::Empty,site:None,front:None,district:None,
        }
    }
    fn recruit(source:ActorId)->Recruit{
        let p=Post{cell:CellKey::at(30,30),xy:(30,30)};
        Recruit{at:30,source:source,source_ty:264,ty:264,into:83,cost:2000,
            site:Site{goal:p,origin:Post{cell:CellKey::at(29,29),xy:(29,29)},size:(3,3)},
            access:p,ore:vec![p;16]}
    }
    #[test]
    fn recruit_confirmation_requires_later_born_fact_and_matching_producer() {
        let source=ActorId{session:1,native:706,incarnation:1};
        let new=ActorId{session:1,native:900,incarnation:1};
        let assets=vec![Asset{id:new,ty:264,role:Role::Maker(83),cell:CellKey::at(30,30),ready:true,radar:false}];
        let q=recruit(source);
        let mut r=Runtime::new(20,1,1);
        r.expansion.recruit=Some(RecruitDuty{quote:q.clone(),sent:30,before:vec![]});
        // No Birth fact: unique census alone does not confirm the recruit.
        let f=snapshot(40,assets.clone(),264,900);
        r.observe_recruit(&f);
        assert!(r.expansion.recruit.is_some());
        assert!(r.expansion.plot.is_none());
        // A Birth tick at the attempt tick (old/same frame) is not confirmation.
        let mut r2=Runtime::new(20,1,1);
        assert!(r2.object_born(30,900,Some(706)));
        r2.expansion.recruit=Some(RecruitDuty{quote:q.clone(),sent:30,before:vec![]});
        r2.observe_recruit(&f);
        assert!(r2.expansion.recruit.is_some()&&r2.expansion.plot.is_none());
        // Producer mismatch is also rejected.
        let mut r3=Runtime::new(20,1,1);
        assert!(r3.object_born(35,900,Some(707)));
        r3.expansion.recruit=Some(RecruitDuty{quote:q.clone(),sent:30,before:vec![]});
        r3.observe_recruit(&f);
        assert!(r3.expansion.recruit.is_some()&&r3.expansion.plot.is_none());
        // Exact later Birth with matching producer confirms and re-surveys.
        assert!(r.object_born(35,900,Some(706)));
        let f2=snapshot(42,assets,264,900);
        r.observe_recruit(&f2);
        assert!(r.expansion.recruit.is_none());
        assert!(r.expansion.plot.is_some());
    }
    #[test]
    fn producer_none_compat_still_uses_unique_census_with_later_birth() {
        let source=ActorId{session:1,native:706,incarnation:1};
        let new=ActorId{session:1,native:900,incarnation:1};
        let assets=vec![Asset{id:new,ty:264,role:Role::Maker(83),cell:CellKey::at(30,30),ready:true,radar:false}];
        let q=recruit(source);
        let mut r=Runtime::new(20,1,1);
        assert!(r.object_born(35,900,None));
        r.expansion.recruit=Some(RecruitDuty{quote:q,sent:30,before:vec![]});
        r.observe_recruit(&snapshot(42,assets,264,900));
        assert!(r.expansion.recruit.is_none()&&r.expansion.plot.is_some());
    }
}

#[cfg(test)]
mod expansion_retry_tests {
    use super::*;
    #[test]
    fn recovery_expansion_retry_is_short_and_actor_local() {
        let mut attempts = std::collections::BTreeMap::new();
        attempts.insert(17u64, 100u64);
        assert!(!expansion_retry_due(100, attempts.get(&17).copied()));
        assert!(!expansion_retry_due(114, attempts.get(&17).copied()));
        assert!(expansion_retry_due(115, attempts.get(&17).copied()));
        assert!(expansion_retry_due(100, attempts.get(&18).copied()));
        // Saturating clock: a future previous attempt stays not-yet-due.
        assert!(!expansion_retry_due(100, Some(101)));
    }
}

#[cfg(test)]
mod yard_pack_tests{
    use super::*;
    use crate::core::{Authority,CommandSink,Fact,NativeTicket,snapshot::SnapshotStamp};
    use crate::ra2::runtime::{Asset, economy_ops::Frame as EconomyFrame};
    struct YardPackGate{ticket:NativeTicket,accept:bool,orders:Vec<Order>}
    impl CommandSink<Order> for YardPackGate{
        fn submit(&mut self,_:ActorId,_:&Order)->bool{panic!("ticket required")}
        fn submit_with_ticket(&mut self,_:ActorId,o:&Order)->(bool,Option<NativeTicket>){
            self.orders.push(*o);(self.accept,self.accept.then_some(self.ticket))
        }
    }
    const YARD:i64=83;const MAKER:i64=264;
    fn actor(raw:i64)->ActorId{ActorId{session:1,native:raw,incarnation:1}}
    fn base_yard(raw:i64,xy:(u16,u16))->YardPackFact{
        let cell=CellKey::at(xy.0,xy.1);
        YardPackFact{id:actor(raw),ty:YARD,cell,xy,construction_yard:true,orderable:true,
            hand_controlled:false,can_repack_yard:true,origin_known:true,origin:(xy.0.saturating_sub(1),xy.1.saturating_sub(1)),
            maker_ty:MAKER,makes_a_yard:true,anchor_exists:true,anchor_yard:true,anchor:Some((2,2)),
            remote:true,isolated_home:true,health_permille:350,visible_attackers:1,
            exit_route_safe:true,exit_post:Some((3,2)),foreign:false,captured:false}
    }
    fn yards()->Vec<YardPackFact>{
        let mut home=base_yard(10,(2,2));
        home.remote=false;home.health_permille=1000;home.visible_attackers=0;
        home.anchor=Some((2,2));home.exit_post=None;home.exit_route_safe=false;
        vec![home,base_yard(11,(30,30))]
    }
    fn auth()->Authority{
        let mut a=Authority::default();a.epoch=1;
        a.allowed.insert((actor(10),Domain::Production));
        a.allowed.insert((actor(11),Domain::Production));
        a
    }
    fn host(now:Tick,yard_facts:Vec<YardPackFact>)->HostSnapshot{
        let mut aux=super::super::aux_production::Frame::default();
        aux.economy=Some(EconomyFrame{at:now,yard_pack:Some(YardPackFrame{at:now,complete:true,
            own_yards:2,yards:yard_facts}),..Default::default()});
        let assets=vec![
            Asset{id:actor(10),ty:YARD,role:Role::Yard,cell:CellKey::at(2,2),ready:true,radar:false},
            Asset{id:actor(11),ty:YARD,role:Role::Yard,cell:CellKey::at(30,30),ready:true,radar:false}];
        HostSnapshot{native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:vec![10,11],own_types:vec![(actor(10),YARD),(actor(11),YARD)],
            auxiliary:super::super::AuxiliaryLines{defense:Line::Empty,naval:Line::Empty,aircraft:Line::Empty},
            native_land:Some((Line::Empty,Line::Empty)),defense:Default::default(),aux_production:aux,
            own_pages:1,autonomous:true,power:Some(100),now,auth:auth(),assets,offers:vec![],
            cash:9000,line:Line::Empty,site:None,front:None,district:None}
    }
    fn with_forward(mut f:HostSnapshot,mutate:impl FnOnce(&mut YardPackFact))->HostSnapshot{
        if let Some(e)=f.aux_production.economy.as_mut()&&let Some(p)=e.yard_pack.as_mut(){
            mutate(&mut p.yards[1]);
        }
        f
    }
    #[test]
    fn emergency_threshold_gates_and_never_packs_healthy_unthreatened_yard(){
        let mut r=Runtime::new(30,1,1);
        let plan=r.yard_pack_plan(&host(30,yards())).expect("350permille + 1 attacker qualifies");
        assert_eq!((plan.yard.native,plan.yard_ty,plan.maker_ty,plan.origin,plan.post),
            (11,YARD,MAKER,(29,29),(3,2)));
        assert!(plan.emergency&&!plan.captured);
        // Native threshold boundaries: (<=750 && >=2) || (<=400 && >=1).
        for (hp,at,want) in [(750,2,true),(751,2,false),(750,1,false),(400,1,true),(401,1,false),(400,0,false)]{
            let f=with_forward(host(30,yards()),|y|{y.health_permille=hp;y.visible_attackers=at;});
            assert_eq!(r.yard_pack_plan(&f).is_some(),want,"hp={hp} attackers={at}");
        }
        // No threat or healthy yard is never packed merely for low benefit.
        let healthy=with_forward(host(30,yards()),|y|{y.health_permille=1000;y.visible_attackers=0;});
        assert!(r.yard_pack_plan(&healthy).is_none());
        // Captured remote yard is a retrieval prize even without emergency.
        let captured=with_forward(host(30,yards()),|y|{y.health_permille=1000;y.visible_attackers=0;y.captured=true;});
        assert!(r.yard_pack_plan(&captured).is_some());
        // Positive gates fail closed.
        let cases:[fn(&mut YardPackFact);11]=[
            |y|y.remote=false,|y|y.isolated_home=false,|y|y.anchor_exists=false,|y|y.anchor_yard=false,
            |y|y.can_repack_yard=false,|y|y.origin_known=false,|y|y.makes_a_yard=false,
            |y|y.exit_route_safe=false,|y|y.exit_post=None,|y|y.hand_controlled=true,|y|y.orderable=false];
        for mutate in cases{
            let f=with_forward(host(30,yards()),mutate);
            assert!(r.yard_pack_plan(&f).is_none());
        }
        let one=with_forward(host(30,yards()),|_|{});
        let mut one_yard=one;
        if let Some(e)=one_yard.aux_production.economy.as_mut()&&let Some(p)=e.yard_pack.as_mut(){p.own_yards=1;}
        assert!(r.yard_pack_plan(&one_yard).is_none());
    }
    #[test]
    fn propose_is_serialized_and_not_submitted_retry_blocks_450_frames(){
        let mut r=Runtime::new(30,1,1);
        let f=host(30,yards());
        let plan=r.yard_pack_propose(&f).expect("first proposal");
        assert_eq!(r.yard_pack_pending(),Some(plan));
        assert!(r.yard_pack_propose(&f).is_none(),"pending serializes duplicate pack");
        r.yard_pack_reconcile(30,true);
        assert_eq!(r.yard_pack_pending(),Some(plan));
        r.yard_pack_reconcile(30,false);
        assert!(r.yard_pack_pending().is_none());
        assert!(r.yard_pack_retry_blocked(11,30));
        assert!(r.yard_pack_retry_blocked(11,479));
        assert!(!r.yard_pack_retry_blocked(11,480));
        // Retry is actor-local and becomes eligible at +450 on a current frame.
        assert!(r.yard_pack_plan(&host(479,yards())).is_none());
        assert!(r.yard_pack_plan(&host(480,yards())).is_some());
        // Rejected admission also clears and retries after 450.
        let mut r2=Runtime::new(30,1,1);
        let p=r2.yard_pack_propose(&f).unwrap();
        r2.yard_pack_rejected(30,11);
        assert!(r2.yard_pack_pending().is_none());
        assert!(r2.yard_pack_retry_blocked(11,30));
        assert!(r2.yard_pack_propose(&host(480,yards())).is_some());
        let _=p;
    }
    #[test]
    fn success_requires_unique_new_maker_and_strictly_later_birth(){
        let mut r=Runtime::new(30,1,1);
        let plan=r.yard_pack_propose(&host(30,yards())).unwrap();
        assert!(r.bind_pack_attempt(10,30,7)==false,"wrong yard");
        assert!(r.bind_pack_attempt(11,31,7)==false,"wrong issued tick");
        assert!(r.bind_pack_attempt(11,30,7));
        assert!(!r.bind_pack_attempt(11,30,8),"attempt binds once");
        // Old/same-tick birth cannot confirm even with a unique new maker.
        assert!(r.object_born(30,90,Some(11)));
        let gone=|now|{
            let mut f=host(now,yards());
            f.own_handles=vec![10,90];
            f.own_types=vec![(actor(10),YARD),(actor(90),MAKER)];
            f.assets=vec![
                Asset{id:actor(10),ty:YARD,role:Role::Yard,cell:CellKey::at(2,2),ready:true,radar:false},
                Asset{id:actor(90),ty:MAKER,role:Role::Maker(YARD),cell:CellKey::at(29,29),ready:true,radar:false}];
            if let Some(e)=f.aux_production.economy.as_mut()&&let Some(p)=e.yard_pack.as_mut(){
                p.yards.remove(1);p.own_yards=1;
            }
            f
        };
        r.yard_pack_observe(&gone(45));
        assert!(r.yard_pack_pending().is_some(),"same-tick birth not success");
        r.yard_pack_observe(&gone(629));
        assert!(r.yard_pack_pending().is_some(),"599 frames still waiting");
        r.yard_pack_observe(&gone(630));
        assert!(r.yard_pack_pending().is_none(),"600-frame timeout is not success");
        assert!(r.yard_pack_retry_blocked(11,630));
        // Fresh attempt with strictly later matching Birth confirms.
        let mut r2=Runtime::new(30,1,1);
        let p=r2.yard_pack_propose(&host(30,yards())).unwrap();
        assert!(r2.bind_pack_attempt(11,30,9));
        assert!(r2.object_born(35,90,Some(11)));
        r2.yard_pack_observe(&gone(45));
        assert!(r2.yard_pack_pending().is_none());
        assert!(!r2.yard_pack_retry_blocked(11,45));
        let _=p;
        // Producer mismatch or ambiguous two makers never confirms.
        let mut r3=Runtime::new(30,1,1);
        r3.yard_pack_propose(&host(30,yards())).unwrap();
        r3.bind_pack_attempt(11,30,10);
        r3.object_born(35,90,Some(99));
        r3.yard_pack_observe(&gone(45));
        assert!(r3.yard_pack_pending().is_some());
        let mut r4=Runtime::new(30,1,1);
        r4.yard_pack_propose(&host(30,yards())).unwrap();
        r4.bind_pack_attempt(11,30,11);
        r4.object_born(35,90,Some(11));
        r4.object_born(36,91,Some(11));
        let mut two=gone(45);
        two.own_handles.push(91);
        two.own_types.push((actor(91),MAKER));
        two.assets.push(Asset{id:actor(91),ty:MAKER,role:Role::Maker(YARD),
            cell:CellKey::at(29,29),ready:true,radar:false});
        r4.yard_pack_observe(&two);
        assert!(r4.yard_pack_pending().is_some(),"ambiguous makers never confirm");
    }
    #[test]
    fn hand_control_disappearance_alone_timeout_and_revoked_authority_fail_closed(){
        // Yard still standing is never success; timeout eventually fails.
        let mut r=Runtime::new(30,1,1);
        r.yard_pack_propose(&host(30,yards())).unwrap();
        r.bind_pack_attempt(11,30,1);
        r.yard_pack_observe(&host(45,yards()));
        assert!(r.yard_pack_pending().is_some());
        r.yard_pack_observe(&host(630,yards()));
        assert!(r.yard_pack_pending().is_none());
        assert!(r.yard_pack_retry_blocked(11,630));
        // Disappearance without any later Birth is not success even at 599.
        let mut r2=Runtime::new(30,1,1);
        r2.yard_pack_propose(&host(30,yards())).unwrap();
        r2.bind_pack_attempt(11,30,2);
        let mut gone=host(45,yards());
        gone.own_handles.retain(|r|*r!=11);
        gone.own_types.retain(|(id,_)|id.native!=11);
        gone.assets.retain(|a|a.id.native!=11);
        if let Some(e)=gone.aux_production.economy.as_mut()&&let Some(p)=e.yard_pack.as_mut(){
            p.yards.remove(1);p.own_yards=1;
        }
        r2.yard_pack_observe(&gone);
        assert!(r2.yard_pack_pending().is_some());
        // Hand-controlled yard aborts immediately with retry.
        let mut r3=Runtime::new(30,1,1);
        r3.yard_pack_propose(&host(30,yards())).unwrap();
        let hand=with_forward(host(45,yards()),|y|y.hand_controlled=true);
        r3.yard_pack_observe(&hand);
        assert!(r3.yard_pack_pending().is_none());
        assert!(r3.yard_pack_retry_blocked(11,494));
        assert!(!r3.yard_pack_retry_blocked(11,495));
        // Revoked production authority aborts pending without success.
        let mut r4=Runtime::new(30,1,1);
        r4.yard_pack_propose(&host(30,yards())).unwrap();
        let mut revoked=host(45,yards());
        revoked.auth=Authority{epoch:2,allowed:[(actor(10),Domain::Production)].into()};
        r4.yard_pack_observe(&revoked);
        assert!(r4.yard_pack_pending().is_none());
        assert!(r4.yard_pack_retry_blocked(11,494));
        assert!(!r4.yard_pack_retry_blocked(11,495));
    }
    #[test]
    fn suspend_restore_preserves_pending_and_retry_obligations(){
        let mut r=Runtime::new(30,1,1);
        let plan=r.yard_pack_propose(&host(30,yards())).unwrap();
        let suspended=r.suspend_production();
        let mut restored=Runtime::new(30,1,1);
        restored.restore_production(suspended);
        assert_eq!(restored.yard_pack_pending(),Some(plan));
        assert!(restored.yard_pack_propose(&host(30,yards())).is_none());
        // Retry watermark also survives suspension.
        let mut r2=Runtime::new(30,1,1);
        r2.yard_pack_propose(&host(30,yards())).unwrap();
        r2.yard_pack_rejected(30,11);
        let suspended2=r2.suspend_production();
        let mut restored2=Runtime::new(40,1,1);
        restored2.restore_production(suspended2);
        assert!(restored2.yard_pack_retry_blocked(11,40));
        assert!(restored2.yard_pack_retry_blocked(11,479));
        assert!(!restored2.yard_pack_retry_blocked(11,480));
    }
    #[test]
    fn w15_start_yard_pack_collects_commits_binds_and_rolls_back(){
        let f=host(30,yards());
        let mut r=Runtime::new(30,1,1);
        let mut gate=YardPackGate{ticket:NativeTicket{owner:100,key:1},accept:true,orders:vec![]};
        r.w15_begin_frame(&f).unwrap();
        assert_eq!(r.start_yard_pack(&f,&mut gate),Report::Waiting);
        assert!(gate.orders.is_empty()&&r.yard_pack_pending().is_none(),"collect leaves no pending/order");
        assert_eq!(r.w15_commit_main(&f,&mut gate),Report::Submitted);
        assert_eq!(gate.orders,vec![Order::PackYard{ty:YARD,at:CellKey::at(30,30)}]);
        let plan=r.yard_pack_pending().expect("Submitted callback installs pending duty");
        assert!(r.expansion.yard_pack.as_ref().is_some_and(|d|d.attempt.is_some()),"attempt bound to task");
        // Duplicate collect while pending is suppressed.
        r.w15_begin_frame(&host(30,yards())).unwrap();
        let _=r.start_yard_pack(&host(30,yards()),&mut gate);
        let _=r.w15_commit_main(&host(30,yards()),&mut gate);
        assert_eq!(gate.orders.len(),1);
        // Strictly later Birth + exact disappearance confirms via bound attempt.
        assert!(r.object_born(35,90,Some(11)));
        let mut gone=host(45,yards());
        gone.own_handles=vec![10,90];gone.own_types=vec![(actor(10),YARD),(actor(90),MAKER)];
        gone.assets=vec![
            Asset{id:actor(10),ty:YARD,role:Role::Yard,cell:CellKey::at(2,2),ready:true,radar:false},
            Asset{id:actor(90),ty:MAKER,role:Role::Maker(YARD),cell:CellKey::at(29,29),ready:true,radar:false}];
        if let Some(e)=gone.aux_production.economy.as_mut()&&let Some(p)=e.yard_pack.as_mut(){
            p.yards.remove(1);p.own_yards=1;}
        r.yard_pack_observe(&gone);
        assert!(r.yard_pack_pending().is_none(),"exact bound attempt+new maker+Birth confirms");
        assert_eq!(plan.yard.native,11);
        // Rejected commit rolls back L2; no pending owner state; retry 450.
        let mut r2=Runtime::new(30,1,1);
        let mut reject=YardPackGate{ticket:NativeTicket{owner:100,key:2},accept:false,orders:vec![]};
        r2.w15_begin_frame(&f).unwrap();
        let _=r2.start_yard_pack(&f,&mut reject);
        let _=r2.w15_commit_main(&f,&mut reject);
        assert!(r2.yard_pack_pending().is_none());
        assert!(r2.yard_pack_retry_blocked(11,30)&&r2.yard_pack_retry_blocked(11,479));
        assert!(!r2.yard_pack_retry_blocked(11,480));
        assert!(r2.l2.task_ids().into_iter().all(|t|r2.l2.task(t).is_none_or(|x|!x.state.active()||x.spec.actor!=actor(11))));
    }
    #[test]
    fn missing_economy_frame_times_out_and_records_retry(){
        let mut r=Runtime::new(30,1,1);
        r.yard_pack_propose(&host(30,yards())).unwrap();
        assert!(r.bind_pack_attempt(11,30,7));
        let mut missing=host(45,yards());
        missing.aux_production.economy=None;
        r.yard_pack_observe(&missing);
        assert!(r.yard_pack_pending().is_some(),"missing frame before window keeps pending unknown");
        let mut late=host(630,yards());
        late.aux_production.economy=None;
        r.yard_pack_observe(&late);
        assert!(r.yard_pack_pending().is_none(),"persistent missing frame must not block forever");
        assert!(r.yard_pack_retry_blocked(11,630));
        assert!(!r.yard_pack_retry_blocked(11,1080));
    }
}
