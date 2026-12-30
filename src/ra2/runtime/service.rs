//! Economic tasks share the same coordinator and gateway as construction.
use super::reinforce::{Product, Roster};
use super::{Asset, HostSnapshot, Line, Order, Report, Role, Runtime};
use crate::core::*;
use crate::ra2::{
    CellKey,
    l0::{mining::ore_rank, plan_policy::BuildPlanItem as Item},
};
use std::collections::{BTreeMap, BTreeSet};
use super::w15::passes;
use super::w15_runtime::{DomainCollectOptions,DomainCollectResult,DomainCommitOutcome,DomainIntent};

fn gateway_effect(gateway:&mut Gateway<Order>,scope:CommandScope,task:TaskId,action:&Order,now:Tick)->bool{
    let bound=gateway.pending_attempt(scope).filter(|a|a.task==task&&&a.action==action)
        .and_then(|a|gateway.pending_actor(scope).map(|actor|(a.revision,actor)));
    let Some((revision,actor))=bound else{return false;};
    gateway.effect_checked_observed(scope,task,revision,actor,action,now,now)
}
/// Native factory_handoff record_maker_delivery (factory_handoff.rs L17-21):
/// first delivery of an actor inserts seen and clears its recall marker; a
/// repeat delivery returns false and leaves recall membership untouched.
pub fn record_maker_delivery(seen:&mut BTreeSet<u64>,retrieve:&mut BTreeSet<u64>,actor:u64)->bool{
    if !seen.insert(actor){return false;}
    retrieve.remove(&actor);
    true
}
#[derive(Clone, Copy)]
pub struct Field {
    pub cell: CellKey,
    pub xy: (u16, u16),
    pub haul: i32,
    pub workers: usize,
}
/// A bounded positive observation of nearby ore. StandardPlayer stock is
/// native stage + 1; the legacy client path counts positive tiles only.
/// `complete` describes this bounded query, never all resources in fog.
/// `mean_distance` is weighted by the represented stock units.
#[derive(Clone, Debug)]
pub struct OreEvidence {
    pub at: Tick,
    pub bays: Vec<ActorId>,
    pub lower_stock: u32,
    pub mean_distance: u32,
    pub complete: bool,
}
impl OreEvidence {
    pub(super) fn same_source(&self, other: &Self) -> bool {
        self.at == other.at && self.bays == other.bays && self.lower_stock == other.lower_stock
            && self.mean_distance == other.mean_distance && self.complete == other.complete
    }
    pub fn targets(&self, bays: usize) -> crate::ra2::l0::ore::Targets {
        // AP022's density/haul heuristic; positive samples can raise demand.
        // Missing/hidden cells never prove zero map stock.
        crate::ra2::l0::ore::targets(self.lower_stock, self.mean_distance, bays)
    }
}
pub(super) fn bay_ids(assets: &[Asset]) -> Vec<ActorId> {
    let mut bays: Vec<_> = assets.iter().filter(|a| a.ready && a.role == Role::Building(Item::Refinery))
        .map(|a| a.id).collect();
    bays.sort_unstable();
    bays
}
pub struct District {
    pub vehicle: Line,
    pub roster: Option<Roster>,
    pub truck: Option<(i64, i64)>,
    pub fields: BTreeMap<ActorId, ((u16, u16), Vec<Field>)>,
    pub working: Vec<ActorId>,
    pub ore: Option<OreEvidence>,
    /// Positive count of loaded miners beyond one per nearby owned destination.
    /// None denotes incomplete native observations, not zero congestion.
    pub bay_waiting: Option<usize>,
}
#[derive(Clone)]
struct Purchase {
    before: BTreeSet<i64>,
    cost: i64,
    kind: Product,
    task: TaskId,
    source: Asset,
    ty: i64,
    sent: Tick,
    taken: bool,
    paid: bool,
    pending_token: u64,
    last_native_ok: Option<u64>,
}
#[derive(Default)]
pub(super) struct Service {
    purchases_by_lane: BTreeMap<CommandScope, Purchase>,
    dispatched: BTreeMap<ActorId, (TaskId, Tick)>,
    purchases: u8,
    lane_retry: BTreeMap<CommandScope,Tick>,
    mix: Option<(Tick, (usize, usize))>,
    matchup_after: Tick,
}
impl District {
    pub(super) fn line(&self, f: &HostSnapshot, product: Product) -> Line {
        if f.native_land.is_some() { return f.native_line(product.scope()); }
        match product {
            Product::Infantry => self.roster.as_ref().map_or(Line::Contested, |r| r.infantry),
            Product::Miner | Product::Armor | Product::Maker => self.vehicle,
            Product::Naval => f.auxiliary.naval,
            Product::Aircraft => f.auxiliary.aircraft,
        }
    }
}
impl Service {
    #[cfg(any())]
    fn install_test_purchase(&mut self, scope:CommandScope, ty:i64, cost:i64, sent:Tick)->bool {
        let Some(&task)=self.purchases_by_lane.get(&scope).map(|p|&p.task) else{return false};
        let Some(mut p)=self.purchases_by_lane.remove(&scope) else{return false};
        if p.ty!=ty {self.purchases_by_lane.insert(scope,p);return false;}
        p.cost=cost;p.sent=sent;p.task=task;self.purchases_by_lane.insert(scope,p);true
    }
    pub(super) fn buyer_of(&self,scope:CommandScope)->Option<ActorId>{
        self.purchases_by_lane.get(&scope).map(|p|p.source.id)
    }
    pub(super) fn detached_deliveries(&self)->impl Iterator<Item=super::recovery::Delivery>+'_{
        self.purchases_by_lane.iter().map(|(&scope,p)|super::recovery::Delivery{
            scope,task:p.task,action:if p.taken{Order::Collect(p.ty,p.kind)}else{Order::Train(p.ty,p.kind)},
            sent:p.sent,ty:p.ty,before:p.before.clone(),
        })
    }
    #[cfg(any())]
    fn install_test_accepted(&mut self,scope:CommandScope,actor:ActorId,task:TaskId,token:u64)->bool {
        if !self.purchases_by_lane.contains_key(&scope) && token>0 {
            self.purchases_by_lane.insert(scope,Purchase{before:Default::default(),cost:1000,kind:Product::Miner,
                task,source:Asset{id:actor,ty:83,role:Role::Yard,cell:CellKey(70612),ready:true,radar:false},
                ty:36,sent:30,taken:false,paid:false,pending_token:token,last_native_ok:None});
        }
        let Some(p)=self.purchases_by_lane.get_mut(&scope) else{return false};
        if p.source.id!=actor {return false;}
        p.task=task;p.pending_token=token;true
    }
    #[cfg(any())]
    fn verify_test_resigned(&mut self,scope:CommandScope,old:TaskId,fresh:TaskId)->bool {
        let Some(p)=self.purchases_by_lane.get_mut(&scope) else{return false};
        if p.task!=old {return false;}
        p.task=fresh;p.before.clear();
        true
    }
    pub(super) fn unpaid_quotes(&self) -> impl Iterator<Item = (CommandScope, i64, i64, Tick)> + '_ {
        self.purchases_by_lane.iter().filter(|(_, p)| !p.paid && !p.taken)
            .map(|(&scope, p)| (scope, p.ty, p.cost, p.sent))
    }
    pub(super) fn reserved(&self) -> i64 {
        self.purchases_by_lane
            .values()
            .filter(|p| !p.paid)
            .map(|p| p.cost)
            .fold(0, i64::saturating_add)
    }

    pub(super) fn release_refused(&mut self, scope: CommandScope, task: TaskId, action: Order, sent: Tick, now: Tick) {
        if self.purchases_by_lane.get(&scope).is_some_and(|p|
            p.task == task && p.sent == sent && (if p.taken { Order::Collect(p.ty,p.kind) }
                else { Order::Train(p.ty,p.kind) }) == action)
        {
            self.purchases_by_lane.remove(&scope);
            self.lane_retry.insert(scope, now.saturating_add(60));
        }
    }

    /// Retire only the service record for the exact abandoned attempt.
    pub(super) fn release_abandoned(&mut self, scope: CommandScope, action: Order,
        sent: Tick, now: Tick) -> Option<(TaskId, ActorId)>
    {
        let p = self.purchases_by_lane.get(&scope)?;
        if p.sent != sent || (if p.taken { Order::Collect(p.ty,p.kind) }
            else { Order::Train(p.ty,p.kind) }) != action { return None; }
        let p = self.purchases_by_lane.remove(&scope)?;
        self.lane_retry.insert(scope, now.saturating_add(60));
        Some((p.task, p.source.id))
    }

    pub(super) fn exact_reserved(&self, f: &HostSnapshot, book: &super::production::Book) -> i64 {
        self.purchases_by_lane.values().filter(|p| !p.paid).map(|p|
            book.reserve(p.kind.scope(),p.ty,p.sent,p.cost,f)).fold(0,i64::saturating_add)
    }
    pub(super) fn reserved_for(&self,f:&HostSnapshot)->i64{
        self.purchases_by_lane.values().filter(|p|!p.paid
            &&!(f.now>p.sent&&f.stamp.tick==f.now&&f.native_line(p.kind.scope())==Line::Ready(p.ty)))
            .map(|p|p.cost).fold(0,i64::saturating_add)
    }
    pub(super) fn observe_paid(&mut self,f:&HostSnapshot,book:&super::production::Book){
        for p in self.purchases_by_lane.values_mut(){
            if book.paid(p.kind.scope(),p.ty,p.sent,f){p.paid=true;}
        }
    }

    pub(super) fn retry_due(&self,scope:CommandScope,now:Tick)->bool {
        self.lane_retry.get(&scope).is_none_or(|&until|now>=until)
    }

    /// Exact native Train/Collect receiver result with the Gateway attempt
    /// ID, not the native frame/ordinal. Keep the actual sent baseline so
    /// a fast delivery is not hidden behind a synthetic future timestamp.
    pub(super) fn record_exact_product_dispatch(&mut self, actor: ActorId, order: Order, token: u64) {
        let (ty, kind, taken) = match order {
            Order::Train(ty, kind) => (ty, kind, false),
            Order::Collect(ty, kind) => (ty, kind, true),
            _ => return,
        };
        if let Some(p) = self.purchases_by_lane.get_mut(&kind.scope())
            && token != 0 && p.source.id == actor && p.ty == ty && p.kind == kind
            && p.taken == taken && p.pending_token == token
        {
            p.last_native_ok = Some(token);
        }
    }

    pub(super) fn record_native_training(&mut self, actor: ActorId, ty: i64, kind: Product, token: u64) {
        for p in self.purchases_by_lane.values_mut() {
            if p.source.id == actor && p.ty == ty && p.kind == kind && p.pending_token == token {
                p.last_native_ok = Some(token);
                if !p.paid { p.sent = p.sent.saturating_add(120); }
            }
        }
    }

    pub(super) fn tracks_unpaid(&self, scope: CommandScope, ty: i64) -> bool {
        self.purchases_by_lane.get(&scope).is_some_and(|p| p.ty == ty && !p.paid && !p.taken)
    }

    fn observe_mix(&mut self, f: &HostSnapshot, roster: Option<&Roster>) {
        let now=f.now;
        use crate::ra2::composition::{MATCHUP_TERM, matchup_mix};
        // A prior sample remains a smoothing anchor for the next timely
        // review, but current_mix never uses stale advice for a purchase.
        if self.mix.is_some_and(|(at,_)| now < at || now-at > MATCHUP_TERM*2) { self.mix=None; }
        let Some(r)=roster else{return;};
        let Some(frame)=r.matchup.as_ref().filter(|s|s.observed_at==now) else{return;};
        let legal=r.choices.iter().copied().filter(|c|c.kind.producer(f).is_some()).collect::<Vec<_>>();
        let Some(wanted)=matchup_mix(frame,&legal) else{return;};
        if self.mix.is_some_and(|(at,_)|at==now){return;}
        let old=self.mix.map_or(wanted.0,|(_,old)|old.0);
        let floor=wanted.0.clamp(old.saturating_sub(5),old.saturating_add(5));
        self.mix=Some((now,(floor,floor+15)));
    }

    fn current_mix(&self, now: Tick) -> (usize,usize) {
        self.mix.filter(|(at,_)|now>=*at && now-*at<crate::ra2::composition::MATCHUP_TERM)
            .map_or((40,55),|(_,m)|m)
    }

    pub(super) fn has_lane(&self, scope: CommandScope) -> bool {
        self.purchases_by_lane.contains_key(&scope)
    }

    pub(super) fn purchase_pending(&self) -> bool {
        !self.purchases_by_lane.is_empty()
    }
}
/// W15 P1-4 service intents: no owner state is written during collect;
/// each callback runs exactly once after the unified commit/abort.
struct PurchaseIntent{
    scope:CommandScope,before:BTreeSet<i64>,cost:i64,kind:Product,ty:i64,
    source:Asset,sent:Tick,expansion:Option<super::expansion::Recruit>,counter:bool,
    increment_purchases:bool,
}
impl DomainIntent for PurchaseIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                let pending_token=rt.gateway.last(self.source.id)
                    .filter(|a|a.submitted&&a.task==*task).map_or(0,|a|a.id);
                let mut p=Purchase{before:self.before.clone(),cost:self.cost,kind:self.kind,
                    task:*task,source:self.source,ty:self.ty,sent:self.sent,taken:false,paid:false,
                    pending_token,last_native_ok:None};
                if f.autonomous&&rt.gateway.last(self.source.id)
                    .is_some_and(|a|a.native_ticket.is_none())
                {
                    if let Some(token)=rt.gateway.last(self.source.id)
                        .filter(|a|a.submitted&&a.task==*task).map(|a|a.id){p.last_native_ok=Some(token);}
                    if !p.taken&&!p.paid&&matches!(self.kind,Product::Miner|Product::Armor|Product::Maker|Product::Infantry|Product::Naval|Product::Aircraft){
                        p.sent=p.sent.saturating_add(120);
                    }
                }
                rt.service.purchases_by_lane.insert(self.scope,p);
                if self.counter{
                    rt.service.matchup_after=f.now.saturating_add(crate::ra2::composition::MATCHUP_TERM);
                }
                if self.increment_purchases{
                    rt.service.purchases=rt.service.purchases.saturating_add(1);
                }
                if let Some(q)=self.expansion.take(){rt.expansion_ordered(q,f);}
            }
            _=>{
                if f.autonomous{
                    rt.service.lane_retry.entry(self.scope)
                        .and_modify(|until|*until=(*until).min(f.now.saturating_add(90)))
                        .or_insert(f.now.saturating_add(90));
                }
            }
        }
    }
}
struct ReadyCollectIntent{purchase:Purchase,sent:Tick,restore_on_failure:bool}
impl DomainIntent for ReadyCollectIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        let scope=self.purchase.kind.scope();
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                let mut p=self.purchase.clone();
                p.task=*task;p.cost=0;p.before=f.own_handles.iter().copied().collect();
                p.sent=self.sent;p.taken=true;p.paid=true;
                p.pending_token=rt.gateway.last(p.source.id)
                    .filter(|a|a.submitted&&a.task==*task).map_or(0,|a|a.id);
                p.last_native_ok=None;
                rt.service.purchases_by_lane.insert(scope,p);
            }
            _=>{
                if self.restore_on_failure
                    &&rt.l2.task(self.purchase.task).is_some_and(|t|t.state.active()){
                    let mut p=self.purchase.clone();p.paid=true;
                    rt.service.purchases_by_lane.insert(scope,p);
                }else{
                    rt.service.purchases_by_lane.remove(&scope);
                    if f.autonomous{
                        rt.service.lane_retry.entry(scope)
                            .and_modify(|until|*until=(*until).min(f.now.saturating_add(90)))
                            .or_insert(f.now.saturating_add(90));
                    }
                }
            }
        }
    }
}
struct RestoredCollectIntent{scope:CommandScope,kind:Product,ty:i64,source:Asset,sent:Tick,
    old_task:Option<TaskId>}
impl DomainIntent for RestoredCollectIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        if let DomainCommitOutcome::Submitted{task,..}=outcome{
            let pending_token=rt.gateway.last(self.source.id)
                .filter(|a|a.submitted&&a.task==*task).map_or(0,|a|a.id);
            rt.service.purchases_by_lane.insert(self.scope,Purchase{
                before:f.own_handles.iter().copied().collect(),cost:0,kind:self.kind,
                task:*task,source:self.source,ty:self.ty,sent:self.sent,taken:true,paid:true,
                pending_token,last_native_ok:None});
        }else{
            if let Some(old)=self.old_task{
                if rt.service.purchases_by_lane.get(&self.scope)
                    .is_some_and(|p|p.task==old&&!p.taken&&!p.paid){
                    rt.service.purchases_by_lane.remove(&self.scope);
                }
            }
            if f.autonomous{
                rt.service.lane_retry.entry(self.scope)
                    .and_modify(|until|*until=(*until).min(f.now.saturating_add(90)))
                    .or_insert(f.now.saturating_add(90));
            }
        }
    }
}
struct HarvestIntent{actor:ActorId,sent:Tick}
impl DomainIntent for HarvestIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,_f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                rt.service.dispatched.insert(self.actor,(*task,self.sent));
                rt.economy_ops.dispatched.insert(self.actor,self.sent);
            }
            _=>{rt.service.dispatched.remove(&self.actor);rt.economy_ops.dispatched.remove(&self.actor);}
        }
    }
}
impl Runtime {
    pub(super) fn service(
        &mut self,
        f: &HostSnapshot,
        d: &District,
        sink: &mut impl CommandSink<Order>,
    ) -> Report {
        if f.autonomous { self.service.observe_mix(f, d.roster.as_ref()); }
        // An income worker cannot be drafted by combat while the house still
        // owes a paid delivery or a live harvest dispatch. The worker may be
        // native-idle for a whole frame before collection is available.
        let claimed: Vec<ActorId> = self.service.purchases_by_lane.values()
            .filter(|p| p.kind == Product::Miner || p.kind == Product::Maker)
            .map(|p| p.source.id).collect();
        let miners = || f.assets.iter().filter(|a| a.role == Role::Truck);
        let native_purchase = self.service.purchases_by_lane.get(&CommandScope::Vehicle).filter(|p| p.kind == Product::Miner)
            .map(|p| p.source.id);
        let active = |role: Role| f.assets.iter().filter(move |a| a.ready && a.role == role && native_purchase != Some(a.id));
        let mut settled = false;
        let mut expired = false;
        let mut released = Vec::new();
        self.service.dispatched.retain(|actor, (task, sent)| {
            if !f.auth.permits(*actor, Domain::Forces) || !miners().any(|m| m.id == *actor)
                || self.service.purchases_by_lane.values().any(|p| {
                    let order = self.l2.task(p.task).map(|t| &t.spec.goal);
                    order.and_then(|o| o.scope(p.source.id)).is_some_and(|s| s == p.kind.scope())
                        && (p.kind == Product::Miner || p.kind == Product::Maker) && p.source.id == *actor
                }) {
                self.l2.cancel(*task);
                released.push(*actor);
                return false;
            }
            if f.now.saturating_sub(*sent) >= 180 {
                self.l2.pause(*task, EndReason::NoProgress);
                expired = true;
                released.push(*actor);
                return false;
            }
            if d.working.contains(actor) {
                self.l2.pause(*task, EndReason::EffectObserved);
                settled = true;
                if let Some(t) = self.l2.task(*task) {
                    if f.now > *sent {
                        let order = t.spec.goal;
                        self.gateway.observe_reversible(*actor, *task, t.revision, &order, f.now);
                    }
                }
                released.push(*actor);
                return false;
            }
            true
        });
        self.economy_ops.dispatched.retain(|a,_| self.service.dispatched.contains_key(a));
        if expired && !f.autonomous {
            return Report::Stopped("harvest mission unconfirmed");
        }
        for scope in [CommandScope::Vehicle, CommandScope::Infantry,
            CommandScope::Naval, CommandScope::Aircraft] {
            let Some(mut p) = self.service.purchases_by_lane.remove(&scope) else {
                continue;
            };
            let line = d.line(f, p.kind);
            // A cancel/retry on an unresolved Ticketed attempt must not credit
            // the second Train/Collect with an earlier accepted command. A
            // TicketlessObserved sink has no native token/receipt to wait for:
            // its exact pending attempt is settled only by independent world
            // evidence (delivered unit / Ready product), never by a fake token.
            let ticketed_obligation = self.gateway.last(p.source.id).is_some_and(|a|
                a.id == p.pending_token && a.task == p.task
                    && (a.native_ticket.is_some()
                        || a.execution_protocol == ExecutionProtocol::Ticketed));
            let delivery_pending = ticketed_obligation
                && p.last_native_ok != Some(p.pending_token);
            let mut valid =
                f.assets.iter().any(|a| {
                    a.ready && a.id == p.source.id && a.ty == p.source.ty && a.cell == p.source.cell
                }) && self
                    .l2
                    .permits(p.task, p.source.id, Domain::Production, &f.auth, f.now);
            // The identity ledger covers all own objects, including aircraft
            // and ships not admitted to the ground-combat roster.
            let action = if p.taken { Order::Collect(p.ty,p.kind) } else { Order::Train(p.ty,p.kind) };
            let arrived = self.production.delivered(scope,action,p.ty,&p.before,p.sent,f);
            // A roomy, nominally ready house may still refuse to spawn on
            // occupied ground. That is not a completed Train command.
            if arrived && line == Line::Ready(p.ty) && !delivery_pending &&
                gateway_effect(&mut self.gateway,scope,p.task,&Order::Train(p.ty,p.kind),f.now) {
                settled=true;
                if valid {self.l2.observe(p.task,Evidence::Satisfied,f.now)} else {self.l2.cancel(p.task)}
                continue;
            }
            let action = if p.taken {
                Order::Collect(p.ty, p.kind)
            } else {
                Order::Train(p.ty, p.kind)
            };
            if (f.autonomous || valid) && line == Line::Empty && !delivery_pending && arrived
                && gateway_effect(&mut self.gateway,scope,p.task,&action,f.now) {
                // This is an observed house effect, not proof of causal credit.
                if valid { self.l2.observe(p.task, Evidence::Satisfied, f.now); }
                else { self.l2.cancel(p.task); }
                settled = true;
                continue;
            }
            // Ready Collect (including a lost-yard reanchor) is a collect-only
            // new TaskSpec replacing the old Train task; the callback writes the
            // paid/taken Purchase only after the unified W15 commit. A
            // non-autonomous client seat may also receive its own currently
            // Ready product, but only through the same valid source/W15 path
            // (never a fabricated ticket, and never another player's work).
            if line == Line::Ready(p.ty) && !p.taken && (f.autonomous || valid)
                && f.now>p.sent && f.stamp.tick==f.now {
                let pending=self.gateway.pending(scope);
                // A current Ready product is independent world evidence that
                // the Train attempt was applied. Ticketed attempts still need
                // their exact fully-applied dispatch receipt (gateway_effect
                // enforces that); TicketlessObserved attempts settle here only
                // because this post-submit observation exists.
                let train_action = Order::Train(p.ty, p.kind);
                if pending&&!gateway_effect(&mut self.gateway,scope,p.task,&train_action,f.now){
                    self.service.purchases_by_lane.insert(scope,p);continue;
                }
                let source=if valid{p.source}else{
                    if !f.autonomous {
                        self.service.purchases_by_lane.insert(scope,p);continue;
                    }
                    let Some(source)=p.kind.producer(f)else{
                        self.service.purchases_by_lane.insert(scope,p);continue;
                    };source
                };
                let collect=Order::Collect(p.ty,p.kind);
                let spec=TaskSpec{actor:source.id,domain:Domain::Production,goal:collect,
                    claims:vec![Resource::Shared(p.kind.line().into())],
                    deadline:f.now.saturating_add(3600),no_progress_limit:3600};
                let old_active=self.l2.task(p.task).is_some_and(|t|t.state.active());
                let old_actor_matches=self.l2.task(p.task).is_some_and(|t|t.state.active()
                    &&t.spec.actor==source.id)
                    &&self.l2.holder(&Resource::Actor(source.id))==Some(p.task);
                if old_active&&!old_actor_matches{
                    let old_source_usable=f.assets.iter().any(|a|a.ready&&a.id==p.source.id
                        &&a.ty==p.source.ty&&a.cell==p.source.cell)
                        &&f.auth.permits(p.source.id,Domain::Production);
                    let new_source_free=self.l2.holder(&Resource::Actor(source.id)).is_none();
                    if !old_source_usable&&new_source_free{
                        if self.l2.task(p.task).is_some_and(|t|t.state.active()){
                            self.l2.cancel(p.task);
                        }
                    }else{
                        self.service.purchases_by_lane.insert(scope,p);
                        continue;
                    }
                }
                let old_live=self.l2.task(p.task).is_some_and(|t|t.state.active()
                    &&t.spec.actor==source.id)
                    &&self.l2.holder(&Resource::Actor(source.id))==Some(p.task);
                let replace:BTreeSet<TaskId>=if old_live{[p.task].into_iter().collect()}
                    else{BTreeSet::new()};
                let opts=DomainCollectOptions::default();
                let mut intent_purchase=p.clone();intent_purchase.source=source;intent_purchase.paid=true;
                match self.w15_collect_new_task(f,passes::SERVICE,spec,&replace,opts,
                    Box::new(ReadyCollectIntent{purchase:intent_purchase,sent:f.now,
                        restore_on_failure:old_live})){
                    DomainCollectResult::Collected(_)=>return Report::Waiting,
                    _=>{
                        if old_live{self.service.purchases_by_lane.insert(scope,p);}
                        else{self.service.lane_retry.entry(scope)
                            .and_modify(|until|*until=(*until).min(f.now.saturating_add(90)))
                            .or_insert(f.now.saturating_add(90));}
                        continue;
                    }
                }
            }
            let waiting = match line {
                Line::Empty => delivery_pending || f.now.saturating_sub(p.sent) < 180,
                Line::Busy(ty) => !p.taken && ty == p.ty,
                Line::Ready(ty) => ty == p.ty && f.now.saturating_sub(p.sent) < 180,
                Line::Contested | Line::OpaqueDebt => false,
            };
            if valid && waiting && (p.taken || !delivery_pending) {
                self.service.purchases_by_lane.insert(scope, p);
            } else if f.autonomous {
                // F4: a timed-out/unconfirmed mobile purchase must not keep
                // the shared scope unresolved or a local lane record forever.
                // Retire the exact scope (archive preserving ticket identity),
                // cancel its lease, record any still-unpaid quote for recovery,
                // and drop the local pending record so the lane can retry.
                self.abandon_purchase(scope, &p);
            } else {
                self.abandon_purchase(scope, &p);
                return Report::Stopped("mobile production changed or timed out");
            }
        }
        // Native mobile delivery is separate from strategic purchasing.
        // Only an exclusively autonomous seat may adopt an already paid
        // aircraft/ship. Never seize player work or an unresolved old attempt.
        if f.autonomous {
            for kind in [Product::Miner, Product::Armor, Product::Maker, Product::Infantry, Product::Naval, Product::Aircraft] {
                let scope = kind.scope();
                if self.service.purchases_by_lane.contains_key(&scope)
                    || self.recovered.unresolved(scope) { continue; }
                let Line::Ready(ty) = d.line(f, kind) else { continue; };
                if f.stamp.tick!=f.now||f.own_pages==0{continue;}
                let old = self.gateway.pending_attempt(scope).map(|a| (a.task, a.action, a.tick));
                let recovering = old.is_some_and(|(_, action, sent)|
                    action == Order::Train(ty, kind) && f.now > sent);
                if old.is_some() && !recovering { continue; }
                let classified = d.roster.as_ref().is_some_and(|r| r.native_products.contains(&(ty,kind)));
                if !recovering && !classified && !matches!(kind, Product::Naval | Product::Aircraft) { continue; }
                let Some(source) = kind.producer(f) else { continue; };
                let goal = Order::Collect(ty, kind);
                if let Some((old_task, action, _)) = old {
                    if !gateway_effect(&mut self.gateway, scope, old_task, &action, f.now) {
                        continue;
                    }
                }
                let spec=TaskSpec{actor:source.id,domain:Domain::Production,goal,
                    claims:vec![Resource::Shared(kind.line().into())],
                    deadline:f.now.saturating_add(3600),no_progress_limit:3600};
                let old_live_actor=old.and_then(|(task,_,_)|self.l2.task(task)
                    .filter(|t|t.state.active()).map(|t|(task,t.spec.actor,t.revision)));
                let old_actor_matches=old_live_actor.is_some_and(|(task,actor,_)|
                    actor==source.id&&self.l2.holder(&Resource::Actor(source.id))==Some(task));
                if let Some((task,actor,_))=old_live_actor.filter(|_|!old_actor_matches){
                    let old_actor_usable=actor!=source.id&&f.assets.iter().any(|a|a.ready
                        &&a.id==actor&&f.own_types.contains(&(a.id,a.ty))
                        &&f.auth.permits(actor,Domain::Production));
                    let new_source_free=self.l2.holder(&Resource::Actor(source.id)).is_none();
                    if actor!=source.id&&!old_actor_usable&&new_source_free{
                        if self.l2.task(task).is_some_and(|t|t.state.active()){
                            self.l2.cancel(task);
                        }
                    }else{
                        continue;
                    }
                }
                let old_live=old_live_actor.and_then(|(task,actor,_)|
                    (actor==source.id
                        &&self.l2.task(task).is_some_and(|t|t.state.active())
                        &&self.l2.holder(&Resource::Actor(source.id))==Some(task)).then_some(task));
                let replace:BTreeSet<TaskId>=old_live.into_iter().collect();
                let opts=DomainCollectOptions::default();
                match self.w15_collect_new_task(f,passes::SERVICE,spec,&replace,opts,
                    Box::new(RestoredCollectIntent{scope,kind,ty,source,sent:f.now,
                        old_task:old.map(|(task,_,_)|task)})){
                    DomainCollectResult::Collected(_)=>return Report::Waiting,
                    _=>{
                        self.service.lane_retry.entry(scope)
                            .and_modify(|until|*until=(*until).min(f.now.saturating_add(90)))
                            .or_insert(f.now.saturating_add(90));
                        continue;
                    }
                }
            }
        }
        let recovery_maker=f.aux_production.recovery_maker.filter(|q|q.valid(f));
        if let Some(q)=recovery_maker
            && !self.recovered.initial_pending()
            && !self.spending_quarantined(f)
            && !self.gateway.pending(CommandScope::Vehicle)
            && !self.service.has_lane(CommandScope::Vehicle)
            && self.service.retry_due(CommandScope::Vehicle,f.now)
            && q.cost<=f.cash.saturating_sub(self.spending_commitment(f))
            && let Some(source)=Product::Maker.producer(f).filter(|a|
                a.id==q.source&&a.ty==q.source_ty&&self.l2.holder(&Resource::Actor(a.id)).is_none())
        {
            return self.purchase(f,source,q.ty,q.cost,Product::Maker,sink);
        }
        if active(Role::Building(Item::Refinery)).next().is_none() {
            return Report::Waiting;
        }
        // Last-miner recovery is mandatory. Extra trucks use the existing
        // ore target when positive evidence warrants it; an incomplete
        // survey is not evidence that the previous opening floor is too high.
        let bays = active(Role::Building(Item::Refinery)).count();
        let fallback = bays.saturating_mul(2);
        let target = self.ore_evidence(f).map_or(fallback, |s| {
            s.targets(bays).harvesters.max(fallback)
        });
        // Keep two miners globally for the existing regional-ore expansion
        // proof, plus one per operating bay. The last-miner branch below
        // remains independent of this optional long-game ceiling.
        let target=if self.conserve_extra_miner(f){target.min(bays.max(2))}else{target};
        if (miners().next().is_none()
            || f.autonomous && miners().count() < target && f.cash >= 2500)
            && self.service.retry_due(CommandScope::Vehicle, f.now)
            && !self.service.has_lane(CommandScope::Vehicle)
            && !claimed.iter().any(|id| f.own_types.iter().any(|(other, _)| other == id))
            && !self.spending_quarantined(f)
            && (f.autonomous || !self.service.purchase_pending())
            && (f.autonomous || self.service.purchases < 2)
            && !self.gateway.pending(CommandScope::Vehicle)
            && d.vehicle == Line::Empty
            && (f.autonomous || f.line == Line::Empty && self.idle())
            && let Some((ty, cost)) = d.truck
            && cost > 0 && cost <= f.cash.saturating_sub(self.spending_commitment(f))
                .saturating_sub(if miners().next().is_none(){0}else{self.yard_hold})
            && let Some(a) = Product::Miner.producer(f).filter(|a| !self.l2.assigned_domain(Domain::Production).iter().any(|(id, _)| *id == a.id))
        {
            let _=self.purchase_with_counted(f,a,ty,cost,Product::Miner,None,false,true,sink);
            return Report::Waiting;
        }
        if f.autonomous&&self.recover_miner(f,d,sink)==Report::Submitted{return Report::Submitted;}
        for m in miners().filter(|m| m.ready) {
            if self.service.dispatched.contains_key(&m.id)
                || self
                    .gateway
                    .last(m.id)
                    .is_some_and(|p| f.now.saturating_sub(p.tick) < 240)
            {
                continue;
            }
            let Some((from, fields)) = d.fields.get(&m.id) else {
                continue;
            };
            // A field inside a current raid district, a field rejected for
            // this miner after a recent attack, and any miner under an active
            // avoidance lease are not dispatch targets; scheduling memory never
            // creates enemy knowledge or claims the district is clear.
            let Some(field) = fields
                .iter()
                .filter(|p| {
                    !self.mining_raid_at(p.xy)
                        && !self.miner_field_rejected(m.id, p.xy, f.now)
                        && !self.miner_avoiding(m.id, f.now)
                })
                .min_by_key(|p| ore_rank(*from, p.xy, p.haul, p.workers))
            else {
                continue;
            };
            let goal = Order::Harvest {
                ty: m.ty,
                cell: field.cell,
            };
            let spec = TaskSpec {
                actor: m.id,
                domain: Domain::Forces,
                goal,
                claims: vec![],
                deadline: f.now.saturating_add(180),
                no_progress_limit: 180,
            };
            let opts=DomainCollectOptions::default();
            match self.w15_collect_new_task(f,passes::SERVICE,spec,&BTreeSet::new(),opts,
                Box::new(HarvestIntent{actor:m.id,sent:f.now})){
                DomainCollectResult::Collected(_)=>return Report::Waiting,
                _=>continue,
            }
        }
        // Preserve funds for a verified emergency yard replacement.
        // A missing quote is unknown, not a standing discretionary hold.
        // Existing paid deliveries and necessary miner recovery ran above.
        if recovery_maker.is_some(){return Report::Waiting;}
        // Mandatory miner recovery and live harvest dispatch precede
        // auxiliary production. Fresh maritime demand or initial air cover
        // may then outrank another ground purchase, using the same wallet.
        if f.autonomous && let Some(kind)=self.side_priority(f)
            && let Some((a,ty,cost))=self.choose_aux(f,kind)
        {
            return self.purchase(f,a,ty,cost,kind,sink);
        }
        // M09: expansion purchase follows ore recovery and necessary harvest
        // dispatch, before ordinary discretionary ground fill. It has its
        // own product identity but NOT a new native vehicle queue.
        if f.autonomous && let Some((source,q))=self.choose_maker(f,d){
            return self.purchase_with(f,source,q.ty,q.cost,Product::Maker,Some(q),false,sink);
        }
        // Optional objective-bound engineer/spy quote uses exactly the
        // existing Infantry lane, cash commitment and Ready collection.
        if f.autonomous && miners().next().is_some()
            && let Some((mut a,ty,cost))=self.choose_specialist(f,d){
            // F17 engineer source routing: when Host projects a complete
            // engineer objective route set for this exact type/site, pick the
            // legally reachable/safe producer (material saving or current)
            // and hint the next frame's primary-switch route_queues. Missing
            // or old projections keep the legacy provider selection.
            if let Some(frame)=f.aux_production.economy.as_ref().filter(|e|e.at==f.now)
                .and_then(|e|e.regional_production.as_ref())
                && let Some(q)=f.aux_production.specialist_recruit.as_ref()
                && q.at==f.now && q.kind==super::specialist::Kind::Engineer
                && let Some(choice)=self.production.regional_engineer_source(frame,f,ty,q.objective.raw)
            {
                let Some(id)=choice else { return Report::Waiting; };
                let Some(producer)=f.assets.iter().find(|x| x.id==id && x.ready
                    && frame.producers.iter().any(|p|p.id==id&&p.ty==x.ty&&p.controllable)
                    && f.own_handles.contains(&x.id.native)
                    && f.own_types.contains(&(x.id,x.ty))
                    && f.auth.permits(x.id,Domain::Production)).copied() else {
                    return Report::Waiting;
                };
                a=producer;
                self.production.regional_hint(f.now,ty,id);
            }
            return self.purchase(f,a,ty,cost,Product::Infantry,sink);
        }
        if (f.autonomous || self.idle())
            && !self.spending_quarantined(f)
            && (f.autonomous || !self.service.purchase_pending())
            && miners().next().is_some()
            && (f.autonomous || (self.service.retry_due(CommandScope::Infantry,f.now) && self.service.retry_due(CommandScope::Vehicle,f.now)))
            && (f.autonomous || super::BUILD_PLAN_STEPS
                .iter()
                .take(4)
                .all(|s| active(Role::Building(s.item)).next().is_some()))
            && active(Role::Yard).next().is_some()
            && let Some(roster) = &d.roster
        {
            let committed=self.spending_commitment(f).saturating_add(self.yard_hold).saturating_add(if self.strategy.recovery_spending(){0}else{self.cash_cushion(f)});
            let selected=if f.autonomous {
                let reserved=f.native_production.is_some() ||
                    (self.service.retry_due(CommandScope::Infantry,f.now)
                        && self.service.retry_due(CommandScope::Vehicle,f.now)
                        && !self.gateway.pending(CommandScope::Infantry)
                        && !self.gateway.pending(CommandScope::Vehicle));
                if reserved { roster.plan(f,d,&self.gateway,committed,
                    self.service.current_mix(f.now),
                    self.strategy.ground_directive().purpose,
                    f.now>=self.service.matchup_after && self.yard_hold==0
                        && !self.strategy.field_operation(),
                    |kind| !self.service.has_lane(kind.scope()) && self.service.retry_due(kind.scope(),f.now)
                        && kind.producer(f).is_some_and(|a|self.l2.holder(&Resource::Actor(a.id)).is_none())) } else {None}
            } else {roster.next(f,d,&self.gateway,committed).map(|(a,c)|(a,c,false))};
            if let Some((a,c,counter))=selected {
                let result=self.purchase_with(f,a,c.ty,c.cost,c.kind,None,counter,sink);
                return result;
            }
        }
        // If the regular land strips could not start a product, independently
        // try the auxiliary strips. Service still sends at most one new
        // mobile purchase per callback; paid deliveries remain higher priority.
        if f.autonomous {
            for kind in [Product::Naval,Product::Aircraft] {
                if let Some((a,ty,cost))=self.choose_aux(f,kind){
                    return self.purchase(f,a,ty,cost,kind,sink);
                }
            }
        }
        if settled {
            Report::Observed
        } else {
            Report::Waiting
        }
    }
    pub(super) fn time_out_purchase(&mut self) {
        for (scope, p) in std::mem::take(&mut self.service.purchases_by_lane) {
            self.abandon_purchase(scope, &p);
        }
    }
    /// F4: release one uncertain mobile-production attempt without freezing
    /// the shared lane/gateway scope. The archived attempt keeps exact ticket
    /// identity; local state is cleared and unpaid quotes stay recoverable.
    fn abandon_purchase(&mut self, scope: CommandScope, p: &Purchase) {
        self.gateway.retire_timeout(scope);
        self.l2.cancel(p.task);
        if !p.paid && !p.taken {
            self.recovered.record(scope, p.ty, p.cost, p.sent);
        }
    }

    fn purchase(
        &mut self,
        f: &HostSnapshot,
        source: Asset,
        ty: i64,
        cost: i64,
        kind: Product,
        sink: &mut impl CommandSink<Order>,
    ) -> Report {
        self.purchase_with_counted(f,source,ty,cost,kind,None,false,false,sink)
    }
    fn purchase_with(
        &mut self,
        f: &HostSnapshot,
        source: Asset,
        ty: i64,
        cost: i64,
        kind: Product,
        expansion: Option<super::expansion::Recruit>,
        counter: bool,
        sink: &mut impl CommandSink<Order>,
    ) -> Report {
        self.purchase_with_counted(f,source,ty,cost,kind,expansion,counter,false,sink)
    }
    fn purchase_with_counted(
        &mut self,
        f:&HostSnapshot,
        source:Asset,
        ty:i64,
        cost:i64,
        kind:Product,
        expansion:Option<super::expansion::Recruit>,
        counter:bool,
        increment_purchases:bool,
        sink:&mut impl CommandSink<Order>,
    )->Report{
        // Never replace an unresolved local financial obligation, even if
        // the native line and the Gateway cooldown appear empty.
        if cost<=0 || self.service.has_lane(kind.scope()) || !self.service.retry_due(kind.scope(),f.now)
            || (kind == Product::Miner && self.service.dispatched.contains_key(&source.id)) {
            return Report::Waiting;
        }
        let goal = Order::Train(ty, kind);
        let spec = TaskSpec {
            actor: source.id,
            domain: Domain::Production,
            goal,
            claims: vec![Resource::Shared(kind.line().into())],
            deadline: f.now.saturating_add(3600),
            no_progress_limit: 3600,
        };
        let scope=goal.scope(source.id).unwrap();
        let before=f.own_handles.iter().copied().collect();
        let mut opts=DomainCollectOptions::default();
        opts.provisional_budget=cost;
        // The sink is retained for API compatibility; W15 commit owns it.
        let _=sink;
        match self.w15_collect_new_task(f,passes::SERVICE,spec,&BTreeSet::new(),opts,
            Box::new(PurchaseIntent{scope,before,cost,kind,ty,source,sent:f.now,
                expansion,counter,increment_purchases})){
            DomainCollectResult::Collected(_)|DomainCollectResult::Deferred=>Report::Waiting,
            DomainCollectResult::Rejected=>if f.autonomous{Report::Waiting}else{Report::Stopped("production lease unavailable")},
        }
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;
    struct Tracked(NativeTicket);
    impl CommandSink<Order> for Tracked {
        fn submit(&mut self, _: ActorId, _: &Order) -> bool { panic!("must preserve ticket") }
        fn submit_with_ticket(&mut self, _: ActorId, _: &Order) -> (bool, Option<NativeTicket>) {
            (true, Some(self.0))
        }
    }

    #[test]
    fn exact_train_and_collect_credit_only_current_full_result_and_keep_sent() {
        let actor = ActorId { session: 7, native: 705, incarnation: 1 };
        let auth = Authority { epoch: 11, allowed: [(actor, Domain::Production)].into() };
        let kind = Product::Miner;
        let scope = kind.scope();
        for taken in [false, true] {
            for full in [false, true] {
                let mut rt = Runtime::new(30, 7, 11);
                let action = if taken { Order::Collect(36, kind) } else { Order::Train(36, kind) };
                let id = rt.l2.assign(TaskSpec {
                    actor, domain: Domain::Production, goal: action, claims: vec![],
                    deadline: 400, no_progress_limit: 200,
                }, &auth, 30).unwrap();
                let rev = rt.l2.task(id).unwrap().revision;
                let ticket = NativeTicket { owner: 42, key: 30u64 << 32 };
                assert_eq!(rt.gateway.submit_guarded(scope, &rt.l2, &auth, 30,
                    Proposal { task: id, revision: rev, actor, domain: Domain::Production, action },
                    &mut Tracked(ticket)), Submit::Submitted);
                let token = rt.gateway.last(actor).unwrap().id;
                rt.service.purchases_by_lane.insert(scope, Purchase {
                    before: Default::default(), cost: if taken {0} else {750}, kind, task: id,
                    source: Asset { id: actor, ty: 264, role: Role::Building(Item::Weapons),
                        cell: CellKey(100), ready: true, radar: false },
                    ty: 36, sent: 30, taken, paid: taken, pending_token: token, last_native_ok: None,
                });
                let r = NativeDispatchReceipt { product_entity: None, ticket, tick: 31,
                    state: NativeDispatchState::ReceiverResults,
                    requested: 1, applied: u16::from(full), refused: u16::from(!full) };
                assert!(rt.dispatch_receipt(r));
                let p = &rt.service.purchases_by_lane[&scope];
                assert_eq!(p.last_native_ok, full.then_some(token));
                assert_eq!(p.sent, 30, "no future timestamp or false delivery");
                assert_eq!(p.paid, taken);
                assert!(rt.gateway.pending(scope));
                assert!(!rt.dispatch_receipt(r));
            }
        }
    }
    #[test]
    fn timeout_purchase_retires_scope_and_clears_local_lane(){
        let actor=ActorId{session:7,native:705,incarnation:1};
        let auth=Authority{epoch:11,allowed:[(actor,Domain::Production)].into()};
        let kind=Product::Miner;
        let scope=kind.scope();
        let mut rt=Runtime::new(30,7,11);
        let action=Order::Train(36,kind);
        let id=rt.l2.assign(TaskSpec{actor,domain:Domain::Production,goal:action,
            claims:vec![],deadline:400,no_progress_limit:200},&auth,30).unwrap();
        let rev=rt.l2.task(id).unwrap().revision;
        let ticket=NativeTicket{owner:42,key:30u64<<32};
        assert_eq!(rt.gateway.submit_guarded(scope,&rt.l2,&auth,30,
            Proposal{task:id,revision:rev,actor,domain:Domain::Production,action},
            &mut Tracked(ticket)),Submit::Submitted);
        let token=rt.gateway.last(actor).unwrap().id;
        rt.service.purchases_by_lane.insert(scope,Purchase{
            before:Default::default(),cost:750,kind,task:id,
            source:Asset{id:actor,ty:264,role:Role::Building(Item::Weapons),
                cell:CellKey(100),ready:true,radar:false},
            ty:36,sent:30,taken:false,paid:false,pending_token:token,last_native_ok:None});
        assert!(rt.gateway.pending(scope));
        rt.time_out_purchase();
        assert!(!rt.gateway.pending(scope),"retire_timeout releases the shared lane scope");
        assert!(rt.service.purchases_by_lane.is_empty(),"local pending purchase must be cleared");
        assert!(rt.l2.task(id).is_none_or(|t|!t.state.active()));
        assert!(rt.gateway.last(actor).is_none(),"late receipts cannot touch a retired attempt");
    }
    #[test]
    fn record_maker_delivery_preserves_existing_recall(){
        let mut seen=std::collections::BTreeSet::new();
        let mut recall=std::collections::BTreeSet::from([42,43]);
        assert!(record_maker_delivery(&mut seen,&mut recall,42));
        assert!(seen.contains(&42));
        assert!(!recall.contains(&42));
        recall.insert(42);
        assert!(!record_maker_delivery(&mut seen,&mut recall,42));
        assert!(recall.contains(&42)&&recall.contains(&43));
    }
}

#[cfg(test)]
mod w15_service_collect_tests{
    use super::*;
    use crate::core::{Authority,Fact,NativeTicket,snapshot::SnapshotStamp};
    use crate::ra2::runtime::{Asset,AuxiliaryLines};
    struct Gate{ticket:NativeTicket,accept:bool,orders:Vec<Order>}
    impl CommandSink<Order> for Gate{
        fn submit(&mut self,_:ActorId,_:&Order)->bool{panic!("ticket required")}
        fn submit_with_ticket(&mut self,_:ActorId,o:&Order)->(bool,Option<NativeTicket>){
            self.orders.push(*o);(self.accept,if self.accept{Some(self.ticket)}else{None})
        }
    }
    fn host(now:Tick,actor:ActorId,cash:i64)->HostSnapshot{
        let auth=Authority{epoch:11,allowed:[(actor,Domain::Production)].into()};
        HostSnapshot{native_production:Some(super::super::production::Facts([
                super::super::production::FactoryFact::Empty;6])),
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:vec![actor.native],own_types:vec![(actor,264)],own_pages:1,autonomous:true,
            auxiliary:AuxiliaryLines::default(),native_land:Some((Line::Empty,Line::Empty)),
            defense:Default::default(),aux_production:Default::default(),
            assets:vec![Asset{id:actor,ty:264,role:Role::Yard,cell:CellKey(70612),ready:true,radar:false}],
            offers:vec![],cash,line:Line::Empty,site:None,front:None,district:None,power:Some(100),
            now,auth}
    }
    #[test]
    fn purchase_collects_without_side_effects_and_commits_once(){
        let actor=ActorId{session:7,native:705,incarnation:1};
        let mut rt=Runtime::new(30,7,11);
        let f=host(30,actor,5000);
        rt.w15_begin_frame(&f).unwrap();
        let mut gate=Gate{ticket:NativeTicket{owner:11,key:5},accept:true,orders:vec![]};
        let r=rt.purchase_with(&f,Asset{id:actor,ty:264,role:Role::Yard,
            cell:CellKey(70612),ready:true,radar:false},36,750,Product::Miner,None,false,&mut gate);
        assert_eq!(r,Report::Waiting);
        assert!(gate.orders.is_empty(),"collect must not call sink");
        assert!(rt.service.purchases_by_lane.is_empty(),"pending written only by intent callback");
        assert!(rt.w15_domain_outcomes().is_empty());
        assert_eq!(rt.w15_provisional_cost(),750);
        let committed=rt.w15_commit_main(&f,&mut gate);
        assert_eq!(committed,Report::Submitted);
        assert_eq!(gate.orders.len(),1);
        assert!(matches!(gate.orders[0],Order::Train(36,Product::Miner)));
        assert_eq!(rt.service.purchases_by_lane.len(),1);
        assert_eq!(rt.w15_domain_outcomes().len(),1);
        // Second commit has no pending batch and cannot double-callback/send.
        assert_eq!(rt.w15_commit_main(&f,&mut gate),Report::Waiting);
        assert_eq!(gate.orders.len(),1);
        assert_eq!(rt.w15_domain_outcomes().len(),1);
    }
    #[test]
    fn rejected_commit_invokes_intent_once_and_does_not_create_lane_state(){
        let actor=ActorId{session:7,native:706,incarnation:1};
        let mut rt=Runtime::new(30,7,11);
        let f=host(30,actor,5000);
        rt.w15_begin_frame(&f).unwrap();
        let mut gate=Gate{ticket:NativeTicket{owner:11,key:6},accept:false,orders:vec![]};
        let _=rt.purchase_with(&f,Asset{id:actor,ty:264,role:Role::Yard,
            cell:CellKey(70612),ready:true,radar:false},36,750,Product::Miner,None,false,&mut gate);
        assert!(rt.service.purchases_by_lane.is_empty());
        assert!(rt.service.lane_retry.is_empty(),"collect leaves retry untouched");
        let _=rt.w15_commit_main(&f,&mut gate);
        assert_eq!(gate.orders.len(),1,"exactly one Host attempt");
        assert!(rt.service.purchases_by_lane.is_empty(),"rejected order has no lane record");
        assert_eq!(rt.service.lane_retry.get(&CommandScope::Vehicle),Some(&120));
        assert!(rt.l2.assigned_domain(Domain::Production).iter().all(|(id,_)|*id!=actor),
            "new task rolled back after Host rejection");
    }
    #[test]
    fn provisional_budget_survives_deferred_commit_and_prevents_double_spend(){
        let actor=ActorId{session:7,native:707,incarnation:1};
        let mut rt=Runtime::new(30,7,11);
        let f=host(30,actor,5000);
        rt.w15_begin_frame(&f).unwrap();
        let mut gate=Gate{ticket:NativeTicket{owner:11,key:7},accept:true,orders:vec![]};
        let asset=Asset{id:actor,ty:264,role:Role::Yard,cell:CellKey(70612),ready:true,radar:false};
        let _=rt.purchase_with(&f,asset,36,750,Product::Miner,None,false,&mut gate);
        let _=rt.purchase_with(&f,asset,36,750,Product::Miner,None,false,&mut gate);
        assert_eq!(rt.w15_provisional_cost(),1500);
        assert!(rt.spending_commitment(&f)>=1500,"pending collect reserves budget");
        assert!(rt.service.purchases_by_lane.is_empty());
        let _=rt.w15_commit_main(&f,&mut gate);
        assert!(gate.orders.len()<=1,"same actor/lane only one winner");
    }
    #[test]
    fn ready_collect_intent_replaces_task_only_on_submitted_and_restores_on_rollback(){
        let actor=ActorId{session:7,native:708,incarnation:1};
        let old_task=TaskId(9001);
        let p=Purchase{before:BTreeSet::new(),cost:750,kind:Product::Miner,task:old_task,
            source:Asset{id:actor,ty:264,role:Role::Yard,cell:CellKey(70612),ready:true,radar:false},
            ty:36,sent:30,taken:false,paid:false,pending_token:0,last_native_ok:None};
        let mut ok=Runtime::new(30,7,11);
        ok.w15_begin_frame(&host(30,actor,5000)).unwrap();
        let mut intent=ReadyCollectIntent{purchase:p.clone(),sent:40,restore_on_failure:true};
        let f=host(40,actor,5000);
        intent.on_domain_outcome(&mut ok,&f,&DomainCommitOutcome::Submitted{
            task:TaskId(9002),revision:2,ticket:Some(NativeTicket{owner:11,key:8})});
        let stored=ok.service.purchases_by_lane.get(&CommandScope::Vehicle).unwrap();
        assert_eq!((stored.task,stored.taken,stored.paid,stored.cost),(TaskId(9002),true,true,0));
        assert_eq!(stored.sent,40);
        // Failed replacement keeps/restores the original task and paid flag.
        let mut fail=Runtime::new(30,7,11);
        fail.w15_begin_frame(&host(30,actor,5000)).unwrap();
        let mut intent=ReadyCollectIntent{purchase:p,sent:40,restore_on_failure:false};
        intent.on_domain_outcome(&mut fail,&f,&DomainCommitOutcome::Failed{reason:"refused".into()});
        assert!(fail.service.purchases_by_lane.get(&CommandScope::Vehicle).is_none(),
            "failed replacement must not reinsert an inactive old task");
        assert_eq!(fail.service.lane_retry.get(&CommandScope::Vehicle),Some(&130));
    }
    #[test]
    fn terminal_ready_collect_failure_never_reinserts_and_marks_retry(){
        let actor=ActorId{session:7,native:709,incarnation:1};
        let old_task=TaskId(9010);
        let p=Purchase{before:BTreeSet::new(),cost:750,kind:Product::Miner,task:old_task,
            source:Asset{id:actor,ty:264,role:Role::Yard,cell:CellKey(70612),ready:true,radar:false},
            ty:36,sent:30,taken:false,paid:false,pending_token:0,last_native_ok:None};
        let f=host(70,actor,5000);
        let mut fail=Runtime::new(30,7,11);
        fail.w15_begin_frame(&f).unwrap();
        fail.service.purchases_by_lane.insert(CommandScope::Vehicle,p.clone());
        // Even a stale restore flag cannot resurrect a task that is no longer active.
        let mut intent=ReadyCollectIntent{purchase:p.clone(),sent:40,restore_on_failure:true};
        intent.on_domain_outcome(&mut fail,&f,&DomainCommitOutcome::Failed{reason:"terminal old task".into()});
        assert!(fail.service.purchases_by_lane.get(&CommandScope::Vehicle).is_none(),
            "terminal old task must not re-enter Ready branch");
        assert_eq!(fail.service.lane_retry.get(&CommandScope::Vehicle),Some(&160));
        assert!(fail.l2.task(old_task).is_none(),"callback never creates a lease");
    }
    #[test]
    fn restored_collect_failure_cleans_matching_unpaid_record_only(){
        let actor=ActorId{session:7,native:710,incarnation:1};
        let old_task=TaskId(9011);
        let source=Asset{id:actor,ty:264,role:Role::Yard,cell:CellKey(70612),ready:true,radar:false};
        let p=Purchase{before:BTreeSet::new(),cost:0,kind:Product::Miner,task:old_task,
            source,ty:36,sent:30,taken:false,paid:false,pending_token:0,last_native_ok:None};
        let f=host(80,actor,5000);
        let mut fail=Runtime::new(30,7,11);
        fail.w15_begin_frame(&f).unwrap();
        fail.service.purchases_by_lane.insert(CommandScope::Vehicle,p.clone());
        let mut intent=RestoredCollectIntent{scope:CommandScope::Vehicle,kind:Product::Miner,
            ty:36,source,sent:40,old_task:Some(old_task)};
        intent.on_domain_outcome(&mut fail,&f,&DomainCommitOutcome::Denied{reason:"no lease".into()});
        assert!(fail.service.purchases_by_lane.get(&CommandScope::Vehicle).is_none());
        assert_eq!(fail.service.lane_retry.get(&CommandScope::Vehicle),Some(&170));
        // A paid/taken record is never erased by a stale restored attempt.
        let mut paid=p;paid.paid=true;paid.taken=true;
        fail.service.purchases_by_lane.insert(CommandScope::Vehicle,paid);
        let mut intent=RestoredCollectIntent{scope:CommandScope::Vehicle,kind:Product::Miner,
            ty:36,source,sent:40,old_task:Some(old_task)};
        intent.on_domain_outcome(&mut fail,&f,&DomainCommitOutcome::Failed{reason:"late".into()});
        assert!(fail.service.purchases_by_lane.get(&CommandScope::Vehicle).is_some(),
            "paid/taken purchase stays recoverable");
    }
    #[test]
    fn purchases_counter_moves_only_on_submitted_callback(){
        let actor=ActorId{session:7,native:711,incarnation:1};
        let source=Asset{id:actor,ty:264,role:Role::Yard,cell:CellKey(70612),ready:true,radar:false};
        let f=host(30,actor,5000);
        let mut ok=Runtime::new(30,7,11);
        ok.w15_begin_frame(&f).unwrap();
        let before=ok.service.purchases;
        let mut intent=PurchaseIntent{scope:CommandScope::Vehicle,before:BTreeSet::new(),
            cost:750,kind:Product::Miner,ty:36,source,sent:30,expansion:None,counter:false,
            increment_purchases:true};
        let _=ok.w15_collect_new_task(&f,passes::SERVICE,
            TaskSpec{actor,domain:Domain::Production,goal:Order::Train(36,Product::Miner),
                claims:vec![Resource::Shared(Product::Miner.line().into())],
                deadline:60,no_progress_limit:3600},
            &BTreeSet::new(),DomainCollectOptions::default(),Box::new(intent));
        assert_eq!(ok.service.purchases,before,"collect does not mutate counter");
        let mut gate=Gate{ticket:NativeTicket{owner:11,key:9},accept:true,orders:vec![]};
        let _=ok.w15_commit_main(&f,&mut gate);
        assert_eq!(ok.service.purchases,before.saturating_add(1));
    }
}
#[cfg(test)]
mod ticketless_mobile_purchase_tests {
    use super::*;
    use crate::core::snapshot::SnapshotStamp;
    use crate::ra2::runtime::Asset;

    #[derive(Default)]
    struct ProbeSink {
        calls: Vec<Order>,
        accept: bool,
        ticket: Option<NativeTicket>,
    }
    impl CommandSink<Order> for ProbeSink {
        fn execution_protocol(&self) -> ExecutionProtocol {
            if self.ticket.is_some() { ExecutionProtocol::Ticketed }
            else { ExecutionProtocol::TicketlessObserved }
        }
        fn submit(&mut self, _: ActorId, action: &Order) -> bool {
            self.calls.push(*action);
            self.accept
        }
        fn submit_with_ticket(&mut self, actor: ActorId, action: &Order)
            -> (bool, Option<NativeTicket>) {
            let accepted = self.submit(actor, action);
            (accepted, if accepted { self.ticket } else { None })
        }
    }

    fn host(now: Tick, source: ActorId, raw_handles: Vec<i64>,
        own_types: Vec<(ActorId, i64)>, assets: Vec<Asset>, vehicle: Line) -> HostSnapshot
    {
        HostSnapshot {
            native_production: None,
            stamp: SnapshotStamp { tick: now, revision: now, host_generation: Fact::Unknown },
            own_handles: raw_handles,
            own_types,
            auxiliary: Default::default(),
            native_land: None,
            defense: Default::default(),
            aux_production: Default::default(),
            own_pages: 1,
            autonomous: false,
            power: Some(100),
            now,
            auth: Authority { epoch: 1, allowed: [(source, Domain::Production)].into() },
            assets,
            offers: Vec::new(),
            cash: 10000,
            line: Line::Empty,
            site: None,
            front: None,
            district: Some(District {
                vehicle, roster: None, truck: None, fields: BTreeMap::new(),
                working: Vec::new(), ore: None, bay_waiting: None,
            }),
        }
    }

    fn begin_purchase(f1: &HostSnapshot, source: ActorId, ty: i64, cost: i64,
        source_asset: Asset, sink: &mut ProbeSink) -> (Runtime, TaskId, u64) {
        let mut rt = Runtime::new(1, 7, 1);
        rt.w15_begin_frame(f1).unwrap();
        let _ = rt.purchase_with_counted(f1, source_asset, ty, cost, Product::Armor,
            None, false, false, sink);
        assert_eq!(rt.w15_commit_main(f1, sink), Report::Submitted);
        let p = rt.service.purchases_by_lane.get(&CommandScope::Vehicle).unwrap();
        let (task, token) = (p.task, p.pending_token);
        assert_ne!(token, 0);
        assert!(p.last_native_ok.is_none());
        let attempt = rt.gateway.last(source).unwrap();
        assert_eq!(attempt.id, token);
        assert_eq!(attempt.task, task);
        (rt, task, token)
    }

    #[test]
    fn non_autonomous_ticketless_native_delivery_settles_without_ticket_or_receipt() {
        let source = ActorId { session: 7, native: 705, incarnation: 1 };
        let delivered = ActorId { session: 7, native: 100, incarnation: 2 };
        let source_asset = Asset { id: source, ty: 264, role: Role::Yard,
            cell: CellKey(70612), ready: true, radar: false };
        let f1 = host(1, source, vec![705], vec![(source, 264)], vec![source_asset], Line::Empty);
        let mut sink = ProbeSink { accept: true, ..Default::default() };
        let (mut rt, task, _) = begin_purchase(&f1, source, 42, 900, source_asset, &mut sink);
        let attempt = rt.gateway.last(source).unwrap();
        assert!(attempt.native_ticket.is_none(), "no fabricated ticket");
        assert_eq!(attempt.execution_protocol, ExecutionProtocol::TicketlessObserved);
        assert_eq!(attempt.dispatch, None);
        assert_eq!(sink.calls, vec![Order::Train(42, Product::Armor)]);
        // Native host auto-delivery: factory returns Empty and the unit appears.
        let f2 = host(17, source, vec![705, 100],
            vec![(source, 264), (delivered, 42)],
            vec![source_asset, Asset { id: delivered, ty: 42, role: Role::Other,
                cell: CellKey(1), ready: true, radar: false }], Line::Empty);
        let report = rt.advance(&f2, &mut sink);
        assert!(matches!(report, Report::Waiting | Report::Observed));
        assert!(rt.service.purchases_by_lane.is_empty(), "delivered product reconciled");
        assert_eq!(rt.l2.task(task).unwrap().state, TaskState::Satisfied);
        let attempt = rt.gateway.last(source).unwrap();
        assert_eq!(attempt.state, AttemptState::EffectObserved);
        assert!(attempt.native_ticket.is_none() && attempt.dispatch.is_none());
        assert!(!rt.gateway.pending(CommandScope::Vehicle));
        assert_eq!(sink.calls.len(), 1, "no Stop/duplicate/fake receipt order");
    }

    #[test]
    fn non_autonomous_ticketless_ready_product_sends_collect_and_settles_delivery() {
        let source = ActorId { session: 7, native: 705, incarnation: 1 };
        let delivered = ActorId { session: 7, native: 100, incarnation: 2 };
        let source_asset = Asset { id: source, ty: 264, role: Role::Yard,
            cell: CellKey(70612), ready: true, radar: false };
        let f1 = host(1, source, vec![705], vec![(source, 264)], vec![source_asset], Line::Empty);
        let mut sink = ProbeSink { accept: true, ..Default::default() };
        let (mut rt, task, _) = begin_purchase(&f1, source, 42, 900, source_asset, &mut sink);
        // Native host holds the paid product Ready at the factory.
        let f_ready = host(17, source, vec![705], vec![(source, 264)],
            vec![source_asset], Line::Ready(42));
        let _ = rt.advance(&f_ready, &mut sink);
        assert_eq!(sink.calls, vec![
            Order::Train(42, Product::Armor),
            Order::Collect(42, Product::Armor),
        ]);
        let p = rt.service.purchases_by_lane.get(&CommandScope::Vehicle).unwrap();
        assert!(p.taken && p.paid);
        let collect_task = p.task;
        assert_ne!(collect_task, task);
        assert!(p.last_native_ok.is_none());
        let attempt = rt.gateway.last(source).unwrap();
        assert_eq!(attempt.task, collect_task);
        assert_eq!(attempt.action, Order::Collect(42, Product::Armor));
        assert!(attempt.native_ticket.is_none());
        assert_eq!(attempt.execution_protocol, ExecutionProtocol::TicketlessObserved);
        // Host paid TakeProduct: factory becomes Empty and the new unit appears.
        let f_delivered = host(33, source, vec![705, 100],
            vec![(source, 264), (delivered, 42)],
            vec![source_asset, Asset { id: delivered, ty: 42, role: Role::Other,
                cell: CellKey(1), ready: true, radar: false }], Line::Empty);
        let _ = rt.advance(&f_delivered, &mut sink);
        assert!(rt.service.purchases_by_lane.is_empty());
        assert_eq!(rt.l2.task(collect_task).unwrap().state, TaskState::Satisfied);
        assert_eq!(rt.gateway.last(source).unwrap().state, AttemptState::EffectObserved);
        assert_eq!(sink.calls.len(), 2, "no extra orders after observed delivery");
    }

    #[test]
    fn ticketed_non_autonomous_purchase_still_requires_native_receipt() {
        let source = ActorId { session: 7, native: 705, incarnation: 1 };
        let delivered = ActorId { session: 7, native: 100, incarnation: 2 };
        let source_asset = Asset { id: source, ty: 264, role: Role::Yard,
            cell: CellKey(70612), ready: true, radar: false };
        let f1 = host(1, source, vec![705], vec![(source, 264)], vec![source_asset], Line::Empty);
        let mut sink = ProbeSink { accept: true,
            ticket: Some(NativeTicket { owner: 7, key: 1 }), ..Default::default() };
        let (mut rt, task, _) = begin_purchase(&f1, source, 42, 900, source_asset, &mut sink);
        let attempt = rt.gateway.last(source).unwrap();
        assert_eq!(attempt.execution_protocol, ExecutionProtocol::Ticketed);
        assert!(attempt.native_ticket.is_some());
        let f2 = host(17, source, vec![705, 100],
            vec![(source, 264), (delivered, 42)],
            vec![source_asset, Asset { id: delivered, ty: 42, role: Role::Other,
                cell: CellKey(1), ready: true, radar: false }], Line::Empty);
        let report = rt.advance(&f2, &mut sink);
        assert_eq!(report, Report::Stopped("mobile production changed or timed out"));
        assert_eq!(rt.l2.task(task).unwrap().state, TaskState::Cancelled);
        assert_eq!(rt.gateway.archived_state(source), Some(AttemptState::TimedOutUnknown));
        assert_eq!(sink.calls.len(), 1);
    }
}
