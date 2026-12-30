//! Native Defense strip lifecycle. Exclusive Bot only. No purchase or place
//! is retried on a receipt hint; the native line and census provide effects.
use super::{Asset, HostSnapshot, Job, Line, Offer, Order, Report, Role, Runtime, front};
use crate::core::*;
use crate::ra2::{CellKey, l0::{defense as policy, plan_policy::BuildPlanItem as Item}};
use super::w15::passes;
use super::w15_runtime::{DomainCollectOptions,DomainCollectResult,DomainCommitOutcome,DomainIntent};
use crate::ra2::l0::fortification::{FortificationChoice,FortificationContext,FortificationSite,ThreatenedAsset};
use std::collections::BTreeSet;

/// DR-12H-08: bounded QueueDefense pending lifetime (same bound as the
/// submitted lease deadline). Timeout/authority loss retires only the
/// Defense execution scope; archived attempt identity/ticket stay in Gateway
/// history and an unpaid quote reserve moves to unresolved_operation_reserve.
pub const DEFENSE_QUEUE_TIMEOUT_FRAMES:u64=3600;

#[derive(Clone, Copy, Debug)]
pub struct Quote {
    pub offer: Offer,
    pub site: CellKey,
}
#[derive(Clone, Debug, Default)]
pub struct Frame {
    pub ready_site: Option<CellKey>,
    pub observed_air: Option<usize>,
    /// None when the native census/rule projection was incomplete.
    pub counts: Option<Counts>,
    pub air: Option<Quote>,
    pub ground: Option<Quote>,
    pub ring: Option<Quote>,
    /// Positive projected grid evidence; blackout is a separate own-house fact.
    pub grid: Option<Grid>,
    /// F18: own/visible/rule-known fortification construction facts and the
    /// installed/scheduled-release sets consumed by the final filter.
    pub fortification: Option<FortificationFrame>,
    /// F10 legal own/visible core alert + candidate projection.
    pub core_defense: Option<CoreDefenseFrame>,
    /// F10 legal own deployer + visible enemy building facts.
    pub siege: Option<SiegeDefenseFrame>,
}
#[derive(Clone, Debug, Default)]
pub struct FortificationFrame{
    pub at:Tick,pub complete:bool,
    pub context:FortificationContext,
    pub assets:Vec<ThreatenedAsset>,pub sites:Vec<FortificationSite>,
    pub installed:BTreeSet<u64>,pub scheduled_release:BTreeSet<u64>,
    pub quote:Option<Quote>,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct CoreDefenseCandidate{pub actor:i64,pub ty:i64,pub cell:(u16,u16),
    pub distance:i32,pub health_permille:u16}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct CoreIncomingShot{pub count:u32,pub min_frames:u32,pub damage:i64,
    pub impact_cell:(u16,u16),pub homing:Option<bool>}
#[derive(Clone,Debug,Default)]
pub struct CoreDefenseFrame{pub at:Tick,pub complete:bool,pub core_alert:bool,
    pub threats:usize,/// Observed own yard/core cell used by Host for core_alert; None on
    /// old/unknown frames so F10 submissions stay conservative.
    pub core_cell:Option<(u16,u16)>,pub core_hp:Option<u16>,
    /// F10 Host projected public incoming shots on the own core/yard (own
    /// live building, required wrappers available, Count>0, legal primary ETA/
    /// damage/impact, non-own/unknown source); None on old Host/zero/unknown.
    pub incoming:Option<CoreIncomingShot>,pub candidates:Vec<CoreDefenseCandidate>}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct CoreReinforcePlan{pub at:Tick,pub threats:usize,pub candidates:Vec<ActorId>,
    pub proposed_cap:usize,pub incoming:Option<CoreIncomingShot>}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SiegeUnitFact{pub actor:i64,pub ty:i64,pub cell:(u16,u16),
    pub deployed:bool,pub danger:bool,pub objective:bool}
#[derive(Clone,Debug,Default)]
pub struct SiegeDefenseFrame{pub at:Tick,pub complete:bool,pub units:Vec<SiegeUnitFact>}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SiegeTogglePlan{pub actor:ActorId,pub ty:i64,pub at:CellKey,pub deploy:bool}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct MineRaidIncident{pub target:i64,pub cell:(u16,u16)}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct MineRaidPlan{pub at:Tick,pub incidents:Vec<MineRaidIncident>,
    pub candidates:Vec<ActorId>,pub safety_exit_lease:bool}
#[derive(Clone, Copy, Debug)]
pub struct Grid {
    pub output:i32,
    pub drain:i32,
    pub live_drain:i32,
}
impl Grid {
    pub fn breaks_reserve(self,power:i64)->bool {
        if power>=0 { return false; }
        let draw=power.saturating_neg().min(i32::MAX as i64) as i32;
        crate::ra2::l0::finance::projected_power_shortfall(self.output,self.drain.saturating_add(draw))
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Counts {
    pub ring: usize,
    pub air: usize,
    pub ground: usize,
    pub plan_count: usize,
}

struct F10OrderIntent;
impl DomainIntent for F10OrderIntent{}
/// W15 P1-4: QueueDefense/PlaceDefense submissions are collect-only;
/// this intent writes defense_job only after the unified commit outcome.
struct DefenseIntent{job:Job,previous:Option<Job>}
impl DomainIntent for DefenseIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,_f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,revision,..}=>{
                rt.defense_job=Some(Job{id:*task,revision:*revision,..self.job});
            }
            _=>{rt.defense_job=self.previous;}
        }
    }
}
impl Runtime {
    fn defense_yard(&self, f: &HostSnapshot) -> Option<Asset> {
        f.assets.iter().filter(|a| a.role == Role::Yard && a.ready
            && f.auth.permits(a.id, Domain::Production)
            && self.l2.holder(&Resource::Actor(a.id)).is_none())
            .min_by_key(|a| a.id).copied()
    }
    /// F18 final filter: l0 `fortification::filter_installed_orders` is the
    /// only writer that strips competing orders from installed bunker
    /// actors; scheduled release and non-installed/high-risk other actors stay.
    pub fn filter_installed_fortification_orders<T>(&self,f:&HostSnapshot,
        orders:&mut Vec<(u64,T)>)->usize{
        let Some(ff)=f.defense.fortification.as_ref().filter(|ff|ff.complete&&ff.at==f.now)
        else{return 0;};
        crate::ra2::l0::fortification::filter_installed_orders(&ff.installed,
            &ff.scheduled_release,orders)
    }
    /// F18 construction_choice consumption: Host facts plus current Runtime
    /// strategy/emergency state. Emergency/recovery/mobilization/power or
    /// missing complete facts never admit new fortification work.
    pub(super) fn fortification_choice(&self,f:&HostSnapshot)
        ->Option<(FortificationChoice,Quote)>{
        let ff=f.defense.fortification.as_ref().filter(|ff|ff.complete&&ff.at==f.now)?;
        let mut context=ff.context;
        let live_yards=f.assets.iter().filter(|a|a.role==Role::Yard&&a.ready).count();
        context.yards=live_yards;
        context.forces_enabled=context.forces_enabled
            &&f.auth.allowed.iter().any(|(_,d)|*d==Domain::Forces);
        context.mobilizing|=f.aux_production.economy.as_ref()
            .and_then(|e|e.mobilization.as_ref()).is_some_and(|m|m.state.active);
        context.recovering_income|=self.strategy.recovering_income();
        context.recovering_under_fire|=self.strategy.under_attack_now();
        context.recovering_under_fire|=f.defense.core_defense.as_ref()
            .is_some_and(|c|c.at==f.now&&c.complete&&c.core_alert);
        context.power_blackout|=Self::power_blackout(f)==Some(true);
        if !context.admits_construction(){return None;}
        let choice=crate::ra2::l0::fortification::construction_choice(
            context,&ff.assets,&ff.sites)?;
        let quote=ff.quote?;
        let site=CellKey::at(choice.site.0,choice.site.1);
        if quote.offer.item!=Item::Defense||quote.offer.product!=choice.type_id
            ||quote.offer.cost<=0||quote.site!=site{return None;}
        Some((choice,quote))
    }
    /// F10 reinforce_core legal-projection planner: consumes own core alert,
    /// visible threat count, optional Host-projected public incoming shot
    /// (ETA/impact) and own candidate facts; excludes every actor already
    /// holding an L2 lease (asset guards/other tasks) and blocked specialists.
    /// Positive incoming shots are an additional alert source, rank candidates
    /// by impact proximity and shorten the review cadence; pending/zero/old
    /// Host never proves safety and never suppresses the visible-contact path.
    /// This planner itself is read-only and returns at most 12 candidates and
    /// a 4-proposal review cap. Real Order::Engage submission happens only in
    /// `submit_f10_defense_orders`, requiring a current complete Front tactical
    /// pair whose ready live-model result and exact visible core-near contact
    /// are re-admitted by Host `engagement::admit`. Generic Attack(target),
    /// fire-credit/270-tick damage prediction and multi-step approach remain
    /// exact HOOKs; no target/reservation is fabricated.
    pub fn reinforce_core_plan(&self,f:&HostSnapshot)->Option<CoreReinforcePlan>{
        const REVIEW:Tick=15;const URGENT_REVIEW:Tick=5;const CANDIDATES:usize=12;const PER_REVIEW:usize=4;
        let cf=f.defense.core_defense.as_ref().filter(|c|c.at==f.now&&c.complete)?;
        // Incoming shots are an additional positive core-alert source; Count=0/
        // None never proves safety and never suppresses the visible contact path.
        let incoming=cf.incoming.filter(|i|i.count>0&&i.damage>=0);
        if !cf.core_alert||(cf.threats==0&&incoming.is_none()){return None;}
        let cadence=if incoming.is_some_and(|i|i.min_frames<=15){URGENT_REVIEW}else{REVIEW};
        if !f.autonomous||f.now%cadence!=0{return None;}
        let mut rows=Vec::new();
        for c in &cf.candidates{
            let Some(id)=f.own_types.iter().find(|(id,ty)|id.native==c.actor&&*ty==c.ty).map(|(id,_)|*id)
            else{continue;};
            if !f.own_handles.contains(&c.actor)||!f.auth.permits(id,Domain::Forces)
                ||self.specialist_blocked().contains(&c.actor)
                ||self.l2.holder(&Resource::Actor(id)).is_some(){continue;}
            rows.push((c.distance,std::cmp::Reverse(c.health_permille),c.actor,id,c.cell));
        }
        if rows.is_empty(){return None;}
        if let Some(impact)=incoming.map(|i|i.impact_cell){
            // Imminent public incoming shot: order candidates by proximity to
            // the aimed impact cell first, then the existing core distance/
            // health/stable raw keys. No attacker id is inferred from impact.
            rows.sort_unstable_by_key(|(d,h,raw,_,cell)|
                (Self::f10_cheb(*cell,impact),*d,*h,*raw));
        }else{
            rows.sort_unstable_by_key(|(d,h,raw,_,_)|(*d,*h,*raw));
        }
        rows.truncate(CANDIDATES);
        Some(CoreReinforcePlan{at:f.now,threats:cf.threats,
            candidates:rows.into_iter().map(|(_,_,_,id,_)|id).collect(),
            proposed_cap:PER_REVIEW,incoming})
    }
    /// F10 siege_artillery planner: consumes Host legal own deployer state and
    /// visible enemy building/danger distance facts. Toggle requires 300-frame
    /// debounce persisted by the missing unit Deploy order; planner is read-only.
    pub fn siege_artillery_plan(&self,f:&HostSnapshot)->Option<Vec<SiegeTogglePlan>>{
        let sf=f.defense.siege.as_ref().filter(|s|s.at==f.now&&s.complete)?;
        let mut out=Vec::new();
        for u in &sf.units{
            let Some(id)=f.own_types.iter().find(|(id,ty)|id.native==u.actor&&*ty==u.ty).map(|(id,_)|*id)
            else{continue;};
            if !f.own_handles.contains(&u.actor)||!f.auth.permits(id,Domain::Forces)
                ||self.specialist_blocked().contains(&u.actor)
                ||self.l2.holder(&Resource::Actor(id)).is_some(){continue;}
            let objective=u.objective&&!u.danger;
            let toggle=(!u.deployed&&objective)||(u.deployed&&!objective&&!u.danger);
            if !toggle{continue;}
            out.push(SiegeTogglePlan{actor:id,ty:u.ty,at:CellKey::at(u.cell.0,u.cell.1),deploy:!u.deployed});
        }
        out.sort_by_key(|p|p.actor.native);
        if out.is_empty(){None}else{Some(out)}
    }
    /// F10 clear_mine_raids planner: consumes current Host visible miner
    /// threats/miner positions (and existing safe-exit lease state) plus
    /// current visible Front units; never treats an old ID as a target and
    /// excludes L2-held actors. `submit_f10_defense_orders` submits a ready
    /// tactical-pair Order::Engage only when the exact incident target/xy is
    /// also in current complete Front contacts and re-admitted by Host. Stop
    /// tactical admission and enemy attack_target/known-field facts remain
    /// exact HOOKs.
    pub fn mine_raid_plan(&self,f:&HostSnapshot)->Option<MineRaidPlan>{
        if !f.autonomous||f.now%15!=0{return None;}
        let e=f.aux_production.economy.as_ref().filter(|e|e.at==f.now)?;
        let mut incidents=Vec::new();
        for t in &e.miner_threats{
            let near=e.miner_avoids.iter().any(|q|
                q.from.xy.0.abs_diff(t.xy.0).max(q.from.xy.1.abs_diff(t.xy.1))<=10)
                ||e.miners.iter().any(|m|
                    m.at.x().abs_diff(t.xy.0).max(m.at.y().abs_diff(t.xy.1))<=10);
            if near{incidents.push(MineRaidIncident{target:t.id,cell:t.xy});}
        }
        if incidents.is_empty(){return None;}
        incidents.sort_by_key(|i|(i.cell,i.target));
        incidents.truncate(8);
        let mut candidates=Vec::new();
        if let Some(front)=f.front.as_ref().filter(|fr|fr.complete){
            for u in &front.units{
                if !u.idle||u.target.is_some()||u.tactical.is_none()||u.native.is_none()
                    ||!f.own_handles.contains(&u.id.native)||!f.auth.permits(u.id,Domain::Forces)
                    ||self.specialist_blocked().contains(&u.id.native)
                    ||self.l2.holder(&Resource::Actor(u.id)).is_some(){continue;}
                let near=incidents.iter().any(|i|u.xy.0.abs_diff(i.cell.0).max(u.xy.1.abs_diff(i.cell.1))<=48);
                if near&&!candidates.contains(&u.id){candidates.push(u.id);}
            }
        }
        candidates.sort_by_key(|a|a.native);
        candidates.truncate(4);
        Some(MineRaidPlan{at:f.now,incidents,candidates,
            safety_exit_lease:!e.miner_avoids.is_empty()})
    }

    fn f10_cheb(a:(u16,u16),b:(u16,u16))->i32{i32::from(a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)))}
    /// F10 authorization guard: never target an actor reserved by the
    /// specialist/group machinery or already claimed as a specialist target.
    fn f10_protected_targets(&self,front:&front::Front)->BTreeSet<i64>{
        let mut out:BTreeSet<i64>=self.specialist_targets().into_iter().map(|t|t.raw)
            .chain(self.group_sites().into_iter().map(|s|s.raw)).collect();
        for c in &front.contacts{
            if self.l2.holder(&Resource::Shared(format!("specialist.target:{}",c.target))).is_some(){
                out.insert(c.target);
            }
        }
        out
    }
    /// Observe F10 W15 leases using only current complete Front facts. Target
    /// loss/actor loss cancels the bounded lease; otherwise a confirmed native
    /// Attack on the same target is progress, and pending stays bounded by its
    /// deadline (no duplicate orders while the actor claim is held).
    fn observe_f10_orders(&mut self,f:&HostSnapshot){
        let Some(front)=f.front.as_ref().filter(|fr|fr.complete)else{return;};
        let tasks:Vec<_>=self.l2.task_ids().into_iter()
            .filter_map(|id|self.l2.task(id).cloned())
            .filter(|t|t.state.active()&&t.spec.domain==Domain::Forces
                &&t.spec.claims.iter().any(|r|matches!(r,Resource::Shared(s)
                    if s.starts_with("defense.f10."))))
            .collect();
        for t in tasks{
            let Order::Engage{ty,at,victim}=t.spec.goal else{continue;};
            let Some(u)=front.units.iter().find(|u|u.id==t.spec.actor&&u.ty==ty&&u.cell==at)
            else{self.l2.cancel(t.id);continue;};
            let contact=front.contacts.iter().find(|c|c.target==victim.contact.target
                &&c.ty==victim.ty&&c.cell==victim.contact.cell&&c.hp>0);
            if contact.is_none(){self.l2.cancel(t.id);continue;}
            let evidence=match u.native{
                Some(n) if n.mission==front::tactical::Mission::Attack
                    &&n.target==victim.contact.target=>Evidence::Progress,
                _=>Evidence::Pending,
            };
            self.l2.observe(t.id,evidence,f.now);
        }
    }
    fn f10_submit(&mut self,f:&HostSnapshot,actor:ActorId,ty:i64,at:CellKey,
        victim:front::tactical::Victim,kind:&'static str,used:&mut BTreeSet<ActorId>,
        eta_frames:Option<u32>){
        if used.contains(&actor)||self.l2.holder(&Resource::Actor(actor)).is_some(){return;}
        let marker=format!("defense.f10.{kind}:{}",actor.native);
        let command=Order::Engage{ty,at,victim};
        // ETA enters the bounded lease horizon: impact window + admission grace,
        // clamped to [45,450] frames; no incoming fact keeps the old 450 bound.
        let window=eta_frames.map_or(450u64,|frames|
            u64::from(frames).saturating_add(90).clamp(45,450));
        let spec=TaskSpec{actor,domain:Domain::Forces,goal:command,
            claims:vec![Resource::Shared(marker)],
            deadline:f.now.saturating_add(window),no_progress_limit:window};
        if matches!(self.w15_collect_new_task(f,passes::DEFENSE,spec,&BTreeSet::new(),
            DomainCollectOptions::default(),Box::new(F10OrderIntent)),
            DomainCollectResult::Collected(_)){used.insert(actor);}
    }
    /// F10 real submission path. Only a current complete Front tactical pair
    /// whose exact visible contact is a current core-alert ground threat (or a
    /// current miner incident) can become an Order::Engage; Host admission
    /// rechecks the live model/visibility before native attack. No generic
    /// Attack(target), no damage/fire prediction, no target invention.
    fn submit_f10_defense_orders(&mut self,f:&HostSnapshot,
        core:Option<&CoreReinforcePlan>,mine:Option<&MineRaidPlan>){
        let Some(fr)=f.front.as_ref().filter(|fr|fr.complete)else{return;};
        let cf=f.defense.core_defense.as_ref().filter(|c|c.at==f.now&&c.complete);
        let protected=self.f10_protected_targets(fr);
        let mut used=BTreeSet::new();
        if let (Some(plan),Some(cf))=(core.filter(|p|p.at==f.now),cf){
            if let Some(core_cell)=cf.core_cell{
                for id in plan.candidates.iter().take(plan.proposed_cap){
                    if used.contains(id){continue;}
                    let Some((_,ty))=f.own_types.iter().find(|(a,_)|*a==*id)else{continue;};
                    let ty=*ty;
                    let Some(cand)=cf.candidates.iter().find(|c|c.actor==id.native&&c.ty==ty)
                    else{continue;};
                    let at=CellKey::at(cand.cell.0,cand.cell.1);
                    let Some(u)=fr.units.iter().find(|u|u.id==*id&&u.ty==ty&&u.cell==at)
                    else{continue;};
                    if !u.idle||!u.interruptible||u.firing||u.hp==0{continue;}
                    let Some(native)=u.native else{continue;};
                    let Some(s)=u.tactical.as_ref().filter(|s|s.current(f.now,u.cell))else{continue;};
                    let impact=plan.incoming.map(|i|i.impact_cell);
                    let pair=s.pairs.iter().copied().filter(|p|p.ready(u.xy,native)
                        &&fr.contacts.contains(&p.victim.contact))
                        .filter(|p|{let c=p.victim.contact;
                            c.hp>0&&!c.building&&!protected.contains(&c.target)
                            &&Self::f10_cheb(c.xy,core_cell)<=17})
                        .min_by_key(|p|{let c=p.victim.contact;
                            (impact.map_or(0,|xy|Self::f10_cheb(c.xy,xy)),
                             Self::f10_cheb(c.xy,core_cell),c.hp,c.target)});
                    let Some(pair)=pair else{continue;};
                    self.f10_submit(f,*id,ty,at,pair.victim,"core",&mut used,
                        plan.incoming.map(|i|i.min_frames));
                }
            }
        }
        if let Some(plan)=mine.filter(|p|p.at==f.now){
            for id in &plan.candidates{
                if used.contains(id){continue;}
                let Some(u)=fr.units.iter().find(|u|u.id==*id)else{continue;};
                if !u.idle||!u.interruptible||u.firing||u.hp==0{continue;}
                let Some(native)=u.native else{continue;};
                let Some(s)=u.tactical.as_ref().filter(|s|s.current(f.now,u.cell))else{continue;};
                let pair=s.pairs.iter().copied().filter(|p|p.ready(u.xy,native)
                    &&fr.contacts.contains(&p.victim.contact))
                    .filter(|p|{let c=p.victim.contact;
                        c.hp>0&&!protected.contains(&c.target)
                        &&plan.incidents.iter().any(|i|i.target==c.target&&i.cell==c.xy)})
                    .min_by_key(|p|p.victim.contact.target);
                let Some(pair)=pair else{continue;};
                self.f10_submit(f,*id,u.ty,u.cell,pair.victim,"mine",&mut used,None);
            }
        }
    }
    pub(super) fn defense_cost(&self, line: Option<Line>) -> i64 {
        self.defense_job.filter(|j| matches!(j.command, Order::QueueDefense(ty)
            if !j.paid && line != Some(Line::Ready(ty))))
            .map_or(0, |j| j.cost)
    }

    pub(super) fn observe_defense_paid(&mut self, f: &HostSnapshot) {
        if let Some(j) = self.defense_job.as_mut()
            && let Order::QueueDefense(ty) = j.command
            && self.production.paid(CommandScope::Defense,ty,j.sent,f)
        {
            j.paid = true;
        }
    }

    pub(super) fn defense_step(&mut self, f: &HostSnapshot, sink: &mut impl CommandSink<Order>) -> Report {
        let line = f.auxiliary.defense;
        let scope = CommandScope::Defense;
        if self.settle_placement(scope,f){return Report::Observed;}
        // F10 legal-fact planners are evaluated on the current frame.
        // Reinforce-core/clear-mine-real orders use only ready tactical pairs
        // and visible contacts via W15 collect; siege toggle still has no
        // generic non-MCV Deploy Order and stays an exact HOOK.
        self.observe_f10_orders(f);
        let core_plan=self.reinforce_core_plan(f);
        let mine_plan=self.mine_raid_plan(f);
        let siege_plan=self.siege_artillery_plan(f);
        let _=(&core_plan,&mine_plan,&siege_plan);
        self.submit_f10_defense_orders(f,core_plan.as_ref(),mine_plan.as_ref());
        let count = |ty| f.assets.iter().filter(|a| a.ty == ty && a.ready).count();
        if let Some(mut j) = self.defense_job {
            match j.command {
                Order::PlaceDefense(..) => {
                    // Same exact-site evidence as standard construction.
                    if f.now.saturating_sub(j.sent)>=600{
                        self.gateway.retire_timeout(scope);
                        if j.id.0 != 0 && self.l2.task(j.id).is_some_and(|t| t.state.active()) {
                            self.l2.cancel(j.id);
                        }
                        self.site_timeout(scope,f.now);
                        self.defense_job=None;
                    }
                    return Report::Waiting;
                }
                Order::QueueDefense(ty) => {
                    // DR-12H-08: complete current census + no authorized
                    // ready yard, or bounded timeout without settlement,
                    // retires only the Defense scope. Historical attempt/
                    // ticket stay archived as TimedOutUnknown; an unpaid
                    // quote cost is preserved as an unresolved obligation;
                    // local job/L2 task are cleared so the same actor/line can
                    // recover after evidence refreshes. A valid replacement
                    // yard keeps the existing Ready reanchor path alive.
                    let complete=f.stamp.tick==f.now&&f.own_pages>0&&f.now>j.sent;
                    let own_ready_yard=|a:&Asset| a.role == Role::Yard && a.ready
                        && f.own_types.contains(&(a.id,a.ty))
                        && f.own_handles.contains(&a.id.native)
                        && f.auth.permits(a.id, Domain::Production);
                    let old_source=j.source;
                    let source_usable=f.assets.iter().any(|a| a.id == old_source.id
                        && a.ty == old_source.ty && a.cell == old_source.cell
                        && own_ready_yard(a));
                    // A same-frame Ready can reanchor from a lost old yard to a
                    // free authorized replacement; every other authority loss
                    // retires immediately instead of waiting for the timeout.
                    let replacement_ready=f.assets.iter().any(|a| a.id != old_source.id
                        && own_ready_yard(a)
                        && self.l2.holder(&Resource::Actor(a.id)).is_none());
                    let ready_reanchor=line == Line::Ready(ty) && f.now > j.sent
                        && f.stamp.tick == f.now && replacement_ready;
                    let authority_lost=complete&&!source_usable&&!ready_reanchor;
                    let timed_out=complete
                        &&f.now.saturating_sub(j.sent)>=DEFENSE_QUEUE_TIMEOUT_FRAMES;
                    if authority_lost||timed_out {
                        self.gateway.retire_timeout(scope);
                        if !j.paid{self.recovered.archive_operation_reserve(j.cost);}
                        if j.id.0 != 0 && self.l2.task(j.id).is_some_and(|t| t.state.active()) {
                            self.l2.cancel(j.id);
                        }
                        self.defense_job=None;
                        return Report::Waiting;
                    }
                    if line == Line::Busy(ty) && f.now > j.sent {
                        self.gateway.effect_checked_observed(scope,j.id,j.revision,j.source.id,&j.command,f.now,f.now);
                        if j.id.0 != 0 && self.l2.task(j.id).is_some_and(|t| t.state.active()) {
                            self.l2.cancel(j.id);
                        }
                        // Retain the unpaid quote and lane ownership in policy,
                        // while allowing the other strip to use the yard actor.
                    } else if line == Line::Ready(ty) && f.now>j.sent && f.stamp.tick==f.now {
                        j.paid = true;
                        if j.id.0 != 0 {
                            self.gateway.effect_checked_observed(scope, j.id, j.revision, j.source.id, &j.command, f.now, f.now);
                        }
                        let source_ok = j.id.0 != 0
                            && f.assets.iter().any(|a| a.id == j.source.id && a.ty == j.source.ty
                                && a.cell == j.source.cell && a.role == Role::Yard && a.ready)
                            && self.l2.permits(j.id,j.source.id,Domain::Production,&f.auth,f.now);
                        let old_live = j.id.0 != 0 && self.l2.task(j.id).is_some_and(|t| t.state.active());
                        let valid = source_ok && old_live;
                        if !valid {
                            // Reanchor a paid Ready product through W15 only. Never
                            // lease/assign in collect: same-actor live old task is
                            // replaced by the PlaceDefense collect (W15 rollback
                            // restores it on failure); terminal/placeholder ids use
                            // an empty replace. A live task on a different lost yard
                            // is explicit stale cleanup only after a free new yard is
                            // proven; otherwise the old job is preserved untouched.
                            let old_source_usable = f.assets.iter().any(|a| a.id == j.source.id
                                && a.ty == j.source.ty && a.cell == j.source.cell
                                && a.role == Role::Yard && a.ready)
                                && f.own_types.contains(&(j.source.id,j.source.ty))
                                && f.own_handles.contains(&j.source.id.native)
                                && f.auth.permits(j.source.id, Domain::Production);
                            let yard = f.assets.iter().filter(|a| a.role == Role::Yard && a.ready
                                && f.own_types.contains(&(a.id,a.ty))
                                && f.own_handles.contains(&a.id.native)
                                && f.auth.permits(a.id, Domain::Production))
                                .filter(|a| {
                                    let holder = self.l2.holder(&Resource::Actor(a.id));
                                    holder.is_none() || (old_live && a.id == j.source.id && holder == Some(j.id))
                                }).min_by_key(|a| a.id).copied();
                            let Some(yard) = yard else {
                                self.defense_job = Some(j);
                                return Report::Waiting;
                            };
                            if old_live && yard.id != j.source.id && !old_source_usable {
                                if self.l2.task(j.id).is_some_and(|t| t.state.active()) {
                                    self.l2.cancel(j.id);
                                }
                                if self.l2.task(j.id).is_some_and(|t| t.state.active()) {
                                    self.defense_job = Some(j);
                                    return Report::Waiting;
                                }
                            }
                            let reusable_old = old_live && yard.id == j.source.id
                                && self.l2.task(j.id).is_some_and(|t| t.state.active());
                            j = if reusable_old { Job { source: yard, ..j } }
                                else { Job { id: TaskId(0), revision: 0, source: yard, ..j } };
                        }
                        self.defense_job = Some(j);
                        if let Some(site) = f.defense.ready_site
                            && self.site_job_ready(scope, f.now)
                        {
                            let placed = Job {
                                command:Order::PlaceDefense(ty,site), prior:count(ty),
                                sent:f.now, ..j
                            };
                            let spec=TaskSpec{actor:placed.source.id,domain:Domain::Production,
                                goal:placed.command,claims:vec![Resource::Shared("house.defense".into())],
                                deadline:f.now.saturating_add(3600),no_progress_limit:3600};
                            let replace:BTreeSet<TaskId> = if j.id.0 != 0
                                && self.l2.task(j.id).is_some_and(|t| t.state.active()
                                    && t.spec.actor == placed.source.id) {
                                [j.id].into_iter().collect()
                            } else { BTreeSet::new() };
                            let opts=DomainCollectOptions::default();
                            match self.w15_collect_new_task(f,passes::DEFENSE,spec,&replace,opts,
                                Box::new(DefenseIntent{job:placed,previous:Some(j)})){
                                DomainCollectResult::Collected(_)=>return Report::Waiting,
                                _=>return Report::Waiting,
                            }
                        } else if f.defense.ready_site.is_none() && self.site_job_ready(scope, f.now) {
                            // Native preflight no-space cadence: keep the paid
                            // product/queue, retry the site survey after 150 frames
                            // (site_job_ready gates the next PlaceDefense).
                            self.site_no_space(scope, f.now);
                        }
                    }
                }
                _ => {}
            }
            return Report::Waiting;
        }
        // Restored queue with no quote: keep the global spending quarantine
        // until the matching paid product can be proven. Never adopt an
        // unresolved Place or a contested multi-product strip.
        if let Line::Ready(ty) = line {
            if f.stamp.tick!=f.now||f.own_pages==0{return Report::Waiting;}
            if self.recovered.unresolved(scope) { return Report::Waiting; }
            let action = Order::QueueDefense(ty);
            let old = self.gateway.pending_attempt(scope).map(|a|(a.task,a.revision,a.action,a.tick));
            let old_actor = self.gateway.pending_actor(scope);
            if let Some((_, _, pending, sent)) = old
                && (pending != action || f.now <= sent)
            { return Report::Waiting; }
            let source = f.assets.iter().filter(|a| a.role == Role::Yard && a.ready
                && f.own_types.contains(&(a.id,a.ty))
                && f.own_handles.contains(&a.id.native)
                && f.auth.permits(a.id, Domain::Production)
                && self.l2.holder(&Resource::Actor(a.id)).is_none())
                .min_by_key(|a| a.id).copied();
            let Some(source) = source else { return Report::Waiting; };
            if let Some((old_id,old_revision,_,_)) = old
                && let Some(actor) = old_actor
                && !self.gateway.effect_checked_observed(scope,old_id,old_revision,actor,&action,f.now,f.now)
            {
                return Report::Waiting;
            }
            // Adoption is a local cost-0 paid observation, not a command
            // submission or L2 lease: future PlaceDefense goes through W15
            // collect with a placeholder id (empty replace, no holder stolen).
            self.defense_job = Some(Job { id:TaskId(0),revision:0,source,command:action,prior:count(ty),cost:0,paid:true,sent:f.now });
            return Report::Observed;
        }
        if line != Line::Empty || self.gateway.pending(scope) || self.spending_quarantined(f) {
            return Report::Waiting;
        }
        if Self::power_blackout(f)==Some(true){return Report::Waiting;}
        // F18 fortifications::run/filter integration: a legal useful bunker/
        // garrison choice takes priority over generic defense quotes. It uses
        // the same QueueDefense W15 collect path; Host admission sees the
        // quote in defense_preflight (projected into f.defense.ring).
        if let Some((choice,q))=self.fortification_choice(f){
            let Some(grid)=f.defense.grid else { return Report::Waiting; };
            let Some(_power)=f.power else { return Report::Waiting; };
            let miner=self.last_miner_reserve(f);
            let free=f.cash.saturating_sub(
                super::production::committed_with_native(self.spending_commitment(f),f))
                .saturating_sub(miner);
            let price=q.offer.cost;
            if price<=0||price>free||grid.breaks_reserve(q.offer.power)
                ||!self.strategy.permits_build(Item::Defense){return Report::Waiting;}
            let Some(source)=self.defense_yard(f) else { return Report::Waiting; };
            let command=Order::QueueDefense(choice.type_id);
            let mut filtered=vec![(u64::try_from(source.id.native).unwrap_or(0),command)];
            let _removed=self.filter_installed_fortification_orders(f,&mut filtered);
            if filtered.is_empty(){return Report::Waiting;}
            let j=Job{id:TaskId(0),revision:0,source,command,prior:count(choice.type_id),
                cost:price,paid:false,sent:f.now};
            let spec=TaskSpec{actor:source.id,domain:Domain::Production,goal:command,
                claims:vec![Resource::Shared("house.defense".into())],
                deadline:f.now.saturating_add(3600),no_progress_limit:3600};
            let mut opts=DomainCollectOptions::default();
            opts.provisional_budget=price;
            let _=self.w15_collect_new_task(f,passes::DEFENSE,spec,&BTreeSet::new(),opts,
                Box::new(DefenseIntent{job:j,previous:None}));
            let _=sink;
            return Report::Waiting;
        }
        let Some(c) = f.defense.counts else { return Report::Waiting; };
        let Some(power) = f.power else { return Report::Waiting; };
        let Some(grid) = f.defense.grid else { return Report::Waiting; };
        // Do not price a same-frame Building proposal before its native draw
        // appears in the projection. A later observed Busy can share the yard.
        if self.job.is_some_and(|j|j.sent==f.now && matches!(j.command,Order::Queue(_))) {return Report::Waiting;}
        let n = |role| f.assets.iter().filter(|a| a.ready && a.role==role).count();
        // Opening/mobilization is only partially projected. Require the
        // completed replacement chain and protect the observed vehicle floor.
        if self.approaching_air(f.now)==0 && (n(Role::Building(Item::Barracks)) == 0 || n(Role::Building(Item::Weapons)) == 0) {
            return Report::Waiting;
        }
        let as_i32 = |v:i64| v.clamp(i32::MIN as i64,i32::MAX as i64) as i32;
        let miner = self.last_miner_reserve(f);
        let free = f.cash.saturating_sub(super::production::committed_with_native(self.spending_commitment(f),f)).saturating_sub(miner);
        let Some(plan) = policy::parallel_defense_plan(policy::ParallelDefenseFacts {
            approaching_aircraft:self.approaching_air(f.now),
            anti_air_towers:c.air, defensive_ring:c.ring, anti_ground_towers:c.ground,
            refineries:n(Role::Building(Item::Refinery)),
            harvesters:f.assets.iter().filter(|a|a.role==Role::Truck).count(),
            free_credits:as_i32(free), credits:as_i32(f.cash),
            // Wallet deltas do not prove native income.
            income_per_minute:None,
            emergency_spending:self.strategy.emergency_spending(as_i32(power),false),
            director_admits_defense:self.strategy.permits_build(Item::Defense),
            power_short:power<0,
            now:f.now,
            ..Default::default()
        }) else { return Report::Waiting; };
        let specialized = match plan.preferred_need {
            Some(policy::DefenseNeed::AntiAir) => f.defense.air,
            Some(policy::DefenseNeed::AntiGround) => f.defense.ground,
            None => None,
        };
        // Legacy's normal Defense-only plan fallback. The higher-priority
        // remote asset/frontier/fortification paths are not projected yet.
        let fort_quote=f.defense.fortification.as_ref().and_then(|ff|ff.quote);
        let ring = f.defense.ring.filter(|q| {
            if fort_quote.is_some_and(|fq|fq.offer.product==q.offer.product&&fq.site==q.site){
                return false;
            }
            use crate::ra2::l0::plan_policy::*;
            let refineries=n(Role::Building(Item::Refinery));
            let harvesters=f.assets.iter().filter(|a|a.role==Role::Truck).count();
            let local=self.last_combat.filter(|(at,_,_)|f.now.saturating_sub(*at)<=180)
                .map_or(0,|(_,_,raids)|raids);
            choose_build_plan_step(BuildPlanContext {
                admitted_items:&[Item::Defense],free:as_i32(free),income_rate:None,
                yards:n(Role::Yard),refineries,harvesters,alternate_income:false,
                harvesters_served:false,fighters:0,
                can_replace_units:n(Role::Building(Item::Barracks))>0 && n(Role::Building(Item::Weapons))>0,
                superweapons_enabled:false,local_enemies_near_base:local,
                targets:BuildPlanTargets::default(),
                owned:BuildPlanOwnedCounts{defense:c.plan_count,..Default::default()}
            }, &[ResolvedPlanCandidate{item:Item::Defense,type_id:q.offer.product}], None).is_some()
        });
        let quote = specialized.or(ring);
        let Some(q) = quote else { return Report::Waiting; };
        let floor = f.district.as_ref().and_then(|d|d.roster.as_ref()).and_then(|r|r.reserve);
        let Some(source) = self.defense_yard(f) else { return Report::Waiting; };
        let price = q.offer.cost;
        if q.offer.item != Item::Defense || price <= 0
            || !policy::parallel_defense_request_admitted(policy::DefenseRequestFacts {
                breaks_power_reserve:grid.breaks_reserve(q.offer.power),
                native_buildable:true,producer_available:true,site_legal:true,
                urgent_air:plan.urgent_air,urgent_ground:plan.urgent_ground,
                under_attack:self.strategy.under_attack_now(),
                mobilizing:true,opening_reserve_available:floor.is_some(),
                opening_reserve:as_i32(floor.unwrap_or(0)),
                free_credits:as_i32(f.cash),yard_reserve:as_i32(self.yard_hold),
                committed:as_i32(super::production::committed_with_native(self.spending_commitment(f),f).saturating_add(miner)),price:as_i32(price),
                ..Default::default()
            }) { return Report::Waiting; }
        let command = Order::QueueDefense(q.offer.product);
        let j = Job{id:TaskId(0),revision:0,source,command,prior:count(q.offer.product),
            cost:price,paid:false,sent:f.now};
        let spec=TaskSpec{actor:source.id,domain:Domain::Production,goal:command,
            claims:vec![Resource::Shared("house.defense".into())],
            deadline:f.now.saturating_add(3600),no_progress_limit:3600};
        let mut opts=DomainCollectOptions::default();
        opts.provisional_budget=price;
        let _=self.w15_collect_new_task(f,passes::DEFENSE,spec,&BTreeSet::new(),opts,
            Box::new(DefenseIntent{job:j,previous:None}));
        let _=sink;
        Report::Waiting
    }
}

#[cfg(test)]
mod defense_queue_timeout_tests {
    use super::*;
    use crate::core::{AttemptState, Authority, CommandSink, Domain, Fact, NativeTicket,
        NativeDispatchReceipt, NativeDispatchState, snapshot::SnapshotStamp};
    use crate::ra2::runtime::{AuxiliaryLines, reinforce, service};

    struct Ticketed { ticket: NativeTicket, orders: Vec<Order> }
    impl CommandSink<Order> for Ticketed {
        fn submit(&mut self,_:ActorId,_:&Order)->bool { panic!("ticket required") }
        fn submit_with_ticket(&mut self,_:ActorId,order:&Order)->(bool,Option<NativeTicket>) {
            self.orders.push(*order);
            (true,Some(self.ticket))
        }
    }
    fn census(cash: i64) -> HostSnapshot {
        let assets: Vec<_> = [
            Role::Yard,
            Role::Building(Item::Power),
            Role::Building(Item::Barracks),
            Role::Building(Item::Refinery),
            Role::Building(Item::Weapons),
            Role::Truck,
        ].into_iter().enumerate().map(|(i, role)| {
            let n = i as i64 + 1;
            Asset { id: ActorId { session: 1, native: n, incarnation: n as u64 },
                ty: n, role, cell: CellKey(n), ready: true, radar: false }
        }).collect();
        let auth = Authority { epoch: 1,
            allowed: assets.iter().map(|a| (a.id, Domain::Production)).collect() };
        HostSnapshot {
            native_production: None,
            stamp: SnapshotStamp { tick: 1, revision: 1, host_generation: Fact::Unknown },
            own_handles: assets.iter().map(|a| a.id.native).collect(), own_pages: 1,
            own_types: assets.iter().map(|a| (a.id, a.ty)).collect(),
            auxiliary: AuxiliaryLines::default(), native_land: None,
            defense: Default::default(), aux_production: Default::default(),
            autonomous: true, power: Some(900), now: 1, auth, assets, offers: vec![], cash,
            line: Line::Empty, site: None, front: None,
            district: Some(service::District { vehicle: Line::Contested,
                truck: None, fields: Default::default(), working: vec![], ore: None, bay_waiting: None,
                roster: Some(reinforce::Roster { infantry: Line::Contested, mobile: vec![],
                    matchup: None, held_tiers: None, native_products: vec![], reserve: Some(500),
                    choices: vec![] }) }),
        }
    }
    fn defense_census(cash: i64) -> HostSnapshot {
        let mut f = census(cash);
        f.auxiliary.defense = Line::Empty;
        f.defense = Frame {
            grid: Some(Grid { output: 1000, drain: 100, live_drain: 100 }),
            counts: Some(Counts::default()),
            ground: Some(Quote { offer: Offer { item: Item::Defense, product: 90, cost: 600, power: 0 },
                site: CellKey(40) }),
            air: Some(Quote { offer: Offer { item: Item::Defense, product: 91, cost: 1000, power: -50 },
                site: CellKey(41) }),
            ..Default::default()
        };
        f
    }
    fn advance_tick(f: &mut HostSnapshot, elapsed: u64) {
        f.now += elapsed; f.stamp.tick = f.now; f.stamp.revision += 1;
    }
    /// Advance a long interval without a >60-tick observation gap, which
    /// would legitimately interrupt the strategy economy evidence.
    fn advance_continuous(f: &mut HostSnapshot, r: &mut Runtime, o: &mut Ticketed, elapsed: u64) {
        let mut left = elapsed;
        while left > 0 {
            let step = left.min(60);
            advance_tick(f, step);
            let _ = r.advance(f, o);
            left -= step;
        }
    }
    fn mature_defense(f: &mut HostSnapshot, r: &mut Runtime, o: &mut Ticketed) {
        let frame = std::mem::take(&mut f.defense);
        r.advance(f, o);
        // Strategy requires 120 stable economy frames and 300 frames in the
        // initial RecoverIncome directive; a single >60 jump interrupts the
        // economy evidence (runtime guard). Step continuously to 301, then
        // leave a fresh tick for the test's own advance call.
        for _ in 0..5 {
            advance_tick(f, 60);
            r.advance(f, o);
        }
        advance_tick(f, 15);
        f.defense = frame;
        o.orders.clear();
    }
    fn start_queue_defense() -> (HostSnapshot, Runtime, Ticketed, ActorId) {
        let mut f = defense_census(10_000);
        let yard = f.assets.iter().find(|a| a.role == Role::Yard).unwrap().id;
        let mut r = Runtime::new(1, 1, 1);
        let mut o = Ticketed { ticket: NativeTicket { owner: 100, key: 1 }, orders: vec![] };
        mature_defense(&mut f, &mut r, &mut o);
        let _ = r.advance(&f, &mut o);
        assert_eq!(o.orders, [Order::QueueDefense(90)]);
        assert!(r.defense_job.is_some());
        assert_eq!(r.committed(), 600);
        assert!(r.gateway.pending(CommandScope::Defense));
        (f, r, o, yard)
    }
    #[test]
    fn queue_defense_timeout_retires_scope_preserves_reserve_and_rejects_late_evidence() {
        let (mut f, mut r, mut o, yard) = start_queue_defense();
        let old_task = r.defense_job.unwrap().id;
        let old_ticket = r.gateway.last(yard).and_then(|a| a.native_ticket).expect("queue defense ticket");
        // Before the bound the same pending job and debt stay intact.
        advance_tick(&mut f, DEFENSE_QUEUE_TIMEOUT_FRAMES - 1);
        let _ = r.advance(&f, &mut o);
        assert!(r.defense_job.is_some());
        assert_eq!(r.committed(), 600);
        assert!(r.gateway.pending(CommandScope::Defense));
        // At the bound with a complete census and no Busy/Ready line, retire
        // only the Defense scope, archive TimedOutUnknown identity/ticket, and
        // keep the unpaid quote cost as an unresolved obligation.
        advance_tick(&mut f, 1);
        let _ = r.advance(&f, &mut o);
        assert!(r.defense_job.is_none());
        assert!(!r.gateway.pending(CommandScope::Defense));
        assert!(r.l2.task(old_task).is_none_or(|t| !t.state.active()));
        assert_eq!(r.gateway.archived_state(yard), Some(AttemptState::TimedOutUnknown));
        assert!(r.gateway.archived().iter().rev().any(|(id,a)|
            *id == yard && a.state == AttemptState::TimedOutUnknown
                && a.native_ticket == Some(old_ticket)),
            "archived attempt keeps exact ticket identity");
        assert_eq!(r.committed(), 600, "unpaid defense quote reserve preserved");
        assert_eq!(r.committed_for(&f), 600);
        // Late dispatch for the retired ticket is rejected and settles nothing.
        assert!(r.gateway.dispatch_receipt(NativeDispatchReceipt {
            ticket: old_ticket, tick: f.now + 1,
            state: NativeDispatchState::ReceiverResults, requested: 1, applied: 1,
            refused: 0, product_entity: None }).is_none());
        assert!(r.defense_job.is_none());
        assert_eq!(r.committed(), 600);
        assert_eq!(r.gateway.archived_state(yard), Some(AttemptState::TimedOutUnknown));
        // A late Ready frame cannot mark the retired job paid or release the
        // archived obligation; the archived attempt remains historical only.
        f.auxiliary.defense = Line::Ready(90);
        advance_tick(&mut f, 15);
        r.observe_defense_paid(&f);
        assert!(r.defense_job.is_none());
        assert_eq!(r.committed(), 600);
        assert!(!r.gateway.pending(CommandScope::Defense));
        assert_eq!(r.gateway.archived_state(yard), Some(AttemptState::TimedOutUnknown));
        // Even a later complete Ready frame cannot resubmit the retired
        // QueueDefense, settle its archived reserve, or lose its history;
        // any restored-queue adoption is a fresh cost-0 paid record only.
        let _ = r.advance(&f, &mut o);
        assert_eq!(o.orders.iter().filter(|x| **x == Order::QueueDefense(90)).count(), 1,
            "late Ready does not resurrect the retired QueueDefense command");
        assert_eq!(r.committed(), 600, "late Ready does not duplicate or release archived reserve");
        assert_eq!(r.gateway.archived_state(yard), Some(AttemptState::TimedOutUnknown));
    }
    #[test]
    fn queue_defense_timeout_allows_same_actor_recovery_with_preserved_debt() {
        let (mut f, mut r, mut o, yard) = start_queue_defense();
        let old_task = r.defense_job.unwrap().id;
        advance_continuous(&mut f, &mut r, &mut o, DEFENSE_QUEUE_TIMEOUT_FRAMES);
        assert!(r.defense_job.is_none());
        assert_eq!(r.committed(), 600);
        // The retired scope is free: the same actor may submit a fresh
        // QueueDefense attempt; the historical reserve stays alongside it.
        advance_tick(&mut f, 15);
        let _ = r.advance(&f, &mut o);
        assert_eq!(o.orders.iter().filter(|x| **x == Order::QueueDefense(90)).count(), 2);
        let new_task = r.defense_job.unwrap().id;
        assert_ne!(new_task, old_task);
        assert!(r.gateway.pending(CommandScope::Defense));
        assert_eq!(r.committed(), 1200, "old unresolved 600 + fresh quote 600");
        assert_eq!(r.gateway.last(yard).map(|a| a.task), Some(new_task));
    }
    #[test]
    fn revoked_defense_yard_authority_retires_and_regrant_recovers() {
        let (mut f, mut r, mut o, yard) = start_queue_defense();
        let old_task = r.defense_job.unwrap().id;
        let old_ticket = r.gateway.last(yard).and_then(|a| a.native_ticket).unwrap();
        f.auth.allowed.remove(&(yard, Domain::Production));
        advance_tick(&mut f, 15);
        let _ = r.advance(&f, &mut o);
        assert!(r.defense_job.is_none());
        assert!(!r.gateway.pending(CommandScope::Defense));
        assert!(r.l2.task(old_task).is_none_or(|t| !t.state.active()));
        assert_eq!(r.gateway.archived_state(yard), Some(AttemptState::TimedOutUnknown));
        assert_eq!(r.committed(), 600);
        assert!(r.gateway.dispatch_receipt(NativeDispatchReceipt {
            ticket: old_ticket, tick: f.now + 1,
            state: NativeDispatchState::ReceiverResults, requested: 1, applied: 0,
            refused: 1, product_entity: None }).is_none());
        assert_eq!(r.committed(), 600);
        // Re-granting authority does not resurrect the old empty-line attempt;
        // a fresh proposal is required and is admitted on the recovered scope.
        f.auth.allowed.insert((yard, Domain::Production));
        advance_tick(&mut f, 15);
        let _ = r.advance(&f, &mut o);
        assert_eq!(o.orders.iter().filter(|x| **x == Order::QueueDefense(90)).count(), 2);
        assert_eq!(r.committed(), 1200);
    }
    #[test]
    fn queue_defense_timeout_history_and_reserve_survive_suspend_restore() {
        let (mut f, mut r, mut o, yard) = start_queue_defense();
        advance_tick(&mut f, DEFENSE_QUEUE_TIMEOUT_FRAMES);
        let _ = r.advance(&f, &mut o);
        assert_eq!(r.committed(), 600);
        let suspended = r.suspend_production();
        let mut same = Runtime::new(1, 1, 1);
        same.restore_production(suspended);
        assert_eq!(same.detached_len(), 0);
        assert_eq!(same.gateway.archived_state(yard), Some(AttemptState::TimedOutUnknown));
        assert_eq!(same.committed(), 600, "compatible restore preserves unresolved reserve");
        let suspended = same.suspend_production();
        let mut other = Runtime::new(2, 2, 2);
        other.restore_production(suspended);
        assert_eq!(other.detached_len(), 1);
        assert_eq!(other.detached_reserved(), 600);
        assert_eq!(other.detached_attempt_state(yard), Some(AttemptState::TimedOutUnknown));
        assert_eq!(other.committed(), 0);
        assert!(!other.active_pending(CommandScope::Defense));
    }
    #[test]
    fn live_old_defense_task_is_replaced_through_w15_and_restored_on_reject(){
        let actor=ActorId{session:1,native:1,incarnation:1};
        let setup=||->(HostSnapshot,Runtime,Ticketed,ActorId,TaskId){
            let (mut f,mut r,o,yard)=start_queue_defense();
            let old=r.defense_job.unwrap().id;
            let ticket=r.gateway.last(yard).and_then(|a|a.native_ticket).unwrap();
            advance_tick(&mut f,15);
            assert!(r.gateway.dispatch_receipt(NativeDispatchReceipt{ticket,tick:f.now,
                state:NativeDispatchState::ReceiverResults,requested:1,applied:1,refused:0,
                product_entity:None}).is_some());
            f.auxiliary.defense=Line::Ready(90);
            f.defense.ready_site=Some(CellKey(40));
            (f,r,o,yard,old)
        };
        // Successful W15 replacement: collect reserves, commit retires old and activates PlaceDefense.
        let (f,mut r,mut o,yard,old)=setup();
        let _=r.advance(&f,&mut o);
        assert!(o.orders.iter().any(|x|*x==Order::PlaceDefense(90,CellKey(40))));
        let current=r.defense_job.unwrap();
        assert!(matches!(current.command,Order::PlaceDefense(90,CellKey(40))));
        assert_ne!(current.id,old);
        assert!(r.l2.task(old).is_some_and(|t|!t.state.active()),"old task retired by W15 replacement");
        assert!(r.l2.task(current.id).is_some_and(|t|t.state.active()));
        assert_eq!(r.l2.holder(&Resource::Actor(yard)),Some(current.id));
        // Rejected W15 commit rolls the old active task back and restores the paid old job.
        let (f,mut r,mut o,yard,old)=setup();
        struct Decline;
        impl CommandSink<Order> for Decline{
            fn submit(&mut self,_:ActorId,_:&Order)->bool{false}
            fn submit_with_ticket(&mut self,_:ActorId,_:&Order)->(bool,Option<NativeTicket>){(false,None)}
        }
        r.w15_begin_frame(&f).unwrap();
        let mut d=Decline;
        let _=r.defense_step(&f,&mut d);
        assert!(r.l2.holder(&Resource::Actor(yard))==Some(old),"collect leaves old task owning yard");
        assert!(r.l2.task(old).is_some_and(|t|t.state.active()));
        let _=r.w15_commit_main(&f,&mut d);
        assert_eq!(r.defense_job.unwrap().id,old);
        assert!(r.l2.task(old).is_some_and(|t|t.state.active()),"reject rollback restores old lease");
        assert_eq!(r.l2.holder(&Resource::Actor(yard)),Some(old));
        assert_eq!(r.l2.holder(&Resource::Shared("house.defense".into())),Some(old));
        let _=actor;
    }
    #[test]
    fn terminal_old_defense_task_ready_progresses_and_restored_adoption_leases_nothing(){
        let (mut f,mut r,mut o,yard)=start_queue_defense();
        let old_task=r.defense_job.unwrap().id;
        advance_tick(&mut f,DEFENSE_QUEUE_TIMEOUT_FRAMES);
        let _=r.advance(&f,&mut o);
        assert!(r.defense_job.is_none());
        assert!(r.l2.task(old_task).is_none_or(|t|!t.state.active()));
        o.orders.clear();
        // Late Ready with no ready site adopts a local cost-0 paid placeholder only.
        f.auxiliary.defense=Line::Ready(90);
        advance_tick(&mut f,15);
        let _=r.advance(&f,&mut o);
        let placeholder=r.defense_job.unwrap();
        assert_eq!(placeholder.id.0,0,"restored adoption does not lease/assign L2");
        assert_eq!(placeholder.command,Order::QueueDefense(90));
        assert!(r.l2.holder(&Resource::Actor(yard)).is_none(),"no yard stolen in restored collect");
        assert!(r.l2.holder(&Resource::Shared("house.defense".into())).is_none());
        assert!(o.orders.is_empty(),"adoption is not a Host submission");
        // Next Ready with a site collects PlaceDefense through W15 with empty replace.
        f.defense.ready_site=Some(CellKey(42));
        advance_tick(&mut f,15);
        let _=r.advance(&f,&mut o);
        assert!(o.orders.iter().any(|x|*x==Order::PlaceDefense(90,CellKey(42))));
        let current=r.defense_job.unwrap();
        assert!(matches!(current.command,Order::PlaceDefense(90,CellKey(42))));
        assert!(current.id.0!=0&&r.l2.task(current.id).is_some_and(|t|t.state.active()));
        assert_eq!(r.l2.holder(&Resource::Actor(yard)),Some(current.id));
    }
}

#[cfg(test)]
mod fortification_integration_tests{
    use super::*;
    use crate::core::{Authority,Fact,NativeTicket,snapshot::SnapshotStamp};
    use crate::ra2::{CellKey,runtime::{Asset,AuxiliaryLines}};
    use crate::ra2::l0::fortification::{FortificationContext,FortificationSite,ThreatenedAsset};
    struct Gate{ticket:NativeTicket,orders:Vec<Order>}
    impl CommandSink<Order> for Gate{
        fn submit(&mut self,_:ActorId,_:&Order)->bool{panic!("ticket required")}
        fn submit_with_ticket(&mut self,_:ActorId,o:&Order)->(bool,Option<NativeTicket>){
            self.orders.push(*o);(true,Some(self.ticket))
        }
    }
    fn actor(raw:i64)->ActorId{ActorId{session:1,native:raw,incarnation:1}}
    fn quote(site:(u16,u16))->Quote{Quote{offer:Offer{item:Item::Defense,product:90,cost:600,power:0},
        site:CellKey::at(site.0,site.1)}}
    fn fort_frame(now:Tick,context:FortificationContext,installed:BTreeSet<u64>,
        scheduled:BTreeSet<u64>)->FortificationFrame{
        FortificationFrame{at:now,complete:true,context,
            assets:vec![ThreatenedAsset{entity:5,cell:(20,20),
                has_existing_useful_fortification:false,has_reachable_personnel:true}],
            sites:vec![FortificationSite{asset:5,type_id:90,cost:600,eligible:true,
                useful_contacts:1,nearest_personnel_distance:2,site:Some((21,20))}],
            installed,scheduled_release:scheduled,quote:Some(quote((21,20)))}
    }
    fn context()->FortificationContext{FortificationContext{forces_enabled:true,yards:1,
        visible_enemies:1,available_ground_fighters:4,mobile_defense_reserve:1,
        free_budget:2000,..Default::default()}}
    fn host(now:Tick,fort:Option<FortificationFrame>)->HostSnapshot{
        let yard=actor(1);
        let mut auth=Authority{epoch:1,..Default::default()};
        auth.allowed.insert((yard,Domain::Production));
        auth.allowed.insert((yard,Domain::Forces));
        HostSnapshot{native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:vec![yard.native],own_types:vec![(yard,83)],own_pages:1,autonomous:true,
            auxiliary:AuxiliaryLines{defense:Line::Empty,naval:Line::Empty,aircraft:Line::Empty},
            native_land:Some((Line::Empty,Line::Empty)),
            defense:Frame{grid:Some(Grid{output:1000,drain:100,live_drain:100}),
                fortification:fort,..Default::default()},
            aux_production:Default::default(),power:Some(1000),now,auth,
            assets:vec![Asset{id:yard,ty:83,role:Role::Yard,cell:CellKey::at(10,10),ready:true,radar:false}],
            offers:vec![],cash:10000,line:Line::Empty,site:None,front:None,district:None}
    }
    fn ready() -> (HostSnapshot,Runtime,Gate){
        let f=host(30,Some(fort_frame(30,context(),BTreeSet::new(),BTreeSet::new())));
        let mut r=Runtime::new(30,1,1);
        r.w15_begin_frame(&f).unwrap();
        (f,r,Gate{ticket:NativeTicket{owner:1,key:5},orders:vec![]})
    }
    #[test]
    fn fortification_construction_collects_queue_defense_without_side_effect_then_commits_once(){
        let (f,mut r,mut gate)=ready();
        assert_eq!(r.defense_step(&f,&mut gate),Report::Waiting);
        assert!(gate.orders.is_empty(),"collect must not call sink");
        assert!(r.defense_job.is_none());
        assert!(r.w15_domain_outcomes().is_empty());
        assert_eq!(r.w15_commit_main(&f,&mut gate),Report::Submitted);
        assert_eq!(gate.orders,vec![Order::QueueDefense(90)]);
        let j=r.defense_job.expect("callback writes defense job");
        assert_eq!((j.command,j.cost,j.paid),(Order::QueueDefense(90),600,false));
        assert_eq!(r.w15_domain_outcomes().len(),1);
    }
    #[test]
    fn context_emergency_unknown_and_existing_fort_never_construct(){
        for ctx in [
            FortificationContext{visible_enemies:0,..context()},
            FortificationContext{available_ground_fighters:1,mobile_defense_reserve:1,..context()},
            FortificationContext{mobilizing:true,..context()},
            FortificationContext{recovering_income:true,..context()},
            FortificationContext{recovering_under_fire:true,..context()},
            FortificationContext{power_blackout:true,..context()},
            FortificationContext{forces_enabled:false,..context()},
        ]{
            let f=host(30,Some(fort_frame(30,ctx,BTreeSet::new(),BTreeSet::new())));
            let mut r=Runtime::new(30,1,1);
            r.w15_begin_frame(&f).unwrap();
            let mut gate=Gate{ticket:NativeTicket{owner:1,key:6},orders:vec![]};
            assert_eq!(r.defense_step(&f,&mut gate),Report::Waiting);
            assert_eq!(r.w15_commit_main(&f,&mut gate),Report::Waiting);
            assert!(gate.orders.is_empty(),"blocked context={ctx:?}");
        }
        // `fortification_choice` recomputes yards from the live own census
        // (Host frame values cannot hide a real yard): no ready yard blocks.
        let mut no_yard=host(30,Some(fort_frame(30,FortificationContext{yards:0,..context()},BTreeSet::new(),BTreeSet::new())));
        no_yard.assets.retain(|a|a.role!=Role::Yard);
        let mut r=Runtime::new(30,1,1);r.w15_begin_frame(&no_yard).unwrap();
        let mut gate=Gate{ticket:NativeTicket{owner:1,key:5},orders:vec![]};
        assert_eq!(r.defense_step(&no_yard,&mut gate),Report::Waiting);
        assert_eq!(r.w15_commit_main(&no_yard,&mut gate),Report::Waiting);
        assert!(gate.orders.is_empty(),"no live yard blocks fortification");
        let mut ff=fort_frame(30,context(),BTreeSet::new(),BTreeSet::new());
        ff.assets[0].has_existing_useful_fortification=true;
        let f=host(30,Some(ff));
        let mut r=Runtime::new(30,1,1);r.w15_begin_frame(&f).unwrap();
        let mut gate=Gate{ticket:NativeTicket{owner:1,key:7},orders:vec![]};
        assert_eq!(r.defense_step(&f,&mut gate),Report::Waiting);
        assert_eq!(r.w15_commit_main(&f,&mut gate),Report::Waiting);
        assert!(gate.orders.is_empty(),"necessary existing fortification retained, no duplicate");
        // Unknown/old Host frame or quote/site mismatch also admits nothing.
        for ff in [None,Some(fort_frame(29,context(),BTreeSet::new(),BTreeSet::new())),
            {let mut f=fort_frame(30,context(),BTreeSet::new(),BTreeSet::new());f.quote=Some(quote((22,20)));Some(f)},
            {let mut f=fort_frame(30,context(),BTreeSet::new(),BTreeSet::new());f.complete=false;Some(f)}]{
            let f=host(30,ff);let mut r=Runtime::new(30,1,1);r.w15_begin_frame(&f).unwrap();
            let mut gate=Gate{ticket:NativeTicket{owner:1,key:8},orders:vec![]};
            let _=r.defense_step(&f,&mut gate);let _=r.w15_commit_main(&f,&mut gate);
            assert!(gate.orders.is_empty());
        }
    }
    #[test]
    fn installed_filter_strips_competing_orders_but_keeps_scheduled_release_and_other_actors(){
        let yard=actor(1).native as u64;
        let installed=BTreeSet::from([yard]);
        // Installed unscheduled actor's QueueDefense candidate is filtered before collect.
        let f=host(30,Some(fort_frame(30,context(),installed.clone(),BTreeSet::new())));
        let mut r=Runtime::new(30,1,1);r.w15_begin_frame(&f).unwrap();
        let mut gate=Gate{ticket:NativeTicket{owner:1,key:9},orders:vec![]};
        assert_eq!(r.defense_step(&f,&mut gate),Report::Waiting);
        assert_eq!(r.w15_commit_main(&f,&mut gate),Report::Waiting);
        assert!(gate.orders.is_empty(),"installed actor competing order stripped");
        // Scheduled release retains that actor's order.
        let f=host(30,Some(fort_frame(30,context(),installed.clone(),BTreeSet::from([yard]))));
        let mut r=Runtime::new(30,1,1);r.w15_begin_frame(&f).unwrap();
        assert_eq!(r.defense_step(&f,&mut gate),Report::Waiting);
        assert_eq!(r.w15_commit_main(&f,&mut gate),Report::Submitted);
        assert_eq!(gate.orders,vec![Order::QueueDefense(90)]);
        // Generic filter preserves non-installed/high-risk other actors.
        let f=host(30,Some(fort_frame(30,context(),installed,BTreeSet::new())));
        let mut orders=vec![(yard,1u8),(999,2u8),(999,3u8)];
        let removed=r.filter_installed_fortification_orders(&f,&mut orders);
        assert_eq!(removed,1);
        assert_eq!(orders,vec![(999,2u8),(999,3u8)]);
    }
}

#[cfg(test)]
mod f10_defense_planner_tests{
    use super::*;
    use crate::core::{Authority,Fact,snapshot::SnapshotStamp};
    use crate::ra2::{CellKey,runtime::{Asset,AuxiliaryLines,front::Front,economy_ops::{Frame as EcoFrame,MinerSample,MinerThreat}}};
    fn actor(raw:i64)->ActorId{ActorId{session:1,native:raw,incarnation:1}}
    fn auth(raws:&[i64])->Authority{let mut a=Authority{epoch:1,..Default::default()};
        for &r in raws{a.allowed.insert((actor(r),Domain::Forces));}a}
    fn host(now:Tick,raws:&[i64])->HostSnapshot{
        let mut f=HostSnapshot{native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:raws.to_vec(),own_types:raws.iter().map(|&r|(actor(r),90)).collect(),
            own_pages:1,autonomous:true,
            auxiliary:AuxiliaryLines{defense:Line::Empty,naval:Line::Empty,aircraft:Line::Empty},
            native_land:Some((Line::Empty,Line::Empty)),defense:Default::default(),
            aux_production:Default::default(),power:Some(1000),now,auth:auth(raws),
            assets:vec![Asset{id:actor(1),ty:83,role:Role::Yard,cell:CellKey::at(10,10),ready:true,radar:false}],
            offers:vec![],cash:10000,line:Line::Empty,site:None,front:None,district:None};
        // Current clean public-hazard coverage so W15 SiteRisk can review an
        // exact F10 Engage from this fixture (complete catalog/incoming scan).
        use super::super::ground_ops::{Frame as GroundFrame,IncomingCoverage,IncomingTargetCoverage};
        let incoming:std::collections::BTreeMap<ActorId,IncomingTargetCoverage>=raws.iter()
            .map(|&r|(actor(r),IncomingTargetCoverage{ty:90,state:IncomingCoverage::Empty})).collect();
        f.aux_production.ground_ops=Some(GroundFrame{at:now,scene:true,
            projectile_catalog_complete:Some(true),incoming_coverage:Some(incoming),
            strikes_checked:true,strikes_complete:true,..Default::default()});
        f
    }
    #[test]
    fn reinforce_core_consumes_legal_alert_candidates_and_skips_guards(){
        let mut f=host(30,&[2,3]);
        f.defense.core_defense=Some(CoreDefenseFrame{at:30,complete:true,core_alert:true,
            threats:1,core_cell:Some((10,10)),incoming:None,core_hp:Some(900),candidates:vec![
                CoreDefenseCandidate{actor:2,ty:90,cell:(11,10),distance:1,health_permille:900},
                CoreDefenseCandidate{actor:3,ty:90,cell:(12,10),distance:2,health_permille:800}]});
        let mut r=Runtime::new(30,1,1);
        let plan=r.reinforce_core_plan(&f).expect("legal core alert plan");
        assert_eq!(plan.threats,1);assert_eq!(plan.proposed_cap,4);
        assert_eq!(plan.candidates,vec![actor(2),actor(3)]);
        // Existing L2 guard/task holder is never taken by reinforce_core.
        let t=r.l2.assign(TaskSpec{actor:actor(2),domain:Domain::Forces,goal:Order::GuardGround{
            ty:90,at:CellKey::at(11,10),before:super::super::ground_ops::Intent::Guard,target:0,destination:0},
            claims:vec![],deadline:100,no_progress_limit:100},&f.auth,30).unwrap();
        assert_eq!(r.reinforce_core_plan(&f).unwrap().candidates,vec![actor(3)]);
        r.l2.cancel(t);
        assert!(r.reinforce_core_plan(&host(31,&[2,3])).is_none(),"review cadence gate");
        f.defense.core_defense.as_mut().unwrap().core_alert=false;
        assert!(r.reinforce_core_plan(&f).is_none(),"no core alert");
        f.defense.core_defense.as_mut().unwrap().core_alert=true;
        f.defense.core_defense.as_mut().unwrap().complete=false;
        assert!(r.reinforce_core_plan(&f).is_none(),"unknown/incomplete facts");
    }
    #[test]
    fn core_alert_is_emergency_and_blocks_discretionary_fortification(){
        use crate::ra2::l0::fortification::{FortificationContext,FortificationSite,ThreatenedAsset};
        let mut f=host(30,&[1]);
        f.auth.allowed.insert((actor(1),Domain::Production));
        f.defense.grid=Some(Grid{output:1000,drain:100,live_drain:100});
        f.defense.fortification=Some(FortificationFrame{at:30,complete:true,
            context:FortificationContext{forces_enabled:true,yards:1,visible_enemies:1,
                available_ground_fighters:4,mobile_defense_reserve:1,free_budget:2000,..Default::default()},
            assets:vec![ThreatenedAsset{entity:5,cell:(20,20),has_existing_useful_fortification:false,
                has_reachable_personnel:true}],
            sites:vec![FortificationSite{asset:5,type_id:90,cost:600,eligible:true,useful_contacts:1,
                nearest_personnel_distance:2,site:Some((21,20))}],installed:BTreeSet::new(),
            scheduled_release:BTreeSet::new(),quote:Some(Quote{offer:Offer{item:Item::Defense,
                product:90,cost:600,power:0},site:CellKey::at(21,20)})});
        f.defense.core_defense=Some(CoreDefenseFrame{at:30,complete:true,core_alert:true,
            threats:1,core_cell:Some((10,10)),incoming:None,core_hp:Some(500),candidates:vec![]});
        let mut r=Runtime::new(30,1,1);
        assert!(r.fortification_choice(&f).is_none(),"core emergency blocks discretionary fort");
    }
    #[test]
    fn siege_planner_consumes_deployer_and_visible_building_distance_facts(){
        let mut f=host(30,&[2,3,4]);
        f.defense.siege=Some(SiegeDefenseFrame{at:30,complete:true,units:vec![
            SiegeUnitFact{actor:2,ty:90,cell:(10,10),deployed:false,danger:false,objective:true},
            SiegeUnitFact{actor:3,ty:90,cell:(11,10),deployed:false,danger:false,objective:false},
            SiegeUnitFact{actor:4,ty:90,cell:(12,10),deployed:true,danger:true,objective:false}]});
        let mut r=Runtime::new(30,1,1);
        let plans=r.siege_artillery_plan(&f).expect("deploy toggle");
        assert_eq!(plans.len(),1);
        assert_eq!((plans[0].actor,plans[0].deploy),(actor(2),true));
        let t=r.l2.assign(TaskSpec{actor:actor(2),domain:Domain::Forces,
            goal:Order::GuardGround{ty:90,at:CellKey::at(10,10),before:super::super::ground_ops::Intent::Guard,target:0,destination:0},
            claims:vec![],deadline:100,no_progress_limit:100},&f.auth,30).unwrap();
        assert!(r.siege_artillery_plan(&f).is_none(),"L2 holder never toggled");
        r.l2.cancel(t);
        f.defense.siege.as_mut().unwrap().complete=false;
        assert!(r.siege_artillery_plan(&f).is_none(),"unknown facts");
    }
    #[test]
    fn mine_raid_plan_requires_current_visible_threat_near_miner_and_exposes_safety_exit(){
        let mut f=host(30,&[1]);
        f.front=Some(Front{points:vec![],units:vec![],bases:vec![],contacts:vec![],complete:true,scout_seen:vec![]});
        let mut eco=EcoFrame{at:30,miner_threats:vec![MinerThreat{id:900,xy:(20,20)}],..Default::default()};
        eco.miners.push(MinerSample{id:actor(1),ty:36,at:CellKey::at(20,20),stalled:false,
            cargo:0,destination:0,distance:None});
        f.aux_production.economy=Some(eco);
        let r=Runtime::new(30,1,1);
        let plan=r.mine_raid_plan(&f).expect("visible raider near miner");
        assert_eq!(plan.incidents,vec![MineRaidIncident{target:900,cell:(20,20)}]);
        assert!(!plan.safety_exit_lease);
        f.aux_production.economy.as_mut().unwrap().miner_threats.clear();
        assert!(r.mine_raid_plan(&f).is_none(),"snapshot-only/old incident never retained");
        f.aux_production.economy.as_mut().unwrap().miner_threats.push(MinerThreat{id:900,xy:(20,20)});
        assert!(r.mine_raid_plan(&host(31,&[1])).is_none(),"15-frame review cadence");
    }
    use crate::core::{CommandSink,NativeTicket,Resource};
    use crate::ra2::runtime::front::{Contact as FrontContact,Unit as FrontUnit};
    use crate::ra2::runtime::front::tactical::{Incoming,Mission as TacticalMission,NativeIntent,Pair,Ring,Slice,Victim};
    struct F10Gate{ticket:NativeTicket,orders:Vec<Order>}
    impl CommandSink<Order> for F10Gate{
        fn submit(&mut self,_:ActorId,_:&Order)->bool{panic!("ticket required")}
        fn submit_with_ticket(&mut self,_:ActorId,o:&Order)->(bool,Option<NativeTicket>){
            self.orders.push(*o);(true,Some(self.ticket))
        }
    }
    fn f10_contact(target:i64,cell:(u16,u16))->FrontContact{
        FrontContact{target,ty:91,hp:100,cell:CellKey::at(cell.0,cell.1),xy:cell,building:false}
    }
    fn f10_unit(raw:i64,ty:i64,cell:(u16,u16),contact:FrontContact,ready:bool,max_cells:i32)->FrontUnit{
        let at=CellKey::at(cell.0,cell.1);
        let native=NativeIntent{mission:TacticalMission::Idle,target:0,destination:0,
            weapon_ready:Some(ready),target_in_range:None,can_fire:None};
        let pair=Pair{engaged_by_target:false,victim:Victim{contact,ty:contact.ty},hp:contact.hp,
            answer:Some(Ring{minimum:0,maximum:max_cells.saturating_mul(256),volley:10,rate90:10}),
            incoming:Incoming::None,shooting_me:false};
        let slice=Slice{observed_at:30,origin:at,single_weapon:true,hazards_complete:true,
            pairs:vec![pair],extra_threats:vec![],posts:vec![]};
        FrontUnit{id:actor(raw),ty,xy:cell,idle:true,firing:false,target:None,hp:1000,
            interruptible:true,posts:vec![],cell:at,native:Some(native),tactical:Some(slice)}
    }
    fn f10_core_host(now:Tick,contact:FrontContact,ready:bool,max_cells:i32,
        core_cell:Option<(u16,u16)>,visible:bool,alert:bool)->HostSnapshot{
        let mut f=host(now,&[2]);
        f.defense.core_defense=Some(CoreDefenseFrame{at:now,complete:true,core_alert:alert,
            threats:1,core_cell,incoming:None,core_hp:Some(900),candidates:vec![
                CoreDefenseCandidate{actor:2,ty:90,cell:(11,10),distance:1,health_permille:900}]});
        f.front=Some(Front{points:vec![],units:vec![f10_unit(2,90,(11,10),contact,ready,max_cells)],
            bases:vec![(10,10)],contacts:if visible{vec![contact]}else{vec![]},
            complete:true,scout_seen:vec![]});
        f
    }
    fn f10_mine_host(now:Tick,contact:FrontContact,ready:bool,visible:bool,
        threat:bool)->HostSnapshot{
        let mut f=host(now,&[2]);
        let mut eco=EcoFrame{at:now,..Default::default()};
        if threat{eco.miner_threats=vec![MinerThreat{id:900,xy:contact.xy}];}
        eco.miners.push(MinerSample{id:actor(1),ty:36,at:CellKey::at(contact.xy.0,contact.xy.1+4),
            stalled:false,cargo:0,destination:0,distance:None});
        f.aux_production.economy=Some(eco);
        f.front=Some(Front{points:vec![],units:vec![f10_unit(2,90,(30,10),contact,ready,8)],
            bases:vec![],contacts:if visible{vec![contact]}else{vec![]},
            complete:true,scout_seen:vec![]});
        f
    }
    #[test]
    fn reinforce_core_collects_engage_then_commits_once(){
        let contact=f10_contact(900,(10,11));
        let f=f10_core_host(30,contact,true,8,Some((10,10)),true,true);
        let mut r=Runtime::new(30,1,1);r.w15_begin_frame(&f).unwrap();
        let mut gate=F10Gate{ticket:NativeTicket{owner:1,key:31},orders:vec![]};
        assert_eq!(r.defense_step(&f,&mut gate),Report::Waiting);
        assert!(gate.orders.is_empty(),"collect must not call sink");
        assert!(r.l2.holder(&Resource::Actor(actor(2))).is_none(),"collect owns no L2 lease");
        assert_eq!(r.w15_commit_main(&f,&mut gate),Report::Submitted);
        assert_eq!(gate.orders.len(),1);
        assert!(matches!(gate.orders[0],Order::Engage{ty:90,at,victim}
            if at==CellKey::at(11,10)&&victim.contact.target==900));
        let tid=r.l2.holder(&Resource::Actor(actor(2))).expect("committed actor task");
        let task=r.l2.task(tid).expect("task");
        assert_eq!(task.spec.goal,gate.orders[0]);
        assert_eq!((task.spec.deadline,task.spec.no_progress_limit),(480,450),"no incoming evidence keeps old 450 horizon");
        assert!(task.spec.claims.iter().any(|r|matches!(r,Resource::Shared(s)
            if s=="defense.f10.core:2")));
        assert!(r.reinforce_core_plan(&f).is_none(),"holder excludes duplicate plan");
    }
    #[test]
    fn reinforce_core_never_submits_without_ready_pair_or_legal_core_facts(){
        let contact=f10_contact(900,(10,11));
        let cases:Vec<(&str,HostSnapshot)>=vec![
            ("pair not ready",f10_core_host(30,contact,false,8,Some((10,10)),true,true)),
            ("far target beyond core alert perimeter",
                f10_core_host(30,f10_contact(900,(10,30)),true,64,Some((10,10)),true,true)),
            ("hidden/not in visible contacts",
                f10_core_host(30,contact,true,8,Some((10,10)),false,true)),
            ("old Host core cell unknown",f10_core_host(30,contact,true,8,None,true,true)),
            ("no core alert",f10_core_host(30,contact,true,8,Some((10,10)),true,false)),
        ];
        for (name,f) in cases{
            let mut r=Runtime::new(30,1,1);r.w15_begin_frame(&f).unwrap();
            let mut gate=F10Gate{ticket:NativeTicket{owner:1,key:32},orders:vec![]};
            let _=r.defense_step(&f,&mut gate);let _=r.w15_commit_main(&f,&mut gate);
            assert!(gate.orders.is_empty(),"must stay conservative: {name}");
        }
    }
    #[test]
    fn mine_raid_collects_engage_for_visible_threat_and_rejects_hidden_or_stale(){
        let contact=f10_contact(900,(30,11));
        let mut f=f10_mine_host(30,contact,true,true,true);
        let mut r=Runtime::new(30,1,1);r.w15_begin_frame(&f).unwrap();
        let mut gate=F10Gate{ticket:NativeTicket{owner:1,key:33},orders:vec![]};
        assert_eq!(r.defense_step(&f,&mut gate),Report::Waiting);
        assert!(gate.orders.is_empty());
        assert_eq!(r.w15_commit_main(&f,&mut gate),Report::Submitted);
        assert_eq!(gate.orders.len(),1);
        assert!(matches!(gate.orders[0],Order::Engage{ty:90,at,victim}
            if at==CellKey::at(30,10)&&victim.contact.target==900));
        let tid=r.l2.holder(&Resource::Actor(actor(2))).expect("mine task");
        assert!(r.l2.task(tid).unwrap().spec.claims.iter().any(|r|matches!(r,
            Resource::Shared(s) if s=="defense.f10.mine:2")));
        for (name,f) in [
            ("hidden contact",f10_mine_host(30,contact,true,false,true)),
            ("no current visible threat",f10_mine_host(30,contact,true,true,false)),
            ("pair not ready",f10_mine_host(30,contact,false,true,true)),
        ]{
            let mut rr=Runtime::new(30,1,1);rr.w15_begin_frame(&f).unwrap();
            let mut gg=F10Gate{ticket:NativeTicket{owner:1,key:34},orders:vec![]};
            let _=rr.defense_step(&f,&mut gg);let _=rr.w15_commit_main(&f,&mut gg);
            assert!(gg.orders.is_empty(),"must stay conservative: {name}");
        }
        // old/omitted economy frames produce no incident plan and no order.
        f.aux_production.economy=None;
        let mut ro=Runtime::new(30,1,1);ro.w15_begin_frame(&f).unwrap();
        let mut go=F10Gate{ticket:NativeTicket{owner:1,key:35},orders:vec![]};
        let _=ro.defense_step(&f,&mut go);let _=ro.w15_commit_main(&f,&mut go);
        assert!(go.orders.is_empty(),"old Host economy frame stays conservative");
    }
    #[test]
    fn f10_observe_tracks_confirmed_attack_and_cancels_on_target_or_actor_loss(){
        let contact=f10_contact(900,(10,11));
        let f=f10_core_host(30,contact,true,8,Some((10,10)),true,true);
        let mut r=Runtime::new(30,1,1);r.w15_begin_frame(&f).unwrap();
        let mut gate=F10Gate{ticket:NativeTicket{owner:1,key:36},orders:vec![]};
        r.defense_step(&f,&mut gate);assert_eq!(r.w15_commit_main(&f,&mut gate),Report::Submitted);
        let tid=r.l2.holder(&Resource::Actor(actor(2))).expect("task");
        let mut f31=f10_core_host(31,contact,true,8,Some((10,10)),true,true);
        if let Some(front)=f31.front.as_mut()&&let Some(u)=front.units.first_mut(){
            u.idle=false;u.native=Some(NativeIntent{mission:TacticalMission::Attack,target:900,
                destination:0,weapon_ready:Some(true),target_in_range:Some(true),can_fire:Some(true)});
        }
        r.w15_begin_frame(&f31).unwrap();
        let mut g31=F10Gate{ticket:NativeTicket{owner:1,key:37},orders:vec![]};
        let _=r.defense_step(&f31,&mut g31);
        assert!(r.l2.task(tid).is_some_and(|t|t.state.active()),"confirmed attack keeps bounded lease");
        let mut f32=f10_core_host(32,contact,true,8,Some((10,10)),false,true);
        r.w15_begin_frame(&f32).unwrap();
        let mut g32=F10Gate{ticket:NativeTicket{owner:1,key:38},orders:vec![]};
        let _=r.defense_step(&f32,&mut g32);
        assert!(r.l2.holder(&Resource::Actor(actor(2))).is_none(),"lost visible target cancels lease");
        assert!(r.l2.task(tid).is_some_and(|t|!t.state.active()),"task no longer active");
    }
    #[test]
    fn reinforce_core_incoming_shot_adds_alert_urgent_cadence_and_impact_ordering(){
        let contact=f10_contact(900,(10,11));
        let mut f=f10_core_host(35,contact,true,8,Some((10,10)),false,true);
        if let Some(cf)=f.defense.core_defense.as_mut(){
            cf.threats=0;
            cf.candidates=vec![
                CoreDefenseCandidate{actor:2,ty:90,cell:(11,10),distance:1,health_permille:900},
                CoreDefenseCandidate{actor:3,ty:90,cell:(12,10),distance:2,health_permille:800},
            ];
            cf.incoming=Some(CoreIncomingShot{count:1,min_frames:10,damage:250,
                impact_cell:(12,10),homing:Some(true)});
        }
        // own_types/auth only include 2 in helper; add 3 so both candidates legal.
        f.own_handles.push(3);
        f.own_types.push((actor(3),90));
        f.auth.allowed.insert((actor(3),Domain::Forces));
        let r=Runtime::new(35,1,1);
        let plan=r.reinforce_core_plan(&f).expect("incoming-only alert plans at urgent 5-frame cadence");
        assert_eq!(plan.threats,0);
        assert_eq!(plan.incoming.map(|i|(i.min_frames,i.impact_cell)),Some((10,(12,10))));
        assert_eq!(plan.candidates,vec![actor(3),actor(2)],"impact cell ranks candidates first");
        // Count=0/damage<0 is not positive evidence; with no visible threats no plan.
        if let Some(cf)=f.defense.core_defense.as_mut(){
            cf.incoming=Some(CoreIncomingShot{count:0,min_frames:10,damage:250,
                impact_cell:(12,10),homing:None});
        }
        assert!(r.reinforce_core_plan(&f).is_none(),"Count=0 is not proof of safety or evidence");
        if let Some(cf)=f.defense.core_defense.as_mut(){
            cf.incoming=Some(CoreIncomingShot{count:1,min_frames:10,damage:-1,
                impact_cell:(12,10),homing:None});
        }
        assert!(r.reinforce_core_plan(&f).is_none(),"illegal negative damage ignored");
        // Old Host/no incoming at 35 stays on the 15-frame cadence and has no plan.
        if let Some(cf)=f.defense.core_defense.as_mut(){cf.incoming=None;cf.threats=0;}
        assert!(r.reinforce_core_plan(&f).is_none());
    }
    #[test]
    fn submit_core_incoming_uses_impact_and_eta_lease_horizon(){
        let contact=f10_contact(900,(10,11));
        let mut f=f10_core_host(35,contact,true,8,Some((10,10)),true,true);
        if let Some(front)=f.front.as_mut()&&let Some(u)=front.units.first_mut()&&let Some(s)=u.tactical.as_mut(){
            s.observed_at=35;
        }
        if let Some(cf)=f.defense.core_defense.as_mut(){
            cf.threats=0;
            cf.incoming=Some(CoreIncomingShot{count:2,min_frames:10,damage:300,
                impact_cell:(10,10),homing:None});
        }
        let mut r=Runtime::new(35,1,1);r.w15_begin_frame(&f).unwrap();
        let mut gate=F10Gate{ticket:NativeTicket{owner:1,key:41},orders:vec![]};
        let _=r.defense_step(&f,&mut gate);assert!(gate.orders.is_empty());
        assert_eq!(r.w15_commit_main(&f,&mut gate),Report::Submitted);
        assert!(matches!(gate.orders[0],Order::Engage{ty:90,..}));
        let tid=r.l2.holder(&Resource::Actor(actor(2))).expect("incoming core task");
        let task=r.l2.task(tid).unwrap();
        assert_eq!((task.spec.deadline,task.spec.no_progress_limit),(135,100),
            "ETA 10 + 90 admission grace bounded lease horizon");
    }
}
