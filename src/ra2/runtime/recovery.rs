//! Same-house production obligations survive rebuilding the Runtime. Actor
//! leases do not survive; a later paid product must acquire a fresh lease.
use super::{HostSnapshot, Line, Order, Runtime, Role};
use super::economy_ops::GrinderRefundFact;
use crate::{core::{ActorId,Domain,Evidence},ra2::CellKey};
use crate::core::{AttemptState, CommandScope, FactKey, Gateway, GatewayOrigin, NativeReceipt, RecoveryAttemptView, Resource, Tick, TaskId};
use crate::ra2::l0::policy::site_receipt_policy::{Intent, IntentReceipt, SiteJob};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Quote {
    ty: i64,
    cost: i64,
    sent: Tick,
}

// A guarded Train/Collect can complete while no Runtime exists. Retain only
// observation data for that attempt, never the old actor authority.
#[derive(Clone)]
pub(super) struct Delivery {
    pub scope:CommandScope,pub task:TaskId,pub action:Order,pub sent:Tick,
    pub ty:i64,pub before:BTreeSet<i64>,
}
// Ready building objects are off-map until native placement reveals them.
#[derive(Clone)]
struct Placement { actor:ActorId, task:TaskId, action:Order, sent:Tick, before:BTreeSet<i64>, detached:bool }
/// Host-projected cell witness for an initial MCV. Native small foundations
/// land at the unit cell; larger foundations land one cell NW. When native
/// art size is unknown, both exact possibilities are retained, never a radius.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct InitialSite{
    pub tick:Tick,pub actor:ActorId,pub from:i64,pub into:i64,pub at:CellKey,
    pub origins:[Option<CellKey>;2],
}
impl InitialSite{
    pub fn observed(self,f:&HostSnapshot)->bool{
        self.tick==f.now&&f.stamp.tick==f.now&&f.own_pages>0&&self.from!=0&&self.into!=0
            &&self.at.0!=0&&self.origins.iter().flatten().any(|c|c.0!=0)
            &&self.origins.iter().flatten().all(|c|c.0!=0)
            &&f.own_handles.contains(&self.actor.native)&&f.own_types.contains(&(self.actor,self.from))
            &&f.assets.iter().any(|a|a.id==self.actor&&a.ty==self.from
                &&a.role==Role::Maker(self.into)&&a.cell==self.at)
    }
    pub fn admitted(self,f:&HostSnapshot)->bool{
        self.observed(f)&&f.auth.permits(self.actor,Domain::Forces)
            &&f.auth.permits(self.actor,Domain::Production)
            &&f.assets.iter().any(|a|a.id==self.actor&&a.ready)
    }
}
#[derive(Clone)]
struct InitialDeployment{
    task:TaskId,action:Order,sent:Tick,raw:i64,actor:ActorId,from:i64,into:i64,
    before:BTreeSet<i64>,origins:BTreeSet<CellKey>,
}
/// One settled abandoned production attempt. exact=false is the legacy
/// FACTORY_PRODUCT_ABANDONED path (no refund inferred); exact=true carries
/// the observed ProductionCancelled refund/balance_owed fact exactly once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AbandonedOutcome {
    pub at: Tick,
    pub scope: CommandScope,
    pub action: Order,
    pub sent: Tick,
    pub exact: bool,
    pub refund: Option<i64>,
    pub balance_owed: Option<i64>,
}
#[derive(Default)]
pub(super) struct Ledger {
    quotes: BTreeMap<CommandScope, Quote>,
    abandoned: Vec<AbandonedOutcome>,
    deliveries:BTreeMap<CommandScope,Delivery>,
    placements:BTreeMap<CommandScope,Placement>,
    /// Native typed placement state keyed by strip scope. Created only when
    /// an actual Place/PlaceDefense submission is recorded; updated from
    /// exact settlement/refusal facts or typed receipts, never a forecast.
    sites:BTreeMap<CommandScope,SiteJob>,
    initial:Option<InitialDeployment>,
    pub(super) repair:Option<super::maintenance::Pending>,
    /// DR-12H-08: quoted reserve of a timed-out/retired vehicle-repair
    /// / asset-order / defense-queue attempt whose outcome is unknown.
    /// Kept as an unresolved economic obligation across scope release and
    /// detachment; late receipts/observations/Ready frames must not silently
    /// erase it. This aggregate carries no per-obligation provenance, so it
    /// intentionally exposes no generic release API: only a future exact
    /// refund/success/impossible settlement keyed to the original
    /// scope/actor/action/ticket may reconcile it; otherwise it stays
    /// conservatively reserved.
    unresolved_operation_reserve:i64,
    /// Bounded exact own-seat GrinderRefund(1069) actual-credit ledger
    /// (source 0=Victim,1=Cargo,2=Parasite), separate from the 331 quote
    /// cache. Shared by active runtimes and SuspendedProduction archives;
    /// tuples are deduplicated across active + detached without double count.
    grinder_refunds:Vec<GrinderRefundFact>,
    /// Number of leading entries in `grinder_refunds` restored from a
    /// suspended/foreign ledger. Restored credits remain accounting facts
    /// but are historical for the fresh Runtime: only facts accepted after
    /// restore may settle a newly issued recycle attempt.
    grinder_refunds_restored:usize,
    /// DR-12H-01 recycle worker retry/after watermark; persists with the
    /// ledger across compatible suspend/restore and detached archives.
    grinder_recycle_after:Tick,
    pub(super) assets:super::maintenance::AssetState,
    pub(super) poses:BTreeMap<i64,super::ground_ops::PendingPose>,
    // A contradictory record is not a license to reuse either quote.
    conflicting: bool,
    // P0-03 portable recovery import projections: only obligations restored
    // from a validated recovery package are stored here; legacy ledgers keep
    // their existing fields and behavior unchanged when these are zero/empty.
    imported_reserve: i64,
    imported_debt: i64,
    imported_facts: Vec<FactKey>,
    /// Read-only task claims metadata that travels with the ledger across
    /// compatible suspend/restore and detached archives (schema v2 claims).
    task_claims: BTreeMap<TaskId, Vec<Resource>>,
}

impl HostSnapshot {
    pub(super) fn production_lines(&self) -> [(CommandScope, Line); 6] {
        let (vehicle, infantry) = self.native_land.unwrap_or_else(|| (
            self.district.as_ref().map_or(Line::Contested, |d| d.vehicle),
            self.district.as_ref().and_then(|d| d.roster.as_ref())
                .map_or(Line::Contested, |r| r.infantry),
        ));
        [
            (CommandScope::Building, self.line),
            (CommandScope::Defense, self.auxiliary.defense),
            (CommandScope::Vehicle, vehicle),
            (CommandScope::Infantry, infantry),
            (CommandScope::Naval, self.auxiliary.naval),
            (CommandScope::Aircraft, self.auxiliary.aircraft),
        ]
    }
    /// Same-frame complete native census, strictly later than the attempt.
    pub(super) fn complete_after(&self,sent:Tick)->bool{
        self.stamp.tick==self.now&&self.own_pages>0&&self.now>sent
    }
    /// A new incarnation of the same raw handle is not a delivery. Unknown,
    /// ambiguous or out-of-order evidence cannot release paid scope/debt.
    pub(super) fn unique_delivery(&self,ty:i64,before:&BTreeSet<i64>,sent:Tick)->bool{
        if !self.complete_after(sent){return false;}
        let mut new=self.own_types.iter().filter(|(id,t)|*t==ty
            &&self.own_handles.contains(&id.native)&&!before.contains(&id.native));
        new.next().is_some()&&new.next().is_none()
    }
    pub(super) fn native_line(&self, scope: CommandScope) -> Line {
        self.production_lines().into_iter().find(|(s, _)| *s == scope)
            .map_or(Line::Contested, |(_, line)| line)
    }
}

impl Ledger {
    fn record_abandoned(&mut self,o:AbandonedOutcome){
        if self.abandoned.len()>=16{self.abandoned.remove(0);}
        self.abandoned.push(o);
    }
    pub(super) fn sale_event(&mut self,at:Tick,raw:i64,ty:i64,refund:i64,unit:bool)->bool{
        self.assets.record_sale(at,raw,ty,refund,unit)
    }
    pub(super) fn repair_toggled(&mut self,at:Tick,raw:i64,ty:i64,on:bool,previous:bool)->bool{
        self.assets.record_repair_toggle(at,raw,ty,on,previous)
    }
    pub(super) fn placed(&mut self,scope:CommandScope,actor:ActorId,task:TaskId,action:Order,f:&HostSnapshot){
        if let (CommandScope::Deployment(raw),Order::Deploy{from,into,at})=(scope,action){
            // Initial deploy admission already checked the exact projected
            // site and dual grant. Keep native evidence only across rearm.
            if let Some(q)=f.aux_production.initial_sites.iter().copied().find(|q|
                q.actor.native==raw&&q.from==from&&q.into==into&&q.at==at&&q.admitted(f)){
                self.initial=Some(InitialDeployment{task,action,sent:f.now,raw,actor:q.actor,from,into,
                    before:f.own_handles.iter().copied().collect(),origins:q.origins.into_iter().flatten().collect()});
            }
        }
        if matches!(action,Order::Place(..)|Order::PlaceDefense(..)){
            self.placements.insert(scope,Placement{actor,task,action,sent:f.now,
                before:f.own_handles.iter().copied().collect(),detached:false});
            let (ty,cell)=match action{Order::Place(ty,cell)|Order::PlaceDefense(ty,cell)=>(ty,cell),_=>(0,CellKey(0))};
            let raw=cell.0;
            let pair=(((raw >> 16) & 0xffff) as u16,(raw & 0xffff) as u16);
            let product_entity=f.native_production.and_then(|facts| match facts.get(scope){
                super::production::FactoryFact::Product(p) if p.ty==ty && p.ready && p.entity>0
                    =>u64::try_from(p.entity).ok(),
                _=>None,
            });
            let mut job=SiteJob::default();
            job.product_entity=product_entity;
            job.propose_placement(pair,f.now);
            self.sites.insert(scope,job);
        }
    }

    pub(super) fn initial_pending(&self)->bool{self.initial.is_some()}
    pub(super) fn record(&mut self, scope: CommandScope, ty: i64, cost: i64, sent: Tick) {
        let quote = Quote { ty, cost, sent };
        if cost <= 0 || self.quotes.get(&scope).is_some_and(|old| *old != quote) {
            self.conflicting = true;
            return;
        }
        self.quotes.insert(scope, quote);
    }

    fn ready(scope: CommandScope, quote: Quote, f: &HostSnapshot) -> bool {
        f.autonomous && f.stamp.tick==f.now && f.now > quote.sent && f.native_line(scope) == Line::Ready(quote.ty)
    }

    pub(super) fn observe(&mut self, f: &HostSnapshot, book: &super::production::Book) {
        self.quotes.retain(|scope, quote| !f.autonomous || !book.paid(*scope,quote.ty,quote.sent,f));
    }

    fn release_refused(&mut self, scope: CommandScope, task: TaskId, action: Order, sent: Tick, now: Tick) {
        let ty = match action { Order::Queue(ty)|Order::QueueDefense(ty)|Order::Train(ty,_) => Some(ty), _ => None };
        if self.quotes.get(&scope).is_some_and(|q| Some(q.ty)==ty && q.sent==sent) {
            self.quotes.remove(&scope);
        }
        if self.placements.get(&scope).is_some_and(|p| p.task==task && p.action==action && p.sent==sent) {
            self.placements.remove(&scope);
            if let Some(job)=self.sites.get_mut(&scope){job.advance(now);}
        }
        if self.deliveries.get(&scope).is_some_and(|d| d.task==task && d.action==action && d.sent==sent) {
            self.deliveries.remove(&scope);
        }
    }
    fn release_abandoned(&mut self, scope: CommandScope, action: Order, sent: Tick, now: Tick) {
        let ty = match action { Order::Queue(ty)|Order::QueueDefense(ty)|Order::Train(ty,_) => Some(ty), _ => None };
        if self.quotes.get(&scope).is_some_and(|q| Some(q.ty)==ty && q.sent==sent) {
            self.quotes.remove(&scope);
        }
        if self.placements.get(&scope).is_some_and(|p| p.action==action && p.sent==sent) {
            self.placements.remove(&scope);
            if let Some(job)=self.sites.get_mut(&scope){job.advance(now);}
        }
        if self.deliveries.get(&scope).is_some_and(|d| d.action==action && d.sent==sent) {
            self.deliveries.remove(&scope);
        }
    }

    pub(super) fn exact_reserved(&self, f: &HostSnapshot, book: &super::production::Book) -> i64 {
        self.quotes.iter().map(|(&scope,q)|book.reserve(scope,q.ty,q.sent,q.cost,f))
            .fold(0,i64::saturating_add).saturating_add(self.repair.map_or(0,|p|p.q.reserve))
            .saturating_add(self.unresolved_operation_reserve)
            .saturating_add(self.assets.reserved())
            .saturating_add(self.imported_reserve).saturating_add(self.imported_debt)
    }
    pub(super) fn reserved(&self, f: Option<&HostSnapshot>) -> i64 {
        self.quotes.iter().filter_map(|(&scope, &quote)| {
            (!f.is_some_and(|frame| Self::ready(scope, quote, frame))).then_some(quote.cost)
        }).fold(0, i64::saturating_add).saturating_add(self.repair.map_or(0,|p|p.q.reserve))
            .saturating_add(self.unresolved_operation_reserve)
            .saturating_add(self.assets.reserved())
            .saturating_add(self.imported_reserve).saturating_add(self.imported_debt)
    }
    pub(crate) fn absorb_recovery_accounting(&mut self, reserve: i64, debt: i64, mut facts: Vec<FactKey>) {
        self.imported_reserve = self.imported_reserve.saturating_add(reserve.max(0));
        self.imported_debt = self.imported_debt.saturating_add(debt.max(0));
        self.imported_facts.append(&mut facts);
        self.imported_facts.sort();
        self.imported_facts.dedup();
    }
    pub(crate) fn recovery_accounting(&self) -> (i64, i64, Vec<FactKey>) {
        (self.imported_reserve.saturating_add(self.unresolved_operation_reserve),
            self.imported_debt, self.imported_facts.clone())
    }
    /// Read-only TaskSpec claims metadata that travels with the ledger across
    /// compatible suspend/restore and detached archives.
    pub(crate) fn absorb_task_claims(&mut self, task: TaskId, claims: Vec<Resource>) {
        if !claims.is_empty() { self.task_claims.insert(task, claims); }
    }
    pub(crate) fn absorb_task_claims_map(&mut self, claims: BTreeMap<TaskId, Vec<Resource>>) {
        for (task, claim) in claims { self.absorb_task_claims(task, claim); }
    }
    pub(crate) fn task_claims_for(&self, task: TaskId) -> Option<&Vec<Resource>> {
        self.task_claims.get(&task)
    }
    pub(crate) fn has_task_claims(&self) -> bool { !self.task_claims.is_empty() }
    pub(super) fn archive_operation_reserve(&mut self,reserve:i64){
        self.unresolved_operation_reserve=
            self.unresolved_operation_reserve.saturating_add(reserve.max(0));
    }
    pub(super) fn grinder_refund_facts(&self)->&[GrinderRefundFact]{&self.grinder_refunds}
    pub(super) fn has_grinder_refund(&self,fact:&GrinderRefundFact)->bool{
        self.grinder_refunds.contains(fact)
    }
    pub(super) fn record_grinder_refund(&mut self,fact:GrinderRefundFact)->bool{
        if self.grinder_refunds.contains(&fact){return false;}
        let cap=super::economy_ops::MAX_GRINDER_REFUND_FACTS;
        if cap==0{return false;}
        while self.grinder_refunds.len()>=cap{
            self.grinder_refunds.remove(0);
            self.grinder_refunds_restored=self.grinder_refunds_restored.saturating_sub(1);
        }
        self.grinder_refunds.push(fact);
        true
    }
    pub(super) fn grinder_refund_restored(&self)->usize{self.grinder_refunds_restored}
    pub(super) fn mark_grinder_refunds_restored(&mut self){
        self.grinder_refunds_restored=self.grinder_refunds.len();
    }
    /// Static consumer fix: strip grinder facts already seen in an outer
    /// active/nested archive during suspend/restore flattening. Own ledger is
    /// visited first so the active truth wins over historical duplicates.
    fn retain_grinder_refunds_unseen(&mut self,seen:&mut BTreeSet<GrinderRefundFact>){
        self.grinder_refunds.retain(|f|seen.insert(*f));
    }
    pub(super) fn grinder_recycle_after(&self)->Tick{self.grinder_recycle_after}
    pub(super) fn set_grinder_recycle_after(&mut self,at:Tick){
        self.grinder_recycle_after=at;
    }

    pub(super) fn matches_busy(&self, scope: CommandScope, line: Line, ty: i64, now: Tick) -> bool {
        line == Line::Busy(ty) && self.quotes.get(&scope)
            .is_some_and(|q| q.ty == ty && now > q.sent)
    }

    pub(super) fn unresolved(&self, scope: CommandScope) -> bool {
        self.conflicting || self.quotes.contains_key(&scope)
    }

    pub(super) fn quarantines(&self, f: &HostSnapshot) -> bool {
        self.conflicting || self.quotes.iter().any(|(&scope, q)| {
            // Matching Busy retains the full quote while independent strips
            // may spend the remaining wallet. Empty, mismatch, and missing
            // evidence cannot prove cancellation or settlement.
            !f.autonomous || !self.matches_busy(scope, f.native_line(scope), q.ty, f.now)
        })
    }
}

/// Read-only detached recovery projection for the runtime adapter, grouped
/// by one matching same-origin record with its imported accounting summary.
#[derive(Clone, Debug)]
pub(crate) struct DetachedRecoveryBatch {
    pub origin: GatewayOrigin,
    pub attempts: Vec<RecoveryAttemptView<Order>>,
    /// Original L2 TaskSpec claims captured at suspend/import time, keyed by
    /// task id for lossless detached export/import (schema v2).
    pub claims: BTreeMap<TaskId, Vec<Resource>>,
    pub reserved: i64,
    pub debt: i64,
    pub facts: Vec<FactKey>,
}
/// Portable only within the same house and same native match. The adapter
/// checks viewer identity; no actor incarnation, authority, or task is copied.
pub struct SuspendedProduction {
    origin: GatewayOrigin,
    gateway: Gateway<Order>,
    ledger: Ledger,
    production: super::production::Book,
    expansion:super::expansion::Recovery,
    ability:super::ability::Recovery,
    hospital:super::hospital::Recovery,
    specialist:super::specialist::Recovery,
    long_game_coverage:super::long_game::Coverage,
    /// Original L2 TaskSpec claims captured at suspend/import time for
    /// detached obligations; read-only metadata preserved across export/import.
    task_claims: BTreeMap<TaskId, Vec<Resource>>,
    /// Nested detached records carried across repeated suspensions; flattening
    /// happens on restore so history is never lost when a Runtime holding an
    /// archive is suspended again.
    detached: Vec<SuspendedProduction>,
    detached_dropped: u64,
    /// Explicit recall-gap count accumulated before suspension; restored onto
    /// the fresh Runtime so obligation loss is never reset by a rearm.
    detached_obligation_loss: u64,
}
impl SuspendedProduction{
    pub(crate) fn from_recovery_gateway(gateway: Gateway<Order>) -> Self {
        Self::from_gateway(gateway)
    }
    pub(super) fn from_gateway(gateway: Gateway<Order>) -> Self {
        let origin = gateway.origin().unwrap_or_default();
        Self {
            origin, gateway,
            ledger: Default::default(),
            production: Default::default(),
            expansion: Default::default(),
            ability: Default::default(),
            hospital: Default::default(),
            specialist: Default::default(),
            long_game_coverage: Default::default(),
            task_claims: BTreeMap::new(),
            detached: Vec::new(),
            detached_dropped: 0,
            detached_obligation_loss: 0,
        }
    }
    /// Read-only detached inspection; never used by current Runtime decisions.
    pub fn pending(&self, scope: CommandScope) -> bool { self.gateway.pending(scope) }
    pub fn reserved(&self) -> i64 { self.ledger.reserved(None) }
    pub fn grinder_refund_facts(&self) -> &[GrinderRefundFact] {
        self.ledger.grinder_refund_facts()
    }
    /// Forward an own-seat GrinderRefund(1069) event into one suspended
    /// origin ledger (host.rs::SuspendedOrders). Same payload validation,
    /// self-ledger dedupe and bounded retention as active Runtime.
    pub fn grinder_refund_credited(&mut self,at:Tick,victim:i64,victim_ty:i64,
        refund:i64,source:i64)->bool{
        if at==0||at<self.origin.started||victim<=0||victim_ty<=0||refund==0
            ||refund<i64::from(i32::MIN)||refund>i64::from(i32::MAX)
            ||!(0..=2).contains(&source){return false;}
        let fact=GrinderRefundFact{at,victim,victim_ty,refund,source};
        // Lead/static-critic 22:40: a suspended origin must also reject a
        // replay matching any nested detached archive, not only its own
        // ledger. Otherwise restore would promote a duplicate fact and let
        // an old event settle a newer recycle plan.
        if self.has_grinder_refund(&fact){return false;}
        self.ledger.record_grinder_refund(fact)
    }
    pub(super) fn has_grinder_refund(&self,fact:&GrinderRefundFact)->bool{
        self.ledger.has_grinder_refund(fact)
            ||self.detached.iter().any(|s|s.has_grinder_refund(fact))
    }
    /// Every grinder fact in this archive, including nested detached records
    /// (deduped by suspend/restore, but read-only callers still get one view).
    pub fn all_grinder_refund_facts(&self)->Vec<GrinderRefundFact>{
        let mut out=self.ledger.grinder_refund_facts().to_vec();
        for nested in &self.detached{
            for fact in nested.all_grinder_refund_facts(){
                if !out.contains(&fact){out.push(fact);}
            }
        }
        out
    }
    fn retain_grinder_refunds_unseen(&mut self,seen:&mut BTreeSet<GrinderRefundFact>){
        self.ledger.retain_grinder_refunds_unseen(seen);
        for nested in &mut self.detached{
            nested.retain_grinder_refunds_unseen(seen);
        }
    }
    pub(crate) fn absorb_recovery_accounting(&mut self, reserve: i64, debt: i64, facts: Vec<FactKey>) {
        self.ledger.absorb_recovery_accounting(reserve, debt, facts);
    }
    /// Preserve imported/restored task claims as read-only metadata in both
    /// the batch-facing map and the ledger that travels with suspension.
    pub(crate) fn absorb_task_claims(&mut self, task: TaskId, claims: Vec<Resource>) {
        if !claims.is_empty() {
            self.ledger.absorb_task_claims(task, claims.clone());
            self.task_claims.insert(task, claims);
        }
    }
    pub(crate) fn absorb_task_claims_map(&mut self, claims: BTreeMap<TaskId, Vec<Resource>>) {
        for (task, claim) in claims {
            self.absorb_task_claims(task, claim);
        }
    }
    pub(crate) fn recovery_accounting(&self) -> (i64, i64, Vec<FactKey>) {
        self.ledger.recovery_accounting()
    }
    fn collect_recovery_batches(&self, session: u64, grant: u64, epoch: u64,
        namespace: u32, out: &mut Vec<DetachedRecoveryBatch>)
    {
        if self.origin.session == session && self.origin.grant == grant
            && self.origin.namespace == namespace
        {
            let mut attempts: Vec<RecoveryAttemptView<Order>> = self.gateway.recovery_attempts()
                .into_iter()
                .chain(self.gateway.archived_recovery_attempts())
                .filter(|attempt| attempt.epoch == epoch)
                .collect();
            attempts.sort_by_key(|attempt| (attempt.actor, attempt.attempt_id));
            let mut claims = BTreeMap::new();
            for attempt in &attempts {
                if let Some(claim) = self.task_claims.get(&attempt.task)
                    .or_else(|| self.ledger.task_claims_for(attempt.task))
                {
                    claims.insert(attempt.task, claim.clone());
                }
            }
            let (_, debt, facts) = self.ledger.recovery_accounting();
            let reserved = self.ledger.reserved(None);
            if !attempts.is_empty() || reserved != 0 || debt != 0 || !facts.is_empty() {
                out.push(DetachedRecoveryBatch { origin: self.origin, attempts, claims,
                    reserved, debt, facts });
            }
        }
        for nested in &self.detached {
            nested.collect_recovery_batches(session, grant, epoch, namespace, out);
        }
    }
    /// Same-origin detached obligations (including nested detached records),
    /// filtered to the exact session/grant/epoch/namespace context. Foreign
    /// history is never exposed as portable obligations.
    pub fn recovery_attempts(&self, session: u64, grant: u64, epoch: u64,
        namespace: u32) -> Vec<RecoveryAttemptView<Order>>
    {
        self.recovery_batches(session, grant, epoch, namespace)
            .into_iter().flat_map(|batch| batch.attempts).collect()
    }
    pub(crate) fn recovery_batches(&self, session: u64, grant: u64, epoch: u64,
        namespace: u32) -> Vec<DetachedRecoveryBatch>
    {
        let mut out = Vec::new();
        self.collect_recovery_batches(session, grant, epoch, namespace, &mut out);
        out
    }
    pub fn attempt_state(&self, actor: ActorId) -> Option<AttemptState> {
        self.gateway.last(actor).map(|a| a.state)
            .or_else(|| self.gateway.archived_state(actor))
    }
    pub fn history_len(&self) -> usize { self.gateway.history_len() }
    pub fn abandoned_outcomes(&self)->&[AbandonedOutcome]{&self.ledger.abandoned}
    /// P0-03: whether evicting this detached record could lose a real open
    /// obligation (unresolved/sent gateway attempt or reserved ledger debt).
    pub(crate) fn has_open_obligations(&self) -> bool {
        self.gateway.has_attempts() || self.ledger.reserved(None) != 0
    }
    /// Late issuer-less/exact hints may update only this archived gateway.
    /// Pure active+detached candidate enumeration for single-pass receipt
    /// attribution. Does not mutate this record or any nested history; the
    /// caller merges active Gateway candidates first and only settles after a
    /// unique attribution is proven.
    pub(crate) fn receipt_candidates(
        &self,
        house: Option<i64>,
        receipt: NativeReceipt,
        matches: &dyn Fn(ActorId, &Order, NativeReceipt) -> bool,
    ) -> crate::core::ReceiptCandidates<Order> {
        let mut result = self.gateway.receipt_candidates(house, receipt, |actor,action,event| matches(actor,action,event));
        for candidate in &mut result.attributable {
            candidate.detached = true;
            if candidate.origin.is_none() { candidate.origin = Some(self.origin); }
        }
        for nested in &self.detached {
            result.merge(nested.receipt_candidates(house, receipt, matches));
        }
        result
    }
    /// Pure active+detached candidate enumeration for exact dispatch tickets;
    /// each candidate carries its context origin and detached flag. No state
    /// is mutated before the caller selects a unique owner.
    pub(crate) fn dispatch_candidates(&self, receipt: crate::core::NativeDispatchReceipt)
        -> crate::core::ReceiptCandidates<Order>
    {
        let mut result = self.gateway.dispatch_candidates(receipt);
        for candidate in &mut result.attributable {
            candidate.detached = true;
            if candidate.origin.is_none() { candidate.origin = Some(self.origin); }
        }
        for nested in &self.detached {
            result.merge(nested.dispatch_candidates(receipt));
        }
        result
    }
    pub(super) fn receipt_hint(&mut self, house: Option<i64>, expected: Option<ActorId>,
        receipt: NativeReceipt,
        matches: &dyn Fn(ActorId, &Order, NativeReceipt) -> Option<bool>) -> bool
    {
        let matched = if let Some(h) = house {
            self.gateway.receipt_matching_house(h, receipt, |actor, action, event| {
                if expected.is_some_and(|id| id != actor) { return None; }
                matches(actor, action, event).map(|_| ())
            }).is_some()
        } else {
            self.gateway.receipt_matching(receipt, |actor, action, event| {
                if expected.is_some_and(|id| id != actor) { return None; }
                matches(actor, action, event).map(|_| ())
            }).is_some()
        };
        matched || self.detached.iter_mut().any(|s|
            s.receipt_hint(house, expected, receipt, matches))
    }
    /// Retired run retains guarded attempts, not old actor authority or
    /// active production-service leases. Only record the dispatch evidence.
    pub fn dispatch_receipt(&mut self, receipt: crate::core::NativeDispatchReceipt) -> bool {
        if let Some((actor,_,action)) = self.gateway.dispatch_receipt(receipt) {
            self.production.dispatch(actor, action, receipt);
            return true;
        }
        self.detached.iter_mut().any(|s| s.dispatch_receipt(receipt))
    }
    pub fn ability_event(&mut self,at:Tick,type_id:i32,cell:i64)->bool{
        self.ability.event(at,type_id,cell)
            || self.detached.iter_mut().any(|s| s.ability_event(at,type_id,cell))
    }
    pub fn spy_event(&mut self,at:Tick,building:i64,spy:i64)->bool{
        self.specialist.spy_event(at,building,spy)
            || self.detached.iter_mut().any(|s| s.spy_event(at,building,spy))
    }
    pub fn specialist_repair_effect(&mut self,at:Tick,actor:i64,actor_ty:i64,
        target:i64,target_ty:i64,target_owner:i64,cell:CellKey)->bool{
        self.specialist.repair_effect(at,actor,actor_ty,target,target_ty,target_owner,cell)
            ||self.detached.iter_mut().any(|s|s.specialist_repair_effect(
                at,actor,actor_ty,target,target_ty,target_owner,cell))
    }
    pub fn transport_event(&mut self,e:super::specialist::TransferEvent)->bool{
        self.specialist.transport_event(e)
            || self.detached.iter_mut().any(|s| s.transport_event(e))
    }
    pub fn group_event_attempt(&self,e:super::specialist::TransferEvent)->Option<u64>{
        self.specialist.group_event_attempt(e)
            .or_else(|| self.detached.iter().find_map(|s| s.group_event_attempt(e)))
    }
    pub fn group_transport_event(&mut self,e:super::specialist::TransferEvent,attempt:u64)->bool{
        self.specialist.group_transport_event(e,attempt)
            || self.detached.iter_mut().any(|s| s.group_transport_event(e,attempt))
    }
    pub fn object_killed(&mut self,at:Tick,raw:i64)->bool{
        self.specialist.object_killed(at,raw)
            || self.detached.iter_mut().any(|s| s.object_killed(at,raw))
    }
    pub fn factory_product_abandoned(&mut self,at:Tick,raw:i64)->bool{
        self.production.record_abandonment(at,raw)
            || self.detached.iter_mut().any(|s| s.factory_product_abandoned(at,raw))
    }
    pub fn production_cancelled(&mut self,at:Tick,product:i64,ty:i64,refund:i64,balance_owed:i64)->bool{
        self.production.record_cancelled(at,product,ty,refund,balance_owed)
            || self.detached.iter_mut().any(|s| s.production_cancelled(at,product,ty,refund,balance_owed))
    }
    pub fn sale_event(&mut self,at:Tick,raw:i64,ty:i64,refund:i64,unit:bool)->bool{
        self.ledger.sale_event(at,raw,ty,refund,unit)
            || self.detached.iter_mut().any(|s| s.sale_event(at,raw,ty,refund,unit))
    }
    pub fn repair_toggled(&mut self,at:Tick,raw:i64,ty:i64,on:bool,previous:bool)->bool{
        self.ledger.repair_toggled(at,raw,ty,on,previous)
            || self.detached.iter_mut().any(|s| s.repair_toggled(at,raw,ty,on,previous))
    }
}

impl Runtime {
    /// Native discard is a failed production attempt, not delivery or a
    /// newly granted refund. The current Host cash already includes refunds.
    pub fn factory_product_abandoned(&mut self,at:Tick,raw:i64)->bool{
        self.production.record_abandonment(at,raw)
            || self.detached.iter_mut().any(|s| s.factory_product_abandoned(at,raw))
    }
    pub fn production_cancelled(&mut self,at:Tick,product:i64,ty:i64,refund:i64,balance_owed:i64)->bool{
        self.production.record_cancelled(at,product,ty,refund,balance_owed)
            || self.detached.iter_mut().any(|s| s.production_cancelled(at,product,ty,refund,balance_owed))
    }

    /// Settled abandoned-production outcomes (bounded 16). Survives same-house
    /// suspension with the ledger; never implies delivery or extra credit.
    pub fn production_abandoned_outcomes(&self)->&[AbandonedOutcome]{&self.recovered.abandoned}
    pub(super) fn settle_abandoned_production(&mut self, f:&HostSnapshot)->bool {
        let mut settled=false;
        for scope in super::production::SCOPES {
            let Some(fact)=self.production.abandoned_fact(scope,f) else {continue;};
            let (action,sent)=(fact.action,fact.sent);
            if let Some(a)=self.gateway.pending_attempt(scope) {
                if a.action!=action||a.tick!=sent {continue;}
                let (task,revision)=(a.task,a.revision);
                let Some(actor)=self.gateway.pending_actor(scope) else {continue;};
                if !self.gateway.settle_lost_checked(scope,task,revision,actor,&action,f.now) {continue;}
                if actor.session==self.session && self.l2.task(task).is_some_and(|t|
                    t.spec.actor==actor && t.revision==revision && t.state.active()) {
                    self.l2.cancel(task);
                }
            }
            // Queue acknowledgement can have released Gateway earlier than
            // native payment/delivery. The domain ledger is still authoritative.
            let mut retired=self.service.release_abandoned(scope,action,sent,f.now);
            let job=match scope {
                CommandScope::Building=>Some(&mut self.job),
                CommandScope::Defense=>Some(&mut self.defense_job),
                _=>None,
            };
            if let Some(job)=job && job.is_some_and(|j|j.command==action&&j.sent==sent) {
                retired=job.take().map(|j|(j.id,j.source.id));
            }
            if let Some((task,actor))=retired
                &&actor.session==self.session
                &&self.l2.task(task).is_some_and(|t|t.spec.actor==actor
                    &&t.state.active()&&t.resumed_at<=sent) {
                self.l2.cancel(task);
            }
            self.recovered.release_abandoned(scope,action,sent,f.now);
            self.recovered.record_abandoned(AbandonedOutcome{
                at:f.now,scope,action,sent,
                exact:fact.cancelled.is_some(),
                refund:fact.cancelled.map(|c|c.refund),
                balance_owed:fact.cancelled.map(|c|c.balance_owed),
            });
            self.production.release_abandoned(scope);
            settled=true;
        }
        settled
    }

    pub(super) fn settle_production_refusals(&mut self, f: &HostSnapshot) -> bool {
        let mut settled = false;
        for scope in super::production::SCOPES {
            let Some(actor) = self.gateway.pending_actor(scope) else { continue; };
            let Some((task,action,sent,revision)) = self.gateway.pending_attempt(scope)
                .map(|a| (a.task,a.action,a.tick,a.revision)) else { continue; };
            if !self.production.refused(scope,action,sent,f)
                || !self.gateway.settle_refused_checked(scope,task,revision,actor,&action,f.now) { continue; }
            self.production.release_refused(scope,action);
            self.recovered.release_refused(scope,task,action,sent,f.now);
            self.service.release_refused(scope,task,action,sent,f.now);
            let job = match scope {
                CommandScope::Building => Some(&mut self.job),
                CommandScope::Defense => Some(&mut self.defense_job),
                _ => None,
            };
            if let Some(job) = job && job.is_some_and(|j| j.id==task && j.command==action && j.sent==sent && j.source.id==actor) {
                *job = None;
            }
            // Checked settlement verifies the attempt's revision/actor so a
            // reused numeric task id after rearm cannot settle a new task.
            if actor.session==self.session && self.l2.task(task).is_some_and(|t|
                t.spec.actor==actor && t.revision==revision) {
                self.l2.cancel(task);
            }
            settled = true;
        }
        settled
    }

    /// Both active and detached initial deployments use one exact effect
    /// witness. A changed incarnation, queued hint, wrong-site yard or a
    /// partial census can never complete the transaction.
    pub(super) fn observe_initial_deployment(&mut self,f:&HostSnapshot)->bool{
        let Some(p)=self.recovered.initial.as_ref()else{return false;};
        let (raw,actor,from,into,sent,task,action,origins,before)=
            (p.raw,p.actor,p.from,p.into,p.sent,p.task,p.action,p.origins.clone(),p.before.clone());
        let scope=CommandScope::Deployment(raw);
        let Some((revision,owner))=self.gateway.pending_attempt(scope).and_then(|a|
            (a.task==task&&a.action==action&&a.tick==sent)
                .then_some(a.revision).zip(self.gateway.pending_actor(scope)))else{return false;};
        if f.stamp.tick!=f.now||f.own_pages==0||f.now<=sent{return false;}
        if f.own_handles.contains(&raw){
            // Native fallback movement is not a new command. Learn only
            // positive same-house maker positions within the original window.
            if f.now<=sent.saturating_add(900){
                for q in f.aux_production.initial_sites.iter().filter(|q|
                    q.actor==actor&&q.actor.native==raw&&q.from==from&&q.into==into&&q.observed(f)){
                    if let Some(p)=self.recovered.initial.as_mut(){
                        for origin in q.origins.iter().flatten(){
                            if p.origins.len()<16{p.origins.insert(*origin);}
                        }
                    }
                }
            }
            return false;
        }
        let mut new=f.assets.iter().filter(|a|a.role==Role::Yard&&a.ty==into&&a.ready
            &&origins.contains(&a.cell)&&!before.contains(&a.id.native)
            &&f.own_handles.contains(&a.id.native)&&f.own_types.contains(&(a.id,a.ty)));
        let Some(yard)=new.next() else{return false;};
        if new.next().is_some(){return false;}
        let new_id=yard.id.native;
        // Exact Deployed witness: strictly later than this attempt, deployed,
        // and became the unique new Yard observed in the complete census.
        if !self.deployed_fact(raw).is_some_and(|(at,became,deployed)|
            at>sent&&deployed&&became==Some(new_id)){return false;}
        if !self.gateway.effect_checked_observed(scope,task,revision,owner,&action,f.now,f.now){return false;}
        self.recovered.initial=None;
        if self.job.is_some_and(|j|j.id==task&&j.command==action&&j.source.id==actor){
            self.l2.observe(task,Evidence::Satisfied,f.now);
            self.l2.cancel(task);
            self.job=None;
        }
        true
    }
    pub(super) fn observe_detached_deliveries(&mut self,f:&HostSnapshot)->bool{
        let mut observed=false;
        let quotes=&mut self.recovered.quotes;
        let gateway=&mut self.gateway;
        let production=&self.production;
        self.recovered.deliveries.retain(|&scope,d|{
            let Some((revision,owner))=gateway.pending_attempt(scope).and_then(|a|
                (a.task==d.task&&a.action==d.action&&a.tick==d.sent)
                    .then_some(a.revision).zip(gateway.pending_actor(scope)))else{return false;};
            if f.native_line(scope)!=Line::Empty||!production.delivered(scope,d.action,d.ty,&d.before,d.sent,f){return true;}
            if gateway.effect_checked_observed(scope,d.task,revision,owner,&d.action,f.now,f.now){
                if matches!(d.action,Order::Train(..))&&quotes.get(&scope).is_some_and(|q|q.ty==d.ty&&q.sent==d.sent){
                    quotes.remove(&scope);
                }
                observed=true;
                return false;
            }
            true
        });
        observed
    }
    /// The same proof is required for live and retired Place attempts, even
    /// when an old anchor no longer has a lease. No count-only completion.
    pub(super) fn settle_placement(&mut self,scope:CommandScope,f:&HostSnapshot)->bool{
        let Some(p)=self.recovered.placements.get(&scope) else{return false;};
        let (task,action,sent,actor,detached)=(p.task,p.action,p.sent,p.actor,p.detached);
        let before=p.before.clone();
        let Some((revision,owner))=self.gateway.pending_attempt(scope).and_then(|a|
            (a.task==task&&a.action==action&&a.tick==sent)
                .then_some(a.revision).zip(self.gateway.pending_actor(scope)))else{return false;};
        if !f.complete_after(sent)||f.native_line(scope)!=Line::Empty{return false;}
        let (ty,cell)=match action{Order::Place(ty,cell)|Order::PlaceDefense(ty,cell)=>(ty,cell),_=>return false};
        // TicketlessObserved sinks (legacy client seats) never receive a native
        // dispatch receipt. Their exact pending attempt is settled only by
        // independent world evidence: the complete own census shows a unique
        // ready building of the exact type at the exact requested cell after
        // the submitted tick, with the factory line now Empty. The Host Port
        // and native placement may reuse the ready product's limbo entity id
        // (recorded as SiteJob.product_entity) when the building enters the
        // map; that exact entity is accepted even though the limbo handle was
        // already in the pre-submit own census. No ticket/receipt is invented.
        let ticketless = self.gateway.pending_attempt(scope).is_some_and(|a|
            a.task==task && a.action==action && a.tick==sent && a.native_ticket.is_none());
        let product_entity = self.recovered.sites.get(&scope)
            .and_then(|j| j.product_entity).map(|id| id as i64);
        let exact = if f.native_production.is_some() && !ticketless {
            let Some(id) = self.production.delivery_entity(scope,action,sent,f) else { return false; };
            Some(id)
        } else { None };
        let mut new=f.assets.iter().filter(|a|exact.is_none_or(|id|a.id.native==id)&&a.ty==ty&&a.cell==cell&&a.ready
            &&matches!(a.role,super::Role::Building(_)|super::Role::Yard)
            &&f.own_types.contains(&(a.id,a.ty))&&f.own_handles.contains(&a.id.native)
            &&(!before.contains(&a.id.native)
                || (ticketless && product_entity==Some(a.id.native))));
        let Some(placed)=new.next() else{return false;};
        if new.next().is_some(){return false;}
        let new_id=placed.id.native;
        // Exact Deployed witness for ticketed seats. Ticketless seats have no
        // native Deployed/Complete receipt; the exact new-building evidence
        // above plus the real Gateway observation transition is their proof.
        let witnessed = ticketless || self.deployed_fact(new_id).is_some_and(|(at,became,deployed)|
                at>sent&&deployed&&became.is_none_or(|b|b==new_id))
            ||(new_id!=actor.native&&self.deployed_fact(actor.native).is_some_and(|(at,became,deployed)|
                at>sent&&deployed&&became==Some(new_id)));
        if !witnessed{return false;}
        if !self.gateway.effect_checked_observed(scope,task,revision,owner,&action,f.now,f.now){return false;}
        self.recovered.placements.remove(&scope);
        self.recovered.sites.remove(&scope);
        let job=match scope{
            CommandScope::Building=>&mut self.job,
            CommandScope::Defense=>&mut self.defense_job,
            _=>return true,
        };
        if !detached&&job.is_some_and(|j|j.id==task&&j.command==action&&j.sent==sent&&j.source.id==actor){
            self.l2.observe(task,Evidence::Satisfied,f.now);
            self.l2.cancel(task);
            *job=None;
        }
        true
    }
    pub(super) fn observe_detached_placements(&mut self,f:&HostSnapshot)->bool{
        let mut observed=false;
        for scope in [CommandScope::Building,CommandScope::Defense]{
            if self.recovered.placements.get(&scope).is_some_and(|p|p.detached){
                observed|=self.settle_placement(scope,f);
            }
        }
        observed
    }
    /// Read the native typed placement job for one construction strip.
    pub fn site_job(&self,scope:CommandScope)->Option<&SiteJob>{
        self.recovered.sites.get(&scope)
    }
    /// True when no typed placement job exists or its exact cooldown elapsed.
    pub fn site_job_ready(&self,scope:CommandScope,now:Tick)->bool{
        self.recovered.sites.get(&scope).is_none_or(|job|job.ready(now))
    }
    /// Apply one typed placement receipt (admission only, never execution).
    /// A receipt whose cell/tick does not match a current proposal is ignored
    /// and never modifies a newer placement job.
    pub fn observe_site_receipt(&mut self,receipt:&IntentReceipt)->bool{
        let Intent::PlaceBuilding{..}=receipt.intent else{return false;};
        self.recovered.sites.values_mut().any(|job|job.apply_receipt(receipt))
    }
    /// Placement attempt timed out or was refused: keep the paid product and
    /// schedule the next candidate through the native attempt/exit-page cycle.
    pub fn site_timeout(&mut self,scope:CommandScope,now:Tick){
        if let Some(job)=self.recovered.sites.get_mut(&scope){job.advance(now);}
    }
    /// Preflight found no legal cell; record the conservative 150-frame wait.
    pub fn site_no_space(&mut self,scope:CommandScope,now:Tick){
        self.recovered.sites.entry(scope).or_default().no_space(now);
    }
    pub(super) fn capture_unpaid(&mut self) {
        for d in self.service.detached_deliveries() {
            if self.gateway.pending_attempt(d.scope).is_some_and(|a|a.task==d.task&&a.action==d.action&&a.tick==d.sent){
                self.recovered.deliveries.insert(d.scope,d);
            }
        }
        if let Some(j) = self.job
            && let Order::Queue(ty) = j.command
            && !j.paid
        {
            self.recovered.record(CommandScope::Building, ty, j.cost, j.sent);
        }
        if let Some(j) = self.defense_job
            && let Order::QueueDefense(ty) = j.command
            && !j.paid
        {
            self.recovered.record(CommandScope::Defense, ty, j.cost, j.sent);
        }
        for (scope, ty, cost, sent) in self.service.unpaid_quotes() {
            self.recovered.record(scope, ty, cost, sent);
        }
    }

    /// Consume suspension data when retiring a Runtime. Its old task and
    /// identity ledger must not be used again after this move.
    pub fn suspend_production(&mut self) -> SuspendedProduction {
        let origin = GatewayOrigin { session: self.session, grant: self.grant,
            started: self.started, namespace: self.l2.namespace() };
        self.capture_unpaid();
        let expansion=self.expansion.suspend();
        let ability=self.ability.suspend();
        let hospital=self.hospital.suspend();
        let specialist=self.specialist.suspend();
        for p in self.recovered.placements.values_mut(){p.detached=true;}
        if let Some(p)=self.recovered.repair.as_mut(){p.detached=true;}
        if let Some(p)=self.recovered.assets.pending.as_mut(){p.detached=true;}
        for p in self.recovered.poses.values_mut(){p.detached=true;}
        let gateway = self.take_pending_orders();
        let mut task_claims = BTreeMap::new();
        for view in gateway.recovery_attempts().into_iter()
            .chain(gateway.archived_recovery_attempts())
        {
            // Restored/imported active obligations have no L2 TaskSpec (import
            // never revives tasks): merge their recovered_claims metadata with
            // any live L2 TaskSpec claims and prior ledger claims, order-stable
            // and deduplicated so no claim is lost across suspend/restore.
            let mut claims = self.recovered_claims
                .get(&(view.task, view.attempt_id)).cloned().unwrap_or_default();
            if let Some(task) = self.l2.task(view.task) {
                for claim in &task.spec.claims {
                    if !claims.contains(claim) { claims.push(claim.clone()); }
                }
            }
            if let Some(prior) = self.recovered.task_claims_for(view.task) {
                for claim in prior {
                    if !claims.contains(claim) { claims.push(claim.clone()); }
                }
            }
            if !claims.is_empty() { task_claims.insert(view.task, claims); }
        }
        // Mirror the merged metadata into the ledger that moves with this
        // suspension so a later archive/restore keeps both views in sync.
        for (task, claims) in &task_claims {
            self.recovered.absorb_task_claims(*task, claims.clone());
        }
        let mut record=SuspendedProduction {
            origin,
            detached: std::mem::take(&mut self.detached),
            detached_dropped: std::mem::take(&mut self.detached_dropped),
            detached_obligation_loss: std::mem::take(&mut self.detached_obligation_loss),
            expansion,ability,hospital,specialist,
            long_game_coverage:std::mem::take(&mut self.long_game.coverage),
            gateway,
            ledger: std::mem::take(&mut self.recovered),
            production: std::mem::take(&mut self.production),
            task_claims,
        };
        // The active ledger is visited before nested history; any fact
        // already present there is removed from nested archives so a later
        // restore cannot count the same 1069 event twice.
        let mut seen=BTreeSet::new();
        record.retain_grinder_refunds_unseen(&mut seen);
        record
    }

    /// Restore only into a fresh Runtime (no current tick/attempts/tasks)
    /// whose session+grant authority context matches the suspended snapshot.
    /// Any older/foreign context goes to the detached archive: its pending,
    /// quotes and recovered ledger never enter current l2/budget/pending
    /// decisions, while exact late receipts may still settle only that
    /// detached record. Active restoration reserves old TaskIds so new tasks
    /// cannot alias a restored pending attempt.
    pub fn restore_production(&mut self, mut suspended: SuspendedProduction) {
        // Defense in depth for archives created before the recursive
        // dedupe fix: active ledger kept once, nested duplicates stripped
        // before flattening into this Runtime's detached list.
        let mut seen=BTreeSet::new();
        suspended.retain_grinder_refunds_unseen(&mut seen);
        let nested = std::mem::take(&mut suspended.detached);
        let nested_dropped = std::mem::take(&mut suspended.detached_dropped);
        let nested_obligation_loss = std::mem::take(&mut suspended.detached_obligation_loss);
        let origin = suspended.origin;
        let origin_ok = origin.session == self.session && origin.grant == self.grant
            && origin.started <= self.started
            && suspended.gateway.origin() == Some(origin);
        let fresh = self.last.is_none() && !self.gateway.has_attempts()
            && self.l2.task_ids().is_empty()
            && self.recovered_claims.is_empty()
            && !self.recovered.has_task_claims();
        let compatible = fresh && origin_ok && suspended.gateway.pending_compatible(
            self.session, self.grant, |task, _actor, _revision|
                self.l2.task(task).is_none());
        // Historical detached records from earlier generations always travel
        // forward and are never silently discarded by a new suspension.
        self.detached_dropped = self.detached_dropped.saturating_add(nested_dropped);
        self.detached_obligation_loss = self.detached_obligation_loss.saturating_add(nested_obligation_loss);
        for record in nested { self.archive_detached(record); }
        if !compatible {
            self.archive_detached(suspended);
            return;
        }
        let task_claims = std::mem::take(&mut suspended.task_claims);
        self.production = suspended.production;
        self.expansion.restore(suspended.expansion);
        self.ability.restore(suspended.ability);
        self.hospital.restore(suspended.hospital);
        self.specialist.restore(suspended.specialist);
        self.long_game.coverage=suspended.long_game_coverage;
        self.restore_pending_orders_with_claims(suspended.gateway, task_claims);
        self.recovered = suspended.ledger;
        self.recovered.mark_grinder_refunds_restored();
    }
}


#[cfg(test)]
mod round13_tests {
    use super::*;
    use crate::core::{Authority, CommandSink, Fact, NativeDispatchReceipt,
        NativeDispatchState, NativeTicket, Proposal, Resource, Submit, TaskSpec,
        snapshot::SnapshotStamp};
    use crate::ra2::runtime::{production::{Facts,FactoryFact}, reinforce::Product};

    struct Sink(NativeTicket);
    impl CommandSink<Order> for Sink {
        fn submit(&mut self,_:ActorId,_:&Order)->bool { panic!("ticket required") }
        fn submit_with_ticket(&mut self,_:ActorId,_:&Order)->(bool,Option<NativeTicket>) {
            (true,Some(self.0))
        }
    }

    #[test]
    fn round13_old_production_refusal_never_cancels_reused_task_id() {
        let old=ActorId{session:1,native:11,incarnation:1};
        let fresh=ActorId{session:2,native:22,incarnation:1};
        let scope=CommandScope::Vehicle;
        let order=Order::Train(42,Product::Armor);
        let ticket=NativeTicket{owner:100,key:10_u64<<32};
        let auth=|actor,epoch| Authority{epoch,allowed:[(actor,Domain::Production)].into()};
        let spec=|actor| TaskSpec{actor,domain:Domain::Production,goal:order,
            claims:vec![],deadline:400,no_progress_limit:200};
        let frame=|now:Tick,actor:ActorId,epoch:u64| HostSnapshot{
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:vec![actor.native],own_types:vec![(actor,1)],own_pages:1,
            autonomous:true,now,auth:auth(actor,epoch),cash:5000,power:Some(100),
            native_production:Some(Facts([FactoryFact::Empty;6])),
            native_land:Some((Line::Empty,Line::Empty)),auxiliary:Default::default(),
            defense:Default::default(),aux_production:Default::default(),assets:vec![],
            offers:vec![],line:Line::Empty,site:None,front:None,district:None,
        };
        let mut r=Runtime::new(1,1,1);
        let task=r.l2.assign(spec(old),&auth(old,1),1).unwrap();
        assert_eq!(r.gateway.submit_guarded(scope,&r.l2,&auth(old,1),1,
            Proposal{task,revision:1,actor:old,domain:Domain::Production,action:order},
            &mut Sink(ticket)),Submit::Submitted);
        r.production.submitted(scope,order,Some(ticket),&frame(1,old,1));
        r.recovered.record(scope,42,900,1);
        let mut suspended=r.suspend_production();
        assert!(suspended.dispatch_receipt(NativeDispatchReceipt{ticket,tick:2,
            state:NativeDispatchState::ReceiverResults,requested:1,applied:0,
            refused:1,product_entity:None}));
        let mut n=Runtime::new(3,2,2);
        n.restore_production(suspended);
        // Session/grant changed: old refusal/production/debt live only in the
        // detached archive; current pending/l2/budget start clean.
        assert_eq!(n.detached_len(),1);
        assert_eq!(n.committed(),0);
        assert!(!n.gateway.pending(scope));
        assert!(n.detached_pending(scope));
        assert_eq!(n.detached_attempt_state(old),Some(AttemptState::NativeDispatchRefused));
        assert_eq!(n.detached_reserved(),900);
        assert!(n.detached_history_len()>=1);
        let new_task=n.l2.assign(spec(fresh),&auth(fresh,2),3).unwrap();
        assert_ne!(new_task,task,"new session must not reuse old pending TaskId");
        assert!(n.l2.task(task).is_none());
        // Current frames cannot settle the old detached refusal or release its
        // archived debt; the fresh task remains active with its own lease.
        assert!(!n.settle_production_refusals(&frame(4,fresh,2)));
        assert!(!n.gateway.pending(scope));
        assert_eq!(n.recovered.reserved(None),0);
        assert_eq!(n.detached_reserved(),900);
        assert!(n.detached_pending(scope));
        assert!(n.l2.task(new_task).unwrap().state.active());
        assert_eq!(n.l2.holder(&Resource::Actor(fresh)),Some(new_task));
        assert!(!n.settle_production_refusals(&frame(5,fresh,2)));
        assert_eq!(n.detached_attempt_state(old),Some(AttemptState::NativeDispatchRefused));
        assert_eq!(n.detached_reserved(),900);
        assert!(n.l2.task(new_task).unwrap().state.active());
    }
}


#[cfg(test)]
mod abandonment_tests {
    use super::*;
    use crate::core::{Authority, CommandSink, Fact, NativeDispatchReceipt,
        NativeDispatchState, NativeTicket, Proposal, Resource, Submit, TaskSpec,
        snapshot::SnapshotStamp};
    use crate::ra2::runtime::{production::{Facts,FactoryFact,ProductFact}, reinforce::Product};

    struct Sink(NativeTicket);
    impl CommandSink<Order> for Sink {
        fn submit(&mut self,_:ActorId,_:&Order)->bool { panic!("ticket required") }
        fn submit_with_ticket(&mut self,_:ActorId,_:&Order)->(bool,Option<NativeTicket>) {
            (true,Some(self.0))
        }
    }

    fn check_abandonment(acknowledged:bool, detached:bool, early:bool) {
        let old=ActorId{session:1,native:11,incarnation:1};
        let fresh=ActorId{session:2,native:22,incarnation:1};
        let scope=CommandScope::Vehicle;
        let order=Order::Train(42,Product::Armor);
        let ticket=NativeTicket{owner:100,key:1_u64<<32};
        let auth=|actor,epoch| Authority{epoch,allowed:[(actor,Domain::Production)].into()};
        let spec=|actor| TaskSpec{actor,domain:Domain::Production,goal:order,
            claims:vec![],deadline:400,no_progress_limit:200};
        let frame=|now:Tick,actor:ActorId,epoch:u64,fact:FactoryFact| {
            let mut facts=Facts([FactoryFact::Empty;6]);
            facts.0[2]=fact;
            HostSnapshot{
                stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
                own_handles:vec![actor.native],own_types:vec![(actor,1)],own_pages:1,
                autonomous:true,now,auth:auth(actor,epoch),cash:5000,power:Some(100),
                native_production:Some(facts),native_land:Some((facts.line(scope),Line::Empty)),
                auxiliary:Default::default(),defense:Default::default(),
                aux_production:Default::default(),assets:vec![],
                offers:vec![],line:Line::Empty,site:None,front:None,district:None,
            }
        };
        let mut r=Runtime::new(1,1,1);
        let task=r.l2.assign(spec(old),&auth(old,1),1).unwrap();
        assert_eq!(r.gateway.submit_guarded(scope,&r.l2,&auth(old,1),1,
            Proposal{task,revision:1,actor:old,domain:Domain::Production,action:order},
            &mut Sink(ticket)),Submit::Submitted);
        r.production.submitted(scope,order,Some(ticket),&frame(1,old,1,FactoryFact::Empty));
        r.recovered.record(scope,42,900,1);
        let receipt=NativeDispatchReceipt{ticket,tick:2,
            state:NativeDispatchState::ReceiverResults,requested:1,applied:1,
            refused:0,product_entity:Some(999)};
        if !early { assert!(r.dispatch_receipt(receipt)); }
        if acknowledged {
            assert!(r.gateway.effect_checked(scope,task,1,old,&order,3));
            r.l2.cancel(task);
        }
        if early {
            assert!(r.factory_product_abandoned(3,998)); // candidate, not proof
            assert!(r.factory_product_abandoned(3,999));
        } else {
            assert!(!r.factory_product_abandoned(3,998));
        }
        assert!(!r.settle_abandoned_production(&frame(3,old,1,FactoryFact::Empty)));
        if detached {
            let mut suspended=r.suspend_production();
            if early {
                assert!(suspended.dispatch_receipt(receipt));
            } else {
                assert!(suspended.factory_product_abandoned(4,999));
            }
            let mut n=Runtime::new(4,2,2);
            n.restore_production(suspended);
            // Cross-session/grant: old production/debt/outcome are detached.
            let expected_state=if acknowledged {
                AttemptState::EffectObserved
            } else {
                AttemptState::NativeAcceptedHint
            };
            let expected_pending=!acknowledged;
            assert_eq!(n.detached_len(),1);
            assert_eq!(n.committed(),0);
            assert!(!n.gateway.pending(scope));
            assert_eq!(n.detached_pending(scope),expected_pending);
            assert_eq!(n.detached_attempt_state(old),Some(expected_state));
            assert_eq!(n.detached_reserved(),900);
            assert!(n.detached_history_len()>=1);
            let new=n.l2.assign(spec(fresh),&auth(fresh,2),4).unwrap();
            assert_ne!(new,task);
            assert!(n.l2.task(task).is_none());
            assert!(n.l2.task(new).unwrap().state.active());
            assert_eq!(n.l2.holder(&Resource::Actor(fresh)),Some(new));
            assert!(!n.settle_abandoned_production(&frame(3,fresh,2,FactoryFact::Empty)));
            assert!(!n.settle_abandoned_production(&frame(5,fresh,2,FactoryFact::Unknown)));
            let replacement=FactoryFact::Product(ProductFact{entity:1000,ty:42,generation:4,
                remaining:100,ready:false});
            assert!(!n.settle_abandoned_production(&frame(5,fresh,2,replacement)));
            let mut partial=frame(5,fresh,2,FactoryFact::Empty);
            partial.own_pages=0;
            assert!(!n.settle_abandoned_production(&partial));
            assert_eq!(n.recovered.reserved(None),0);
            assert_eq!(n.detached_reserved(),900);
            assert!(!n.settle_abandoned_production(&frame(6,fresh,2,FactoryFact::Empty)));
            assert_eq!(n.detached_reserved(),900);
            assert_eq!(n.detached_attempt_state(old),Some(expected_state));
            assert_eq!(n.detached_pending(scope),expected_pending);
            assert!(n.l2.task(new).unwrap().state.active());
            assert_eq!(n.l2.holder(&Resource::Actor(fresh)),Some(new));
            return;
        }
        assert!(r.factory_product_abandoned(4,999));
        let (actor,epoch)=(old,1);
        assert!(!r.settle_abandoned_production(&frame(3,actor,epoch,FactoryFact::Empty)));
        assert!(!r.settle_abandoned_production(&frame(5,actor,epoch,FactoryFact::Unknown)));
        let replacement=FactoryFact::Product(ProductFact{entity:1000,ty:42,generation:4,
            remaining:100,ready:false});
        assert!(!r.settle_abandoned_production(&frame(5,actor,epoch,replacement)));
        let mut partial=frame(5,actor,epoch,FactoryFact::Empty);
        partial.own_pages=0;
        assert!(!r.settle_abandoned_production(&partial));
        assert_eq!(r.recovered.reserved(None),900);
        assert!(r.settle_abandoned_production(&frame(6,actor,epoch,FactoryFact::Empty)));
        assert_eq!(r.recovered.reserved(None),0);
        assert!(!r.gateway.pending(scope));
        assert!(!r.settle_abandoned_production(&frame(7,actor,epoch,FactoryFact::Empty)));
    }

    #[test]
    fn abandoned_product_retires_pending_attempt_only_with_current_empty_lane() {
        check_abandonment(false,false,false);
    }

    #[test]
    fn abandoned_product_retires_acknowledged_debt_after_rearm_without_cancelling_new_task() {
        check_abandonment(true,true,false);
    }

    #[test]
    fn abandoned_product_retires_pending_debt_after_rearm_without_cancelling_new_task() {
        check_abandonment(false,true,false);
    }

    #[test]
    fn round19_early_discard_survives_suspension_and_exact_dispatch() {
        check_abandonment(false,true,true);
    }
    fn scope_idx(scope:CommandScope)->usize{
        match scope{CommandScope::Building=>0,CommandScope::Defense=>1,
            CommandScope::Vehicle=>2,CommandScope::Infantry=>3,
            CommandScope::Naval=>4,CommandScope::Aircraft=>5,_=>0}
    }
    fn scope_order(scope:CommandScope,ty:i64)->Order{
        match scope{
            CommandScope::Building=>Order::Queue(ty),
            CommandScope::Defense=>Order::QueueDefense(ty),
            CommandScope::Vehicle=>Order::Train(ty,Product::Armor),
            CommandScope::Infantry=>Order::Train(ty,Product::Infantry),
            CommandScope::Naval=>Order::Train(ty,Product::Naval),
            CommandScope::Aircraft=>Order::Train(ty,Product::Aircraft),
            _=>panic!("production scope required"),
        }
    }
    fn scope_frame(now:Tick,actor:ActorId,epoch:u64,scope:CommandScope,
        fact:FactoryFact,cash:i64)->HostSnapshot{
        let mut facts=Facts([FactoryFact::Empty;6]);
        facts.0[scope_idx(scope)]=fact;
        let line=facts.line(scope);
        HostSnapshot{
            native_production:Some(facts),
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:vec![actor.native],own_types:vec![(actor,1)],own_pages:1,
            autonomous:true,now,auth:Authority{epoch,allowed:[(actor,Domain::Production)].into()},
            cash,power:Some(100),
            native_land:Some((if scope==CommandScope::Vehicle{line}else{Line::Empty},
                if scope==CommandScope::Infantry{line}else{Line::Empty})),
            auxiliary:crate::ra2::runtime::AuxiliaryLines{
                defense:if scope==CommandScope::Defense{line}else{Line::Empty},
                naval:if scope==CommandScope::Naval{line}else{Line::Empty},
                aircraft:if scope==CommandScope::Aircraft{line}else{Line::Empty}},
            defense:Default::default(),aux_production:Default::default(),assets:vec![],
            offers:vec![],line:if scope==CommandScope::Building{line}else{Line::Empty},
            site:None,front:None,district:None,
        }
    }
    fn submit_scope(r:&mut Runtime,actor:ActorId,scope:CommandScope,ty:i64,
        ticket:NativeTicket)->(TaskId,Order){
        let order=scope_order(scope,ty);
        let auth=Authority{epoch:1,allowed:[(actor,Domain::Production)].into()};
        let task=r.l2.assign(TaskSpec{actor,domain:Domain::Production,goal:order,claims:vec![],
            deadline:400,no_progress_limit:200},&auth,1).unwrap();
        assert_eq!(r.gateway.submit_guarded(scope,&r.l2,&auth,1,
            Proposal{task,revision:1,actor,domain:Domain::Production,action:order},
            &mut Sink(ticket)),Submit::Submitted);
        r.production.submitted(scope,order,Some(ticket),
            &scope_frame(1,actor,1,scope,FactoryFact::Empty,5000));
        r.recovered.record(scope,ty,900,1);
        (task,order)
    }
    fn applied_receipt(ticket:NativeTicket,tick:Tick)->NativeDispatchReceipt{
        NativeDispatchReceipt{ticket,tick,state:NativeDispatchState::ReceiverResults,
            requested:1,applied:1,refused:0,product_entity:Some(999)}
    }

    #[test]
    fn exact_cancelled_fact_settles_all_production_scopes_once_and_releases_budget() {
        let cases=[(CommandScope::Building,80i64),(CommandScope::Defense,81),
            (CommandScope::Vehicle,42),(CommandScope::Infantry,43),
            (CommandScope::Naval,44),(CommandScope::Aircraft,45)];
        for (idx,(scope,ty)) in cases.into_iter().enumerate(){
            let actor=ActorId{session:1,native:11,incarnation:1};
            let ticket=NativeTicket{owner:100,key:(idx as u64+1)<<32};
            let mut r=Runtime::new(1,1,1);
            let (task,order)=submit_scope(&mut r,actor,scope,ty,ticket);
            assert_eq!(r.recovered.reserved(None),900);
            assert!(r.dispatch_receipt(applied_receipt(ticket,2)));
            let no_event=scope_frame(3,actor,1,scope,FactoryFact::Empty,9000);
            assert!(!r.settle_abandoned_production(&no_event),
                "empty lane + balance change without event never forges refund");
            assert!(r.production_abandoned_outcomes().is_empty());
            // Exact own ProductionCancelled fact, same product serial/type.
            assert!(r.production_cancelled(3,999,ty,250,120));
            assert!(!r.production_cancelled(3,999,ty,250,120),
                "stale duplicate fact rejected");
            let partial=scope_frame(4,actor,1,scope,FactoryFact::Unknown,5000);
            assert!(!r.settle_abandoned_production(&partial),
                "unknown strip never settles");
            let mut incomplete=scope_frame(4,actor,1,scope,FactoryFact::Empty,5000);
            incomplete.own_pages=0;
            assert!(!r.settle_abandoned_production(&incomplete),
                "incomplete census never settles");
            let still_held=scope_frame(4,actor,1,scope,
                FactoryFact::Product(ProductFact{entity:1000,ty,generation:1,remaining:50,ready:false}),5000);
            assert!(!r.settle_abandoned_production(&still_held));
            let clean=scope_frame(4,actor,1,scope,FactoryFact::Empty,5000);
            assert!(r.settle_abandoned_production(&clean));
            let outcomes=r.production_abandoned_outcomes();
            assert_eq!(outcomes.len(),1);
            let o=outcomes[0];
            assert_eq!((o.at,o.scope,o.action,o.sent,o.exact,o.refund,o.balance_owed),
                (4,scope,order,1,true,Some(250),Some(120)));
            assert_eq!(r.recovered.reserved(None),0);
            assert_eq!(r.committed_for(&clean),0);
            assert!(!r.gateway.pending(scope));
            assert!(!r.l2.task(task).is_some_and(|t|t.state.active()));
            let next=scope_frame(5,actor,1,scope,FactoryFact::Empty,5000);
            assert!(r.production.permits(scope,order,&next));
            assert!(!r.spending_quarantined(&next));
            assert!(!r.settle_abandoned_production(&scope_frame(5,actor,1,scope,FactoryFact::Empty,5000)));
            assert_eq!(r.production_abandoned_outcomes().len(),1,"settled once");
            // Retry after refund: same order can be submitted again cleanly.
            let auth=Authority{epoch:1,allowed:[(actor,Domain::Production)].into()};
            let task2=r.l2.assign(TaskSpec{actor,domain:Domain::Production,goal:order,claims:vec![],
                deadline:500,no_progress_limit:200},&auth,5).unwrap();
            assert_ne!(task2,task);
            let ticket2=NativeTicket{owner:100,key:(idx as u64+10)<<32};
            assert_eq!(r.gateway.submit_guarded(scope,&r.l2,&auth,5,
                Proposal{task:task2,revision:1,actor,domain:Domain::Production,action:order},
                &mut Sink(ticket2)),Submit::Submitted);
        }
    }

    #[test]
    fn exact_cancellation_staged_before_dispatch_binds_later_and_wrong_type_never_binds() {
        let actor=ActorId{session:1,native:11,incarnation:1};
        let scope=CommandScope::Vehicle;
        let ticket=NativeTicket{owner:100,key:1_u64<<32};
        let mut r=Runtime::new(1,1,1);
        let (_,order)=submit_scope(&mut r,actor,scope,42,ticket);
        // Event callback arrives before the dispatch receipt callback, same
        // event tick as the receipt; serial not yet bound by receipt.
        assert!(r.production_cancelled(13,999,42,300,20));
        let early=scope_frame(14,actor,1,scope,FactoryFact::Empty,9000);
        assert!(!r.settle_abandoned_production(&early));
        assert!(r.dispatch_receipt(applied_receipt(ticket,13)));
        let clean=scope_frame(15,actor,1,scope,FactoryFact::Empty,9000);
        assert!(r.settle_abandoned_production(&clean));
        let o=r.production_abandoned_outcomes();
        assert_eq!(o.len(),1);
        assert_eq!((o[0].exact,o[0].refund,o[0].balance_owed),(true,Some(300),Some(20)));
        // Wrong product type before dispatch must not bind.
        let mut w=Runtime::new(1,1,1);
        let t2=NativeTicket{owner:100,key:2_u64<<32};
        let (_,order2)=submit_scope(&mut w,actor,scope,42,t2);
        assert!(w.production_cancelled(13,999,43,300,0));
        assert!(w.dispatch_receipt(applied_receipt(t2,13)));
        assert!(!w.settle_abandoned_production(&scope_frame(14,actor,1,scope,FactoryFact::Empty,9000)));
        assert!(w.production_abandoned_outcomes().is_empty());
        // Later exact correct-type fact binds once and settles.
        assert!(w.production_cancelled(15,999,42,300,0));
        assert!(w.settle_abandoned_production(&scope_frame(16,actor,1,scope,FactoryFact::Empty,9000)));
        assert_eq!(w.production_abandoned_outcomes().len(),1);
        let _=order2;
    }

    #[test]
    fn refused_collection_exact_cancellation_settles_and_legacy_plus_exact_counts_once() {
        let actor=ActorId{session:1,native:11,incarnation:1};
        let scope=CommandScope::Building;
        let order=Order::Place(80,crate::ra2::CellKey(100));
        let ticket=NativeTicket{owner:100,key:7_u64<<32};
        let mut r=Runtime::new(1,1,1);
        let auth=Authority{epoch:1,allowed:[(actor,Domain::Production)].into()};
        let ready=FactoryFact::Product(ProductFact{entity:999,ty:80,generation:1,remaining:0,ready:true});
        let task=r.l2.assign(TaskSpec{actor,domain:Domain::Production,goal:order,claims:vec![],
            deadline:400,no_progress_limit:200},&auth,1).unwrap();
        assert_eq!(r.gateway.submit_guarded(scope,&r.l2,&auth,1,
            Proposal{task,revision:1,actor,domain:Domain::Production,action:order},
            &mut Sink(ticket)),Submit::Submitted);
        let held=scope_frame(1,actor,1,scope,ready,5000);
        r.production.submitted(scope,order,Some(ticket),&held);
        r.recovered.record(scope,80,900,1);
        // Exact fact arrives before the refused dispatch receipt (same tick).
        assert!(r.production_cancelled(13,999,80,150,0));
        assert!(r.dispatch_receipt(NativeDispatchReceipt{ticket,tick:13,
            state:NativeDispatchState::ReceiverResults,requested:1,applied:0,refused:1,
            product_entity:None}));
        let clean=scope_frame(14,actor,1,scope,FactoryFact::Empty,5000);
        assert!(r.settle_abandoned_production(&clean));
        let o=r.production_abandoned_outcomes();
        assert_eq!(o.len(),1);
        assert_eq!((o[0].exact,o[0].refund,o[0].action),(true,Some(150),order));
        // Legacy FACTORY_PRODUCT_ABANDONED + exact fact on same attempt: one
        // settle, exact refund attached once (never double-credited).
        let scope=CommandScope::Vehicle;
        let ticket=NativeTicket{owner:100,key:8_u64<<32};
        let mut r=Runtime::new(1,1,1);
        let (_,order)=submit_scope(&mut r,actor,scope,42,ticket);
        assert!(r.dispatch_receipt(applied_receipt(ticket,2)));
        assert!(r.factory_product_abandoned(3,999));
        assert!(r.production_cancelled(4,999,42,220,10));
        let clean=scope_frame(5,actor,1,scope,FactoryFact::Empty,9000);
        assert!(r.settle_abandoned_production(&clean));
        assert!(!r.settle_abandoned_production(&scope_frame(6,actor,1,scope,FactoryFact::Empty,9000)));
        let o=r.production_abandoned_outcomes();
        assert_eq!(o.len(),1);
        assert_eq!((o[0].exact,o[0].refund,o[0].balance_owed,o[0].action),
            (true,Some(220),Some(10),order));
        assert_eq!(r.recovered.reserved(None),0);
    }

    #[test]
    fn legacy_abandonment_without_cancel_never_infers_refund_from_balance_change() {
        let actor=ActorId{session:1,native:11,incarnation:1};
        let scope=CommandScope::Vehicle;
        let ticket=NativeTicket{owner:100,key:9_u64<<32};
        let mut r=Runtime::new(1,1,1);
        let (_,order)=submit_scope(&mut r,actor,scope,42,ticket);
        assert!(r.dispatch_receipt(applied_receipt(ticket,2)));
        // No event yet, wallet jumps from 5000 to 9000: no inferred refund.
        let rich=scope_frame(4,actor,1,scope,FactoryFact::Empty,9000);
        assert!(!r.settle_abandoned_production(&rich));
        assert!(r.production_abandoned_outcomes().is_empty());
        assert_eq!(r.recovered.reserved(None),900);
        // Legacy discard event only: settled once, refund fields remain None.
        assert!(r.factory_product_abandoned(5,999));
        let clean=scope_frame(6,actor,1,scope,FactoryFact::Empty,9000);
        assert!(r.settle_abandoned_production(&clean));
        let o=r.production_abandoned_outcomes();
        assert_eq!(o.len(),1);
        assert_eq!((o[0].exact,o[0].refund,o[0].balance_owed,o[0].action,o[0].sent),
            (false,None,None,order,1));
        assert_eq!(r.recovered.reserved(None),0);
        assert_eq!(r.committed_for(&clean),0);
        // Outcome history travels with same-house suspension.
        let s=r.suspend_production();
        assert_eq!(s.abandoned_outcomes().len(),1);
    }
}

#[cfg(test)]
mod deployed_fact_settlement_tests {
    use super::*;
    use crate::core::{Authority, CommandSink, Fact, NativeTicket, Proposal, Submit, TaskSpec, snapshot::SnapshotStamp};
    use crate::ra2::{l0::plan_policy::BuildPlanItem as Item, runtime::{Asset, AuxiliaryLines}};
    struct Sink(NativeTicket);
    impl CommandSink<Order> for Sink {
        fn submit(&mut self,_:ActorId,_:&Order)->bool{panic!("ticket required")}
        fn submit_with_ticket(&mut self,_:ActorId,_:&Order)->(bool,Option<NativeTicket>){ (true,Some(self.0)) }
    }
    fn snapshot(now:Tick,auth:Authority,raw:i64,ty:i64,cell:CellKey)->HostSnapshot{
        let id=ActorId{session:1,native:raw,incarnation:1};
        let asset=Asset{id,ty,role:Role::Building(Item::Barracks),cell,ready:true,radar:false};
        HostSnapshot{
            native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:vec![raw],own_types:vec![(id,ty)],
            auxiliary:AuxiliaryLines{defense:Line::Empty,naval:Line::Empty,aircraft:Line::Empty},
            native_land:Some((Line::Empty,Line::Empty)),defense:Default::default(),
            aux_production:Default::default(),own_pages:1,autonomous:true,power:Some(100),
            now,auth,assets:vec![asset],offers:vec![],cash:5000,line:Line::Empty,site:None,front:None,district:None,
        }
    }
    #[test]
    fn placement_requires_deployed_fact_after_sent_and_never_uses_old_tick() {
        let yard=ActorId{session:1,native:706,incarnation:1};
        let placed=ActorId{session:1,native:901,incarnation:1};
        let mut auth=Authority{epoch:1,..Default::default()};
        auth.allowed.insert((yard,Domain::Production));
        let scope=CommandScope::Building;
        let ticket=NativeTicket{owner:100,key:77_u64<<32};
        let action=Order::Place(36,CellKey::at(40,40));
        let mut r=Runtime::new(10,1,1);
        let task=r.l2.assign(TaskSpec{actor:yard,domain:Domain::Production,goal:action,
            claims:vec![],deadline:400,no_progress_limit:200},&auth,10).unwrap();
        assert_eq!(r.gateway.submit_guarded(scope,&r.l2,&auth,10,
            Proposal{task,revision:1,actor:yard,domain:Domain::Production,action},
            &mut Sink(ticket)),Submit::Submitted);
        r.recovered.placed(scope,yard,task,action,&snapshot(10,auth.clone(),706,80,CellKey::at(20,20)));
        // Census shows the new building, but no Deployed fact yet: no settlement.
        let f=snapshot(20,auth.clone(),901,36,CellKey::at(40,40));
        assert!(!r.settle_placement(scope,&f));
        assert!(r.gateway.pending(scope));
        // A Deployed fact at/before the attempt tick cannot revive it.
        assert!(r.object_deployed(10,901,None,true));
        assert!(!r.settle_placement(scope,&f));
        assert!(r.gateway.pending(scope));
        // A later deployed=true fact for the placed building confirms exactly.
        let mut r2=Runtime::new(10,1,1);
        let task2=r2.l2.assign(TaskSpec{actor:yard,domain:Domain::Production,goal:action,
            claims:vec![],deadline:400,no_progress_limit:200},&auth,10).unwrap();
        assert_eq!(r2.gateway.submit_guarded(scope,&r2.l2,&auth,10,
            Proposal{task:task2,revision:1,actor:yard,domain:Domain::Production,action},
            &mut Sink(ticket)),Submit::Submitted);
        r2.recovered.placed(scope,yard,task2,action,&snapshot(10,auth.clone(),706,80,CellKey::at(20,20)));
        assert!(r2.object_deployed(15,901,None,true));
        // The attempt was submitted with a receiver ticket; the exact
        // fully-applied dispatch receipt is required in addition to the
        // independent Deployed fact.
        assert!(r2.gateway.dispatch_receipt(crate::core::NativeDispatchReceipt{
            ticket,tick:11,state:crate::core::NativeDispatchState::ReceiverResults,
            requested:1,applied:1,refused:0,product_entity:None}).is_some());
        assert!(r2.settle_placement(scope,&f));
        assert!(!r2.gateway.pending(scope));
        // Not-deployed flag cannot confirm even with a later tick.
        let mut r3=Runtime::new(10,1,1);
        let task3=r3.l2.assign(TaskSpec{actor:yard,domain:Domain::Production,goal:action,
            claims:vec![],deadline:400,no_progress_limit:200},&auth,10).unwrap();
        assert_eq!(r3.gateway.submit_guarded(scope,&r3.l2,&auth,10,
            Proposal{task:task3,revision:1,actor:yard,domain:Domain::Production,action},
            &mut Sink(ticket)),Submit::Submitted);
        r3.recovered.placed(scope,yard,task3,action,&snapshot(10,auth.clone(),706,80,CellKey::at(20,20)));
        assert!(r3.object_deployed(15,901,None,false));
        assert!(!r3.settle_placement(scope,&f));
    }
}

#[cfg(test)]
mod obligation_loss_carry_tests {
    use super::*;
    #[test]
    fn detached_obligation_loss_survives_suspend_and_restore() {
        let mut r = Runtime::new(1, 7, 11);
        r.detached_obligation_loss = 3;
        let suspended = r.suspend_production();
        let mut fresh = Runtime::new(2, 7, 11);
        fresh.restore_production(suspended);
        assert_eq!(fresh.detached_obligation_loss(), 3);
    }
}

#[cfg(test)]
mod site_receipt_integration_tests {
    use super::*;
    use crate::core::{Authority, Fact, snapshot::SnapshotStamp};
    use crate::ra2::l0::policy::site_receipt_policy::{
        AdmissionDelay, AdmissionStatus, Intent, IntentReceipt, SitePhase,
    };
    #[test]
    fn placement_submission_tracks_typed_site_job_and_receipts() {
        let actor=ActorId{session:1,native:706,incarnation:1};
        let mut auth=Authority{epoch:1,..Default::default()};
        auth.allowed.insert((actor,Domain::Production));
        let cell=CellKey::at(40,40);
        let action=Order::Place(36,cell);
        let f=HostSnapshot{
            native_production:None,
            stamp:SnapshotStamp{tick:10,revision:1,host_generation:Fact::Unknown},
            own_handles:vec![actor.native],own_types:vec![(actor,80)],
            auxiliary:Default::default(),native_land:Some((Line::Empty,Line::Empty)),
            defense:Default::default(),aux_production:Default::default(),
            own_pages:1,autonomous:true,power:Some(100),now:10,auth,
            assets:vec![],offers:vec![],cash:5000,line:Line::Empty,site:None,
            front:None,district:None,
        };
        let mut r=Runtime::new(10,1,1);
        r.recovered.placed(CommandScope::Building,actor,TaskId(1),action,&f);
        let pair=(((cell.0>>16)&0xffff) as u16,(cell.0&0xffff) as u16);
        assert_eq!(r.site_job(CommandScope::Building).unwrap().phase,
            SitePhase::PlacementProposed{cell:pair,tick:10});
        let receipt=IntentReceipt{tick:10,
            intent:Intent::PlaceBuilding{type_id:36,cell:pair},
            status:AdmissionStatus::Queued};
        assert!(r.observe_site_receipt(&receipt));
        assert_eq!(r.site_job(CommandScope::Building).unwrap().phase,
            SitePhase::AwaitingPlacement{cell:pair});
        // A late non-queued receipt cannot erase an established admission.
        let late=IntentReceipt{tick:10,
            intent:Intent::PlaceBuilding{type_id:36,cell:pair},
            status:AdmissionStatus::Deferred(AdmissionDelay::Cooldown)};
        assert!(!r.observe_site_receipt(&late));
        assert_eq!(r.site_job(CommandScope::Building).unwrap().phase,
            SitePhase::AwaitingPlacement{cell:pair});
        r.site_timeout(CommandScope::Building,20);
        let job=r.site_job(CommandScope::Building).unwrap();
        assert_eq!((job.attempt,job.phase,job.ready(20)),(1,SitePhase::Search,true));
        r.site_no_space(CommandScope::Building,20);
        let job=r.site_job(CommandScope::Building).unwrap();
        assert_eq!(job.phase,SitePhase::WaitingForSpace);
        assert!(!job.ready(169));
        assert!(job.ready(170));
    }
    #[test]
    fn no_space_creates_typed_job_and_gates_retry(){
        let mut r=Runtime::new(10,1,1);
        r.site_no_space(CommandScope::Defense,20);
        let job=r.site_job(CommandScope::Defense).unwrap();
        assert_eq!(job.phase,SitePhase::WaitingForSpace);
        assert_eq!(job.retry_at,170);
        assert!(!r.site_job_ready(CommandScope::Defense,169));
        assert!(r.site_job_ready(CommandScope::Defense,170));
    }
    #[test]
    fn no_space_rejects_late_admission_and_requires_fresh_proposal(){
        let mut r=Runtime::new(10,1,1);
        let scope=CommandScope::Defense;
        r.site_no_space(scope,20);
        let cell=(10,12);
        let late=IntentReceipt{tick:20,
            intent:Intent::PlaceBuilding{type_id:90,cell},
            status:AdmissionStatus::Queued};
        assert!(!r.observe_site_receipt(&late));
        let job=r.site_job(scope).unwrap();
        assert_eq!(job.phase,SitePhase::WaitingForSpace);
        assert_eq!((job.attempt,job.exhausted_since),(0,Some(20)));
        // Fresh proposal at the retry deadline is the only state that can
        // accept a matching typed admission receipt.
        assert!(r.site_job_ready(scope,170));
        r.recovered.sites.get_mut(&scope).unwrap().propose_placement(cell,170);
        let fresh=IntentReceipt{tick:170,
            intent:Intent::PlaceBuilding{type_id:90,cell},
            status:AdmissionStatus::Queued};
        assert!(r.observe_site_receipt(&fresh));
        assert_eq!(r.site_job(scope).unwrap().phase,SitePhase::AwaitingPlacement{cell});
        assert_eq!(r.site_job(scope).unwrap().exhausted_since,Some(20),
            "proposal/receipt must not clear exhausted_since");
    }
}

#[cfg(test)]
mod grinder_refund_nested_dedupe_tests{
    use super::*;
    use crate::ra2::runtime::economy_ops::{GrinderRecyclePlan,GrinderRefundFact};
    use crate::ra2::CellKey;
    fn fact(at:Tick)->GrinderRefundFact{GrinderRefundFact{at,victim:50,victim_ty:50,refund:250,source:0}}
    fn plan(actor:i64)->GrinderRecyclePlan{
        GrinderRecyclePlan{at:200,actor:ActorId{session:1,native:actor,incarnation:1},
            actor_ty:50,grinder:ActorId{session:1,native:9,incarnation:1},grinder_ty:10,
            from:CellKey::at(1,1),destination:CellKey::at(2,2),from_xy:(1,1),destination_xy:(2,2),refund:250}
    }
    #[test]
    fn three_level_suspend_restore_keeps_one_fact_and_rejects_replay(){
        let mut g1=Runtime::new(30,1,1);
        assert!(g1.grinder_refund_credited(40,50,50,250,0));
        let s1=g1.suspend_production();
        assert_eq!(s1.all_grinder_refund_facts(),vec![fact(40)]);
        let mut g2=Runtime::new(30,1,1);
        g2.restore_production(s1);
        assert_eq!(g2.grinder_refund_facts(),&[fact(40)]);
        assert!(g2.detached_grinder_refund_facts().is_empty());
        assert!(!g2.grinder_refund_credited(40,50,50,250,0),"active replay rejected");
        assert!(g2.grinder_refund_settles(&plan(50),30).is_none(),"old event cannot settle new plan");
        let s2=g2.suspend_production();
        assert_eq!(s2.all_grinder_refund_facts(),vec![fact(40)]);
        let mut g3=Runtime::new(30,1,1);
        g3.restore_production(s2);
        assert_eq!(g3.grinder_refund_facts(),&[fact(40)]);
        assert!(g3.detached_grinder_refund_facts().is_empty());
        assert!(g3.grinder_refund_settles(&plan(50),30).is_none());
        // New event still records normally and settles the new attempt.
        assert!(g3.grinder_refund_credited(180,50,50,260,0));
        assert_eq!(g3.grinder_refund_facts().len(),2);
        assert_eq!(g3.grinder_refund_settles(&plan(50),150),Some(GrinderRefundFact{at:180,refund:260,..fact(180)}));
    }
    #[test]
    fn suspended_origin_checks_nested_detached_facts_and_restore_dedupes_legacy_duplicate(){
        // Archive that already owns F in its ledger.
        let mut old=Runtime::new(30,1,1);
        assert!(old.grinder_refund_credited(40,50,50,250,0));
        let archive_with_f=old.suspend_production();
        // Suspended origin with an empty own ledger but F nested in detached.
        let mut carrier=Runtime::new(30,1,1);
        let s=carrier.suspend_production();
        let mut nested_owner=s;
        nested_owner.detached.push(archive_with_f);
        assert!(nested_owner.has_grinder_refund(&fact(40)));
        assert!(!nested_owner.grinder_refund_credited(40,50,50,250,0),"suspended replay matches nested");
        assert!(nested_owner.grinder_refund_facts().is_empty(),"rejected replay not recorded");
        assert!(nested_owner.grinder_refund_credited(41,50,50,250,0),"new event still accepted");
        assert_eq!(nested_owner.grinder_refund_facts(),&[fact(41)]);
        // Restore into fresh runtime: nested F is archived, active has only 41.
        let mut g2=Runtime::new(30,1,1);
        g2.restore_production(nested_owner);
        assert_eq!(g2.grinder_refund_facts(),&[fact(41)]);
        assert_eq!(g2.detached_grinder_refund_facts(),vec![fact(40)]);
        assert!(!g2.grinder_refund_credited(40,50,50,250,0),"detached replay rejected");
        assert!(!g2.grinder_refund_credited(41,50,50,250,0),"active replay rejected");
        assert!(g2.grinder_refund_settles(&plan(50),30).is_none(),"old nested fact cannot settle");
        assert!(g2.grinder_refund_settles(&plan(50),40).is_none());
        // Construct a legacy archive that already duplicates F in own ledger
        // and nested detached; restore keeps one active copy and strips nested.
        let mut dup_runtime=Runtime::new(30,1,1);
        assert!(dup_runtime.grinder_refund_credited(40,50,50,250,0));
        let mut dup_archive=dup_runtime.suspend_production();
        let mut dup_old=Runtime::new(30,1,1);
        assert!(dup_old.grinder_refund_credited(40,50,50,250,0));
        dup_archive.detached.push(dup_old.suspend_production());
        let mut g3=Runtime::new(30,1,1);
        g3.restore_production(dup_archive);
        assert_eq!(g3.grinder_refund_facts(),&[fact(40)]);
        assert!(g3.detached_grinder_refund_facts().is_empty(),"legacy nested duplicate stripped");
    }
}
