//! Exact shared-factory product identities. Native admission, receiver result,
//! remaining payment and on-map delivery are separate observations.
use super::{HostSnapshot, Line, Order, Report, Runtime};
use super::w15::passes;
use super::w15_runtime::{DomainCollectOptions,DomainCollectResult,DomainCommitOutcome,DomainIntent};
use crate::core::*;
use crate::ra2::CellKey;
use crate::ra2::l0::finance::ProductionLineCommit;
use crate::ra2::l0::policy::delivery_policy::DeliveryProgress;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProductFact {
    pub entity: i64,
    pub ty: i64,
    pub generation: u64,
    pub remaining: i64,
    pub ready: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FactoryFact {
    #[default]
    Unknown,
    Empty,
    Product(ProductFact),
}

pub const SCOPES: [CommandScope; 6] = [
    CommandScope::Building, CommandScope::Defense, CommandScope::Vehicle,
    CommandScope::Infantry, CommandScope::Naval, CommandScope::Aircraft,
];

#[derive(Clone, Copy, Debug, Default)]
pub struct Facts(pub [FactoryFact; 6]);
impl Facts {
    pub fn line(self, scope: CommandScope) -> Line {
        match self.get(scope) {
            FactoryFact::Empty => Line::Empty,
            FactoryFact::Product(p) if p.ready => Line::Ready(p.ty),
            FactoryFact::Product(p) => Line::Busy(p.ty),
            FactoryFact::Unknown => Line::OpaqueDebt,
        }
    }
    pub fn get(self, scope: CommandScope) -> FactoryFact {
        SCOPES.iter().position(|s| *s == scope)
            .map_or(FactoryFact::Unknown, |i| self.0[i])
    }
    /// Project the six observed native lines into the shared
    /// `l0::finance::production_commitment` contract. A held product carries
    /// its current unpaid `remaining` balance (object present); a paid ready
    /// product has balance zero; an Empty line owes nothing; an unreadable
    /// line becomes an unknown queued entry so the helper conservatively
    /// returns i32::MAX instead of treating opaque debt as zero. Native
    /// queued entries beyond the held product are not projected by Host
    /// `Facts` yet (HOOK H20); callers must not invent their cost.
    pub fn commitment_lines(self) -> [ProductionLineCommit; 6] {
        self.0.map(|fact| match fact {
            FactoryFact::Empty => ProductionLineCommit {
                object_present: false, balance: 0, queued: Vec::new(),
            },
            FactoryFact::Unknown => ProductionLineCommit {
                object_present: false, balance: 0, queued: vec![None],
            },
            FactoryFact::Product(p) => ProductionLineCommit {
                object_present: true,
                balance: p.remaining.clamp(0, i64::from(i32::MAX)) as i32,
                queued: Vec::new(),
            },
        })
    }
    pub fn production_commitment(self) -> i32 {
        crate::ra2::l0::finance::production_commitment(&self.commitment_lines())
    }
    /// Queue-aware projection for Callers that can supply native queue facts
    /// separately (Host `SharedFactory::Present(HouseFactory).queued` count is
    /// currently dropped by Bot's `Facts` projection; HOOK H20). Exact known
    /// entries contribute their current Cost_Of; a positive count without
    /// per-entry costs is conservatively unknown, while an observed count of
    /// zero leaves Empty/Ready/held balance unchanged.
    pub fn commitment_lines_with_queues(self, queues: [QueueCommit; 6]) -> [ProductionLineCommit; 6] {
        let mut lines = self.commitment_lines();
        for (line, queue) in lines.iter_mut().zip(queues.into_iter()) {
            line.queued = queue.entries();
        }
        lines
    }
    pub fn production_commitment_with_queues(self, queues: [QueueCommit; 6]) -> i32 {
        crate::ra2::l0::finance::production_commitment(&self.commitment_lines_with_queues(queues))
    }
}

/// Observed queue facts beyond the currently held native product.
/// `SharedFactory::Present(HouseFactory)` exposes a `queued: i64` count but
/// no per-entry types or today's Cost_Of. A mere positive count must
/// therefore project as unknown (one None queue entry saturates
/// `production_commitment` at i32::MAX) rather than as zero; a zero count
/// must not perturb Empty or paid Ready lines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum QueueCommit {
    #[default]
    Empty,
    /// Queue existence/count is unreadable (conservative unknown).
    Unknown,
    /// Exact queued item count, but individual types/costs unavailable.
    CountOnly(u64),
    /// Exact current Cost_Of per entry; None marks an unknown queued type.
    Entries(Vec<Option<i32>>),
}
impl QueueCommit {
    pub fn from_count(queued: i64) -> Self {
        if queued <= 0 {
            Self::Empty
        } else {
            Self::CountOnly(u64::try_from(queued).unwrap_or(u64::MAX))
        }
    }
    fn entries(&self) -> Vec<Option<i32>> {
        match self {
            Self::Empty => Vec::new(),
            Self::Unknown => vec![None],
            Self::CountOnly(0) => Vec::new(),
            Self::CountOnly(_) => vec![None],
            Self::Entries(entries) => entries.clone(),
        }
    }
    /// True when observed/potential queued work must block a new purchase or
    /// refusal settlement: unknown count, positive count-only, or nonempty
    /// exact entries. Empty and CountOnly(0) are proven idle.
    pub fn blocks_purchase(&self) -> bool {
        match self {
            Self::Empty => false,
            Self::Unknown => true,
            Self::CountOnly(n) => *n > 0,
            Self::Entries(entries) => !entries.is_empty(),
        }
    }
}

fn line_queue_blocks(f: &HostSnapshot, scope: CommandScope) -> bool {
    let Some(queues) = &f.aux_production.line_queues else { return false; };
    let Some(index) = SCOPES.iter().position(|s| *s == scope) else { return true; };
    queues.get(index).is_some_and(QueueCommit::blocks_purchase)
}

/// Native production commitment observable through `HostSnapshot`: None on
/// legacy adapters without exact native line facts; Some(i32::MAX as i64)
/// when any line is unreadable/unknown (conservative opaque debt).
pub(super) fn native_production_commitment(f: &HostSnapshot) -> Option<i64> {
    let facts = f.native_production?;
    let value = match &f.aux_production.line_queues {
        Some(queues) => facts.production_commitment_with_queues((*queues).clone()),
        None => facts.production_commitment(),
    };
    Some(i64::from(value))
}

/// Budget helper for econ spending sites: keep the runtime's tracked
/// commitment but never spend below an observed native production commitment.
/// Taking the larger bound avoids double-counting the runtime's own tracked
/// building/defense reserves while still covering player/untracked native
/// work and unknown lines (i32::MAX blocks all new spending).
pub(super) fn committed_with_native(base: i64, f: &HostSnapshot) -> i64 {
    native_production_commitment(f).map_or(base, |native| base.max(native))
}

fn purchase(action: Order) -> Option<i64> {
    match action {
        Order::Queue(ty) | Order::QueueDefense(ty) | Order::Train(ty, _) => Some(ty),
        _ => None,
    }
}
fn collection(action: Order) -> Option<i64> {
    match action {
        Order::Place(ty, _) | Order::PlaceDefense(ty, _) | Order::Collect(ty, _) => Some(ty),
        _ => None,
    }
}
fn action_ty(action: Order) -> Option<i64> { purchase(action).or_else(|| collection(action)) }
// Bounded, per-attempt staging for native event delivery before the
// exact dispatch receipt. These candidates are not settlement evidence.
const EARLY_ABANDONMENTS: usize = 8;

#[derive(Clone, Copy)]
struct Track {
    action: Order,
    sent: Tick,
    ticket: Option<NativeTicket>,
    expected: Option<i64>,
    receipt: Option<NativeDispatchReceipt>,
    /// Exact authenticated Birth fact for this bound product serial. It is
    /// observation evidence only: it never settles debt or delivery by itself.
    born: Option<(Tick, Option<i64>)>,
    /// Bounded Birth facts that arrived before the dispatch receipt bound
    /// the product serial (event callbacks need not equal frame order).
    early_births: [Option<(i64, Tick, Option<i64>)>; 4],
    retry_ready: bool,
    abandoned: Option<Tick>,
    early_abandonments: [Option<(i64, Tick)>; EARLY_ABANDONMENTS],
}
impl Track {
    fn entity(self) -> Option<i64> {
        let receipt = self.receipt?;
        if !receipt.fully_applied() || receipt.requested != 1 { return None; }
        let id = receipt.product_entity.filter(|id| *id > 0)?;
        if collection(self.action).is_some() && self.expected != Some(id) { return None; }
        Some(id)
    }
    fn bound_entity(self) -> Option<i64> {
        if self.retry_ready { self.expected } else { self.entity() }
    }
}

/// Exact own ProductionCancelled(1025) refund fact. Both the held product
/// serial and native type must match the attempt; the amount is the exact
/// Add_Credits refund emitted at abandonment, never inferred from balance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CancelledFact {
    pub at: Tick,
    pub product: i64,
    pub ty: i64,
    pub refund: i64,
    pub balance_owed: i64,
}
/// Settled abandoned production attempt: the legacy FACTORY_PRODUCT_ABANDONED
/// path or the exact ProductionCancelled fact (or both) preceded it. The
/// exact fact contributes the observed refund/balance only; it never invents
/// a wallet delta, payment or delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AbandonedProduction {
    pub action: Order,
    pub sent: Tick,
    pub cancelled: Option<CancelledFact>,
}
const MAX_CANCELLED_FACTS: usize = 32;
pub const REGIONAL_CHANGE_TERM:Tick=450;
pub const REGIONAL_RESULT_WINDOW:Tick=90;
pub const REGIONAL_MIN_SAVING:i32=8;

/// F17 facts projected from legal own factory properties (OwnPrimaryFactory/
/// OwnPrimarySelectable/OwnPrimarySameGroupBy) and rule roles; no hidden
/// production, primary or enemy state is read.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct RegionalProducerFact{
    pub id:ActorId,pub ty:i64,pub scope:CommandScope,pub cell:(u16,u16),
    pub primary:bool,pub selectable:bool,pub controllable:bool,
    pub health_permille:u16,pub handoff:bool,pub same_primary_group:bool,
}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct RegionalTypePolicy{
    pub ty:i64,pub scope:CommandScope,pub combat:bool,pub engineer:bool,pub agent:bool,
    /// Host-projected complete eligible primary-producer candidates for this
    /// type (empty on old Host/unprojected; callers fall back conservatively).
    pub eligible_producers:Vec<ActorId>,
    /// True only when Host projected the exact per-product-type native
    /// eligible_factories list (not merely same-scope producers). Old Host or
    /// scope-level projection remains false; consumers then use the legacy
    /// conservative fallback and exact consumers must treat it as unknown.
    pub eligible_producers_complete:bool,
    pub harvester:bool,pub naval:bool,pub jumpjet:bool,pub balloon_hover:bool,
    pub ferry:bool,pub yard_maker:bool,pub suicide:bool,pub irreplaceable:bool,
}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct RegionalFrontTarget{
    pub target:i64,pub target_ty:i64,pub cell:(u16,u16),pub building:bool,
    pub required:i32,pub assigned:i32,
}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct RegionalCombatRoute{
    pub ty:i64,pub producer:ActorId,pub target:i64,pub target_cell:(u16,u16),
    pub target_ty:i64,pub target_building:bool,pub compatible:bool,
    pub reachable:bool,pub safe:bool,pub distance:i32,
}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct RegionalEngineerRoute{
    pub ty:i64,pub producer:ActorId,pub site:i64,pub site_cell:(u16,u16),
    pub reachable:bool,pub safe_from:bool,pub safe_to_site:bool,pub distance:i32,
}
#[derive(Clone,Debug,Default)]
pub struct RegionalProductionFrame{
    pub at:Tick,pub complete:bool,pub combat_complete:bool,pub engineer_complete:bool,
    pub producers:Vec<RegionalProducerFact>,pub types:Vec<RegionalTypePolicy>,
    pub targets:Vec<RegionalFrontTarget>,pub routes:Vec<RegionalCombatRoute>,
    pub engineer_routes:Vec<RegionalEngineerRoute>,
    /// Host facts 407/408; true blocks new output routing or primary switch.
    pub pending_production_commands:bool,pub pending_primary_commands:bool,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct RegionalDecision{pub ty:i64,pub scope:CommandScope}
#[derive(Clone,Debug,Default,PartialEq,Eq)]
pub struct RegionalContext{
    pub under_attack:bool,pub recovering:bool,pub mobilizing:bool,
    pub pending_production:bool,pub sale:Vec<ActorId>,pub primary:Vec<ActorId>,
    pub undeploy:Vec<ActorId>,
}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct RegionalProposal{
    pub scope:CommandScope,pub ty:i64,pub producer:ActorId,pub current:ActorId,
    pub combat_target:Option<i64>,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct RegionalDelivery{
    pub actor:i64,pub type_id:i64,pub target:i64,pub producer:ActorId,pub at:Tick,
}
#[derive(Clone,Debug)]
struct RegionalRequest{type_id:i64,producer:ActorId,at:Tick}
#[derive(Clone,Debug)]
pub struct RegionalRoute{
    pub scope:CommandScope,pub type_id:i64,pub target:Option<i64>,
    pub producer:ActorId,pub at:Tick,pub admitted:bool,pub attempt:Option<u64>,
    pub product:Option<i64>,pub progress:DeliveryProgress,
}
#[derive(Default,Clone)]
struct RegionalDirector{
    next_change:BTreeMap<CommandScope,Tick>,
    pending:BTreeMap<CommandScope,RegionalRequest>,
    hints:BTreeMap<i64,(ActorId,Tick)>,
    queued_routes:BTreeMap<CommandScope,RegionalRoute>,
    deliveries:BTreeMap<i64,RegionalRoute>,
}
pub fn regional_switchable(scope:CommandScope)->bool{
    matches!(scope,CommandScope::Infantry|CommandScope::Vehicle|CommandScope::Naval)
}
/// Complete Host-projected eligible producer list for one regional product
/// type, filtered to current own/authorized production actors. Old Host with
/// no projected list falls back to same-scope frame producers (no airfield/
/// Ares inference beyond projected facts).
fn regional_filter_producers(frame:&RegionalProductionFrame,policy:&RegionalTypePolicy,
    candidates:Vec<ActorId>,f:&HostSnapshot)->Vec<ActorId>{
    let mut out:Vec<ActorId>=candidates.into_iter().filter(|id|
        f.own_handles.contains(&id.native)
            &&f.own_types.iter().any(|(a,_)|a==id)
            &&f.auth.permits(*id,Domain::Production)
            &&frame.producers.iter().any(|p|p.id==*id&&p.scope==policy.scope)).collect();
    out.sort_by_key(|id|id.native);out.dedup();out
}
/// Legacy/scope-level eligible producer list for one regional product type.
/// Old Host with no projected list falls back to same-scope frame producers
/// (no airfield/Ares inference beyond projected facts).
pub fn regional_eligible_producers(frame:&RegionalProductionFrame,ty:i64,
    f:&HostSnapshot)->Vec<ActorId>{
    let Some(policy)=frame.types.iter().find(|p|p.ty==ty)else{return Vec::new();};
    let candidates:Vec<ActorId>=if policy.eligible_producers.is_empty(){
        frame.producers.iter().filter(|p|p.scope==policy.scope).map(|p|p.id).collect()
    }else{policy.eligible_producers.clone()};
    regional_filter_producers(frame,policy,candidates,f)
}
/// Exact per-product-type eligible producers consumer interface. Returns None
/// unless Host marked this policy `eligible_producers_complete` (a same-scope
/// projection or old Host is Unknown, never treated as a complete per-type
/// list). Some(empty) is a positively projected empty/current-only list;
/// own/authorized/scope filtering still applies to every candidate.
pub fn regional_eligible_producers_exact(frame:&RegionalProductionFrame,ty:i64,
    f:&HostSnapshot)->Option<Vec<ActorId>>{
    let policy=frame.types.iter().find(|p|p.ty==ty)?;
    if !policy.eligible_producers_complete{return None;}
    Some(regional_filter_producers(frame,policy,policy.eligible_producers.clone(),f))
}
fn regional_materially_better(current:Option<i32>,candidate:i32)->bool{
    current.is_none_or(|old|candidate.saturating_add(REGIONAL_MIN_SAVING)<old)
}
fn regional_cell_distance(a:(u16,u16),b:(u16,u16))->i32{
    i32::from(a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)))
}

#[derive(Default)]
pub(super) struct Book {
    tracks: BTreeMap<CommandScope, Track>,
    cancellations: BTreeMap<i64, CancelledFact>,
    /// True once an authenticated Birth fact was observed on this Runtime:
    /// subsequent delivery settlement requires an exact born witness; a
    /// Runtime with no Birth feed at all keeps the legacy census rule.
    birth_feed_seen: bool,
    regional: RegionalDirector,
}
impl Book {
    pub(super) fn permits(&self, scope: CommandScope, action: Order, f: &HostSnapshot) -> bool {
        let Some(facts) = f.native_production else { return true; };
        if purchase(action).is_none() && collection(action).is_none() { return true; }
        if f.stamp.tick != f.now || f.own_pages == 0 { return false; }
        if purchase(action).is_some() {
            return facts.get(scope) == FactoryFact::Empty && f.native_line(scope) == Line::Empty
                && !line_queue_blocks(f, scope);
        }
        if let Some(ty) = collection(action) {
            return matches!(facts.get(scope), FactoryFact::Product(p)
                if p.ty == ty && p.ready && p.remaining == 0 && p.entity > 0
                    && f.native_line(scope) == Line::Ready(ty)
                    && self.tracks.get(&scope).is_none_or(|t| t.bound_entity() == Some(p.entity)));
        }
        true
    }

    pub(super) fn submitted(&mut self, scope: CommandScope, action: Order,
        ticket: Option<NativeTicket>, f: &HostSnapshot)
    {
        let Some(facts) = f.native_production else { return; };
        if purchase(action).is_none() && collection(action).is_none() { return; }
        let expected = match facts.get(scope) {
            FactoryFact::Product(p) if collection(action).is_some() => Some(p.entity),
            _ => None,
        };
        self.tracks.insert(scope, Track {
            action, sent: f.now, ticket, expected, receipt: None, born: None,
            early_births: [None; 4], retry_ready: false, abandoned: None,
            early_abandonments: [None; EARLY_ABANDONMENTS],
        });
    }

    pub(super) fn dispatch(&mut self, actor: ActorId, action: Order, receipt: NativeDispatchReceipt) {
        let Some(scope) = action.scope(actor) else { return; };
        let mut regional_bound:Option<(i64,Tick)> = None;
        let Some(track) = self.tracks.get_mut(&scope) else { return; };
        if track.action == action && track.ticket == Some(receipt.ticket)
            && track.receipt.is_none() && receipt.tick > track.sent
        {
            track.receipt = Some(receipt);
            if track.born.is_none()
                && let Some(raw)=track.entity()
                && let Some((_,at,producer))=track.early_births.iter().flatten().copied()
                    .filter(|(id,at,_)|*id==raw&&*at>track.sent)
                    .min_by_key(|(_,at,_)|*at)
            {
                track.born=Some((at,producer));
            }
            track.early_births=[None;4];
            if purchase(track.action).is_some() {
                // Creation must already have happened when the product
                // was discarded. Callback order need not equal frame order.
                if let Some(raw) = track.entity() {
                    track.abandoned = track.early_abandonments.iter().flatten()
                        .filter(|&&(id, at)| id == raw && at >= receipt.tick)
                        .map(|&(_, at)| at).min();
                    if let Some(c) = self.cancellations.get(&raw).copied()
                        && purchase(track.action) == Some(c.ty)
                        && c.at > track.sent && c.at >= receipt.tick
                    {
                        track.abandoned = Some(track.abandoned.map_or(c.at, |old| old.min(c.at)));
                    }
                }
            }
            track.early_abandonments = [None; EARLY_ABANDONMENTS];
            if let Some(ty)=purchase(track.action){regional_bound=Some((ty,track.sent));}
        }
        if let Some((ty,sent))=regional_bound{
            if self.regional.queued_routes.iter().any(|(_,r)|r.admitted&&r.type_id==ty
                &&r.at==sent&&r.attempt.is_none())
            {
                let attempt=receipt.ticket.key;
                if self.regional_bind_attempt(ty,sent,attempt){
                    let applied=receipt.fully_applied()&&receipt.requested==1;
                    let product=receipt.product_entity.filter(|p|*p>0);
                    self.regional_execution(attempt,applied,product);
                }
            }
        }
    }

    /// Record an authenticated own Birth fact only when the exact receipt is
    /// already bound and the fact tick is valid for this attempt. A Birth
    /// alone never releases debt, marks paid or completes delivery; census
    /// rules in paid()/delivered()/product() remain authoritative. Conflicting
    /// or stale facts leave the earlier witness untouched.
    pub(super) fn observe_birth(&mut self, at: Tick, raw: i64, producer: Option<i64>) -> bool {
        if raw <= 0 || producer.is_some_and(|p| p <= 0 || p == raw) { return false; }
        let mut matched = false;
        for t in self.tracks.values_mut() {
            if at <= t.sent { continue; }
            if let Some(receipt)=t.receipt {
                if t.entity() != Some(raw) || receipt.tick > at { continue; }
                matched = true;
                match t.born {
                    None => t.born = Some((at, producer)),
                    Some(old) if old == (at, producer) => {}
                    Some(_) => return false,
                }
            } else if t.ticket.is_some() && purchase(t.action).is_some() {
                // Birth can precede the dispatch receipt; retain a bounded
                // candidate until the exact product serial binds. Candidates
                // alone never satisfy payment/delivery and are cleared on bind.
                if t.early_births.iter().flatten().any(|&(id,tick,pr)|
                    id==raw&&tick==at&&pr==producer){ matched=true; continue; }
                if let Some(slot)=t.early_births.iter_mut().find(|slot|slot.is_none()){
                    *slot=Some((raw,at,producer)); matched=true;
                }
            }
        }
        if matched { self.birth_feed_seen=true; }
        matched
    }
    /// Conservative Birth witness for delivery settlement: an observed Birth
    /// feed requires the exact bound serial. The authenticated Host Birth
    /// normalizes the producer to own-at-event-time, not own forever. A
    /// factory can be destroyed/captured after release and before the next
    /// complete census. Do not revoke that historical witness; it grants no
    /// current producer authority. delivery_entity still proves the exact
    /// product/type in a fresh complete census and blocks active handoff.
    /// No Birth feed at all keeps the legacy census rule for old Hosts.
    fn born_ok(&self,t:&Track,raw:i64,f:&HostSnapshot)->bool{
        match t.born{
            Some((at,producer))=>at>t.sent&&at<=f.now&&t.entity()==Some(raw)
                &&producer.is_none_or(|pr|pr>0&&pr!=raw),
            None=>!self.birth_feed_seen,
        }
    }

    /// Record an exact own native discard, or stage a bounded candidate
    /// while a ticketed purchase has not yet revealed its product serial.
    /// No candidate grants payment, delivery or settlement before binding.
    pub(super) fn record_abandonment(&mut self, at: Tick, raw: i64) -> bool {
        if raw <= 0 { return false; }
        let mut retained = false;
        for t in self.tracks.values_mut() {
            if at <= t.sent { continue; }
            if t.expected == Some(raw) || (t.entity() == Some(raw)
                && t.receipt.is_some_and(|r| at >= r.tick))
            {
                t.abandoned = Some(t.abandoned.map_or(at, |old| old.min(at)));
                retained = true;
            } else if purchase(t.action).is_some() && t.ticket.is_some() && t.receipt.is_none() {
                // Never overwrite an earlier candidate with an unrelated
                // event. Overflow stays unknown; no guessed association.
                if t.early_abandonments.iter().flatten().any(|&(id, tick)| id == raw && tick == at) {
                    retained = true;
                } else if let Some(slot) = t.early_abandonments.iter_mut().find(|slot| slot.is_none()) {
                    *slot = Some((raw, at));
                    retained = true;
                }
            }
        }
        retained
    }

    /// Store an exact own ProductionCancelled fact and bind it to the active
    /// attempt whose held product serial matches. The event may arrive before
    /// the dispatch receipt; then dispatch() binds the serial later from the
    /// bounded cancellation table. It never marks delivery/payment or refunds
    /// a wallet; exact abandoned settlement still requires empty census/lane.
    pub(super) fn record_cancelled(&mut self, at: Tick, product: i64, ty: i64,
        refund: i64, balance_owed: i64) -> bool {
        if product <= 0 || ty <= 0 || !(i64::from(i32::MIN)..=i64::from(i32::MAX)).contains(&refund) || balance_owed < 0 { return false; }
        if self.cancellations.get(&product).is_some_and(|old| at <= old.at) { return false; }
        if self.cancellations.len() >= MAX_CANCELLED_FACTS && !self.cancellations.contains_key(&product)
            && let Some(old) = self.cancellations.iter().min_by_key(|(id, v)| (v.at, **id)).map(|(id, _)| *id)
        {
            self.cancellations.remove(&old);
        }
        self.cancellations.insert(product, CancelledFact { at, product, ty, refund, balance_owed });
        for t in self.tracks.values_mut() {
            if at <= t.sent { continue; }
            let raw = t.expected.or_else(|| t.entity());
            if raw == Some(product) {
                if action_ty(t.action) != Some(ty) { continue; }
                if let Some(r) = t.receipt {
                    if t.entity() != Some(product) || at < r.tick { continue; }
                }
                t.abandoned = Some(t.abandoned.map_or(at, |old| old.min(at)));
            }
        }
        // The exact fact is retained even before dispatch binds its serial;
        // dispatch()/abandoned_fact() later verify the exact product/type.
        true
    }
    pub(super) fn cancelled(&self, product: i64) -> Option<CancelledFact> {
        self.cancellations.get(&product).copied()
    }

    /// The old identity must be gone and the native strip positively empty.
    /// A replacement, incomplete census or unknown strip stays quarantined.
    /// When an exact own ProductionCancelled fact matches the bound product
    /// serial and action type with a strict later frame, it is attached once.
    pub(super) fn abandoned_fact(&self, scope: CommandScope, f: &HostSnapshot)
        -> Option<AbandonedProduction>
    {
        let t = self.tracks.get(&scope)?;
        let at = t.abandoned?;
        let r = t.receipt?;
        let raw = t.entity().or_else(|| {
            (r.fully_refused() && r.requested == 1).then_some(t.expected).flatten()
        })?;
        if !f.complete_after(t.sent) || f.now <= at || f.now < r.tick
            || (r.fully_applied() && at < r.tick)
            || f.own_handles.contains(&raw)
            || f.own_types.iter().any(|(id,_)| id.native == raw)
            || f.native_production?.get(scope) != FactoryFact::Empty
            || f.native_line(scope) != Line::Empty
        { return None; }
        let ty=action_ty(t.action);
        let cancelled=self.cancellations.get(&raw).copied().filter(|c|
            c.product==raw && ty==Some(c.ty) && c.balance_owed>=0
                && c.at>t.sent && c.at>=r.tick && f.now>c.at);
        Some(AbandonedProduction{action:t.action,sent:t.sent,cancelled})
    }
    /// Backward-compatible tuple view (legacy and exact paths share one settle).
    pub(super) fn abandoned(&self, scope: CommandScope, f: &HostSnapshot)
        -> Option<(Order, Tick)>
    {
        self.abandoned_fact(scope,f).map(|a|(a.action,a.sent))
    }

    pub(super) fn release_abandoned(&mut self, scope: CommandScope) {
        self.tracks.remove(&scope);
    }

    fn product(&self, scope: CommandScope, ty: i64, sent: Tick, f: &HostSnapshot) -> Option<ProductFact> {
        if !f.complete_after(sent) { return None; }
        let t = self.tracks.get(&scope)?;
        if t.sent != sent || purchase(t.action) != Some(ty)
            || t.receipt.is_none_or(|r| r.tick > f.now) { return None; }
        match f.native_production?.get(scope) {
            FactoryFact::Product(p) if p.ty == ty && t.entity() == Some(p.entity)
                && p.remaining >= 0 => Some(p),
            _ => None,
        }
    }

    pub(super) fn paid(&self, scope: CommandScope, ty: i64, sent: Tick, f: &HostSnapshot) -> bool {
        if f.native_production.is_none() {
            return f.now > sent && f.stamp.tick == f.now && f.native_line(scope) == Line::Ready(ty);
        }
        self.product(scope,ty,sent,f).is_some_and(|p| p.ready && p.remaining == 0)
    }

    pub(super) fn reserve(&self, scope: CommandScope, ty: i64, sent: Tick, quote: i64,
        f: &HostSnapshot) -> i64
    {
        if f.native_production.is_none() {
            return if f.complete_after(sent) && f.native_line(scope) == Line::Ready(ty) { 0 } else { quote };
        }
        if let Some(t) = self.tracks.get(&scope)
            && t.sent == sent && purchase(t.action) == Some(ty)
            && (self.refused(scope,t.action,sent,f)
                || (f.native_line(scope) == Line::Empty
                    && self.delivery_entity(scope,t.action,sent,f).is_some()))
        { return 0; }
        self.product(scope, ty, sent, f).map_or(quote, |p| p.remaining)
    }

    /// Projection for the original AP022 type-based state machine. Positive
    /// work without an exact binding is opaque, never an empty or paid strip.
    pub(super) fn mask(&self, f: &mut HostSnapshot) {
        let Some(facts) = f.native_production else { return; };
        let mut lines = f.production_lines();
        for (scope, line) in &mut lines {
            *line = match (facts.get(*scope), *line) {
                (FactoryFact::Empty, Line::Empty) => Line::Empty,
                (FactoryFact::Product(p), Line::Busy(ty) | Line::Ready(ty))
                    if p.ty == ty && p.entity > 0 && p.remaining >= 0
                        && p.ready == matches!(*line, Line::Ready(_))
                        && (!p.ready || p.remaining == 0)
                        && self.tracks.get(scope).map_or(p.ready, |t|
                            t.bound_entity() == Some(p.entity) && t.receipt.is_some_and(|r| r.tick <= f.now))
                    => *line,
                _ => Line::OpaqueDebt,
            };
        }
        f.line = lines[0].1;
        f.auxiliary.defense = lines[1].1;
        f.native_land = Some((lines[2].1, lines[3].1));
        f.auxiliary.naval = lines[4].1;
        f.auxiliary.aircraft = lines[5].1;
        if let Some(d) = &mut f.district {
            d.vehicle = lines[2].1;
            if let Some(r) = &mut d.roster { r.infantry = lines[3].1; }
        }
    }

    /// Full refusal plus a fresh unchanged lane. Missing/partial/cancelled
    /// receipts or a replaced product remain unresolved.
    pub(super) fn refused(&self, scope: CommandScope, action: Order, sent: Tick,
        f: &HostSnapshot) -> bool
    {
        let Some(facts) = f.native_production else { return false; };
        let Some(t) = self.tracks.get(&scope) else { return false; };
        if !f.complete_after(sent) || t.action != action || t.sent != sent
            || t.retry_ready || !t.receipt.is_some_and(|r|
                r.fully_refused() && r.requested == 1 && r.tick <= f.now && r.product_entity.is_none())
        { return false; }
        if purchase(action).is_some() {
            return facts.get(scope) == FactoryFact::Empty && !line_queue_blocks(f, scope);
        }
        collection(action).is_some_and(|ty| matches!(facts.get(scope), FactoryFact::Product(p)
            if p.ty == ty && p.ready && p.remaining == 0 && t.expected == Some(p.entity)
                && !f.own_handles.contains(&p.entity)))
    }

    pub(super) fn release_refused(&mut self, scope: CommandScope, action: Order) {
        if purchase(action).is_some() {
            self.tracks.remove(&scope);
        } else if let Some(t) = self.tracks.get_mut(&scope) {
            // Retain the selected paid entity, so the retry cannot select
            // a different copy with the same type.
            t.retry_ready = true;
        }
    }

    pub(super) fn delivery_entity(&self, scope: CommandScope, action: Order,
        sent: Tick, f: &HostSnapshot) -> Option<i64>
    {
        if !f.complete_after(sent) { return None; }
        let t = self.tracks.get(&scope)?;
        if t.action != action || t.sent != sent || t.receipt.is_none_or(|r| r.tick > f.now) {
            return None;
        }
        let ty = purchase(action).or_else(|| collection(action))?;
        let id = t.entity()?;
        if !self.born_ok(t,id,f) { return None; }
        // Production handoff: a freshly born unit still held by its factory
        // contact/tether is not a completed on-map delivery yet (host Port also
        // refuses orders while handoff remains).
        if f.aux_production.economy.as_ref().filter(|e|e.at==f.now)
            .is_some_and(|e|e.handoffs.iter().any(|&(raw,_)|raw==id))
        { return None; }
        (f.own_handles.contains(&id) && f.own_types.iter().any(|(a, t)| a.native == id && *t == ty))
            .then_some(id)
    }

    pub(super) fn delivered(&self, scope: CommandScope, action: Order, ty: i64,
        before: &BTreeSet<i64>, sent: Tick, f: &HostSnapshot) -> bool
    {
        if f.native_production.is_none() { return f.unique_delivery(ty,before,sent); }
        self.delivery_entity(scope, action, sent, f).is_some_and(|id| !before.contains(&id))
    }
}

fn regional_combat_producer(frame:&RegionalProductionFrame,ty:i64,producers:&[ActorId])
    ->Option<(ActorId,i64)>{
    let &current=producers.first()?;
    if producers.len()<2||!frame.combat_complete{return None;}
    let policy=frame.types.iter().find(|p|p.ty==ty)?;
    if !policy.combat||policy.engineer||policy.agent||policy.harvester||policy.naval
        ||policy.jumpjet||policy.balloon_hover||policy.ferry||policy.yard_maker
        ||policy.suicide||policy.irreplaceable{return None;}
    let mut needs:Vec<_>=frame.targets.iter().collect();
    needs.sort_by_key(|t|(std::cmp::Reverse(t.required.saturating_sub(t.assigned)),
        std::cmp::Reverse(t.required),t.cell,t.target));
    for target in needs.into_iter().take(6){
        let mut reachable:Vec<(i32,ActorId)>=producers.iter().filter_map(|id|{
            let r=frame.routes.iter().find(|r|r.ty==ty&&r.producer==*id&&r.target==target.target)?;
            (r.compatible&&r.reachable&&r.safe).then_some((r.distance,*id))
        }).collect();
        let current_distance=reachable.iter().find(|(_,id)|*id==current).map(|(d,_)|*d);
        reachable.sort();
        if let Some((distance,id))=reachable.first().copied(){
            return (id!=current&&regional_materially_better(current_distance,distance))
                .then_some((id,target.target));
        }
    }
    None
}
fn regional_engineer_producer(frame:&RegionalProductionFrame,ty:i64,site:i64,
    producers:&[ActorId])->Option<ActorId>{
    let &current=producers.first()?;
    if !frame.engineer_complete{return None;}
    producers.iter().copied().filter_map(|id|{
        let r=frame.engineer_routes.iter().find(|r|r.ty==ty&&r.site==site&&r.producer==id)?;
        (r.reachable&&r.safe_from&&r.safe_to_site).then_some((r.distance,id))
    }).min_by_key(|(d,id)|(d.saturating_add(if *id==current{0}else{REGIONAL_MIN_SAVING}),
        *id!=current,*id)).map(|(_,id)|id)
}
fn regional_options(frame:&RegionalProductionFrame,scope:CommandScope,f:&HostSnapshot,
    pending:bool,next_change:Option<Tick>,now:Tick)->Vec<ActorId>{
    let mut primaries=frame.producers.iter().filter(|p|p.scope==scope&&p.primary);
    let Some(current)=primaries.next().copied()else{return Vec::new();};
    if primaries.next().is_some(){return Vec::new();}
    if !f.own_handles.contains(&current.id.native)||!f.own_types.contains(&(current.id,current.ty))
        ||!f.auth.permits(current.id,Domain::Production){return Vec::new();}
    let mut result=vec![current.id];
    if !regional_switchable(scope)||pending||next_change.is_some_and(|end|now<end)
        ||!current.controllable||current.handoff{return result;}
    let mut alternatives:Vec<_>=frame.producers.iter().filter(|p|p.scope==scope&&!p.primary
        &&p.selectable&&p.same_primary_group&&p.controllable&&!p.handoff&&p.health_permille>=500
        &&p.id!=current.id&&f.own_handles.contains(&p.id.native)
        &&f.own_types.contains(&(p.id,p.ty))&&f.auth.permits(p.id,Domain::Production)).collect();
    alternatives.sort_by_key(|p|p.id.native);
    result.extend(alternatives.into_iter().map(|p|p.id));
    result
}
impl Book{
    pub(super) fn regional_accept_proposal(&mut self,p:&RegionalProposal,issued_at:Tick){
        self.regional.pending.insert(p.scope,RegionalRequest{type_id:p.ty,producer:p.producer,at:issued_at});
        if let Some(target)=p.combat_target{
            self.regional.queued_routes.insert(p.scope,RegionalRoute{
                scope:p.scope,type_id:p.ty,target:Some(target),producer:p.producer,
                at:issued_at,admitted:true,attempt:None,product:None,
                progress:DeliveryProgress::new(1)});
        }
        self.regional.next_change.insert(p.scope,issued_at.saturating_add(REGIONAL_CHANGE_TERM));
    }
    pub(super) fn regional_hint(&mut self,now:Tick,ty:i64,producer:ActorId){
        if ty>0&&producer.native>0{self.regional.hints.insert(ty,(producer,now));}
    }
    /// F17 engineer source routing consumer. Some(choice) means the current
    /// Host frame proves a complete engineer objective projection for this
    /// exact type/site (choice None = no legally routed producer, do not buy);
    /// None keeps the legacy provider selection for bridges/repairs/old Host.
    pub(super) fn regional_engineer_source(&self,frame:&RegionalProductionFrame,
        f:&HostSnapshot,ty:i64,site:i64)->Option<Option<ActorId>>{
        if !f.autonomous||frame.at!=f.now||f.stamp.tick!=f.now
            ||!frame.complete||!frame.engineer_complete{return None;}
        let policy=frame.types.iter().find(|p|p.ty==ty)?;
        if !policy.engineer||!regional_switchable(policy.scope){return None;}
        if !frame.targets.iter().any(|t|t.target==site){return None;}
        let mut producers=regional_options(frame,policy.scope,f,false,
            self.regional.next_change.get(&policy.scope).copied(),f.now);
        let eligible=if policy.eligible_producers_complete{
            Some(regional_eligible_producers_exact(frame,ty,f).unwrap_or_default())
        }else if policy.eligible_producers.is_empty(){None}else{
            Some(regional_eligible_producers(frame,ty,f))};
        if let Some(eligible)=eligible{
            if let Some(&current)=producers.first(){
                producers.retain(|id|*id==current||eligible.contains(id));
            }
        }
        if frame.pending_primary_commands{producers.truncate(1);}
        producers.retain(|id|f.assets.iter().any(|a|a.id==*id&&a.ready
            &&f.own_handles.contains(&a.id.native)
            &&f.own_types.contains(&(a.id,a.ty))
            &&f.auth.permits(a.id,Domain::Production)));
        Some(regional_engineer_producer(frame,ty,site,&producers))
    }
    pub(super) fn regional_engineer_producer(&self,frame:&RegionalProductionFrame,ty:i64,
        site:i64,producers:&[ActorId])->Option<ActorId>{
        regional_engineer_producer(frame,ty,site,producers)
    }
    /// F17 route_queues: consume only new production decisions, honor the
    /// current native primary and switchable categories, never cancel/move a
    /// paid product or write the primary flag directly. Returns post-queue
    /// primary proposals for caller/Host submission.
    /// Observe pending primary-switch requests against the current legal
    /// frame (confirmed / expired / producer lost). Pure observation of Host
    /// facts, independent of the W15 collect outcome.
    pub(super) fn regional_observe_pending(&mut self,frame:&RegionalProductionFrame,f:&HostSnapshot){
        let now=f.now;
        let pending_scopes:Vec<_>=self.regional.pending.keys().copied().collect();
        for scope in pending_scopes{
            let Some(req)=self.regional.pending.get(&scope).cloned()else{continue;};
            let primary=frame.producers.iter().find(|p|p.primary&&p.scope==scope);
            let confirmed=primary.is_some_and(|p|p.id==req.producer
                &&f.own_handles.contains(&p.id.native)&&f.own_types.contains(&(p.id,p.ty)));
            let producer_ok=frame.producers.iter().find(|p|p.id==req.producer)
                .is_some_and(|p|p.controllable)&&f.own_handles.contains(&req.producer.native);
            if confirmed||now.saturating_sub(req.at)>=REGIONAL_RESULT_WINDOW||!producer_ok{
                self.regional.pending.remove(&scope);
            }
        }
    }
    pub(super) fn regional_route_queues(&mut self,frame:&RegionalProductionFrame,f:&HostSnapshot,
        decisions:&[RegionalDecision],ctx:&RegionalContext)->Vec<RegionalProposal>{
        let now=f.now;let mut out=Vec::new();
        self.regional_observe_pending(frame,f);
        // A hint is produced by service decision passes (after the toggle
        // collect in the runtime frame order); keep it for the immediately
        // following frame's route_queues, never longer.
        self.regional.hints.retain(|_,(_,at)|*at==now||now==at.saturating_add(1));
        if !f.autonomous||!frame.complete||frame.at!=now||f.stamp.tick!=now
            ||ctx.pending_production||frame.pending_production_commands{return out;}
        let mut reviewed=BTreeSet::new();
        for d in decisions{
            let (ty,scope)=(d.ty,d.scope);
            if ty<=0||!regional_switchable(scope)||!reviewed.insert(scope){continue;}
            if self.regional.queued_routes.contains_key(&scope){continue;}
            // Only a fresh holder of a provably idle native strip.
            let Some(facts)=f.native_production else{continue;};
            let queues_ok=f.aux_production.line_queues.as_ref().is_some_and(|queues|
                SCOPES.iter().position(|s|*s==scope)
                    .is_some_and(|i|queues.get(i).is_some_and(|c|!c.blocks_purchase())));
            if facts.get(scope)!=FactoryFact::Empty||f.native_line(scope)!=Line::Empty
                ||!queues_ok{continue;}
            let mut producers=regional_options(frame,scope,f,false,
                self.regional.next_change.get(&scope).copied(),now);
            let eligible=frame.types.iter().find(|t|t.ty==ty).and_then(|t|{
                if t.eligible_producers_complete{
                    Some(regional_eligible_producers_exact(frame,ty,f).unwrap_or_default())
                }else if t.eligible_producers.is_empty(){None}else{
                    Some(regional_eligible_producers(frame,ty,f))
                }
            });
            if let Some(eligible)=eligible{
                if let Some(&current)=producers.first(){
                    producers.retain(|id|*id==current||eligible.contains(id));
                }
            }
            if frame.pending_primary_commands{producers.truncate(1);}
            if producers.len()<2{continue;}
            let current=producers[0];
            let hint=self.regional.hints.get(&ty).map(|(id,at)|(*id,*at))
                .filter(|(id,at)|(*at==now||now==at.saturating_add(1))&&producers.contains(id))
                .map(|(id,_)|id);
            let combat=if hint.is_none()&&!ctx.under_attack&&!ctx.recovering&&!ctx.mobilizing&&frame.combat_complete{
                regional_combat_producer(frame,ty,&producers)
            }else{None};
            let wanted=hint.or_else(||combat.map(|(id,_)|id));
            let Some(producer)=wanted.filter(|id|*id!=current)else{continue;};
            if ctx.sale.iter().any(|id|*id==producer||*id==current)
                ||ctx.undeploy.iter().any(|id|*id==producer||*id==current)
                ||ctx.primary.iter().any(|id|*id==producer||*id==current
                    ||frame.producers.iter().any(|p|p.id==*id&&p.scope==scope&&p.same_primary_group)){
                continue;
            }
            let Some(pf)=frame.producers.iter().find(|p|p.id==producer)else{continue;};
            if !pf.selectable||pf.primary||!pf.controllable||pf.handoff
                ||pf.health_permille<500||!pf.same_primary_group
                ||!f.own_handles.contains(&producer.native)||!f.own_types.contains(&(producer,pf.ty))
                ||!f.auth.permits(producer,Domain::Production){continue;}
            let combat_target=combat.map(|(_,target)|target);
            if let Some(target)=combat_target{
                self.regional.queued_routes.insert(scope,RegionalRoute{
                    scope,type_id:ty,target:Some(target),producer,at:now,admitted:false,
                    attempt:None,product:None,progress:DeliveryProgress::new(1)});
            }
            self.regional.pending.insert(scope,RegionalRequest{type_id:ty,producer,at:now});
            self.regional.next_change.insert(scope,now.saturating_add(REGIONAL_CHANGE_TERM));
            out.push(RegionalProposal{scope,ty,producer,current,combat_target});
        }
        out
    }
    pub(super) fn regional_discard_proposal(&mut self,ty:i64,now:Tick){
        self.regional.queued_routes.retain(|_,r|r.type_id!=ty||r.at!=now);
        let scopes:Vec<_>=self.regional.pending.iter().filter(|(_,r)|r.type_id==ty&&r.at==now)
            .map(|(s,_)|*s).collect();
        for scope in scopes{
            self.regional.pending.remove(&scope);
            self.regional.next_change.remove(&scope);
        }
    }
    pub(super) fn regional_settle_admission(&mut self,ty:i64,tick:Tick,queued:bool){
        if !queued{self.regional_discard_proposal(ty,tick);return;}
        for route in self.regional.queued_routes.values_mut(){
            if route.type_id==ty&&route.at==tick{route.admitted=true;}
        }
    }
    pub(super) fn regional_bind_attempt(&mut self,ty:i64,issued_at:Tick,attempt:u64)->bool{
        let mut bound=false;
        for route in self.regional.queued_routes.values_mut(){
            if route.admitted&&route.type_id==ty&&route.at==issued_at{
                route.attempt=Some(attempt);bound=true;
            }
        }
        bound
    }
    pub(super) fn regional_execution(&mut self,attempt:u64,applied:bool,product:Option<i64>){
        let mut drop_scopes=Vec::new();
        for (scope,route) in self.regional.queued_routes.iter_mut(){
            if route.attempt!=Some(attempt){continue;}
            if applied&&product.is_some_and(|p|p>0){route.product=product;}
            else{drop_scopes.push(*scope);}
        }
        for scope in drop_scopes{self.regional.queued_routes.remove(&scope);}
    }
    pub(super) fn regional_observe_deliveries(&mut self,frame:&RegionalProductionFrame,
        f:&HostSnapshot)->Vec<RegionalDelivery>{
        let mut out=Vec::new();
        if !f.autonomous{self.regional.queued_routes.clear();self.regional.deliveries.clear();return out;}
        if frame.at!=f.now||f.stamp.tick!=f.now||!frame.complete{return out;}
        let now=f.now;
        let queued=std::mem::take(&mut self.regional.queued_routes);
        for (scope,mut route) in queued{
            // Producer authority only: an in-progress factory handoff for
            // the delivered unit is handled below (the product stays held in
            // `deliveries`), it must not discard the admitted route here.
            let producer_ok=frame.producers.iter().find(|p|p.id==route.producer)
                .is_some_and(|p|p.scope==scope&&p.controllable
                    &&f.own_handles.contains(&route.producer.native)
                    &&f.own_types.contains(&(route.producer,p.ty)));
            if !route.admitted||!producer_ok{continue;}
            if let Some(id)=route.product.filter(|id|f.own_handles.contains(id)){
                if !route.progress.observe_holder(id as u64){continue;}
                self.regional.deliveries.insert(id,route);
            }else if now.saturating_sub(route.at)<REGIONAL_CHANGE_TERM{
                self.regional.queued_routes.insert(scope,route);
            }
        }
        let deliveries=std::mem::take(&mut self.regional.deliveries);
        for (actor,mut route) in deliveries{
            let own=f.own_handles.contains(&actor)
                &&f.own_types.iter().any(|(id,ty)|id.native==actor&&*ty==route.type_id);
            if !own{route.progress.lose_holder(actor as u64);continue;}
            let in_handoff=f.aux_production.economy.as_ref().is_some_and(|e|e.at==now
                &&e.handoffs.iter().any(|(unit,_)|*unit==actor));
            let factory_holds=f.native_production.is_some_and(|facts|facts.0.iter()
                .any(|fact|matches!(fact,FactoryFact::Product(p) if p.entity==actor)));
            if in_handoff||factory_holds{self.regional.deliveries.insert(actor,route);continue;}
            if !route.progress.observe_delivery(actor as u64){continue;}
            if let Some(target)=route.target.filter(|target|
                frame.targets.iter().any(|t|t.target==*target)
                &&frame.routes.iter().any(|r|r.ty==route.type_id&&r.producer==route.producer
                    &&r.target==*target&&r.compatible&&r.reachable&&r.safe)){
                out.push(RegionalDelivery{actor,type_id:route.type_id,target,
                    producer:route.producer,at:now});
            }
        }
        out
    }
}

struct TogglePrimaryIntent{proposal:RegionalProposal,issued_at:Tick}
impl DomainIntent for TogglePrimaryIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{..}=>{
                rt.production.regional_accept_proposal(&self.proposal,self.issued_at);
            }
            DomainCommitOutcome::Dropped{..}=>{}
            _=>{
                rt.production.regional.next_change.insert(self.proposal.scope,
                    f.now.saturating_add(REGIONAL_CHANGE_TERM));
            }
        }
    }
}
impl Runtime{
    /// Replay authenticated own Birth facts from the restored lifecycle
    /// archive into the production Book (suspended Birth events are kept in
    /// LifecycleArchive; delivery settlement needs the Book's exact witness).
    pub(super) fn replay_lifecycle_births(&mut self){
        let facts:Vec<(i64,Tick,Option<i64>)>=self.lifecycle.born.iter()
            .map(|(&object,&(at,producer))|(object,at,producer)).collect();
        for (object,at,producer) in facts{
            self.production.observe_birth(at,object,producer);
        }
    }
    /// F17/Round18: consume RegionalDirector proposals from current legal
    /// regional_production facts and submit primary factory toggle via W15
    /// collect-only (Order::TogglePrimaryFactory). Submitted marks the queued
    /// route admitted; failure discards pending and restores a 450-tick
    /// cooldown. Queue order remains Host admission's responsibility.
    pub fn start_toggle_primary_factory(&mut self,f:&HostSnapshot,
        sink:&mut impl CommandSink<Order>)->Report{
        let _=sink;
        if !f.autonomous||f.stamp.tick!=f.now||f.own_pages==0{return Report::Waiting;}
        let Some(frame)=f.aux_production.economy.as_ref().filter(|e|e.at==f.now)
            .and_then(|e|e.regional_production.as_ref())
            .filter(|r|r.at==f.now&&r.complete)else{return Report::Waiting;};
        let ctx=RegionalContext{under_attack:self.strategy.under_attack_now(),
            recovering:self.strategy.recovering_income(),mobilizing:false,
            pending_production:frame.pending_production_commands,
            sale:vec![],primary:vec![],undeploy:vec![]};
        // Prune stale/confirmed pending requests as observation (never
        // mutate the real director through a throwaway collect call).
        self.production.regional_observe_pending(frame,f);
        if !self.production.regional.pending.is_empty(){return Report::Waiting;}
        let mut decisions:Vec<RegionalDecision>=frame.types.iter()
            .filter(|t|t.ty>0&&regional_switchable(t.scope))
            .map(|t|RegionalDecision{ty:t.ty,scope:t.scope}).collect();
        // Host frames with empty type policies can still expose combat routes;
        // derive typed decisions only from those legal route/scope facts.
        for r in &frame.routes{
            if r.ty>0{
                for p in &frame.producers{
                    if regional_switchable(p.scope)&&!decisions.iter().any(|d|d.ty==r.ty&&d.scope==p.scope){
                        decisions.push(RegionalDecision{ty:r.ty,scope:p.scope});
                    }
                }
            }
        }
        let mut probe=Book{regional:self.production.regional.clone(),..Book::default()};
        let proposals=probe.regional_route_queues(frame,f,&decisions,&ctx);
        let Some(proposal)=proposals.first().cloned()else{return Report::Waiting;};
        let Some(pf)=frame.producers.iter().find(|p|p.id==proposal.producer)else{
            return Report::Waiting;
        };
        if !pf.selectable||pf.primary||!pf.controllable||pf.handoff||!pf.same_primary_group
            ||!f.own_handles.contains(&proposal.producer.native)
            ||!f.own_types.contains(&(proposal.producer,pf.ty))
            ||!f.auth.permits(proposal.producer,Domain::Production){
            return Report::Waiting;
        }
        let order=Order::TogglePrimaryFactory{ty:pf.ty,at:CellKey::at(pf.cell.0,pf.cell.1)};
        let spec=TaskSpec{actor:proposal.producer,domain:Domain::Production,goal:order,claims:vec![],
            deadline:f.now.saturating_add(REGIONAL_CHANGE_TERM),
            no_progress_limit:REGIONAL_CHANGE_TERM};
        let (ty,scope)=(proposal.ty,proposal.scope);
        match self.w15_collect_new_task(f,passes::RUNTIME_STEP,spec,&BTreeSet::new(),
            DomainCollectOptions::default(),Box::new(TogglePrimaryIntent{proposal,issued_at:f.now})){
            DomainCollectResult::Collected(_)=>Report::Waiting,
            DomainCollectResult::Deferred=>Report::Waiting,
            DomainCollectResult::Rejected=>{
                self.production.regional.next_change.insert(scope,
                    f.now.saturating_add(REGIONAL_CHANGE_TERM));
                let _=ty;Report::Waiting
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Authority, Fact, NativeDispatchState, snapshot::SnapshotStamp};
    use crate::ra2::runtime::{AuxiliaryLines, reinforce::Product};

    const VEHICLE: CommandScope = CommandScope::Vehicle;
    const TRAIN: Order = Order::Train(42, Product::Armor);
    const COLLECT: Order = Order::Collect(42, Product::Armor);
    const ACTOR: ActorId = ActorId { session: 1, native: 11, incarnation: 1 };
    const TICKET: NativeTicket = NativeTicket { owner: 100, key: 10_u64 << 32 };

    fn frame(now: Tick, fact: FactoryFact) -> HostSnapshot {
        let mut facts = Facts([FactoryFact::Empty; 6]);
        facts.0[2] = fact;
        HostSnapshot {
            stamp: SnapshotStamp { tick: now, revision: now, host_generation: Fact::Unknown },
            native_production: Some(facts), own_handles: vec![], own_types: vec![],
            auxiliary: AuxiliaryLines { defense: Line::Empty, naval: Line::Empty, aircraft: Line::Empty },
            native_land: Some((facts.line(VEHICLE), Line::Empty)),
            defense: Default::default(), aux_production: Default::default(),
            own_pages: 1, autonomous: true, power: Some(100), now, auth: Authority::default(),
            assets: vec![], offers: vec![], cash: 5000, line: Line::Empty, site: None,
            front: None, district: None,
        }
    }

    fn held(entity: i64, remaining: i64, ready: bool) -> FactoryFact {
        FactoryFact::Product(ProductFact { entity, ty: 42, generation: 3, remaining, ready })
    }

    fn receipt(ticket: NativeTicket, entity: Option<i64>, success: bool) -> NativeDispatchReceipt {
        NativeDispatchReceipt { ticket, tick: 11, state: NativeDispatchState::ReceiverResults,
            requested: 1, applied: u16::from(success), refused: u16::from(!success), product_entity: entity }
    }

    #[test]
    fn only_exact_start_reduces_debt_and_same_type_replacement_stays_opaque() {
        let mut book = Book::default();
        let empty = frame(10, FactoryFact::Empty);
        assert!(book.permits(VEHICLE,TRAIN,&empty));
        book.submitted(VEHICLE,TRAIN,Some(TICKET),&empty);
        let mut busy = frame(12,held(999,310,false));
        assert_eq!(book.reserve(VEHICLE,42,10,750,&busy),750);
        book.dispatch(ACTOR,TRAIN,receipt(NativeTicket { key: TICKET.key+1, ..TICKET },Some(999),true));
        assert_eq!(book.reserve(VEHICLE,42,10,750,&busy),750);
        book.dispatch(ACTOR,TRAIN,receipt(TICKET,Some(999),true));
        assert_eq!(book.reserve(VEHICLE,42,10,750,&busy),310);
        book.mask(&mut busy);
        assert_eq!(busy.native_line(VEHICLE),Line::Busy(42));
        let mut same_type = frame(13,held(1000,0,true));
        book.mask(&mut same_type);
        assert_eq!(same_type.native_line(VEHICLE),Line::OpaqueDebt);
        assert!(!book.permits(VEHICLE,COLLECT,&same_type));
        assert!(!book.paid(VEHICLE,42,10,&same_type));
        assert_eq!(book.reserve(VEHICLE,42,10,750,&same_type),750);
        let mut ready = frame(14,held(999,0,true));
        book.mask(&mut ready);
        assert!(book.paid(VEHICLE,42,10,&ready));
        assert!(book.permits(VEHICLE,COLLECT,&ready));
    }

    #[test]
    fn delivery_needs_bound_entity_and_complete_live_census() {
        let mut book = Book::default();
        book.submitted(VEHICLE,TRAIN,Some(TICKET),&frame(10,FactoryFact::Empty));
        book.dispatch(ACTOR,TRAIN,receipt(TICKET,Some(999),true));
        let mut ready = frame(12,held(999,0,true));
        book.mask(&mut ready);
        let collect_ticket = NativeTicket { key: 12_u64 << 32, ..TICKET };
        book.submitted(VEHICLE,COLLECT,Some(collect_ticket),&ready);
        let mut delivered = frame(14,FactoryFact::Empty);
        delivered.own_handles = vec![1000];
        delivered.own_types = vec![(ActorId { native: 1000, ..ACTOR },42)];
        book.dispatch(ACTOR,COLLECT,NativeDispatchReceipt {
            tick: 13, ..receipt(collect_ticket,Some(999),true)
        });
        assert!(!book.delivered(VEHICLE,COLLECT,42,&BTreeSet::new(),12,&delivered));
        delivered.own_handles.push(999);
        delivered.own_types.push((ActorId { native: 999, ..ACTOR },42));
        assert!(book.delivered(VEHICLE,COLLECT,42,&BTreeSet::new(),12,&delivered));
        delivered.own_pages = 0;
        assert!(!book.delivered(VEHICLE,COLLECT,42,&BTreeSet::new(),12,&delivered));
    }

    #[test]
    fn round19_early_abandonment_binds_only_to_exact_later_receipt() {
        let mut book=Book::default();
        book.submitted(VEHICLE,TRAIN,Some(TICKET),&frame(10,FactoryFact::Empty));
        assert!(book.record_abandonment(12,998));
        assert!(book.record_abandonment(12,999));
        assert!(book.record_abandonment(12,999)); // duplicate is not another slot
        assert_eq!(book.abandoned(VEHICLE,&frame(13,FactoryFact::Empty)),None);
        book.dispatch(ACTOR,TRAIN,receipt(NativeTicket{key:TICKET.key+1,..TICKET},Some(999),true));
        assert_eq!(book.abandoned(VEHICLE,&frame(13,FactoryFact::Empty)),None);
        book.dispatch(ACTOR,TRAIN,receipt(TICKET,Some(999),true));
        assert_eq!(book.abandoned(VEHICLE,&frame(12,FactoryFact::Empty)),None);
        assert_eq!(book.abandoned(VEHICLE,&frame(13,FactoryFact::Unknown)),None);
        assert_eq!(book.abandoned(VEHICLE,&frame(13,held(1000,0,true))),None);
        let mut contradictory=frame(13,FactoryFact::Empty);
        contradictory.own_types.push((ActorId{native:999,..ACTOR},42));
        assert_eq!(book.abandoned(VEHICLE,&contradictory),None);
        assert_eq!(book.abandoned(VEHICLE,&frame(13,FactoryFact::Empty)),Some((TRAIN,10)));
        book.release_abandoned(VEHICLE);
        assert_eq!(book.abandoned(VEHICLE,&frame(14,FactoryFact::Empty)),None);
    }

    #[test]
    fn round19_early_candidates_are_bounded_and_cannot_cross_creation_or_attempt() {
        let mut book=Book::default();
        book.submitted(VEHICLE,TRAIN,Some(TICKET),&frame(10,FactoryFact::Empty));
        for raw in 100..108 {assert!(book.record_abandonment(12,raw));}
        assert!(!book.record_abandonment(12,999)); // full staging window
        book.dispatch(ACTOR,TRAIN,receipt(TICKET,Some(999),true));
        assert_eq!(book.abandoned(VEHICLE,&frame(13,FactoryFact::Empty)),None);
        let newer=NativeTicket{key:20_u64<<32,..TICKET};
        book.submitted(VEHICLE,TRAIN,Some(newer),&frame(20,FactoryFact::Empty));
        assert!(!book.record_abandonment(12,999)); // old attempt
        assert!(book.record_abandonment(21,999));
        book.dispatch(ACTOR,TRAIN,NativeDispatchReceipt{tick:22,..receipt(newer,Some(999),true)});
        assert_eq!(book.abandoned(VEHICLE,&frame(23,FactoryFact::Empty)),None);
        assert!(!book.record_abandonment(21,999)); // before native creation
        assert!(book.record_abandonment(23,999));
        assert_eq!(book.abandoned(VEHICLE,&frame(24,FactoryFact::Empty)),Some((TRAIN,20)));
    }

    #[test]
    fn round19_refused_collection_can_bind_earlier_exact_discard() {
        let mut book=Book::default();
        book.submitted(VEHICLE,COLLECT,Some(TICKET),&frame(10,held(999,0,true)));
        assert!(book.record_abandonment(11,999));
        book.dispatch(ACTOR,COLLECT,NativeDispatchReceipt{tick:12,..receipt(TICKET,None,false)});
        assert_eq!(book.abandoned(VEHICLE,&frame(13,FactoryFact::Empty)),Some((COLLECT,10)));
    }

    #[test]
    fn full_refusal_requires_unchanged_exact_lane_and_preserves_paid_identity() {
        let mut book = Book::default();
        book.submitted(VEHICLE,TRAIN,Some(TICKET),&frame(10,FactoryFact::Empty));
        book.dispatch(ACTOR,TRAIN,receipt(TICKET,None,false));
        assert!(!book.refused(VEHICLE,TRAIN,10,&frame(12,FactoryFact::Unknown)));
        assert!(!book.refused(VEHICLE,TRAIN,10,&frame(12,held(999,20,false))));
        assert!(book.refused(VEHICLE,TRAIN,10,&frame(12,FactoryFact::Empty)));
        book.release_refused(VEHICLE,TRAIN);
        // A paid, preexisting product may be collected, but a refused
        // collection cannot be retried against a different held copy.
        let ready = frame(13,held(999,0,true));
        let ticket = NativeTicket { key: 13_u64 << 32, ..TICKET };
        assert!(book.permits(VEHICLE,COLLECT,&ready));
        book.submitted(VEHICLE,COLLECT,Some(ticket),&ready);
        book.dispatch(ACTOR,COLLECT,NativeDispatchReceipt {tick:14,..receipt(ticket,None,false)});
        assert!(!book.refused(VEHICLE,COLLECT,13,&frame(15,held(1000,0,true))));
        assert!(book.refused(VEHICLE,COLLECT,13,&frame(15,held(999,0,true))));
        book.release_refused(VEHICLE,COLLECT);
        assert!(book.permits(VEHICLE,COLLECT,&frame(16,held(999,0,true))));
        assert!(!book.permits(VEHICLE,COLLECT,&frame(16,held(1000,0,true))));
    }

    #[test]
    fn birth_requires_bound_receipt_valid_tick_and_never_settles_debt_or_delivery() {
        let mut book = Book::default();
        book.submitted(VEHICLE,TRAIN,Some(TICKET),&frame(10,FactoryFact::Empty));
        // Without a bound receipt, even a complete product census cannot
        // settle. Early Birth staging is covered in the following test.
        assert_eq!(book.delivery_entity(VEHICLE,TRAIN,10,&frame(13,FactoryFact::Empty)),None);
        book.dispatch(ACTOR,TRAIN,receipt(TICKET,Some(999),true));
        assert!(!book.observe_birth(10,999,Some(706)),"at <= sent / before receipt is invalid");
        assert!(!book.observe_birth(14,1000,Some(706)),"unbound serial is refused");
        assert!(!book.observe_birth(14,999,Some(999)),"producer cannot equal the new object");
        assert!(book.observe_birth(15,999,Some(706)));
        assert_eq!(book.tracks.get(&VEHICLE).and_then(|t|t.born),Some((15,Some(706))));
        assert!(book.observe_birth(15,999,Some(706)),"duplicate exact fact is idempotent");
        assert!(!book.observe_birth(16,999,Some(707)),"conflicting fact cannot rewrite witness");
        // Birth is not delivery/payment evidence: an empty census is still unpaid.
        let empty = frame(20,FactoryFact::Empty);
        assert!(!book.paid(VEHICLE,42,10,&empty));
        assert_eq!(book.reserve(VEHICLE,42,10,1000,&empty),1000);
        assert_eq!(book.delivery_entity(VEHICLE,TRAIN,10,&empty),None);
        // The original census rule can still prove delivery; absence cannot.
        let mut ready = frame(21,held(999,0,true));
        assert!(book.paid(VEHICLE,42,10,&ready));
        assert_eq!(book.delivery_entity(VEHICLE,TRAIN,10,&ready),None);
        ready.own_handles=vec![999];
        ready.own_types=vec![(ActorId{session:1,native:999,incarnation:1},42)];
        assert_eq!(book.delivery_entity(VEHICLE,TRAIN,10,&ready),Some(999));
        }

    #[test]
    fn birth_is_consumed_for_delivery_pre_or_post_dispatch_and_conservative() {
        let base=|now:Tick,handles:Vec<i64>,types:Vec<(ActorId,i64)>|{
            let mut f=frame(now,FactoryFact::Empty);
            f.own_handles=handles;f.own_types=types;f
        };
        let own=|h:Vec<i64>,t:Vec<(ActorId,i64)>| (h,t);
        let full=own(vec![706,999],vec![(ActorId{native:706,..ACTOR},80),(ActorId{native:999,..ACTOR},42)]);
        let only=own(vec![999],vec![(ActorId{native:999,..ACTOR},42)]);
        // Legacy book with no Birth feed: existing census rule still applies.
        let mut legacy=Book::default();
        legacy.submitted(VEHICLE,TRAIN,Some(TICKET),&frame(10,FactoryFact::Empty));
        legacy.dispatch(ACTOR,TRAIN,receipt(TICKET,Some(999),true));
        assert!(legacy.delivered(VEHICLE,TRAIN,42,&BTreeSet::new(),10,&base(14,full.0.clone(),full.1.clone())));
        // Birth BEFORE dispatch binds to the later exact receipt entity.
        let mut book=Book::default();
        book.submitted(VEHICLE,TRAIN,Some(TICKET),&frame(10,FactoryFact::Empty));
        assert!(book.observe_birth(12,999,Some(706)),"early Birth staged");
        assert!(!book.delivered(VEHICLE,TRAIN,42,&BTreeSet::new(),10,&base(13,full.0.clone(),full.1.clone())),
            "no bound receipt yet: Birth alone never delivers");
        book.dispatch(ACTOR,TRAIN,receipt(TICKET,Some(999),true));
        assert!(book.delivered(VEHICLE,TRAIN,42,&BTreeSet::new(),10,&base(14,full.0.clone(),full.1.clone())));
        // Factory handoff/tether projected in the economy frame withholds
        // delivery until the unit is released by its producer.
        let mut tethered=base(14,full.0.clone(),full.1.clone());
        let mut econ=crate::ra2::runtime::economy_ops::Frame{at:14,..Default::default()};
        econ.handoffs.push((999,706));
        tethered.aux_production.economy=Some(econ);
        assert!(!book.delivered(VEHICLE,TRAIN,42,&BTreeSet::new(),10,&tethered));
        // The exact own-at-Birth producer may have been destroyed or
        // captured since delivery. A complete exact census plus bound receipt
        // still settles; a lingering handoff or incomplete census cannot.
        assert!(book.delivered(VEHICLE,TRAIN,42,&BTreeSet::new(),10,&base(14,only.0.clone(),only.1.clone())));
        let mut partial=base(14,only.0.clone(),only.1.clone());
        partial.own_pages=0;
        assert!(!book.delivered(VEHICLE,TRAIN,42,&BTreeSet::new(),10,&partial));
        let mut lost_but_tethered=base(14,only.0.clone(),only.1.clone());
        lost_but_tethered.aux_production.economy=tethered.aux_production.economy.clone();
        assert!(!book.delivered(VEHICLE,TRAIN,42,&BTreeSet::new(),10,&lost_but_tethered));
        // Once a Birth feed is seen, a different/absent serial can never be
        // delivered by census alone (conservative unknown, never guessed).
        let mut other=Book::default();
        other.submitted(VEHICLE,TRAIN,Some(TICKET),&frame(10,FactoryFact::Empty));
        assert!(other.observe_birth(12,998,Some(706)));
        other.dispatch(ACTOR,TRAIN,receipt(TICKET,Some(999),true));
        assert!(!other.delivered(VEHICLE,TRAIN,42,&BTreeSet::new(),10,&base(14,full.0.clone(),full.1.clone())));
        // Duplicate/conflict/late Birth handling.
        let mut dup=Book::default();
        dup.submitted(VEHICLE,TRAIN,Some(TICKET),&frame(10,FactoryFact::Empty));
        dup.dispatch(ACTOR,TRAIN,receipt(TICKET,Some(999),true));
        assert!(dup.observe_birth(15,999,Some(706)));
        assert!(dup.observe_birth(15,999,Some(706)),"duplicate idempotent");
        assert!(!dup.observe_birth(16,999,Some(707)),"conflict refused");
        assert!(!dup.observe_birth(9,999,Some(706)),"at <= sent invalid");
    }

    #[test]
    fn production_commitment_uses_observed_balances_and_blocks_unknown_lines() {
        let empty = frame(20, FactoryFact::Empty);
        assert_eq!(empty.native_production.unwrap().production_commitment(), 0);
        let pending = frame(20, held(999, 310, false));
        assert_eq!(pending.native_production.unwrap().commitment_lines()[2],
            ProductionLineCommit { object_present: true, balance: 310, queued: vec![] });
        assert_eq!(pending.native_production.unwrap().production_commitment(), 310);
        // A paid ready product has zero balance and owes nothing.
        let paid = frame(20, held(999, 0, true));
        assert_eq!(paid.native_production.unwrap().production_commitment(), 0);
        // Cleared held-object pointer / unreadable line is not zero debt.
        let unknown = frame(20, FactoryFact::Unknown);
        assert_eq!(unknown.native_production.unwrap().production_commitment(), i32::MAX);
        // Negative stale balance is clamped; multi-line totals saturate.
        let negative = frame(20, held(999, -50, false));
        assert_eq!(negative.native_production.unwrap().production_commitment(), 0);
        let mut mixed = Facts([FactoryFact::Empty; 6]);
        mixed.0[2] = held(999, 310, false);
        mixed.0[3] = held(998, 0, true);
        assert_eq!(mixed.production_commitment(), 310);
        mixed.0[4] = FactoryFact::Unknown;
        assert_eq!(mixed.production_commitment(), i32::MAX);
        // Budget helper keeps the larger of runtime-tracked and native-bound.
        assert_eq!(committed_with_native(500, &empty), 500);
        assert_eq!(committed_with_native(500, &pending), 500);
        let expensive = frame(20, held(999, 1200, false));
        assert_eq!(committed_with_native(500, &expensive), 1200);
        assert_eq!(committed_with_native(500, &unknown), i64::from(i32::MAX));
        let mut legacy = frame(20, FactoryFact::Empty);
        legacy.native_production = None;
        assert_eq!(native_production_commitment(&legacy), None);
    }
    #[test]
    fn queue_commit_unknown_count_is_conservative_without_breaking_empty_or_ready() {
        let empty = frame(20, FactoryFact::Empty);
        let z: [QueueCommit; 6] = std::array::from_fn(|_| QueueCommit::Empty);
        assert_eq!(empty.native_production.unwrap().production_commitment_with_queues(z.clone()), 0);
        // A positive queue count with no individual costs is unknown, even
        // for an Empty/Ready line: never treat it as zero.
        let mut q = z.clone();
        q[2] = QueueCommit::from_count(1);
        assert_eq!(q[2].clone(), QueueCommit::CountOnly(1));
        assert_eq!(empty.native_production.unwrap().production_commitment_with_queues(q), i32::MAX);
        let paid = frame(20, held(999, 0, true));
        assert_eq!(paid.native_production.unwrap().production_commitment_with_queues(z.clone()), 0);
        let mut q = z.clone();
        q[2] = QueueCommit::CountOnly(2);
        assert_eq!(paid.native_production.unwrap().production_commitment_with_queues(q), i32::MAX);
        let pending = frame(20, held(999, 310, false));
        let mut q = z.clone();
        q[2] = QueueCommit::from_count(0);
        assert_eq!(pending.native_production.unwrap().production_commitment_with_queues(q), 310);
        let mut q = z.clone();
        q[2] = QueueCommit::Entries(vec![Some(1200)]);
        assert_eq!(pending.native_production.unwrap().production_commitment_with_queues(q), 1510);
        let mut q = z.clone();
        q[2] = QueueCommit::Entries(vec![Some(1200), None]);
        assert_eq!(pending.native_production.unwrap().production_commitment_with_queues(q), i32::MAX);
        let mut q = z.clone();
        q[2] = QueueCommit::Unknown;
        assert_eq!(paid.native_production.unwrap().production_commitment_with_queues(q), i32::MAX);
    }
    #[test]
    fn aux_frame_queue_observation_feeds_native_commitment() {
        let z:[QueueCommit;6]=std::array::from_fn(|_| QueueCommit::Empty);
        let mut pending=frame(20,held(999,310,false));
        pending.aux_production.line_queues=Some(z.clone());
        assert_eq!(native_production_commitment(&pending),Some(310));
        let mut q=z.clone();
        q[2]=QueueCommit::from_count(1);
        pending.aux_production.line_queues=Some(q);
        assert_eq!(native_production_commitment(&pending),Some(i64::from(i32::MAX)));
        let mut paid=frame(20,held(999,0,true));
        paid.aux_production.line_queues=Some(z.clone());
        assert_eq!(native_production_commitment(&paid),Some(0));
        let mut q=z.clone();
        q[2]=QueueCommit::Unknown;
        paid.aux_production.line_queues=Some(q);
        assert_eq!(native_production_commitment(&paid),Some(i64::from(i32::MAX)));
        // Missing projection preserves legacy held-balance behavior.
        let plain=frame(20,held(999,310,false));
        assert_eq!(native_production_commitment(&plain),Some(310));
        // Same tracked balance in base and native is counted once (max, not sum).
        assert_eq!(committed_with_native(310,&plain),310);
        let mut same=plain;
        same.aux_production.line_queues=Some(std::array::from_fn(|_| QueueCommit::Empty));
        assert_eq!(committed_with_native(310,&same),310);
    }
    #[test]
    fn queued_line_blocks_new_purchase_and_refusal_settlement() {
        let z:[QueueCommit;6]=std::array::from_fn(|_| QueueCommit::Empty);
        let mut empty=frame(10,FactoryFact::Empty);
        empty.aux_production.line_queues=Some(z.clone());
        let mut book=Book::default();
        assert!(book.permits(VEHICLE,TRAIN,&empty));
        let mut busy=frame(11,FactoryFact::Empty);
        let mut q=z.clone();q[2]=QueueCommit::CountOnly(1);
        busy.aux_production.line_queues=Some(q);
        assert!(!book.permits(VEHICLE,TRAIN,&busy),"positive queued count blocks new purchase");
        let mut unknown=frame(12,FactoryFact::Empty);
        let mut q=z.clone();q[2]=QueueCommit::Unknown;
        unknown.aux_production.line_queues=Some(q);
        assert!(!book.permits(VEHICLE,TRAIN,&unknown),"unreadable queue blocks new purchase");
        let mut entries=frame(13,FactoryFact::Empty);
        let mut q=z.clone();q[2]=QueueCommit::Entries(vec![Some(700)]);
        entries.aux_production.line_queues=Some(q);
        assert!(!book.permits(VEHICLE,TRAIN,&entries),"nonempty exact queue blocks purchase");
        let mut zero=frame(14,FactoryFact::Empty);
        let mut q=z.clone();q[2]=QueueCommit::CountOnly(0);
        zero.aux_production.line_queues=Some(q);
        assert!(book.permits(VEHICLE,TRAIN,&zero),"observed zero queue is idle");
        // Refusal settlement also requires observed idle queue, not active Empty alone.
        book.submitted(VEHICLE,TRAIN,Some(TICKET),&empty);
        book.dispatch(ACTOR,TRAIN,receipt(TICKET,None,false));
        assert!(!book.refused(VEHICLE,TRAIN,10,&unknown));
        let mut clean=frame(15,FactoryFact::Empty);
        clean.aux_production.line_queues=Some(z);
        assert!(book.refused(VEHICLE,TRAIN,10,&clean));
    }
    #[test]
    fn queue_gate_only_blocks_matching_purchase_and_leaves_ready_collection_other_lanes() {
        let z:[QueueCommit;6]=std::array::from_fn(|_| QueueCommit::Empty);
        let mut f=frame(10,FactoryFact::Empty);
        let mut q=z.clone();q[1]=QueueCommit::CountOnly(1); // Defense lane queued
        f.aux_production.line_queues=Some(q);
        let mut book=Book::default();
        assert!(book.permits(VEHICLE,TRAIN,&f),"other lane queue must not block vehicle purchase");
        assert!(!book.permits(CommandScope::Defense,Order::QueueDefense(10),&f),
            "matching defense queue blocks defense purchase");
        // Ready collection remains allowed; queue count is a purchase gate.
        let mut ready=frame(14,held(999,0,true));
        let mut q=z.clone();q[2]=QueueCommit::CountOnly(1);
        ready.aux_production.line_queues=Some(q);
        assert!(book.permits(VEHICLE,COLLECT,&ready));
        book.submitted(VEHICLE,TRAIN,Some(TICKET),&frame(10,FactoryFact::Empty));
        book.dispatch(ACTOR,TRAIN,receipt(TICKET,Some(999),true));
        assert!(book.paid(VEHICLE,42,10,&ready));
    }
    #[test]
    fn queue_zero_and_paid_ready_do_not_disturb_service_or_other_commitments() {
        let z:[QueueCommit;6]=std::array::from_fn(|_| QueueCommit::Empty);
        let mut pending=frame(20,held(999,310,false));
        pending.aux_production.line_queues=Some(z.clone());
        assert_eq!(committed_with_native(800,&pending),800,
            "queue zero keeps runtime tracked service/defense reserve, no double count");
        let mut paid=frame(20,held(999,0,true));
        paid.aux_production.line_queues=Some(z.clone());
        assert_eq!(committed_with_native(800,&paid),800);
        let mut empty=frame(20,FactoryFact::Empty);
        empty.aux_production.line_queues=Some(z.clone());
        assert_eq!(committed_with_native(800,&empty),800);
        // Unknown queue on any observed lane (including Aircraft) is conservative MAX.
        let mut q=z;q[5]=QueueCommit::Unknown;
        pending.aux_production.line_queues=Some(q);
        assert_eq!(committed_with_native(800,&pending),i64::from(i32::MAX));
    }
    #[test]
    fn queued_cost_entries_commit_total_without_double_count() {
        let z:[QueueCommit;6]=std::array::from_fn(|_| QueueCommit::Empty);
        let mut q=z.clone();q[2]=QueueCommit::Entries(vec![Some(1200)]);
        // Active unpaid balance 310 + queued current Cost_Of total 1200.
        let mut pending=frame(20,held(999,310,false));
        pending.aux_production.line_queues=Some(q.clone());
        assert_eq!(native_production_commitment(&pending),Some(1510));
        assert_eq!(committed_with_native(800,&pending),1510,"native total exceeds base once");
        let mut empty=frame(20,FactoryFact::Empty);
        empty.aux_production.line_queues=Some(q);
        assert_eq!(native_production_commitment(&empty),Some(1200),"queue total only when no held product");
        assert_eq!(committed_with_native(1200,&empty),1200,"equal base/native not doubled");
        assert_eq!(committed_with_native(0,&empty),1200);
        // A positive count with current cost 0 still blocks purchase while adding 0 credits.
        let mut qz=z;qz[2]=QueueCommit::Entries(vec![Some(0)]);
        let mut zero=frame(20,FactoryFact::Empty);
        zero.aux_production.line_queues=Some(qz);
        assert_eq!(native_production_commitment(&zero),Some(0));
        assert!(!Book::default().permits(VEHICLE,TRAIN,&zero));
    }
    #[test]
    fn replay_lifecycle_births_restores_detached_birth_witness_into_bound_track(){
        let mut r=Runtime::new(30,1,1);
        r.production.submitted(VEHICLE,TRAIN,Some(TICKET),&frame(10,FactoryFact::Empty));
        r.production.dispatch(ACTOR,TRAIN,receipt(TICKET,Some(999),true));
        let mut archive=r.suspend_lifecycle();
        // A Birth event observed while the run was detached lives only in the
        // lifecycle archive (SuspendedOrders has no Book forwarding yet).
        assert!(archive.object_born(35,999,Some(706)));
        let mut restored=Runtime::new(30,1,1);
        restored.production.submitted(VEHICLE,TRAIN,Some(TICKET),&frame(10,FactoryFact::Empty));
        restored.production.dispatch(ACTOR,TRAIN,receipt(TICKET,Some(999),true));
        assert!(restored.production.tracks.get(&VEHICLE).and_then(|t|t.born).is_none());
        restored.restore_lifecycle(archive);
        restored.replay_lifecycle_births();
        assert_eq!(restored.production.tracks.get(&VEHICLE).and_then(|t|t.born),
            Some((35,Some(706))),"restored Birth witness binds to the exact product serial");
    }
}

#[cfg(test)]
mod regional_routing_tests{
    use super::*;
    use crate::core::{Authority,Fact,NativeDispatchState,snapshot::SnapshotStamp};
    use crate::ra2::{CellKey,runtime::{Asset,AuxiliaryLines,Role,reinforce::Product,aux_production}};
    const TICKET:NativeTicket=NativeTicket{owner:1,key:10u64<<32};
    fn actor(raw:i64)->ActorId{ActorId{session:1,native:raw,incarnation:1}}
    fn prod(raw:i64,scope:CommandScope,primary:bool,selectable:bool,health:u16)->RegionalProducerFact{
        RegionalProducerFact{id:actor(raw),ty:100+raw,scope,cell:(raw as u16,10),primary,selectable,
            controllable:true,health_permille:health,handoff:false,same_primary_group:true}
    }
    fn producers()->Vec<RegionalProducerFact>{
        vec![prod(10,CommandScope::Vehicle,true,false,900),
             prod(11,CommandScope::Vehicle,false,true,800)]
    }
    fn rframe(at:Tick,p:Vec<RegionalProducerFact>)->RegionalProductionFrame{
        RegionalProductionFrame{at,complete:true,combat_complete:false,engineer_complete:false,
            producers:p,..Default::default()}
    }
    fn host(now:Tick,p:&[RegionalProducerFact])->HostSnapshot{
        let mut auth=Authority{epoch:1,..Default::default()};
        for row in p{auth.allowed.insert((row.id,Domain::Production));}
        let assets:Vec<_>=p.iter().map(|row|Asset{id:row.id,ty:row.ty,role:Role::Yard,
            cell:CellKey::at(row.cell.0,row.cell.1),ready:true,radar:false}).collect();
        let own_handles=p.iter().map(|row|row.id.native).collect();
        let own_types=p.iter().map(|row|(row.id,row.ty)).collect();
        let mut aux=aux_production::Frame{line_queues:Some(std::array::from_fn(|_|QueueCommit::Empty)),..Default::default()};
        HostSnapshot{stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            native_production:Some(Facts([FactoryFact::Empty;6])),
            own_handles,own_types,own_pages:1,autonomous:true,cash:9000,power:Some(100),now,auth,
            assets,offers:vec![],auxiliary:AuxiliaryLines::default(),
            native_land:Some((Line::Empty,Line::Empty)),defense:Default::default(),aux_production:aux,
            line:Line::Empty,site:None,front:None,district:None}
    }
    fn combat_frame(at:Tick,p:Vec<RegionalProducerFact>)->RegionalProductionFrame{
        let mut f=rframe(at,p);
        f.combat_complete=true;
        f.types.push(RegionalTypePolicy{ty:42,scope:CommandScope::Vehicle,combat:true,eligible_producers:vec![actor(10),actor(11)],eligible_producers_complete:false,
            engineer:false,agent:false,harvester:false,naval:false,jumpjet:false,
            balloon_hover:false,ferry:false,yard_maker:false,suicide:false,irreplaceable:false});
        f.targets.push(RegionalFrontTarget{target:900,target_ty:88,cell:(40,40),building:true,
            required:1,assigned:0});
        for (id,dist) in [(actor(10),20),(actor(11),5)]{
            f.routes.push(RegionalCombatRoute{ty:42,producer:id,target:900,target_cell:(40,40),
                target_ty:88,target_building:true,compatible:true,reachable:true,safe:true,distance:dist});
        }
        f
    }
    #[test]
    fn switchable_options_keep_current_primary_first_and_only_admit_safe_alternatives(){
        assert!(regional_switchable(CommandScope::Infantry));
        assert!(regional_switchable(CommandScope::Vehicle));
        assert!(regional_switchable(CommandScope::Naval));
        assert!(!regional_switchable(CommandScope::Building));
        assert!(!regional_switchable(CommandScope::Aircraft));
        let p=producers();let fr=rframe(30,p.clone());let f=host(30,&p);
        assert_eq!(regional_options(&fr,CommandScope::Vehicle,&f,false,None,30),
            vec![actor(10),actor(11)]);
        // Building/Aircraft never switch even with a candidate fact.
        assert_eq!(regional_options(&fr,CommandScope::Building,&f,false,None,30),Vec::new());
        let mut aircraft=fr.clone();
        aircraft.producers=vec![prod(20,CommandScope::Aircraft,true,false,900),
            prod(21,CommandScope::Aircraft,false,true,900)];
        let af=host(30,&aircraft.producers);
        assert_eq!(regional_options(&aircraft,CommandScope::Aircraft,&af,false,None,30),vec![actor(20)]);
        // Any unsafe candidate condition returns only the current producer.
        let cases:[fn(&mut RegionalProducerFact);5]=[
            |p|p.selectable=false,|p|p.controllable=false,|p|p.handoff=true,
            |p|p.same_primary_group=false,|p|p.health_permille=499];
        for mutate in cases {
            let mut alt=p.clone();mutate(&mut alt[1]);
            let fr=rframe(30,alt.clone());let f=host(30,&alt);
            assert_eq!(regional_options(&fr,CommandScope::Vehicle,&f,false,None,30),vec![actor(10)]);
        }
        let mut two=p.clone();two[1].primary=true;
        assert!(regional_options(&rframe(30,two.clone()),CommandScope::Vehicle,
            &host(30,&two),false,None,30).is_empty(),"ambiguous primary facts rejected");
        // Pending primary change / cooldown / current handoff/control block all switches.
        assert_eq!(regional_options(&fr,CommandScope::Vehicle,&f,true,None,30),vec![actor(10)]);
        assert_eq!(regional_options(&fr,CommandScope::Vehicle,&f,false,Some(450),30),vec![actor(10)]);
        let mut blocked=p.clone();blocked[0].handoff=true;let fr=rframe(30,blocked.clone());
        assert_eq!(regional_options(&fr,CommandScope::Vehicle,&host(30,&blocked),false,None,30),vec![actor(10)]);
        let mut hand=p.clone();hand[0].controllable=false;let fr=rframe(30,hand.clone());
        assert_eq!(regional_options(&fr,CommandScope::Vehicle,&host(30,&hand),false,None,30),vec![actor(10)]);
    }
    #[test]
    fn hint_route_waits_for_admission_and_refusal_discards_proposal(){
        let mut book=Book::default();
        let p=producers();let fr=rframe(30,p.clone());let f=host(30,&p);
        book.regional_hint(30,42,actor(11));
        let out=book.regional_route_queues(&fr,&f,&[RegionalDecision{ty:42,scope:CommandScope::Vehicle}],
            &RegionalContext::default());
        assert_eq!(out,vec![RegionalProposal{scope:CommandScope::Vehicle,ty:42,producer:actor(11),
            current:actor(10),combat_target:None}]);
        assert!(book.regional.queued_routes.is_empty(),"hint has no combat target");
        assert!(book.regional.pending.contains_key(&CommandScope::Vehicle));
        assert!(book.regional_route_queues(&fr,&f,
            &[RegionalDecision{ty:42,scope:CommandScope::Vehicle}],&RegionalContext::default()).is_empty(),
            "pending change serializes duplicate proposal");
        // Refused admission discards both pending and cooldown state.
        book.regional_settle_admission(42,30,false);
        assert!(book.regional.pending.is_empty());
        assert!(!book.regional.next_change.contains_key(&CommandScope::Vehicle));
        // Cool-down still blocks until now>=at+450 when proposal wasn't discarded.
        let out2=book.regional_route_queues(&fr,&f,
            &[RegionalDecision{ty:42,scope:CommandScope::Vehicle}],&RegionalContext::default());
        assert_eq!(out2.len(),1);
        book.regional_settle_admission(42,30,true);
        assert!(book.regional.next_change.get(&CommandScope::Vehicle).is_some());
    }
    #[test]
    fn combat_route_binds_dispatch_product_and_only_counts_real_delivery_after_handoff(){
        let mut book=Book::default();
        let p=producers();let fr=combat_frame(30,p.clone());let f=host(30,&p);
        book.submitted(CommandScope::Vehicle,Order::Train(42,Product::Armor),Some(TICKET),&f);
        let out=book.regional_route_queues(&fr,&f,&[RegionalDecision{ty:42,scope:CommandScope::Vehicle}],
            &RegionalContext::default());
        assert_eq!(out.len(),1);assert_eq!(out[0].producer,actor(11));assert_eq!(out[0].combat_target,Some(900));
        assert_eq!(book.regional.queued_routes.get(&CommandScope::Vehicle).map(|r|(r.producer,r.target,r.admitted)),
            Some((actor(11),Some(900),false)));
        // Admission is settled in the proposal frame before observation:
        // an unadmitted route is discarded by observe_deliveries.
        book.regional_settle_admission(42,30,true);
        // Queued request is not a delivery.
        let early=book.regional_observe_deliveries(&fr,&f);
        assert!(early.is_empty());
        let receipt=NativeDispatchReceipt{ticket:TICKET,tick:31,state:NativeDispatchState::ReceiverResults,
            requested:1,applied:1,refused:0,product_entity:Some(500)};
        book.dispatch(actor(10),Order::Train(42,Product::Armor),receipt);
        let route=book.regional.queued_routes.get(&CommandScope::Vehicle).expect("bound route");
        assert_eq!((route.attempt,route.product),(Some(TICKET.key),Some(500)));
        let mut f45=host(45,&p);
        f45.own_handles.push(500);f45.own_types.push((actor(500),42));
        f45.aux_production.economy=Some(super::super::economy_ops::Frame{at:45,
            handoffs:vec![(500,11)],..Default::default()});
        let fr45=combat_frame(45,p.clone());
        let out=book.regional_observe_deliveries(&fr45,&f45);
        assert!(out.is_empty(),"factory handoff still holds product");
        assert!(book.regional.deliveries.contains_key(&500));
        let mut f46=host(46,&p);f46.own_handles.push(500);f46.own_types.push((actor(500),42));
        let fr46=combat_frame(46,p.clone());
        let out=book.regional_observe_deliveries(&fr46,&f46);
        assert_eq!(out,vec![RegionalDelivery{actor:500,type_id:42,target:900,producer:actor(11),at:46}]);
        // Wrong type/ownership never counts as delivery.
        let mut book2=Book::default();
        let out=book2.regional_route_queues(&fr,&f,
            &[RegionalDecision{ty:42,scope:CommandScope::Vehicle}],&RegionalContext::default());
        book2.regional_settle_admission(42,30,true);
        book2.regional.queued_routes.get_mut(&CommandScope::Vehicle).unwrap().product=Some(600);
        let mut wrong=host(45,&p);wrong.own_handles.push(600);wrong.own_types.push((actor(600),99));
        assert!(book2.regional_observe_deliveries(&combat_frame(45,p.clone()),&wrong).is_empty());
        let _=out;
    }
    #[test]
    fn engineer_producer_prefers_material_approach_saving_and_compat_flags(){
        let p=producers();let mut fr=rframe(30,p.clone());
        fr.engineer_complete=true;
        fr.engineer_routes=vec![
            RegionalEngineerRoute{ty:50,producer:actor(10),site:77,site_cell:(40,40),
                reachable:true,safe_from:true,safe_to_site:true,distance:10},
            RegionalEngineerRoute{ty:50,producer:actor(11),site:77,site_cell:(40,40),
                reachable:true,safe_from:true,safe_to_site:true,distance:9}];
        let ids=vec![actor(10),actor(11)];
        // 9+8 >= current 10: current wins a close tie.
        assert_eq!(regional_engineer_producer(&fr,50,77,&ids),Some(actor(10)));
        fr.engineer_routes[1].distance=1;
        assert_eq!(regional_engineer_producer(&fr,50,77,&ids),Some(actor(11)));
        fr.engineer_complete=false;
        assert_eq!(regional_engineer_producer(&fr,50,77,&ids),None);
    }
    #[test]
    fn engineer_source_consumes_complete_objective_routes_and_old_host_falls_back(){
        let p=vec![prod(10,CommandScope::Infantry,true,false,900),
            prod(11,CommandScope::Infantry,false,true,800)];
        let mut fr=rframe(30,p.clone());
        fr.engineer_complete=true;
        fr.types.push(RegionalTypePolicy{ty:50,scope:CommandScope::Infantry,combat:false,
            engineer:true,agent:false,harvester:false,naval:false,jumpjet:false,
            balloon_hover:false,ferry:false,yard_maker:false,suicide:false,irreplaceable:false,
            eligible_producers:vec![actor(10),actor(11)],eligible_producers_complete:false});
        fr.targets.push(RegionalFrontTarget{target:77,target_ty:88,cell:(40,40),
            building:true,required:1,assigned:0});
        fr.engineer_routes=vec![
            RegionalEngineerRoute{ty:50,producer:actor(10),site:77,site_cell:(40,40),
                reachable:true,safe_from:true,safe_to_site:true,distance:10},
            RegionalEngineerRoute{ty:50,producer:actor(11),site:77,site_cell:(40,40),
                reachable:true,safe_from:true,safe_to_site:true,distance:1}];
        let f=host(30,&p);
        let book=Book::default();
        assert_eq!(book.regional_engineer_source(&fr,&f,50,77),Some(Some(actor(11))));
        // No visible building target projection (bridge/repair objective) or
        // incomplete engineer facts keep legacy provider selection.
        let mut no_target=fr.clone();no_target.targets.clear();
        assert_eq!(book.regional_engineer_source(&no_target,&f,50,77),None);
        let mut incomplete=fr.clone();incomplete.engineer_complete=false;
        assert_eq!(book.regional_engineer_source(&incomplete,&f,50,77),None);
        let mut non_engineer=fr.clone();non_engineer.types[0].engineer=false;
        assert_eq!(book.regional_engineer_source(&non_engineer,&f,50,77),None);
        // Every route unreachable => applicable but conservatively no source.
        let mut unreachable=fr.clone();
        for r in &mut unreachable.engineer_routes{r.reachable=false;}
        assert_eq!(book.regional_engineer_source(&unreachable,&f,50,77),Some(None));
    }
    #[test]
    fn hint_from_previous_decision_frame_is_consumed_on_the_next_frame_only(){
        let p=producers();
        let mut book=Book::default();
        book.regional_hint(30,42,actor(11));
        let fr31=rframe(31,p.clone());let f31=host(31,&p);
        let out=book.regional_route_queues(&fr31,&f31,
            &[RegionalDecision{ty:42,scope:CommandScope::Vehicle}],&RegionalContext::default());
        assert_eq!(out.len(),1);assert_eq!(out[0].producer,actor(11));
        // A two-frame-old hint is stale and dropped.
        let mut book=Book::default();
        book.regional_hint(30,42,actor(11));
        let fr33=rframe(33,p.clone());let f33=host(33,&p);
        let out=book.regional_route_queues(&fr33,&f33,
            &[RegionalDecision{ty:42,scope:CommandScope::Vehicle}],&RegionalContext::default());
        assert!(out.is_empty(),"stale two-frame-old hint must not redirect the queue");
    }
    #[test]
    fn combat_producer_excludes_noncombat_traits_and_near_tie(){
        let p=producers();let fr=combat_frame(30,p);
        let ids=vec![actor(10),actor(11)];
        assert_eq!(regional_combat_producer(&fr,42,&ids).map(|(id,_)|id),Some(actor(11)));
        let mut eng=fr.clone();eng.types[0].engineer=true;
        assert!(regional_combat_producer(&eng,42,&ids).is_none());
        let mut noncombat=fr.clone();noncombat.types[0].combat=false;
        assert!(regional_combat_producer(&noncombat,42,&ids).is_none());
        let mut tie=fr.clone();tie.routes[0].distance=13; // alt 5+8=13 not < current13
        assert!(regional_combat_producer(&tie,42,&ids).is_none());
        let mut incomplete=fr;incomplete.combat_complete=false;
        assert!(regional_combat_producer(&incomplete,42,&ids).is_none());
    }
    #[test]
    fn w15_toggle_primary_collect_commit_and_failure_rollback(){
        use crate::core::{CommandSink,NativeTicket};
        struct Gate{ticket:NativeTicket,accept:bool,orders:Vec<Order>}
        impl CommandSink<Order> for Gate{
            fn submit(&mut self,_:ActorId,_:&Order)->bool{panic!("ticket required")}
            fn submit_with_ticket(&mut self,_:ActorId,o:&Order)->(bool,Option<NativeTicket>){
                self.orders.push(*o);(self.accept,self.accept.then_some(self.ticket))
            }
        }
        let p=producers();let fr=combat_frame(30,p.clone());
        let mut f=host(30,&p);
        f.aux_production.economy=Some(super::super::economy_ops::Frame{at:30,
            regional_production:Some(fr.clone()),..Default::default()});
        let mut r=Runtime::new(30,1,1);
        let mut gate=Gate{ticket:NativeTicket{owner:1,key:99},accept:true,orders:vec![]};
        r.w15_begin_frame(&f).unwrap();
        assert_eq!(r.start_toggle_primary_factory(&f,&mut gate),Report::Waiting);
        assert!(gate.orders.is_empty(),"collect submits nothing");
        assert!(r.production.regional.pending.is_empty()&&r.production.regional.queued_routes.is_empty(),
            "collect must not mutate RegionalDirector state");
        assert_eq!(r.w15_commit_main(&f,&mut gate),Report::Submitted);
        assert_eq!(gate.orders,vec![Order::TogglePrimaryFactory{ty:111,at:CellKey::at(11,10)}]);
        assert!(r.production.regional.pending.contains_key(&CommandScope::Vehicle));
        let route=r.production.regional.queued_routes.get(&CommandScope::Vehicle).expect("combat route bound");
        assert!(route.admitted&&route.producer==actor(11)&&route.target==Some(900));
        assert_eq!(route.attempt,None);
        // Same primary facts serialize duplicate proposal (no second order).
        r.w15_begin_frame(&host(30,&p)).unwrap();
        let mut f30=host(30,&p);
        f30.aux_production.economy=Some(super::super::economy_ops::Frame{at:30,
            regional_production:Some(fr.clone()),..Default::default()});
        let _=r.start_toggle_primary_factory(&f30,&mut gate);
        let _=r.w15_commit_main(&f30,&mut gate);
        assert_eq!(gate.orders.len(),1);
        // Confirming Host primary fact clears pending; current primary now 11
        // already matches the combat route so no new toggle is issued.
        let mut p2=p.clone();p2[0].primary=false;p2[1].primary=true;
        let fr2=combat_frame(40,p2.clone());
        let mut f40=host(40,&p2);
        f40.aux_production.economy=Some(super::super::economy_ops::Frame{at:40,
            regional_production:Some(fr2),..Default::default()});
        r.w15_begin_frame(&f40).unwrap();
        let _=r.start_toggle_primary_factory(&f40,&mut gate);
        let _=r.w15_commit_main(&f40,&mut gate);
        assert!(r.production.regional.pending.is_empty());
        assert_eq!(gate.orders.len(),1);
        // Rejected commit has no RegionalDirector pending/route; cooldown blocks retry.
        let mut r2=Runtime::new(30,1,1);
        let mut reject=Gate{ticket:NativeTicket{owner:1,key:100},accept:false,orders:vec![]};
        r2.w15_begin_frame(&f).unwrap();
        let _=r2.start_toggle_primary_factory(&f,&mut reject);
        let _=r2.w15_commit_main(&f,&mut reject);
        assert!(r2.production.regional.pending.is_empty()&&r2.production.regional.queued_routes.is_empty());
        assert!(r2.production.regional.next_change.get(&CommandScope::Vehicle).copied()
            .is_some_and(|u|u>=480));
        assert!(r2.l2.task_ids().into_iter().all(|t|r2.l2.task(t).is_none_or(|x|!x.state.active()||x.spec.actor!=actor(11))));
        r2.w15_begin_frame(&f).unwrap();
        let _=r2.start_toggle_primary_factory(&f,&mut reject);
        let _=r2.w15_commit_main(&f,&mut reject);
        assert_eq!(reject.orders.len(),1,"no repeat during cooldown");
    }
    #[test]
    fn eligible_producers_complete_list_and_pending_commands_block_toggle(){
        use crate::core::{CommandSink,NativeTicket};
        struct Gate{ticket:NativeTicket,orders:Vec<Order>}
        impl CommandSink<Order> for Gate{
            fn submit(&mut self,_:ActorId,_:&Order)->bool{panic!("ticket required")}
            fn submit_with_ticket(&mut self,_:ActorId,o:&Order)->(bool,Option<NativeTicket>){
                self.orders.push(*o);(true,Some(self.ticket))
            }
        }
        let p=producers();let fr=combat_frame(30,p.clone());let f=host(30,&p);
        assert_eq!(regional_eligible_producers(&fr,42,&f),vec![actor(10),actor(11)]);
        let mut projected=fr.clone();
        projected.types[0].eligible_producers=vec![actor(11),actor(99)];
        assert_eq!(regional_eligible_producers(&projected,42,&f),vec![actor(11)],
            "non-own/unknown candidates are filtered");
        // Queue/pending production commands block new toggle collect and never
        // touch RegionalDirector pending/queued state during collect.
        let mut blocked=fr.clone();blocked.pending_production_commands=true;
        let mut f2=host(30,&p);
        f2.aux_production.economy=Some(super::super::economy_ops::Frame{at:30,
            regional_production:Some(blocked),..Default::default()});
        let mut r=Runtime::new(30,1,1);
        let mut gate=Gate{ticket:NativeTicket{owner:1,key:101},orders:vec![]};
        r.w15_begin_frame(&f2).unwrap();
        let _=r.start_toggle_primary_factory(&f2,&mut gate);
        assert!(gate.orders.is_empty());
        assert!(r.production.regional.pending.is_empty()&&r.production.regional.queued_routes.is_empty());
        let _=r.w15_commit_main(&f2,&mut gate);
        assert!(gate.orders.is_empty());
        // pending_primary_commands keeps only current producer (no switch).
        let mut primary_blocked=fr.clone();primary_blocked.pending_primary_commands=true;
        let mut f3=host(30,&p);
        f3.aux_production.economy=Some(super::super::economy_ops::Frame{at:30,
            regional_production:Some(primary_blocked),..Default::default()});
        let mut r2=Runtime::new(30,1,1);
        let mut gate2=Gate{ticket:NativeTicket{owner:1,key:102},orders:vec![]};
        r2.w15_begin_frame(&f3).unwrap();
        let _=r2.start_toggle_primary_factory(&f3,&mut gate2);
        let _=r2.w15_commit_main(&f3,&mut gate2);
        assert!(gate2.orders.is_empty()&&r2.production.regional.pending.is_empty());
        // Per-type completeness gate: scope-level/old Host projection is Unknown.
        assert!(regional_eligible_producers_exact(&fr,42,&f).is_none());
        let mut exact=fr.clone();exact.types[0].eligible_producers_complete=true;
        assert_eq!(regional_eligible_producers_exact(&exact,42,&f),Some(vec![actor(10),actor(11)]));
        let mut filtered=exact.clone();filtered.types[0].eligible_producers=vec![actor(11),actor(99)];
        assert_eq!(regional_eligible_producers_exact(&filtered,42,&f),Some(vec![actor(11)]),
            "complete list still enforces own/authorized/scope filtering");
        let mut empty=exact.clone();empty.types[0].eligible_producers.clear();
        assert_eq!(regional_eligible_producers_exact(&empty,42,&f),Some(Vec::new()),
            "positive empty alternatives stay distinct from Unknown");
        assert!(regional_eligible_producers_exact(&exact,99,&f).is_none(),"absent policy stays Unknown");
    }
}
