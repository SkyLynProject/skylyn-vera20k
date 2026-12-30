//! Shared seat projection. No partial census may authorize expenditure.
use std::collections::BTreeSet;
/// Safety floor kept immediately before a native order call. The Port's
/// prechecks themselves are metered (~30-55k on a busy production yard), so
/// requiring the full survey MIN_BUDGET (90k) *after* those prechecks wrongly
/// rejects an already W15-approved order. 25k remains ample for one native
/// entry/order call; survey/Finder/apply gates keep MIN_BUDGET.
const PORT_SEND_FLOOR: i32 = 25_000;
pub(super) struct Port<'a> {
    pub(super) native_ticket: Option<skylyn::core::NativeTicket>,
    /// Per-actor authority book for live submission recheck (None only for
    /// the legacy Copilot one-task probe which has no session book).
    pub(super) authority: Option<std::rc::Rc<std::cell::RefCell<ActorAuthorityBook>>>,
    pub(super) frame:u64,
    pub(super) protected:&'a std::collections::BTreeSet<i64>,
    pub(super) identities: Option<&'a IdentityLedger>,
    /// Explicitly armed ClientCopilot single-actor probe. Only this exact
    /// ActorId may submit Request::ManualMove and bypass the ordinary
    /// unselected(exclusion) for that one user-selected unit; every other
    /// authority/owner/group/hold/identity/budget/frame check still applies.
    pub(super) probe_actor: Option<ActorId>,
    pub(super) expansion_recruit:Option<&'a skylyn::ra2::runtime::expansion::Recruit>,
    pub(super) recovery_maker:Option<skylyn::ra2::runtime::expansion::RecoveryMaker>,
    pub(super) observed_expansion:Option<&'a skylyn::ra2::runtime::expansion::Quote>,
    pub(super) initial_sites:&'a [skylyn::ra2::runtime::InitialSite],
    pub(super) observed_maintenance:Option<&'a skylyn::ra2::runtime::maintenance::Frame>,
    pub(super) observed_ground_ops:Option<&'a skylyn::ra2::runtime::ground_ops::Frame>,
    pub(super) observed_economy:Option<&'a skylyn::ra2::runtime::economy_ops::Frame>,
    pub(super) observed_hospital:Option<&'a skylyn::ra2::runtime::hospital::Frame>,
    pub(super) observed_long_game:Option<&'a skylyn::ra2::runtime::long_game::Frame>,
    pub(super) observed_ability:Option<&'a skylyn::ra2::runtime::ability::Frame>,
    pub(super) ability_hazards:Vec<skylyn::ra2::runtime::ability::area::Hazard>,
    pub(super) ability_protected:std::collections::BTreeSet<i64>,
    pub(super) observed_theater: Option<&'a skylyn::ra2::runtime::theater::Frame>,
    pub(super) observed_specialists: Option<&'a skylyn::ra2::runtime::specialist::Frame>,
    pub(super) blocked_specialist: Vec<i64>,
    pub(super) specialist_quote: Option<skylyn::ra2::runtime::specialist::Recruit>,
    pub(super) observed_mobility: Option<&'a skylyn::ra2::runtime::mobility::Frame>,
    pub(super) observed_invuln_avoid: Option<&'a skylyn::ra2::runtime::front::intel::invuln_avoid::InvulnAvoidInput>,
    pub(super) observed_screen_ops: Option<&'a skylyn::ra2::runtime::front::intel::screen_ops::ScreenInput>,
    pub(super) observed_front: Option<&'a skylyn::ra2::runtime::front::Front>,
    pub(super) defense_preflight: [Option<(i64,CellKey)>; 3],
    pub(super) regional_preflight: Option<(ActorId,i64,CellKey)>,
    pub(super) shipyard_preflight: Option<(i64,CellKey)>,
    pub(super) auxiliary_quotes: Vec<(i64,Product)> ,
    pub(super) economy: bool,
    pub(super) combat: bool,
    pub(super) reinforce: bool,
    pub(super) reserve: Option<i64>,
    pub(super) committed: i64,
    /// The exact quoted cost used by Runtime. Conflicting projections reject.
    pub(super) purchase_quotes: BTreeMap<i64, Option<i64>>,
    pub(super) me: i64,
    pub(super) session: u64,
    pub(super) delegation: Delegation,
}

#[path = "host/frame_scheduler.rs"]
pub(super) mod frame_scheduler;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RenderAdmit { Run, Duplicate, Rewind }
pub(super) fn render_admit(session: u64, seat: i64, frame: u64) -> RenderAdmit {
    match frame_scheduler::host_render_admit(session, seat, frame) {
        frame_scheduler::FrameDedupDecision::Run => RenderAdmit::Run,
        frame_scheduler::FrameDedupDecision::Duplicate => RenderAdmit::Duplicate,
        frame_scheduler::FrameDedupDecision::Rewind => RenderAdmit::Rewind,
    }
}
#[path = "host/intent_bridge.rs"]
pub(super) mod intent_bridge;
pub(super) use intent_bridge::IntentBridge;
#[path = "host/projection_sync.rs"]
pub(super) mod projection_sync;
#[path = "host/aux_production.rs"]
mod aux_production;
#[path = "host/composition.rs"]
mod composition;
#[path = "host/maintenance.rs"]
mod maintenance;
#[path = "host/economy_ops.rs"]
mod economy_ops;
#[path = "host/defense.rs"]
mod defense;
#[path = "host/front.rs"]
mod front;
#[path = "host/engagement.rs"]
mod engagement;
#[path = "host/ground_ops.rs"]
mod ground_ops;
#[path = "host/mobility.rs"]
mod mobility;
#[path = "host/specialist.rs"]
mod specialist;
#[path = "host/theater.rs"]
mod theater;
#[path = "host/long_game.rs"]
mod long_game;
#[path = "host/campaign.rs"]
mod campaign;
#[path = "host/hospital.rs"]
mod hospital;
#[path = "host/ability.rs"]
mod ability;
#[path = "host/expansion.rs"]
mod expansion;
#[path = "host/reinforce.rs"]
mod reinforce;
#[path = "host/service.rs"]
mod service;
#[path = "host/intel.rs"]
mod intel;
use super::*;

/// StandardPlayer team-script revocation read projection. Only a positive
/// `Ok(false)` read proves not-revoked; `Ok(true)` revokes; any error/refused/
/// unsupported read is Unknown (or preserves the previous non-fresh fact) and
/// never authorizes or fabricates a negative revocation fact.
pub(super) fn host_revocation_fact(read: Result<bool, Status>,
    previous: Option<Fact<bool>>) -> (Fact<bool>, bool) {
    match read {
        Ok(true) => (Fact::Known(true), true),
        Ok(false) => (Fact::Known(false), true),
        Err(_) => (previous.unwrap_or(Fact::Unknown), false),
    }
}
/// ClientCopilot role projection: TeamScriptMember is a StandardPlayer-only
/// AI-seat revocation axis and is not exposed by ClientView. For the client
/// role this one axis is not applicable (not a `StandardPlayer` read and not
/// fabricated from a failed call); actual client revocation is enforced by
/// the legally observed owner/group/selection/manual-hold/delegation facts in
/// ActorAuthorityBook and rechecked at final Port submission.
pub(super) fn client_role_revocation_fact() -> (Fact<bool>, bool) {
    (Fact::Known(false), true)
}

// Mineral capability and property are supplied by each adapter:
// StandardPlayer uses the new seat-gated OreStock; Copilot keeps client Ore.
use skylyn::core::snapshot::{IdentityLedger, Incomplete, Scan, scan};
use skylyn::core::{ActorAuthorityBook, ActorFacts, ExecutionProtocol, Fact, HandId, ManualHolds, NativeReceipt};
use skylyn::core::intent_queue::{IntentStage, PendingReason, QueueStamp, TargetRef, ValidationContext};
use skylyn::ra2::runtime::reinforce::Product;
use skylyn::ra2::runtime::{
    Asset, AuxiliaryLines, HostSnapshot, Line, Offer, Order as Request, Report, Role, Runtime,
};
use std::collections::BTreeMap;
use vera20k_sdk::{CommandIssuer, Event, EventRecord};

pub(super) struct SuspendedOrders {
    viewer: i64,
    production: skylyn::ra2::runtime::SuspendedProduction,
    organization: skylyn::core::OrganizationArchive<Request>,
    lifecycle: skylyn::ra2::runtime::LifecycleArchive,
}
impl SuspendedOrders{
    pub(super) fn dispatch_receipt(&mut self, receipt: skylyn::core::NativeDispatchReceipt) -> bool {
        self.viewer == receipt.ticket.owner && self.production.dispatch_receipt(receipt)
    }
    pub(super) fn ability_event(&mut self,house:i64,at:u64,type_id:i32,cell:i64)->bool{
        self.viewer==house&&self.production.ability_event(at,type_id,cell)
    }
    pub(super) fn spy_event(&mut self,house:i64,at:u64,building:i64,spy:i64)->bool{
        self.viewer==house&&self.production.spy_event(at,building,spy)
    }
    pub(super) fn transport_event(&mut self,house:i64,e:skylyn::ra2::runtime::specialist::TransferEvent)->bool{
        self.viewer==house&&self.production.transport_event(e)
    }
    pub(super) fn group_event_attempt(&self,house:i64,e:skylyn::ra2::runtime::specialist::TransferEvent)->Option<u64>{
        if self.viewer!=house{return None;}
        self.production.group_event_attempt(e)
    }
    pub(super) fn group_transport_event(&mut self,house:i64,e:skylyn::ra2::runtime::specialist::TransferEvent,attempt:u64)->bool{
        self.viewer==house&&self.production.group_transport_event(e,attempt)
    }
    pub(super) fn factory_product_abandoned(&mut self,house:i64,at:u64,raw:i64)->bool{
        self.viewer==house&&self.production.factory_product_abandoned(at,raw)
    }
    pub(super) fn object_killed(&mut self,house:i64,at:u64,raw:i64)->bool{
        self.viewer==house&&self.production.object_killed(at,raw)
    }
    pub(super) fn production_cancelled(&mut self,house:i64,at:u64,product:i64,ty:i64,refund:i64,balance_owed:i64)->bool{
        self.viewer==house&&self.production.production_cancelled(at,product,ty,refund,balance_owed)
    }
    pub(super) fn sale_event(&mut self,house:i64,at:u64,raw:i64,ty:i64,refund:i64,unit:bool)->bool{
        self.viewer==house&&self.production.sale_event(at,raw,ty,refund,unit)
    }
    pub(super) fn grinder_refund_credited(&mut self,house:i64,at:u64,victim:i64,victim_ty:i64,refund:i64,source:i64)->bool{
        self.viewer==house&&self.production.grinder_refund_credited(at,victim,victim_ty,refund,source)
    }
    pub(super) fn repair_toggled(&mut self,house:i64,at:u64,raw:i64,ty:i64,on:bool,previous:bool)->bool{
        self.viewer==house&&self.production.repair_toggled(at,raw,ty,on,previous)
    }
    /// Own lifecycle facts while this run is suspended. They never complete
    /// tasks or grant authority; a fresh Runtime consumes them as evidence.
    pub(super) fn object_born(&mut self,house:i64,at:u64,object:i64,producer:Option<i64>)->bool{
        self.viewer==house&&self.lifecycle.object_born(at,object,producer)
    }
    pub(super) fn object_deployed(&mut self,house:i64,at:u64,raw:i64,became:Option<i64>,deployed:bool)->bool{
        self.viewer==house&&self.lifecycle.object_deployed(at,raw,became,deployed)
    }
    pub(super) fn object_gained(&mut self,house:i64,at:u64,raw:i64)->bool{
        self.viewer==house&&self.lifecycle.object_gained(at,raw)
    }
    pub(super) fn passenger_changed(&mut self,house:i64,at:u64,carrier:i64,passenger:i64,
        count:i64,garrison:bool,added:bool)->bool{
        self.viewer==house&&self.lifecycle.passenger_changed(at,carrier,passenger,count,garrison,added)
    }
}
impl Session {
    pub(super) fn suspend(mut self) -> SuspendedOrders {
        let production = self.runtime.suspend_production();
        let organization = self.runtime.suspend_organization();
        let lifecycle = self.runtime.suspend_lifecycle();
        SuspendedOrders {
            viewer: self.viewer,
            production,
            organization,
            lifecycle,
        }
    }

    pub(super) fn restore(&mut self, pending: Option<SuspendedOrders>) {
        if let Some(pending) = pending.filter(|p| p.viewer == self.viewer) {
            self.runtime.restore_production(pending.production);
            self.runtime.restore_organization(pending.organization);
            self.runtime.restore_lifecycle(pending.lifecycle);
        }
    }
    /// Active-run lifecycle callbacks (Bot/lead wiring validates event shape,
    /// seat and rollback before calling this). Facts only; no task credit.
    pub(super) fn sale_event(&mut self, at:u64, raw:i64, ty:i64, refund:i64, unit:bool) -> bool {
        self.runtime.sale_event(at, raw, ty, refund, unit)
    }
    pub(super) fn production_cancelled(&mut self, at:u64, product:i64, ty:i64, refund:i64, balance_owed:i64) -> bool {
        self.runtime.production_cancelled(at, product, ty, refund, balance_owed)
    }
    pub(super) fn repair_toggled(&mut self, at:u64, raw:i64, ty:i64, on:bool, previous:bool) -> bool {
        self.runtime.repair_toggled(at, raw, ty, on, previous)
    }
    pub(super) fn grinder_refund_credited(&mut self, at:u64, victim:i64, victim_ty:i64, refund:i64, source:i64) -> bool {
        self.runtime.grinder_refund_credited(at, victim, victim_ty, refund, source)
    }
    /// F3 errand actual-effect receipt from an own-seat standard event
    /// (1070..1073). Facts only; the Runtime still requires the exact live
    /// errand attempt/target/deadline before positive settlement.
    pub(super) fn specialist_errand_event(&mut self, at:u64, actor:i64, target:i64,
        event: skylyn::ra2::runtime::specialist::ErrandEvent) -> bool {
        self.runtime.specialist_errand_event(at, actor, target, event)
    }
    /// Typed F3 receipt: the standard event carries the actor TechnoType; the
    /// Runtime's unique live duty supplies the exact target TechnoType and all
    /// identity/tick/deadline checks remain inside specialist_errand_event_typed.
    pub(super) fn specialist_errand_event_typed(&mut self, at:u64, actor:i64,
        actor_ty:i64, target:i64,
        event: skylyn::ra2::runtime::specialist::ErrandEvent) -> bool {
        let Some((_, traw, tty)) = self.runtime.specialist_errand_pending_typed(actor, actor_ty)
        else { return false; };
        if traw != target { return false; }
        self.runtime.specialist_errand_event_typed(at, actor, actor_ty, target, tty, event)
    }
    pub(super) fn object_born(&mut self, at:u64, object:i64, producer:Option<i64>) -> bool {
        self.runtime.object_born(at, object, producer)
    }
    pub(super) fn object_deployed(&mut self, at:u64, raw:i64, became:Option<i64>, deployed:bool) -> bool {
        self.runtime.object_deployed(at, raw, became, deployed)
    }
    pub(super) fn object_gained(&mut self, at:u64, raw:i64) -> bool {
        self.runtime.object_gained(at, raw)
    }
    pub(super) fn passenger_changed(&mut self, at:u64, carrier:i64, passenger:i64,
        count:i64, garrison:bool, added:bool) -> bool {
        self.runtime.passenger_changed(at, carrier, passenger, count, garrison, added)
    }

    pub(super) fn receipt(&mut self, event: &EventRecord, issuer: CommandIssuer) {
        if event.house != self.viewer {
            return;
        }
        let result = match event.kind {
            Event::COMMANDED if CommandIssuer::from_id(event.id) == Some(issuer) => Ok(()),
            // ORDER_REFUSED carries no issuer field. Keep command_id = 0 so
            // Gateway's generic-hint path is conservative: if multiple
            // same-actor/action/target pending attempts exist, the hint is
            // dropped instead of guessed. Exact ticket receipts remain the
            // separate dispatch_receipt path.
            Event::ORDER_REFUSED => Err(event.value2),
            _ => return,
        };
        let Ok(tick) = u64::try_from(event.frame) else {
            return;
        };
        // EventRecord carries only a native handle and tick, never the actor
        // incarnation or Gateway attempt id. An issuer-less handle-scoped hint
        // therefore cannot be attributed to the current incarnation: ledger
        // gaps and handle reuse would let an old event touch a new attempt.
        // Conservatively drop every handle-scoped hint; exact
        // dispatch_receipt tickets remain the native result path for these
        // events, while subjectless ORDER_REFUSED keeps Gateway's unique-
        // signature ambiguity check below.
        if event.subject != 0 {
            return;
        }
        if self.runtime.receipt_for_actor(None, NativeReceipt {
            // This event has a host serial/reason, not our Gateway attempt ID.
            // Only a later correlated dispatch receipt can carry that identity.
            command_id: 0,
            tick,
            subject: event.subject,
            code: event.value,
            other: event.other,
            cell: event.cell,
            type_id: event.id,
            result,
        }) && AUTONOMOUS
        {
            client::log(&format!(
                "skylyn native hint tick={tick} command={} result={result:?}",
                event.value
            ));
        }
    }
}

use vera20k_sdk::{Mission, NameKind, Status};

pub(super) struct Session {
    pub authority: std::rc::Rc<std::cell::RefCell<skylyn::core::ActorAuthorityBook>>,
    pub identities: IdentityLedger,
    pub skipped_snapshots: u64,
    /// Fair sampling cursor scoped to this live seat/session. No observed
    /// hazard or authority is cached across frames or session replacement.
    pub front_sample_after: std::cell::Cell<Option<ActorId>>,
    pub viewer: i64,
    pub economy: bool,
    pub combat: bool,
    pub reinforce: bool,
    pub runtime: Runtime,
    pub next: u64,
    pub expires: u64,
    /// Incremental bounded projection store (100-unit slices per callback).
    pub projection: projection_sync::ProjectionSync,
    /// Session-local incremental own roster for seats above the small complete
    /// survey threshold. Only a bounded fresh slice is read per heavy tick;
    /// unsliced cached actors are never advertised as fresh/ready.
    pub large_roster: std::cell::RefCell<LargeRoster>,
    /// Fresh own slice handed from the last successful survey to an off-phase
    /// callback for incremental ProjectionStore queuing (never on heavy frame).
    pub pending_own_feed: Vec<(i64, i64)>,
    /// Cached static visible Buildable building type catalog keyed by rule
    /// digest and refresh tick. Offers are still re-admitted/quoted each frame
    /// from live own counts, cash and native price reads; only the expensive
    /// Find scan that enumerates the type catalog is amortized across frames.
    pub buildable_types: std::cell::RefCell<(u64, u64, Vec<i64>)>,
}
const LARGE_ROSTER_THRESHOLD: usize = 32;
const LARGE_ROSTER_SLICE: usize = 24;
#[derive(Clone, Copy)]
pub(super) struct CachedAsset {
    ty: i64,
    role: Role,
    cell: CellKey,
    ready: bool,
    radar: bool,
}
#[derive(Default)]
pub(super) struct LargeRoster {
    handles: Vec<i64>,
    /// Last handle scanned in this rotation; preserved across roster churn so
    /// a new birth/death never resets fairness back to the first 24 handles.
    last_scanned: Option<i64>,
    assets: BTreeMap<i64, CachedAsset>,
    /// Handles observed alive/dead in the current rotation; a full set lets the
    /// identity ledger finalize one complete cycle (prune absent, clear withheld).
    refreshed: BTreeSet<i64>,
    dead: BTreeSet<i64>,
    cycle_session: Option<u64>,
}
// Exact last complete authority observation. The authority book's only
// per-frame side effect for unchanged facts is the diagnostic observed_at
// timestamp (never read by admit/permits); identical facts, holds, delegation
// and book identity skip the ~110k-op observe_frame rebuild.
type AuthorityObservationKey = (usize, u64, u64, i64, bool, bool, bool, bool, u8, Vec<skylyn::core::ActorFacts>, Vec<ActorId>);
thread_local! {
 static ROLES:std::cell::RefCell<BTreeMap<i64,Role>>=Default::default();
 static RULES_DIGEST:std::cell::RefCell<Option<u64>>=std::cell::RefCell::new(None);
 static ARMY:std::cell::RefCell<BTreeMap<i64,Option<(Product,i64)>>>=Default::default();
 static AIR_RADAR:std::cell::RefCell<BTreeMap<i64,bool>>=Default::default();
 static AUTHORITY_OBSERVATION: std::cell::RefCell<Option<AuthorityObservationKey>> = std::cell::RefCell::new(None);
 static OWN_CENSUS_DEFERRED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
pub(super) fn invalidate() {
    engagement::invalidate();
    defense::invalidate();
    aux_production::invalidate();
    composition::invalidate();
    campaign::invalidate();
    ROLES.with(|c| c.borrow_mut().clear());
    ARMY.with(|c| c.borrow_mut().clear());
    AIR_RADAR.with(|c| c.borrow_mut().clear());
    AUTHORITY_OBSERVATION.with(|c| *c.borrow_mut() = None);
    frame_scheduler::invalidate();
}
fn rule(sec: &str, key: &str) -> Option<String> {
    let mut buf = [0; 128];
    match client::rules_get(sec, key, &mut buf) {
        Ok(s) => Some(s.split(';').next()?.trim().to_owned()),
        Err(Status::NotFound) => Some(String::new()),
        _ => None,
    }
}
fn classify(t: TypeRef) -> Option<Role> {
    if let Some(r) = ROLES.with(|c| c.borrow().get(&t.0).copied()) {
        return Some(r);
    }
    let role = resolve(t)?;
    ROLES.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() < 1024 {
            c.insert(t.0, role);
        }
    });
    Some(role)
}
fn resolve(t: TypeRef) -> Option<Role> {
    let category = client::get(t, Prop::Category).ok()?;
    if category != Category::Building as i64 && category != Category::Vehicle as i64 {
        return Some(Role::Other);
    }
    let mut buf = [0; 128];
    let name = client::name_of(NameKind::TechnoType, t.id(), &mut buf).ok()?;
    let building = category == Category::Building as i64;
    let power = if building {
        client::get(t, Prop::Power).ok()?
    } else {
        0
    };
    skylyn::ra2::l0::opening::classify(name, building, power, rule, |into| {
        let id = client::lookup(NameKind::TechnoType, into).ok()?;
        let yard = TypeRef::new(NameKind::TechnoType, id);
        (client::get(yard, Prop::Category).ok()? == Category::Building as i64).then_some(yard.0)
    })
}
fn line(me: House) -> Option<Line> {
    service::read_line(me, Prop::Factory_Building_Type,
        Prop::Factory_Building_Queued, Prop::Factory_Building_Ready)
}
fn radar(t: TypeRef, role: Role) -> bool {
    use skylyn::ra2::l0::plan_policy::BuildPlanItem as Item;
    if role == Role::Building(Item::Radar) { return true; }
    if role != Role::Building(Item::Aircraft) { return false; }
    if let Some(v) = AIR_RADAR.with(|c| c.borrow().get(&t.0).copied()) { return v; }
    let mut buf = [0; 128];
    let Ok(name) = client::name_of(NameKind::TechnoType, t.id(), &mut buf) else { return false; };
    let (Some(flag), Some(configured)) = (rule(name, "Radar"), rule("AI", "BuildRadar"))
    else { return false; };
    let v = matches!(flag.to_ascii_lowercase().as_str(), "yes" | "true" | "1")
        || configured.split(',').any(|n| n.trim().eq_ignore_ascii_case(name));
    AIR_RADAR.with(|c| { let mut c = c.borrow_mut(); if c.len() < 1024 { c.insert(t.0, v); } });
    v
}
/// The engine routes BuildCat=Combat to Defense regardless of IsBaseDefense.
fn building_line_type(t: TypeRef) -> bool {
    if client::get(t, Prop::Category) != Ok(Category::Building as i64) { return false; }
    let mut buf = [0; 128];
    client::name_of(NameKind::TechnoType, t.id(), &mut buf).ok()
        .and_then(|name| rule(name, "BuildCat"))
        .is_some_and(|cat| !cat.eq_ignore_ascii_case("combat"))
}
fn defense_line_type(t: TypeRef) -> bool {
    if client::get(t, Prop::Category) != Ok(Category::Building as i64) { return false; }
    let mut buf=[0;128];
    client::name_of(NameKind::TechnoType,t.id(),&mut buf).ok()
        .and_then(|name|rule(name,"BuildCat"))
        .is_some_and(|cat|cat.eq_ignore_ascii_case("combat"))
}
/// Each cursor is valid only during this call. The SDK does not expose a host generation.
// Bot find may use half of the callback allowance for a single scan, plus
// result writing. Leave enough fuel before entering this host call.
const FIND_RESERVE: i32 = 200_000;

fn read_page(query: &mut Find, out: &mut [i64], after: i64) -> Result<(usize, i64), Incomplete> {
    let floor = if AUTONOMOUS { FIND_RESERVE } else { MIN_BUDGET };
    if client::budget_left() < floor {
        return Err(Incomplete::Budget);
    }
    client::find_page(query, out, after).map_err(|_| Incomplete::Host)
}

fn pages<const N: usize>(mut query: Find, limit: u16) -> Scan {
    scan::<N>(limit, |after, page| read_page(&mut query, page, after))
}

fn collect(query: Find) -> Option<Vec<i64>> {
    pages::<32>(query, 16).complete().ok()
}

fn buildable(ty: i64, mut query: Find) -> bool {
    if !AUTONOMOUS {
        return collect(query).is_some_and(|ids| ids.contains(&ty));
    }
    let mut page = [NO_HANDLE; 1];
    client::find_page(&mut query, &mut page, 0).is_ok_and(|(count, _)| count == 1 && page[0] == ty)
}

fn placeable(me: House, ty: i64, cell: CellKey) -> bool {
    if !crate::adapter_facts::known_placeable_available() { return false; }
    let mut query = Find::cells()
        .within(Cell(cell.0), 1, 1)
        .of_type(TypeRef(ty))
        .seen_by(me)
        .known_placeable();
    let mut page = [NO_HANDLE; 1];
    client::find_page(&mut query, &mut page, 0)
        .is_ok_and(|(count, _)| count == 1 && page[0] == cell.0)
}

fn site(me: House, ty: i64, base: Cell) -> Option<CellKey> {
    if !crate::adapter_facts::known_placeable_available() { return None; }
    let mut q = Find::cells()
        .near(base, 14 * 256)
        .of_type(TypeRef(ty))
        .seen_by(me)
        .known_placeable();
    let mut page = [NO_HANDLE; 32];
    let mut after = 0;
    let mut pages = 0;
    let mut candidates = Vec::new();
    loop {
        pages += 1;
        if pages > 4 || client::budget_left() < MIN_BUDGET { break; }
        let Ok((n,next)) = read_page(&mut q, &mut page, after) else { break; };
        candidates.extend_from_slice(page.get(..n)?);
        if next == 0 || next == after || (!AUTONOMOUS && !candidates.is_empty()) { break; }
        after = next;
    }
    candidates.into_iter()
        .filter(|&c| c != NO_HANDLE)
        .min_by_key(|&c| {
            let c = Cell(c);
            (c.x().abs_diff(base.x()).max(c.y().abs_diff(base.y())), c.0)
        })
        .map(CellKey)
}
/// Conservative per-own-handle survey cost (guest meter ops) plus fixed base.
/// Profiles: 17 handles spend ~166k; ~8k/handle including authority/rows plus
/// 60k base keeps a safety margin under the 500k callback budget.
fn own_census_within_budget(handles: usize, budget_left: i32) -> bool {
    let needed = 60_000i32.saturating_add(
        i32::try_from(handles).unwrap_or(i32::MAX).saturating_mul(8_000)
    );
    budget_left >= needed
}
fn idle(u: Techno) -> bool {
    client::get(u, Prop::Moving) == Ok(0)
        && client::get(u, Prop::Destination) == Ok(NO_HANDLE)
        && client::get(u, Prop::Mission).is_ok_and(|m| {
            m == Mission::Guard as i64
                || m == Mission::AreaGuard as i64
                || m == Mission::Sleep as i64
                || m == 255
        })
}
fn initial_site(a:&Asset,now:u64)->Option<skylyn::ra2::runtime::InitialSite>{
    let Role::Maker(into)=a.role else{return None;};
    if a.cell.0==NO_HANDLE{return None;}
    let cell=Cell(a.cell.0);
    // Actual conversion origin is the unit cell for small foundations, one
    // NW for larger ones. Art Foundation is not exposed by the pinned SDK.
    let nw=cell.x().checked_sub(1).zip(cell.y().checked_sub(1))
        .map(|(x,y)|CellKey(Cell::at(x,y).0));
    Some(skylyn::ra2::runtime::InitialSite{tick:now,actor:a.id,from:a.ty,into,at:a.cell,
        origins:[Some(a.cell),nw]})
}
fn survey(
    st: &State,
    me: House,
    now: u64,
    identities: &mut IdentityLedger,
) -> Option<(HostSnapshot, Vec<(i64, i64)>)> {
    let mut auth = Authority {
        epoch: st.epoch,
        ..Default::default()
    };
    let session = st.run.as_ref()?;
    let mut assets = vec![];
    let mut offers = vec![];
    let tactical = AUTONOMOUS && session.combat && (st.delegation.forces||st.delegation.abilities) && (now / 15) % 2 == 1;
    // Read the six exact factories once for the primary snapshot.
    let (native_production,investment) = super::native_production(me,now);
    let (line, auxiliary, native_land) = if let Some(facts) = native_production {
        use skylyn::core::CommandScope;
        (facts.line(CommandScope::Building), AuxiliaryLines {
            defense: facts.line(CommandScope::Defense),
            naval: facts.line(CommandScope::Naval),
            aircraft: facts.line(CommandScope::Aircraft),
        }, Some((facts.line(CommandScope::Vehicle),facts.line(CommandScope::Infantry))))
    } else {
        (line(me)?, AuxiliaryLines::default(), None)
    };
    // Same-frame cursor only: fetch the legal owned handle set (128 * 200
    // pages maximum). Small seats keep the complete-census path; larger
    // seats consume a bounded rotating slice and never treat unrefreshed
    // cached actors as fresh or remove absent identities.
    let own = pages::<128>(Find::objects().owned_by(me), 200);
    let page_count = own.pages;
    let handles = match own.complete() {
        Ok(handles) => handles,
        Err(reason) => {
            if AUTONOMOUS && now % 600 < 15 {
                client::log(&format!(
                    "skylyn own scan partial: {reason:?} after {page_count} pages"
                ));
            }
            return None;
        }
    };
    let large_mode = handles.len() > LARGE_ROSTER_THRESHOLD;
    let mut scan_handles = handles.clone();
    if large_mode {
        if client::budget_left() < MIN_BUDGET + 80_000 {
            OWN_CENSUS_DEFERRED.with(|c| c.set(true));
            return None;
        }
        let mut cache = session.large_roster.borrow_mut();
        if cache.handles != handles {
            cache.handles = handles.clone();
            let current: BTreeSet<i64> = handles.iter().copied().collect();
            cache.assets.retain(|raw, _| current.contains(raw));
            cache.refreshed.retain(|raw| current.contains(raw));
            cache.dead.retain(|raw| current.contains(raw));
            // The handle list is a complete same-frame owned census: handles
            // no longer present are retired immediately, not after a rotation.
            identities.retire_absent(&current);
        }
        if cache.cycle_session != Some(st.session) {
            cache.cycle_session = Some(st.session);
            cache.refreshed.clear();
            cache.dead.clear();
        }
        let total = cache.handles.len();
        let start = match cache.last_scanned {
            Some(last) => {
                let i = cache.handles.partition_point(|h| *h <= last);
                if i >= total { 0 } else { i }
            }
            None => 0,
        };
        if start == 0 && cache.last_scanned.is_some() {
            cache.refreshed.clear();
            cache.dead.clear();
        }
        let take = LARGE_ROSTER_SLICE.min(total);
        scan_handles.clear();
        for i in 0..take {
            scan_handles.push(cache.handles[(start + i) % total]);
        }
        if AUTONOMOUS && now % 600 < 15 {
            client::log(&format!(
                "skylyn incremental roster total={} slice={} start={}",
                total, take, start
            ));
        }
    } else {
        // Small complete-census safety: keep the existing conservative gate.
        const SURVEY_OWN_HANDLE_CAP: usize = 100;
        if handles.len() > SURVEY_OWN_HANDLE_CAP {
            OWN_CENSUS_DEFERRED.with(|c| c.set(true));
            return None;
        }
        if !own_census_within_budget(handles.len(), client::budget_left()) {
            OWN_CENSUS_DEFERRED.with(|c| c.set(true));
            if AUTONOMOUS && now % 600 < 15 {
                client::log(&format!(
                    "skylyn own census deferred handles={} budget={}",
                    handles.len(), client::budget_left()
                ));
            }
            return None;
        }
    }
    let scanned: BTreeSet<i64> = scan_handles.iter().copied().collect();
    let mut owned_rows = Vec::with_capacity(scan_handles.len());
    let mut rows = Vec::with_capacity(scan_handles.len());
    let mut fresh_own_rows: Vec<(i64, i64)> = Vec::new();
    let mut dead_now: Vec<i64> = Vec::new();
    for &raw in &scan_handles {
        if client::budget_left() < MIN_BUDGET {
            OWN_CENSUS_DEFERRED.with(|c| c.set(true));
            return None;
        }
        let unit = Techno(raw);
        if client::get(unit, Prop::HealthPercent).ok()? > 0 {
            let ty = client::get(unit, Prop::Type).ok()?;
            owned_rows.push((raw, ty));
            if client::get(unit, Prop::OnMap).ok()? == 1 {
                rows.push((raw, ty));
                fresh_own_rows.push((raw, ty));
            }
        } else {
            dead_now.push(raw);
        }
    }
    if client::budget_left() < MIN_BUDGET + 40_000 {
        OWN_CENSUS_DEFERRED.with(|c| c.set(true));
        return None;
    }
    let stamp = if large_mode {
        identities.observe_incremental(
            st.session, now, u64::try_from(client::frame()).ok()?, owned_rows.iter().copied(),
        )
    } else {
        identities.observe(
            st.session, now, u64::try_from(client::frame()).ok()?, owned_rows.iter().copied(),
        )
    }.ok()?;
    let mut objects = vec![];
    let mut own_types = Vec::with_capacity(rows.len());
    // Per-actor AUTH-01/04 book over the complete owned-alive census
    // (including native-limbo actors). A transient grouping/revocation read
    // failure preserves the previous Fact and only pauses new submissions;
    // it never bumps an epoch or cancels active work. Only truly absent
    // owned-alive actors are retired by complete=true.
    let mut authority_facts = Vec::with_capacity(owned_rows.len());
    let mut authority_holds = st.holds.clone();
    let mut handoff_raws = std::collections::BTreeSet::new();
    let mut grouped_rows: BTreeMap<i64, Option<bool>> = BTreeMap::new();
    let mut authority_ready: BTreeMap<i64, bool> = BTreeMap::new();
    {
        let previous: Vec<_> = {
            let book = session.authority.borrow();
            owned_rows.iter().map(|&(raw, _)| {
                let id = identities.own(raw).map(|v| v.id);
                (raw, id, id.and_then(|id| book.grouped(id)), id.and_then(|id| book.revoked(id)))
            }).collect()
        };
        for (raw, id, prev_grouped, prev_revoked) in previous {
            if client::budget_left() < MIN_BUDGET {
                return None;
            }
            let Some(id) = id else { return None; };
            let unit = Techno(raw);
            let grouped_fresh = grouped(unit);
            let grouped_fact = grouped_fresh.or(prev_grouped);
            grouped_rows.insert(raw, grouped_fact);
            let (revoked, revoked_fresh) = if crate::adapter_facts::team_script_member_available() {
                host_revocation_fact(crate::adapter_facts::team_script_member(unit), prev_revoked)
            } else if crate::adapter_facts::team_script_axis_applicable() {
                // Unsupported team-script observation is Unknown, never a
                // fabricated negative revocation fact.
                (prev_revoked.unwrap_or(Fact::Unknown), false)
            } else {
                client_role_revocation_fact()
            };
            let held = st.protected.contains(me.0, raw) || st.holds.contains(HandId(me.0), id);
            authority_ready.insert(raw, grouped_fresh.is_some() && revoked_fresh);
            authority_facts.push(ActorFacts::new(
                id,
                Fact::Known(HandId(me.0)),
                grouped_fact,
                revoked,
            ));
            if held {
                authority_holds.reserve(HandId(me.0), id);
            }
        }
    }
    let mut fresh_asset_cache: Vec<(i64, CachedAsset)> = Vec::new();
    for &(raw, ty) in &rows {
        if client::budget_left() < MIN_BUDGET {
            return None;
        }
        let id = identities.own(raw)?.id;
        own_types.push((id, ty));
        let grouped_fact = grouped_rows.get(&raw).copied().flatten();
        let held = st.protected.contains(me.0, raw) || st.holds.contains(HandId(me.0), id);
        let handoff = matches!(crate::adapter_facts::factory_handoff(Techno(raw)), Ok(Some(_)));
        if handoff {
            handoff_raws.insert(raw);
        }
        if session.reinforce && !handoff {
            objects.push((id, ty));
        }
        let role = classify(TypeRef(ty))?;
        if (role == Role::Truck && !session.economy) || role == Role::Other {
            continue;
        }
        let u = Techno(raw);
        let cell = CellKey(client::get(u, Prop::Cell).ok()?);
        if cell.0 == NO_HANDLE {
            return None;
        }
        let (domain, ready) = match role {
            Role::Maker(_) => (Domain::Forces, idle(u)),
            Role::Truck => (Domain::Forces, service::empty(u)),
            Role::SlaveMiner(_) => (Domain::Forces, idle(u)),
            _ => (
                Domain::Production,
                client::get(u, Prop::UnderConstruction).ok()? == 0,
            ),
        };
        if authority_ready.get(&raw).copied().unwrap_or(false)
            && st.delegation.allows_entity(domain, grouped_fact)
            && unselected(u)&&!held {
            auth.allowed.insert((id, domain));
            // A deployment changes a force into a construction asset and
            // can invoke native fallback movement; require both domains.
            if (matches!(role,Role::Maker(_)) || matches!(role,Role::SlaveMiner(_)))
                && st.delegation.production {
                auth.allowed.insert((id,Domain::Production));
            }
        }
        let radar = radar(TypeRef(ty), role);
        assets.push(Asset {
            id,
            ty,
            role,
            cell,
            ready,
            radar,
        });
        if large_mode {
            fresh_asset_cache.push((raw, CachedAsset { ty, role, cell, ready, radar }));
        }
    }
    if large_mode {
        // Only replace cache entries after the fresh slice reads succeeded.
        {
            let mut cache = session.large_roster.borrow_mut();
            for raw in &scanned {
                cache.assets.remove(raw);
            }
        }
        // Known but unrefreshed actors remain visible only as stale, not-ready
        // planner rows so aggregate counts are not lost; only this slice may
        // produce new ready/attack decisions, and native admission revalidates
        // every command.
        {
            let cache = session.large_roster.borrow();
            for (raw, cached) in &cache.assets {
                if scanned.contains(raw) { continue; }
                let Some(id) = identities.own(*raw).map(|entry| entry.id) else { continue; };
                assets.push(Asset {
                    id,
                    ty: cached.ty,
                    role: cached.role,
                    cell: cached.cell,
                    ready: false,
                    radar: cached.radar,
                });
            }
        }
        identities.withhold_handles(dead_now.iter().copied());
        let mut cycle_complete = false;
        let mut cycle_current: BTreeSet<i64> = BTreeSet::new();
        {
            let mut cache = session.large_roster.borrow_mut();
            for (raw, cached) in fresh_asset_cache {
                cache.assets.insert(raw, cached);
                cache.refreshed.insert(raw);
                cache.dead.remove(&raw);
            }
            for raw in &dead_now {
                cache.refreshed.insert(*raw);
                cache.dead.insert(*raw);
            }
            cache.last_scanned = scan_handles.last().copied();
            cycle_complete = cache.handles.iter().all(|h| cache.refreshed.contains(h) || cache.dead.contains(h));
            if cycle_complete {
                cycle_current = cache.handles.iter().copied()
                    .filter(|h| !cache.dead.contains(h)).collect();
            }
        }
        if cycle_complete && identities.finish_incremental_cycle(st.session, &cycle_current) {
            let mut cache = session.large_roster.borrow_mut();
            cache.refreshed.clear();
            cache.dead.clear();
        }
        own_types.clear();
        for (_, entry) in identities.entries() {
            own_types.push((entry.id, entry.ty));
        }
    }
    {
        let group_scope = match st.delegation.group_scope {
            skylyn::core::GroupScope::Inside => 0u8,
            skylyn::core::GroupScope::Outside => 1u8,
        };
        let book_ptr = std::rc::Rc::as_ptr(&session.authority) as usize;
        let own_holds: Vec<ActorId> = authority_holds.for_hand(HandId(me.0)).into_iter().collect();
        let same = AUTHORITY_OBSERVATION.with(|c| {
            let b = c.borrow();
            b.as_ref().is_some_and(|k| {
                k.0 == book_ptr && k.1 == st.session && k.2 == st.epoch && k.3 == me.0
                    && k.4 == st.delegation.production && k.5 == st.delegation.forces
                    && k.6 == st.delegation.abilities && k.7 == st.delegation.super_weapons
                    && k.8 == group_scope
                    && k.9.as_slice() == authority_facts.as_slice()
                    && k.10.as_slice() == own_holds.as_slice()
            })
        });
        if !same {
            let mut book = session.authority.borrow_mut();
            let _deltas = book.observe_frame(now, &st.delegation, authority_facts.clone(), &authority_holds, !large_mode);
            drop(book);
            AUTHORITY_OBSERVATION.with(|c| *c.borrow_mut() = Some((
                book_ptr, st.session, st.epoch, me.0, st.delegation.production,
                st.delegation.forces, st.delegation.abilities, st.delegation.super_weapons,
                group_scope, authority_facts, own_holds,
            )));
        }
    }
    if AUTONOMOUS&&session.combat{
        for id in session.runtime.long_game_priority(){
            if client::budget_left()<MIN_BUDGET+15_000{break;}
            if own_types.iter().any(|(a,_)|*a==id)&&st.delegation.allows_entity(Domain::Forces,grouped_rows.get(&id.native).copied().flatten())
                &&unselected(Techno(id.native))&&!st.protected.contains(me.0,id.native)
                &&!st.holds.contains(HandId(me.0), id){
                auth.allowed.insert((id,Domain::Forces));
            }
        }
    }
    if st.delegation.production && client::budget_left()>=230_000 && (line == Line::Empty && (st.run.as_ref()?.runtime.needs_offers(&assets)
            || AUTONOMOUS && !tactical && st.run.as_ref()?.runtime.idle())
        || AUTONOMOUS && !tactical && auxiliary.defense == Line::Empty
            && assets.iter().any(|a|a.ready && a.role==Role::Building(skylyn::ra2::l0::plan_policy::BuildPlanItem::Weapons)))
        && assets.iter().any(|a| a.role == Role::Yard && a.ready)
    {
        let rule_key = RULES_DIGEST.with(|c| c.borrow().unwrap_or(0));
        let cached_types: Vec<i64> = {
            let mut cache = session.buildable_types.borrow_mut();
            let fresh = cache.0 == rule_key && !cache.2.is_empty()
                && now.saturating_sub(cache.1) < 120;
            if fresh {
                cache.2.clone()
            } else {
                let scanned = collect(
                    Find::types(TypeRef::any(NameKind::TechnoType))
                        .seen_by(me)
                        .where_prop(Prop::Buildable, Op::Eq, 1)
                        .where_prop(Prop::Category, Op::Eq, Category::Building as i64),
                )
                .unwrap_or_default();
                if !scanned.is_empty() {
                    *cache = (rule_key, now, scanned.clone());
                }
                scanned
            }
        };
        for raw in cached_types
        {
            if client::budget_left() < MIN_BUDGET {
                offers.clear();break;
            }
            let t = TypeRef(raw);
            let Some(role)=classify(t)else{offers.clear();break;};
            if let Role::Building(item) = role {
                if !economy_ops::facility_admit(me,raw,item,&own_types){continue;}
                if item==skylyn::ra2::l0::plan_policy::BuildPlanItem::Defense && !AUTONOMOUS {continue;}
                let (Ok(cost),Ok(power))=(purchase_cost(t),client::get(t,Prop::Power))else{offers.clear();break;};
                offers.push(Offer {
                    item,
                    product: raw,
                    cost,
                    power,
                });
            }
        }
    }
    let mut target = None;
    if let Some((id, ty)) = st.run.as_ref()?.runtime.placing()
        && line == Line::Ready(ty)
        && let Some(a) = assets.iter().find(|a| a.id == id && a.ready
            && auth.permits(a.id, Domain::Production)).or_else(|| {
                if AUTONOMOUS { assets.iter().filter(|a| a.role == Role::Yard && a.ready
                    && auth.permits(a.id, Domain::Production)).min_by_key(|a| a.id) } else { None }
            })
        && client::budget_left() >= MIN_BUDGET
    {
        target = if AUTONOMOUS && classify(TypeRef(ty))==Some(Role::Building(skylyn::ra2::l0::plan_policy::BuildPlanItem::Shipyard)){
            let contacts=session.runtime.sea_contacts(now);
            aux_production::yard_site(me,ty,Cell(a.cell.0),&contacts).or_else(||site(me,ty,Cell(a.cell.0)))
        }else{site(me, ty, Cell(a.cell.0))};
    }
    let cash = client::get(me, Prop::Money).ok()?;
    // One economy phase can reuse the ordinary visible-enemy scan for
    // a real maker quote; no speculative fog or extra income inference.
    let maker_phase=AUTONOMOUS&&!tactical&&st.delegation.forces&&st.delegation.production&&session.combat&&session.reinforce&&session.economy
        &&now%120<15&&target.is_none()&&cash>=9000&&client::budget_left()>=170_000
        &&native_land.is_some_and(|(v,_)|v==Line::Empty)&&session.runtime.expansion_recruit_allowed(now)
        &&assets.iter().filter(|a|a.role==Role::Truck).count()>=2
        &&assets.iter().any(|a|a.ready&&a.role==Role::Yard)
        &&assets.iter().all(|a|!matches!(a.role,Role::Maker(_)));
    let front_contacts = if ((tactical||maker_phase) || (!AUTONOMOUS && session.combat)) && target.is_none()
        && client::budget_left() >= if AUTONOMOUS { 220_000 } else { 310_000 } {
        front::contacts(me)
    } else {
        None
    };
    // Enumerate the whole legal public warning catalog once, before optional
    // expensive projections. Maintenance and ground review share this fresh
    // observation; sale submission still obtains a separate fresh read.
    let public_warnings=if AUTONOMOUS
        &&(tactical||session.economy&&st.delegation.production&&now%5==0){
        maintenance::scan_public_strikes(me)
    }else{Default::default()};
    // Positive visible-air evidence shares the existing tactical enemy scan.
    // A partial scan with zero results does not clear recent air contact.
    let air_sample = front_contacts.as_ref().and_then(|(_,complete,air,_)| {
        let count=air.iter().filter(|c| {let (x,y)=c.at.xy; assets.iter().filter(|a|
            a.role==Role::Yard || a.role==Role::Building(skylyn::ra2::l0::plan_policy::BuildPlanItem::Refinery))
            .any(|a| { let c=Cell(a.cell.0);
                let dx=i64::from(c.x().abs_diff(x)); let dy=i64::from(c.y().abs_diff(y));
                dx*dx+dy*dy<=32*32
            })}).count();
        (*complete || count>0).then_some(count)
    });
    let sea_sample=front_contacts.as_ref().map_or_else(Vec::new,|(_,_,_,s)|s.clone());
    let mut naval_types=Vec::new();
    let mut maker_types=Vec::new();
    let lost_yard=AUTONOMOUS&&!assets.iter().any(|a|matches!(a.role,Role::Yard|Role::Maker(_)));
    let mut composition_review=false;
    let mut ore_observations=Vec::new();
    let district = if session.economy && client::budget_left()>=
        (if AUTONOMOUS{150_000}else{MIN_BUDGET + 180_000}) {
        (||{
        let shared_truck_quote = AUTONOMOUS && session.reinforce
            && assets.iter().any(|a| a.role == Role::Truck);
        let district_assets: Vec<Asset> = if handoff_raws.is_empty() {
            assets.clone()
        } else {
            assets.iter().copied()
                .filter(|a| !handoff_raws.contains(&a.id.native))
                .collect()
        };
        let mut d = service::district(me, &district_assets, &auth, cash, !tactical, shared_truck_quote,
            &session.runtime.stalled_miners(now),session.runtime.ore_memory(),now,&mut ore_observations)?;
        if session.reinforce {
            let (roster, truck, types, makers) = reinforce::roster(
                me,
                &objects,
                !tactical
                    && (line == Line::Empty || AUTONOMOUS)
                    && assets.iter().any(|a| {
                        a.ready && (a.role
                            == Role::Building(skylyn::ra2::l0::plan_policy::BuildPlanItem::Weapons)
                            || AUTONOMOUS && a.role
                            == Role::Building(skylyn::ra2::l0::plan_policy::BuildPlanItem::Barracks))
                    })
                    && (d.vehicle == Line::Empty || AUTONOMOUS)
                    && (lost_yard || assets.iter().any(|a| a.role == Role::Truck)),
                cash,
                d.vehicle,
            )?;
            naval_types=types;
            maker_types=makers;
            if shared_truck_quote && d.vehicle == Line::Empty { d.truck = truck; }
            d.roster = Some(roster);
        }
        if AUTONOMOUS && !tactical && target.is_none()
            && session.runtime.needs_ore_survey(&assets, now)
            && client::budget_left() >= 310_000
        {
            d.ore = service::ore_evidence(me, &assets, now,&mut ore_observations);
        }
        // One bounded production-review phase every 120 ticks. Preserve
        // the ore and already-paid Defense paths; don't spend the same
        // optional host-call budget on auxiliary and ordinary reviews.
        if AUTONOMOUS && !tactical && (30..45).contains(&(now % 120)) && target.is_none()
            && !matches!(auxiliary.defense,Line::Ready(_))
            && client::budget_left() >= 310_000
            && let Some(roster)=d.roster.as_mut().filter(|r|!r.choices.is_empty())
        {
            composition_review=true;
            roster.matchup=composition::survey(me,now,&assets,roster,d.vehicle);
        }
        Some(d)
        })()
    } else {
        None
    };
    // Alternate expensive tactical projections. The existing ground pass
    // keeps its regular phase; operation duties have a separate bounded phase.
    let mut theater_priority=session.runtime.theater_priority();
    theater_priority.extend(session.runtime.long_game_priority());
    let mut theater_frame=if AUTONOMOUS {
        front_contacts.as_ref().map(|scan|theater::project(me,st.delegation,&assets,&own_types,&mut auth,scan,now,
            tactical&&(now/30)%4!=2&&((now/30)%4!=0||!assets.iter().any(|a|matches!(a.role,Role::Maker(_))))&&client::budget_left()>=360_000,&theater_priority,session.runtime.theater_relief(now)))
    }else{None};
    let campaign_frame=if AUTONOMOUS{theater_frame.as_ref().map(|t|campaign::project(me,t,now))}else{None};
    // Optional heavy survey projections are skipped unless the callback
    // retains enough headroom for the later W15 commit and Host submit
    // floors. They remain available on richer callbacks.
    let ability_frame=if AUTONOMOUS && client::budget_left()>=300_000 {
        let mut blocked=session.runtime.ability_protected();blocked.extend(st.protected.for_house(me.0));
        ability::project(me,st.delegation,&assets,&mut auth,if tactical{theater_frame.as_ref()}else{None},&own_types,
            session.runtime.ability_interest(),&session.runtime.ability_watches(),&blocked,&session.runtime.ability_hazards(now),
            &session.runtime.long_game_ability_avoid(now),session.runtime.ability_events_enabled(),now)
    }else{None};
    let expansion_quote=if AUTONOMOUS&&tactical&&(now/30)%4==0&&cash>=7000
        &&client::budget_left()>=170_000&&assets.iter().any(|a|matches!(a.role,Role::Maker(_))) {
        theater_frame.as_ref().and_then(|frame|expansion::project(me,st.delegation,&assets,frame,session.runtime.expansion_plot(now),now))
    }else{None};
    let expansion_recruit=if maker_phase&&client::budget_left()>=170_000
        &&district.as_ref().and_then(|d|d.roster.as_ref()).is_some_and(|r|r.mobile.len()>=6&&r.reserve.is_some())
        &&!maker_types.is_empty(){
        theater_frame.as_ref().and_then(|t|expansion::recruit(me,st.delegation,&assets,&auth,t,&maker_types,cash,now))
    }else{None};
    let hospital_frame=if AUTONOMOUS && client::budget_left()>=300_000{hospital::project(me,st.delegation,&own_types,&mut auth,
        if tactical&&(now/30)%4==2&&client::budget_left()>=330_000{theater_frame.as_ref()}else{None},
        session.runtime.hospital_interest(),session.runtime.hospital_approach_interest(),&session.runtime.specialist_blocked(),now)}else{None};
    let maintenance_frame=if AUTONOMOUS&&session.economy&&client::budget_left()>=300_000{
        maintenance::project(me,st.delegation,&assets,&own_types,&mut auth,
            if tactical&&(now/30)%4==3&&cash>=4000{theater_frame.as_ref()}else{None},
            session.runtime.repair_interest(),&session.runtime.specialist_blocked(),&public_warnings,now)
    }else{None};
    let interests=session.runtime.specialist_interests();
    let specialist_phase=AUTONOMOUS&&hospital_frame.as_ref().is_none_or(|f|f.quote.is_none()&&f.approach.is_none())&&tactical&&(now/30)%4==2&&client::budget_left()>=255_000
        &&(!interests.is_empty()||specialist::has_actor(&own_types,&assets));
    let specialist_observation=AUTONOMOUS&&client::budget_left()>=300_000&&session.runtime.specialist_observation_due();
    let specialists=if specialist_phase||specialist_observation{
        use skylyn::ra2::runtime::mobility::{Contact,Frame,TargetDomain};
        let mut frame=Frame{observed_at:now,..Default::default()};
        if let Some((land,complete,air,sea))=&front_contacts{
            frame.complete=*complete;
            frame.contacts.extend(land.iter().map(|c|Contact{id:c.target,ty:c.ty,hp:c.hp,
                at:skylyn::ra2::runtime::front::rotation::Post{cell:c.cell,xy:c.xy},domain:TargetDomain::Land,building:c.building}));
            frame.contacts.extend(air.iter().copied());
            frame.contacts.extend(sea.iter().filter(|c|c.seen==now).map(|c|Contact{id:c.id,ty:c.ty,
                hp:i64::try_from(c.hp).unwrap_or(i64::MAX),
                at:skylyn::ra2::runtime::front::rotation::Post{cell:c.cell,xy:c.xy},domain:TargetDomain::Sea,building:false}));
        }
        Some(specialist::project(me,st.delegation,&assets,&own_types,&mut auth,&frame,&interests,
            session.runtime.specialist_transfer_manifest(),session.runtime.specialist_trip(),&session.runtime.specialist_targets(),
            &session.runtime.specialist_blocked(),session.runtime.transport_events_enabled(),session.runtime.spy_events_enabled(),
            session.runtime.engineer_repair_events_enabled(),&session.runtime.group_plans(),&session.runtime.group_sites(),now))
    }else{None};
    let mobility_phase=AUTONOMOUS&&tactical&&!specialist_phase&&(now/30)%2==0&&client::budget_left()>=255_000
        &&(!session.runtime.mobility_priority().is_empty()||mobility::has_actor(&own_types));
    let mobility_observation=AUTONOMOUS&&client::budget_left()>=205_000
        &&(!session.runtime.mobility_priority().is_empty()
            ||!session.runtime.mobility_ferry_goals().is_empty()
            ||session.runtime.specialist_transfer_manifest().is_some()
            ||session.runtime.group_plans().iter().any(|p|
                p.site.mode==skylyn::ra2::runtime::specialist::group::Mode::Ferry));
    let operations=if mobility_phase||mobility_observation{
        use skylyn::ra2::runtime::mobility::{Contact,Frame,TargetDomain};
        let mut frame=Frame{observed_at:now,..Default::default()};
        if let Some((land,complete,air,sea))=&front_contacts{
            frame.complete=*complete;
            frame.contacts.extend(land.iter().map(|c|Contact{id:c.target,ty:c.ty,hp:c.hp,
                at:skylyn::ra2::runtime::front::rotation::Post{cell:c.cell,xy:c.xy},domain:TargetDomain::Land,building:c.building}));
            frame.contacts.extend(air.iter().copied());
            frame.contacts.extend(sea.iter().filter(|c|c.seen==now).map(|c|Contact{id:c.id,ty:c.ty,
                hp:i64::try_from(c.hp).unwrap_or(i64::MAX),
                at:skylyn::ra2::runtime::front::rotation::Post{cell:c.cell,xy:c.xy},domain:TargetDomain::Sea,building:false}));
        }
        Some(mobility::project(me,st.delegation,&assets,&own_types,&mut auth,frame,
            &session.runtime.mobility_priority(),&session.runtime.mobility_ferry_goals(),session.runtime.specialist_transfer_manifest(),
            session.runtime.joint_preview(theater_frame.as_ref(), campaign_frame.as_ref(), now),
            &session.runtime.mobility_watch_priority(now),&session.runtime.mobility_patrol_goals(now),
            &session.runtime.mobility_patrol_recent(now),&session.runtime.sea_contacts(now),&session.runtime.group_plans(),
            mobility_phase,now))
    }else{None};
    let ground_scene_complete=front_contacts.as_ref().is_some_and(|(_,complete,air,sea)|*complete&&air.is_empty()&&sea.is_empty());
    let ground_review=AUTONOMOUS&&tactical&&(now/30)%4==3;
    let expect_front=AUTONOMOUS&&session.combat&&st.delegation.forces
        &&tactical&&!mobility_phase&&!specialist_phase&&expansion_quote.is_none();
    let front_projection = if st.run.as_ref()?.combat
        && if AUTONOMOUS {
            tactical && !mobility_phase && !specialist_phase && expansion_quote.is_none()
                && front_contacts.is_some() && client::budget_left() >= 180_000
        } else {
            client::budget_left() >= 150_000
        }
    {
        district.as_ref().and_then(|d|d.roster.as_ref()).and_then(|roster|front::survey(
            me,
            st.delegation,
            &assets,
            roster,
            &mut auth,
            front_contacts.map(|(ground,complete,air,sea)|(ground,complete,!air.is_empty()||!sea.is_empty())),
            &session.runtime.combat_priority(),
            &session.runtime.combat_objectives(),
            &session.runtime.combat_recon_goals(),
            &session.runtime.campaign_recon_sites(now),
            &session.runtime.captured_sites(now),&own_types,
            ground_review,now,&session.front_sample_after,
        ))
    } else {
        None
    };
    let (front,front_coverage)=match front_projection{
        Some((frame,coverage))=>(Some(frame),coverage),
        None=>{
            // Projection may be omitted before or during the survey. Preserve
            // the known roster membership without inventing a cell or slice.
            use skylyn::ra2::runtime::front::{ActorSliceCoverage,FrontCoverage,SliceCoverage};
            let marker=expect_front.then(||FrontCoverage{observed_at:now,
                expected:district.as_ref().and_then(|d|d.roster.as_ref())
                    .map(|r|r.mobile.iter().map(|&(id,ty,_)|(id,ActorSliceCoverage{
                        ty,origin:None,state:if client::budget_left()<230_000{
                            SliceCoverage::BudgetDeferred
                        }else{SliceCoverage::Unavailable}
                    })).collect()).unwrap_or_default()});
            (None,marker)
        },
    };
    let pose_interests=session.runtime.pose_interests();
    let ground_frame=if AUTONOMOUS&&(front.is_some()||!pose_interests.is_empty()){
        if client::budget_left()>=MIN_BUDGET+40_000{
            Some(ground_ops::project(me,st.delegation,&own_types,front.as_ref(),ground_scene_complete,&mut auth,
                &pose_interests,&session.runtime.combat_priority(),&public_warnings,now,
                session.front_sample_after.get()))
        }else if front.is_some(){
            // A current front exists but the bounded ground projection could
            // not run this frame. Keep an explicit current-frame Unknown
            // marker instead of omitting ground_ops: Core/W15 must see that
            // hazards/strike scan were not reviewed, never treat absence as
            // legacy safety. No actors/plans are fabricated.
            let mut frame=skylyn::ra2::runtime::ground_ops::Frame{at:now,scene:true,
                projectile_catalog_complete:Some(false),hazards_unknown:true,..Default::default()};
            ground_ops::project_strike_scan(&mut frame,&public_warnings);
            Some(frame)
        }else{None}
    }else{None};
    // A skipped expected front still carries this callback's public warning
    // result. SiteRisk remains Unknown; no phantom actor or pose is produced.
    let mut ground_frame=ground_frame;
    if AUTONOMOUS&&front.is_none()&&front_coverage.is_some(){
        let frame=ground_frame.get_or_insert_with(||skylyn::ra2::runtime::ground_ops::Frame{
            at:now,..Default::default()
        });
        frame.scene=true;
        frame.projectile_catalog_complete=Some(false);
        frame.hazards_unknown=true;
        ground_ops::project_strike_scan(frame,&public_warnings);
    }
    // Project the same-frame, Host-vetted wall-breach plans into the theater
    // board. Joint planning also merges ground_ops directly, so this is a
    // deduplicated typed input (never a fabricated progress or target).
    if let (Some(t), Some(g)) = (theater_frame.as_mut(), ground_frame.as_ref()) {
        if g.at == now && g.scene {
            for p in &g.wall_breach {
                if let (Ok(target), Ok(actor)) = (u64::try_from(p.target), u64::try_from(p.actor.native)) {
                    let wall = (p.wall.xy.0, p.wall.xy.1);
                    let post = (p.post.xy.0, p.post.xy.1);
                    if wall != (0, 0) && post != (0, 0) {
                        let input = skylyn::ra2::l0::capture_access::WallBreachInput {
                            target, actor, wall, post,
                        };
                        if !t.wall_breach_inputs.contains(&input) {
                            t.wall_breach_inputs.push(input);
                        }
                    }
                }
            }
        }
    }
    // Alternate expensive optional construction reviews. Ready collection
    // is independent of this phase; the Defense grid remains cheap evidence.
    let ore_pressure=session.runtime.long_game_ore_pressure(now);
    // A separate 15-tick economy window; never displace already-paid
    // collection or a current placement, M13 aggregate ore or composition.
    let panel_phase=AUTONOMOUS&&!tactical&&session.economy&&(60..75).contains(&(now%120))
        &&target.is_none()&&!matches!(auxiliary.defense,Line::Ready(_))
        &&district.as_ref().is_none_or(|d|d.ore.is_none())
        &&session.runtime.long_game_ore_probe(&assets,now).is_some();
    let long_game_frame=if AUTONOMOUS&&client::budget_left()>=300_000{
        Some(long_game::project(me,st.delegation,&assets,&own_types,&auth,
            &session.runtime,front.as_ref(),theater_frame.as_ref(),operations.as_ref(),
            ability_frame.as_ref(),panel_phase,now))
    }else{None};
    let panel_attempt=long_game_frame.as_ref().is_some_and(|f|f.ore_probe.is_some());
    let aux_phase=!tactical && expansion_recruit.is_none() && !composition_review && (now/30)%2==0 && target.is_none()
        && !panel_attempt && !(AUTONOMOUS&&ore_pressure&&cash>=6000&&(now/30)%4==0)
        && !matches!(auxiliary.defense,Line::Ready(_));
    let mut aux_production = if session.reinforce && client::budget_left()>=if AUTONOMOUS {310_000}else{380_000} {
        let contacts=session.runtime.sea_contacts(now);
        aux_production::project(me,&assets,&auth,&rows,&offers,&contacts,&naval_types,auxiliary,line,cash,now,aux_phase)
    }else{Default::default()};
    aux_production.contacts=sea_sample;
    aux_production.investment=investment;
    if lost_yard&&native_land.is_some_and(|(vehicle,_)|vehicle==Line::Empty) {
        aux_production.recovery_maker=expansion::recovery_maker(
            me,&assets,&auth,&maker_types,now);
    }
    aux_production.maintenance=maintenance_frame;
    aux_production.ground_ops=ground_frame;
    aux_production.front_coverage=front_coverage;
    if session.economy&&client::budget_left()>=380_000{
        aux_production.economy=Some(economy_ops::project(&assets,&own_types,now,
            session.runtime.ore_memory(),ore_observations));
    }
    aux_production.operations=operations;
    aux_production.specialists=specialists;
    aux_production.theater=theater_frame;
    aux_production.campaign=campaign_frame;
    aux_production.long_game=long_game_frame;
    aux_production.ability=ability_frame;
    aux_production.hospital=hospital_frame;
    aux_production.expansion=expansion_quote;
    aux_production.initial_sites=assets.iter().filter_map(|a|initial_site(a,now)).collect();
    aux_production.expansion_recruit=expansion_recruit;
    let region_phase=AUTONOMOUS&&!tactical&&!panel_attempt&&aux_production.expansion_recruit.is_none()&&!aux_phase&&!composition_review&&target.is_none()
        &&line==Line::Empty&&cash>=6000&&!matches!(auxiliary.defense,Line::Ready(_))
        &&district.as_ref().is_none_or(|d|d.ore.is_none())
        &&client::budget_left()>=FIND_RESERVE.saturating_add(250_000);
    if region_phase{aux_production.regional=mobility::regional_ore(me,&assets,&auth,&offers,now);}
    if AUTONOMOUS&&!tactical&&aux_production.expansion_recruit.is_none()&&!aux_phase&&!composition_review&&target.is_none()
        &&aux_production.regional.is_none()&&client::budget_left()>=255_000&&cash>=2000
        &&district.as_ref().and_then(|d|d.roster.as_ref()).is_some_and(|r|r.infantry==Line::Empty&&r.mobile.len()>=4){
        use skylyn::ra2::runtime::specialist::Kind;
        aux_production.specialist_recruit=specialist::recruit(me,&own_types,now,
            session.runtime.specialist_recruit_allowed(Kind::Engineer),session.runtime.specialist_recruit_allowed(Kind::Spy),
            session.runtime.engineer_repair_events_enabled());
    }
    let mut defense = if AUTONOMOUS && client::budget_left()>=300_000 {
        defense::project(me,&assets,&auth,&rows,auxiliary.defense,line,cash,
            !tactical && aux_production.expansion_recruit.is_none() && !aux_phase && !composition_review && aux_production.regional.is_none(),&offers,session.runtime.approaching_air(now),cash.saturating_sub(session.runtime.committed()))
    } else { Default::default() };
    defense.observed_air=air_sample;
    // Secondary projectors can add force/ability grants; apply the same
    // final authority mask to every projected actor. Facts are not erased.
    auth.allowed.retain(|(id,domain)|authority_ready.get(&id.native).copied().unwrap_or(false)
        &&st.delegation.allows_entity(*domain,grouped_rows.get(&id.native).copied().flatten())
        &&!st.protected.contains(me.0,id.native)&&unselected(Techno(id.native)));
    if u64::try_from(client::frame()).ok()? != stamp.tick {
        return None;
    }
    let own_handles = if large_mode {
        // Retired/withheld handles are not advertised; only the current legal
        // owned handle census (entries are always a subset of it).
        handles.clone()
    } else {
        rows.iter().map(|(raw, _)| *raw).collect()
    };
    Some((HostSnapshot {
        native_production,
        stamp,
        own_handles,
        own_pages: page_count,
        own_types,
        auxiliary,
        native_land,
        defense,
        aux_production,
        autonomous: AUTONOMOUS,
        power: if AUTONOMOUS {
            client::get(me, Prop::PowerOutput)
                .ok()
                .zip(client::get(me, Prop::PowerDrain).ok())
                .map(|(o, d)| o.saturating_sub(d))
        } else {
            None
        },
        front,
        now,
        assets,
        auth,
        offers,
        line,
        site: target,
        cash,
        district,
    }, fresh_own_rows))
}
impl CommandSink<Request> for Port<'_> {
    /// P0-05: the standard-seat Bot Host returns exact ingress tickets and
    /// dispatch receipts, so its attempts declare Ticketed. The legacy
    /// Copilot adapter stays on the ticketless protocol it actually uses.
    fn execution_protocol(&self) -> ExecutionProtocol {
        if crate::ADAPTER_TICKETED {
            ExecutionProtocol::Ticketed
        } else {
            ExecutionProtocol::TicketlessObserved
        }
    }
    fn submit_with_ticket(&mut self, id: ActorId, cmd: &Request)
        -> (bool, Option<skylyn::core::NativeTicket>)
    {
        let accepted = self.submit(id, cmd);
        (accepted, self.native_ticket.take())
    }
    fn submit(&mut self, id: ActorId, cmd: &Request) -> bool {
        self.native_ticket = None;
        let Some(me) = allowed_viewer().filter(|m| m.0 == self.me) else {
            return false;
        };
        let Some(grant)=current_grant(me,self.delegation)else{return false;};
        let u = Techno(id.native);
        let domain = if matches!(cmd,Request::Ability{..}) {Domain::Abilities}
        else if matches!(cmd,Request::Asset{a: skylyn::ra2::runtime::maintenance::AssetOrder::AvoidMiner(_) | skylyn::ra2::runtime::maintenance::AssetOrder::SlaveMove(_) | skylyn::ra2::runtime::maintenance::AssetOrder::SlaveDeploy(_)}) {
            // AvoidMiner is a Forces move; the Asset branch below re-derives the
            // same (domain, dual) pair before asset_admit/send_tracked. Without
            // this branch the general gate would wrongly require Production
            // and reject a Forces-only miner before reaching its own admission.
            Domain::Forces
        } else if matches!(
            cmd,
            Request::Expansion{..}
                | Request::Hospital{..} | Request::RepairVehicle{..}
                | Request::InfantryPose{..} | Request::EvadeGround{..} | Request::GuardGround{..}
                | Request::HospitalApproach{..}
                | Request::RegionalSupport { .. } | Request::Regroup{..}
                | Request::Specialist { .. }
                | Request::Mobility { .. }
                | Request::FallBack { .. }
                | Request::Attack { .. }
                | Request::Engage { .. }
                | Request::CombatMove { .. }
                | Request::ReconMove { .. }
                | Request::Scout { .. }
                | Request::Advance { .. }
                | Request::Deploy { .. }
                | Request::Harvest { .. } | Request::RecoverHarvest{..}
                | Request::CrateMove { .. } | Request::CrateStop { .. }
                | Request::Grind { .. } | Request::NeutralControl { .. }
                | Request::Bunker { .. } | Request::ForceAttackCell { .. }
                | Request::FortificationMove { .. }
                | Request::MusterMove { .. } | Request::WithdrawalMove { .. }
                | Request::WithdrawalStop { .. } | Request::ProtectedStrike { .. }
                | Request::PlantC4 { .. } | Request::ManualMove { .. }
        ) {
            Domain::Forces
        } else {
            Domain::Production
        };
        if domain==Domain::Forces&&!matches!(cmd,Request::Specialist{..})
            &&self.blocked_specialist.contains(&id.native){return false;}
        let dual=matches!(cmd,Request::Deploy{..}|Request::RepairVehicle{..})||matches!(cmd,Request::Expansion{a} if a.post.is_none());
        if let Some(book) = self.authority.as_ref() {
            let book = book.borrow();
            let Some(epoch) = book.current_epoch(id) else { return false; };
            if book.admit(id, domain, epoch).is_err() { return false; }
        }
        if matches!(cmd,
            Request::MusterMove{..} | Request::WithdrawalMove{..}
                | Request::WithdrawalStop{..} | Request::ProtectedStrike{..})
        {
            let blocked: std::collections::BTreeSet<i64> =
                self.blocked_specialist.iter().copied().collect();
            if !ability::super_ops_order_admit(me, grant, id, cmd, self.observed_ability, &blocked) {
                return false;
            }
        }
        let protected=self.protected;
        if matches!(cmd,Request::Specialist{action,..} if match action{
            skylyn::ra2::runtime::specialist::Action::Board{carrier,..}=>protected.contains(&carrier.id.native)||!unselected(Techno(carrier.id.native)),
            skylyn::ra2::runtime::specialist::Action::Unload{passenger,..}=>protected.contains(&passenger.id.native)||!unselected(Techno(passenger.id.native)),
            skylyn::ra2::runtime::specialist::Action::GroupBoard{q}|skylyn::ra2::runtime::specialist::Action::GroupUnload{q}
                =>protected.contains(&q.site.raw)||q.site.cargo.is_some_and(|m|m.rows().iter().any(|(raw,_)|protected.contains(raw)||!unselected(Techno(*raw)))),
            _=>false,
        }){return false;}
        if matches!(cmd,Request::Mobility{action:skylyn::ra2::runtime::mobility::Action::Ferry{..},..})
            &&self.observed_mobility.is_none_or(|f|f.units.iter().find(|a|a.id==id)
                .is_none_or(|a|a.cargo.iter().any(|(raw,_)|protected.contains(raw)||!unselected(Techno(*raw))))){return false;}
        if matches!(cmd,Request::Mobility{action:skylyn::ra2::runtime::mobility::Action::Escort{convoy,..},..}
            if protected.contains(&convoy.id.native)
                ||self.observed_mobility.is_none_or(|f|f.units.iter().find(|v|v.id==convoy.id)
                    .is_none_or(|v|v.cargo.iter().any(|(raw,_)|protected.contains(raw))))){return false;}
        let selected_probe = self.probe_actor == Some(id)
            && matches!(cmd, Request::ManualMove { .. });
        if id.session != self.session
            || protected.contains(&id.native)||(!unselected(u) && !selected_probe)
            || dual&&!grant.domain_enabled(Domain::Production)
            || client::budget_left() < PORT_SEND_FLOOR
            || client::get(u, Prop::Owner) != Ok(me.0)
            || client::get(u, Prop::OnMap) != Ok(1)
            || !client::get(u, Prop::HealthPercent).is_ok_and(|hp| hp > 0)
            || !grant.allows_entity(domain, grouped(u))
        {
            return false;
        }
        let Ok(t) = client::get(u, Prop::Type) else {
            return false;
        };
        if !self
            .identities
            .and_then(|ledger| ledger.own(id.native).map(|current| (current, ledger.seen_at(id.native))))
            .is_some_and(|(current, seen)| current.id == id && current.ty == t && seen == Some(self.frame))
        {
            return false;
        }
        // W02 own-only facts: a produced unit still tethered to its factory
        // delivery contact or currently in a native warp is not orderable;
        // an already-entered repair pair is not re-entered or toggled off.
        // Unsupported/unreadable properties fall through to existing gates.
        if crate::adapter_facts::factory_handoff(u).ok().flatten().is_some()
            || matches!(crate::adapter_facts::warping(u), Ok(true))
        {
            return false;
        }
        if let Request::RepairVehicle { q } = *cmd {
            if matches!(crate::adapter_facts::repairing(u), Ok(true)) {
                return false;
            }
            if let Ok(Some(bay)) = crate::adapter_facts::repair_bay(u)
                && bay.0 != q.depot.id.native
            {
                return false;
            }
        }
        if let Request::Asset { a } = *cmd {
            if !AUTONOMOUS || self.blocked_specialist.contains(&id.native) {
                return false;
            }
            if matches!(a, skylyn::ra2::runtime::maintenance::AssetOrder::RepairBuilding(_))
                && matches!(crate::adapter_facts::building_repairing(u), Ok(true))
            {
                return false;
            }
            let (domain, dual) = match a {
                skylyn::ra2::runtime::maintenance::AssetOrder::AvoidMiner(_)
                | skylyn::ra2::runtime::maintenance::AssetOrder::SlaveMove(_) => (Domain::Forces, false),
                skylyn::ra2::runtime::maintenance::AssetOrder::SlaveDeploy(_) => (Domain::Forces, true),
                _ => (Domain::Production, false),
            };
            if domain == Domain::Production && !self.economy {
                return false;
            }
            // SlaveMiner commands require both delegated economy and force
            // automation; never send them when either domain is switched off.
            if matches!(a, skylyn::ra2::runtime::maintenance::AssetOrder::SlaveMove(_)
                    | skylyn::ra2::runtime::maintenance::AssetOrder::SlaveDeploy(_))
                && !(self.economy && self.reinforce)
            {
                return false;
            }
            let units = [u];
            let order = match a {
                skylyn::ra2::runtime::maintenance::AssetOrder::RepairBuilding(_) => Order::toggle_repair(&units),
                skylyn::ra2::runtime::maintenance::AssetOrder::SellBuilding(_) => Order::sell(&units),
                skylyn::ra2::runtime::maintenance::AssetOrder::AvoidMiner(q) => Order::move_to(&units, Cell(q.post.cell.0)),
                skylyn::ra2::runtime::maintenance::AssetOrder::SlaveMove(q) => Order::move_to(&units, Cell(q.post.cell.0)),
                skylyn::ra2::runtime::maintenance::AssetOrder::SlaveDeploy(_) => Order::deploy_mcv(&units),
                skylyn::ra2::runtime::maintenance::AssetOrder::SlaveUndeploy(_) => Order::new(Command::UndeployBuilding, 0, 0, &units),
                skylyn::ra2::runtime::maintenance::AssetOrder::SlaveBuy(q) => match maintenance::slave_buy_order(&q) {
                    Some(order) => order,
                    None => return false,
                },
            };
            if !maintenance::asset_admit(me, grant, id, t, a, self.observed_maintenance,
                    self.identities) {
                return false;
            }
            let (accepted, ticket) = if client::budget_left() >= PORT_SEND_FLOOR
                && u64::try_from(client::frame()).ok() == Some(self.frame)
                && unselected(u)
            {
                send_tracked(me, &order, u, domain, grant, dual)
            } else {
                (false, None)
            };
            self.native_ticket = ticket;
            if accepted {
                client::log(&format!("asset proposal {} {:?}", id.native, cmd));
            }
            return accepted;
        }
        if AUTONOMOUS&&!ability::avoids(&self.ability_hazards,u,*cmd){return false;}
        let role = classify(TypeRef(t));
        let product = match *cmd {
            Request::Train(_, kind) | Request::Collect(_, kind) => Some(kind),
            _ => None,
        };
        if matches!(cmd, Request::Harvest { .. }|Request::RecoverHarvest{..}) && !self.economy {
            return false;
        }
        if product.is_some_and(|kind| {
            if kind == Product::Miner {
                !self.economy
            } else {
                !self.reinforce
            }
        }) {
            return false;
        }
        let expected = product.map_or(Role::Yard, |p| Role::Building(p.factory()));
        let mobile_line = |kind| match kind {
            Product::Infantry => reinforce::infantry(me),
            Product::Miner | Product::Armor | Product::Maker => service::vehicle(me),
            Product::Naval => service::naval(me),
            Product::Aircraft => service::aircraft(me),
        };
        let emergency_maker=matches!(*cmd,Request::Train(_,Product::Maker))
            &&self.recovery_maker.is_some_and(|q|q.source==id)
            &&self.recovery_maker.is_some_and(|q|expansion::recovery_admit(me,id,q.ty,Some(q)));
        let matches_product = |ty, kind| {
            match kind {
                Product::Miner => classify(TypeRef(ty)) == Some(Role::Truck),
                Product::Maker => AUTONOMOUS&&matches!(classify(TypeRef(ty)),Some(Role::Maker(_)))
                    &&(matches!(cmd,Request::Collect(..))
                        || emergency_maker&&self.recovery_maker.is_some_and(|q|q.ty==ty)
                        ||expansion::recruit_admit(me,self.delegation,id,ty,self.expansion_recruit,self.observed_theater)),
                Product::Infantry | Product::Armor => reinforce::profile(TypeRef(ty)).is_some_and(|p| p.0 == kind)
                    || AUTONOMOUS&&kind==Product::Infantry&&specialist::is_specialist(ty)
                        &&(matches!(cmd,Request::Collect(..))||specialist::recruit_admit(me,ty,self.specialist_quote)),
                Product::Aircraft => client::get(TypeRef(ty), Prop::Category) == Ok(Category::Aircraft as i64),
                Product::Naval => {
                    let t = TypeRef(ty);
                    let mut buf = [0; 128];
                    client::get(t, Prop::Category) == Ok(Category::Vehicle as i64)
                        && client::name_of(NameKind::TechnoType, t.id(), &mut buf).ok()
                            .and_then(|name| rule(name, "Naval"))
                            .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "yes" | "true" | "1"))
                }
            }
        };
        let production_role_ok = if matches!(cmd, Request::TogglePrimaryFactory { .. }) {
            matches!(role, Some(Role::Building(_)) | Some(Role::Yard))
        } else {
            role == Some(expected)
        };
        if domain == Domain::Production
            && (!production_role_ok || client::get(u, Prop::UnderConstruction) != Ok(0))
        {
            return false;
        }
        let units = [u];
        let order = match *cmd {
            Request::ManualMove { ty, at, cell }
                if self.probe_actor == Some(id) && ty == t && at.0 > 0 && cell.0 > 0
                    && client::get(u, Prop::Cell).is_ok_and(|c| c != NO_HANDLE) =>
            {
                Order::move_to(&units, Cell(cell.0))
            }
            Request::Expansion{a} if AUTONOMOUS&&self.combat&&a.plot.actor==id&&a.plot.ty==t
                &&expansion::admit(me,self.delegation,a,self.observed_expansion,self.observed_theater)=>{
                if let Some(p)=a.post{Order::move_to(&units,Cell(p.cell.0))}else{Order::deploy_mcv(&units)}
            }
            Request::InfantryPose{q} if AUTONOMOUS&&self.combat&&q.actor==id&&q.ty==t
                &&ground_ops::admit_pose(me,grant,q,self.observed_ground_ops,self.observed_front)=>{
                Order::new(Command::ToggleInfantryDeploy,0,0,&units)
            }
            Request::GuardGround{ty,at,before,target,destination} if AUTONOMOUS&&self.combat&&ty==t
                &&(ground_ops::admit_guard(me,grant,id,ty,at,before,target,destination,self.observed_ground_ops,self.observed_front)
                    || intel::screen_ops::admit_guard(me,u,ty,at,before,target,destination,self.observed_screen_ops,self.frame))=>{
                Order::guard(&units,Techno(NO_HANDLE))
            }
            Request::EvadeGround{ty,at,source,post} if AUTONOMOUS&&self.combat&&ty==t
                &&ground_ops::admit_evade(me,grant,id,ty,at,source,post,self.observed_ground_ops,self.observed_front)=>{
                Order::move_to(&units,Cell(post.cell.0))
            }
            Request::RepairVehicle{q} if AUTONOMOUS&&self.economy&&q.patient.id==id&&q.patient.ty==t
                &&!protected.contains(&q.depot.id.native)&&unselected(Techno(q.depot.id.native))
                &&!self.blocked_specialist.contains(&q.depot.id.native)
                &&self.reserve.is_some_and(|floor|client::get(me,Prop::Money).is_ok_and(|cash|
                    cash.saturating_sub(floor).saturating_sub(self.committed)>=q.reserve.saturating_add(1000)))
                &&self.identities.is_some_and(|ledger|maintenance::admit(me,grant,q,self.observed_maintenance,self.observed_theater,ledger))=>{
                Order::new(Command::Enter,q.depot.id.native,0,&units)
            }
            Request::HospitalApproach{a} if AUTONOMOUS&&self.combat&&a.q.patient.id==id&&a.q.patient.ty==t
                &&!self.blocked_specialist.contains(&a.q.facility.id.native)
                &&self.identities.is_some_and(|ledger|hospital::admit_approach(me,self.delegation,a,self.observed_hospital,self.observed_theater,ledger))=>{
                Order::move_to(&units,Cell(a.q.from.cell.0))
            }
            Request::Hospital{q} if AUTONOMOUS&&self.combat&&q.patient.id==id&&q.patient.ty==t
                &&!self.blocked_specialist.contains(&q.facility.id.native)
                &&self.identities.is_some_and(|ledger|hospital::admit(me,self.delegation,q,self.observed_hospital,self.observed_theater,ledger))=>{
                Order::new(Command::Enter,q.facility.id.native,0,&units)
            }
            Request::Ability{q} if AUTONOMOUS&&self.combat&&q.provider==id&&q.provider_ty==t
                &&ability::debit(q,self.observed_ability).is_some_and(|debit|debit==0||self.reserve.is_some_and(|floor|
                    self.economy&&client::get(me,Prop::Money).is_ok_and(|cash|cash.saturating_sub(self.committed).saturating_sub(floor)>=debit.saturating_add(3000))))
                &&ability::admit(me,self.delegation,q,self.observed_ability,self.observed_theater,&self.ability_protected)=>{
                Order::launch_super_weapon(TypeRef(q.ty),Cell(q.target.cell.0))
            }
            Request::Regroup{q} if AUTONOMOUS&&self.combat&&q.actor.id==id&&q.actor.ty==t
                &&self.identities.is_some_and(|ledger|long_game::admit(me,self.delegation,ledger,q,self.observed_long_game,self.observed_theater))=>{
                Order::move_to(&units,Cell(q.post.cell.0))
            }
            Request::RegionalSupport{s} if AUTONOMOUS&&self.combat&&s.actor.id==id&&s.actor.ty==t
                &&self.identities.is_some_and(|ledger|theater::admit(me,self.delegation,ledger,s,self.observed_theater))=>{
                Order::move_to(&units,Cell(s.post.cell.0))
            }
            Request::Specialist{who,at,action} if AUTONOMOUS&&self.combat&&who.id==id&&who.ty==t
                &&(!self.blocked_specialist.contains(&id.native)||matches!(action,skylyn::ra2::runtime::specialist::Action::GroupUnload{..}))
                &&self.identities.is_some_and(|ledger|specialist::admit(me,self.delegation,ledger,who,at,action,self.observed_specialists))=>{
                use skylyn::ra2::runtime::specialist::Action;
                match action{
                    Action::Stage{post,..}=>Order::move_to(&units,Cell(post.cell.0)),
                    Action::Board{carrier,..}=>Order::new(Command::Enter,carrier.id.native,0,&units),
                    Action::Unload{..}|Action::GroupUnload{..}=>Order::new(Command::UnloadPassengers,0,0,&units),
                    Action::GroupBoard{q}=>if q.site.mode==skylyn::ra2::runtime::specialist::group::Mode::Garrison{
                        Order::capture_building(&units,Techno(q.site.raw))
                    }else{Order::new(Command::Enter,q.site.raw,0,&units)},
                    Action::Capture{target} if target.kind==skylyn::ra2::runtime::specialist::TargetKind::Disarm
                        =>Order::attack(&units,Techno(target.raw)),
                    Action::Capture{target}|Action::Repair{target}|Action::Infiltrate{target}
                        =>Order::capture_building(&units,Techno(target.raw)),
                    Action::Attack{target}=>Order::attack(&units,Techno(target.raw)),
                    Action::PlantC4{target}=>Order::new(Command::PlantC4,target.raw,0,&units),
                }
            }
            Request::Mobility{ty,at,action} if AUTONOMOUS&&self.combat&&ty==t
                &&self.identities.is_some_and(|ledger|mobility::admit(me,self.delegation,ledger,u,t,at,action,self.observed_mobility))=>{
                use skylyn::ra2::runtime::mobility::Action;
                match action{
                    Action::Fire{target}|Action::Launch{target,..}=>Order::attack(&units,Techno(target.id)),
                    Action::Sail{post,..}|Action::Ferry{post,..}|Action::Patrol{post,..}|Action::Escort{post,..}
                        =>Order::move_to(&units,Cell(post.cell.0)),
                    Action::Recover{pad}=>Order::new(Command::Enter,pad.id.native,0,&units),
                }
            }
            Request::FallBack { ty, post }
                if self.combat && t == ty
                    && ((!AUTONOMOUS && front::withdrawal(u, TypeRef(t), post))
                        || (AUTONOMOUS
                            && (intel::invuln_avoid::admit_fallback(
                                    me, u, t, post, self.observed_invuln_avoid, self.frame)
                                || intel::screen_ops::admit_move(
                                    me, u, t, post, self.observed_screen_ops, self.frame)))) =>
            {
                Order::move_to(&units, Cell(post.cell.0))
            }
            Request::CrateMove { ty, at, cell }
                if AUTONOMOUS && self.combat && ty == t
                    && self.observed_theater.is_some_and(|frame|
                        client::get(u, Prop::Cell).ok().filter(|raw| *raw != NO_HANDLE)
                            .is_some_and(|raw|
                                skylyn::ra2::runtime::front::crate_ops::admit_crate_move(
                                    frame, self.frame, id, ty, at, cell, CellKey(raw), t).is_some())) =>
            {
                Order::move_to(&units, Cell(cell.0))
            }
            Request::CrateStop { ty, at, cell }
                if AUTONOMOUS && self.combat && ty == t
                    && self.observed_theater.is_some_and(|frame|
                        client::get(u, Prop::Cell).ok().filter(|raw| *raw != NO_HANDLE)
                            .is_some_and(|raw| {
                                let destination = client::get(u, Prop::Destination).ok()
                                    .filter(|raw| *raw != NO_HANDLE).map(CellKey);
                                skylyn::ra2::runtime::front::crate_ops::admit_crate_stop(
                                    frame, self.frame, id, ty, at, cell, CellKey(raw), t, destination)
                            })) =>
            {
                Order::stop(&units)
            }
            Request::Attack { ty, goal }
                if self.combat && ty == t
                    && ((!AUTONOMOUS
                            && client::get(u, Prop::Target) == Ok(goal.target)
                            && client::get(u, Prop::TargetInRange) == Ok(1)
                            && front::valid(me, u, TypeRef(t), goal, self.observed_front))
                        || (AUTONOMOUS && specialist::errand_attack_actor(t)
                            && !self.protected.contains(&goal.target)
                            && goal.target > 0
                            && client::get(Techno(goal.target), Prop::Owner).is_ok_and(|owner| owner != me.0)
                            && client::get(Techno(goal.target), Prop::HealthPercent).is_ok_and(|hp| hp > 0)
                            && crate::adapter_facts::can_hurt_by_available()
                            && crate::adapter_facts::can_hurt_by(u, Techno(goal.target)) == Ok(true)
                            && self.identities.is_some_and(|ledger| specialist::errand_attack_current(
                                me, self.delegation, ledger,
                                skylyn::ra2::runtime::specialist::Identity { id, ty: t },
                                goal.target, goal.ty, self.observed_specialists)))) =>
            {
                Order::attack(&units, Techno(goal.target))
            }
            Request::Engage { ty, at, victim }
                if AUTONOMOUS && self.combat && ty == t
                    && (engagement::admit(u,TypeRef(t),at,victim,None,self.observed_front)
                        || intel::screen_ops::admit_engage(me,u,ty,at,victim,self.observed_screen_ops,self.frame)) =>
            {
                Order::attack(&units, Techno(victim.contact.target))
            }
            Request::CombatMove { ty, at, victim, post, style }
                if AUTONOMOUS && self.combat && ty == t
                    && engagement::admit(u,TypeRef(t),at,victim,Some((post,style)),self.observed_front) =>
            {
                Order::move_to(&units,Cell(post.cell.0))
            }
            Request::ReconMove {ty,at,goal,post}
                if AUTONOMOUS && self.combat && ty==t
                    && engagement::admit_recon(u,TypeRef(t),at,goal,post,self.observed_front) =>
            {
                Order::move_to(&units,Cell(post.cell.0))
            }
            Request::Scout { ty, cell }
                if !AUTONOMOUS
                    && self.combat
                    && ty == t
                    && front::ready(u)
                    && (0..8).any(|i| {
                        client::get(vera20k_sdk::Waypoint::number(i), Prop::Cell) == Ok(cell.0)
                    }) =>
            {
                Order::attack_move(&units, Cell(cell.0))
            }
            Request::Advance { ty, goal }
                if !AUTONOMOUS && self.combat
                    && ty == t
                    && front::valid(me, u, TypeRef(t), goal, self.observed_front) =>
            {
                Order::attack_move(&units, Cell(goal.cell.0))
            }
            Request::Deploy { from, into, at }
                if t == from
                    && self.initial_sites.iter().any(|q|q.actor==id&&q.from==from&&q.into==into
                        &&q.at==at&&u64::try_from(client::frame()).ok()==Some(q.tick))
                    && role == Some(Role::Maker(into))
                    && idle(u)
                    && client::get(u, Prop::Cell) == Ok(at.0)
                    && line(me) == Some(Line::Empty) =>
            {
                Order::deploy_mcv(&units)
            }
            Request::RecoverHarvest{ty,at,cell}
                if ty==t&&role==Some(Role::Truck)
                    &&self.observed_economy.is_some_and(|f|f.at==self.frame&&f.miners.iter().any(|s|s.id==id&&s.ty==ty&&s.at==at&&s.stalled))
                    &&economy_ops::stalled(u,at)&&client::get(Cell(cell.0),Prop::Revealed)==Ok(1)&&service::zone(TypeRef(t)).is_some_and(|z|service::reachable(Cell(at.0),Cell(cell.0),z))=>{
                Order::harvest(&units,Cell(cell.0))
            }
            Request::Harvest { ty, cell }
                if ty == t
                    && role == Some(Role::Truck)
                    && service::legal(u, TypeRef(t), Cell(cell.0)) =>
            {
                Order::harvest(&units, Cell(cell.0))
            }
            Request::Collect(ty, kind)
                if mobile_line(kind) == Some(Line::Ready(ty)) && matches_product(ty, kind) =>
            {
                Order::take_product(kind.native_take_index())
            }
            Request::Queue(ty) | Request::Train(ty, _)
                if (AUTONOMOUS && product.is_some() || line(me) == Some(Line::Empty))
                    && product.is_none_or(|kind| !matches!(kind, Product::Naval | Product::Aircraft)
                        || AUTONOMOUS && self.auxiliary_quotes.contains(&(ty,kind)))
                    && (product.is_some() || classify(TypeRef(ty))!=Some(Role::Building(skylyn::ra2::l0::plan_policy::BuildPlanItem::Shipyard))
                        || AUTONOMOUS && self.shipyard_preflight.is_some_and(|(product,cell)|product==ty&&placeable(me,ty,cell))
                            && client::get(me,Prop::PowerOutput).ok().zip(client::get(me,Prop::PowerDrain).ok())
                                .zip(client::get(TypeRef(ty),Prop::Power).ok())
                                .is_some_and(|((o,d),p)|o.saturating_sub(d).saturating_add(p.min(0))>=0))
                    && (product.is_some() || self.regional_preflight.is_none_or(|(yard,quoted,site)|
                        yard!=id||quoted!=ty||placeable(me,ty,site)))
                    && (product.is_some() || building_line_type(TypeRef(ty)))
                    && (product.is_some()|| economy_ops::offer_admit(me,ty))
                    && product.is_none_or(|kind| {
                        mobile_line(kind) == Some(Line::Empty) && matches_product(ty, kind)
                    })
                    && (product!=Some(Product::Maker)||client::budget_left()>=FIND_RESERVE)
                    && buildable(
                        ty,
                        Find::types(TypeRef(ty))
                            .seen_by(me)
                            .where_prop(Prop::Buildable, Op::Eq, 1),
                    )
                    && purchase_cost(TypeRef(ty)).is_ok_and(|cost| {
                        let floor = match product {
                            Some(Product::Maker) if emergency_maker
                                &&self.recovery_maker.is_some_and(|q|q.ty==ty)=>Some(0),
                            Some(Product::Maker)=>self.reserve.map(|r|r.saturating_add(7000)),
                            Some(Product::Infantry | Product::Armor | Product::Naval | Product::Aircraft) => self.reserve,
                            _ => Some(0),
                        };
                        cost > 0
                            && floor.is_some_and(|r| {
                                client::get(me, Prop::Money).is_ok_and(|m| {
                                    m.saturating_sub(r).saturating_sub(self.committed) >= cost
                                })
                            })
                    }) =>
            {
                Order::queue_production(TypeRef(ty))
            }
            Request::QueueDefense(ty)
                if AUTONOMOUS && defense_line_type(TypeRef(ty))
                    && service::defense(me) == Some(Line::Empty)
                    && self.defense_preflight.iter().flatten().any(|&(product,cell)| product==ty && placeable(me,ty,cell))
                    && buildable(ty,Find::types(TypeRef(ty)).seen_by(me)
                        .where_prop(Prop::Buildable,Op::Eq,1))
                    && purchase_cost(TypeRef(ty)).is_ok_and(|cost|cost>0
                        && client::get(me,Prop::Money).is_ok_and(|m|m.saturating_sub(self.committed)>=cost))
                    && line(me).and_then(|b|defense::grid(me,b,Line::Empty))
                        .zip(client::get(TypeRef(ty),Prop::Power).ok())
                        .is_some_and(|(grid,draw)| !grid.breaks_reserve(draw)) =>
            {
                Order::queue_production(TypeRef(ty))
            }
            Request::PlaceDefense(ty,c)
                if AUTONOMOUS && defense_line_type(TypeRef(ty))
                    && service::defense(me) == Some(Line::Ready(ty))
                    && placeable(me,ty,c) =>
            {
                Order::place_ready_building(TypeRef(ty),Cell(c.0))
            }
            Request::Place(ty, c)
                if building_line_type(TypeRef(ty)) && line(me) == Some(Line::Ready(ty))
                    && client::get(u, Prop::Cell).is_ok_and(|base| {
                        if AUTONOMOUS {
                            placeable(me, ty, c)
                        } else {
                            site(me, ty, Cell(base)) == Some(c)
                        }
                    }) =>
            {
                Order::place_ready_building(TypeRef(ty), Cell(c.0))
            }
            Request::Grind { ty, at, target }
                if AUTONOMOUS && self.combat && ty == t
                    && client::get(u, Prop::Cell) == Ok(at.0)
                    && target > 0
                    && !self.protected.contains(&target)
                    && unselected(Techno(target))
                    && client::get(Techno(target), Prop::Owner) == Ok(me.0)
                    && client::get(Techno(target), Prop::HealthPercent).is_ok_and(|hp| hp > 0)
                    && self.observed_economy.is_some_and(|frame| frame.at == self.frame
                        && frame.grinder_recycle.as_ref().is_some_and(|g| g.at == self.frame
                            && g.complete
                            && g.pairs.iter().any(|p| p.unit == id && p.unit_ty == t
                                && p.grinder.native == target
                                && p.native_accept_by == Some(true)
                                && p.reachable && p.safe_post
                                && !p.enemy_near_unit && !p.enemy_near_grinder))) =>
            {
                Order::new(Command::Enter, target, 0, &units)
            }
            Request::NeutralControl { ty, at, target }
                if AUTONOMOUS && self.combat && ty == t
                    && client::get(u, Prop::Cell) == Ok(at.0)
                    && target > 0
                    && !self.protected.contains(&target)
                    && client::get(Techno(target), Prop::Owner).is_ok_and(|owner| owner != me.0)
                    && client::get(Techno(target), Prop::HealthPercent).is_ok_and(|hp| hp > 0)
                    && self.observed_economy.is_some_and(|frame| frame.at == self.frame
                        && frame.neutral_control.as_ref().is_some_and(|n| n.at == self.frame
                            && n.complete
                            && n.pairs.iter().any(|p| p.controller == id && p.controller_ty == t
                                && p.target == target && p.from == at
                                && p.visible_neutral_vehicle
                                && p.native_can_control == Some(true)
                                && p.safe_post && !p.enemy_near_target
                                && p.controllable && !p.in_service && !p.current_attack))) =>
            {
                Order::attack(&units, Techno(target))
            }
            Request::Bunker { ty, at, site, exit }
                if AUTONOMOUS && self.combat && ty == t
                    && client::get(u, Prop::Cell) == Ok(at.0)
                    && site > 0
                    && client::get(Techno(site), Prop::Owner) == Ok(me.0)
                    && client::get(Techno(site), Prop::HealthPercent).is_ok_and(|hp| hp > 0)
                    && self.observed_ground_ops.is_some_and(|frame| frame.at == self.frame
                        && frame.bunkers.iter().any(|b| b.id == id && b.ty == t
                            && b.at.cell.0 == at.0
                            && if exit {
                                b.installed.is_some_and(|s| s.id.native == site)
                            } else {
                                b.enter_site.is_some_and(|s| s.id.native == site)
                                    && b.entry_available
                                    && crate::adapter_facts::bunker_entry_by(u, Techno(site)) == Ok(true)
                            })) =>
            {
                if exit { Order::deploy_mcv(&units) } else { Order::new(Command::Enter, site, 0, &units) }
            }
            Request::ForceAttackCell { ty, at, cell }
                if AUTONOMOUS && self.combat && ty == t
                    && client::get(u, Prop::Cell) == Ok(at.0)
                    && crate::adapter_facts::wall_at_available()
                    && crate::adapter_facts::wall_owner_at_available()
                    && crate::adapter_facts::wall_at(Cell(cell.0)) == Ok(true)
                    && match crate::adapter_facts::wall_owner(Cell(cell.0)) {
                        Ok(Some(owner)) => owner.0 != me.0,
                        Ok(None) => true,
                        Err(_) => false,
                    }
                    && self.observed_ground_ops.is_some_and(|frame| frame.at == self.frame
                        && frame.wall_breach.iter().any(|p| p.actor == id && p.ty == t
                            && p.at.cell.0 == at.0 && p.wall.cell.0 == cell.0
                            && crate::adapter_facts::wall_at(Cell(p.wall.cell.0)) == Ok(true)
                            && client::get(Techno(p.target), Prop::Owner) != Ok(me.0)
                            && client::get(Techno(p.target), Prop::HealthPercent).is_ok_and(|hp| hp > 0))) =>
            {
                Order::new(Command::ForceAttackCell, cell.0, 0, &units)
            }
            Request::FortificationMove { ty, at, cell }
                if AUTONOMOUS && self.combat && ty == t
                    && client::get(u, Prop::Cell) == Ok(at.0)
                    && self.observed_ground_ops.is_some_and(|frame| frame.at == self.frame
                        && frame.ring_clear.as_ref().is_some_and(|facts| facts.complete && facts.forces_enabled
                            && !facts.emergency
                            && facts.units.iter().any(|x| u64::try_from(id.native).ok() == Some(x.entity) && x.ty == t
                                && x.at.cell.0 == at.0 && x.eligible)
                            && facts.walkable.iter().any(|p| p.cell.0 == cell.0))) =>
            {
                Order::move_to(&units, Cell(cell.0))
            }
            Request::MusterMove { ty, at, cell }
                if AUTONOMOUS && self.combat && ty == t
                    && client::get(u, Prop::Cell) == Ok(at.0)
                    && self.observed_ability.is_some_and(|frame| frame.at == self.frame
                        && frame.super_ops.as_ref().is_some_and(|so| so.at == self.frame && so.complete
                            && so.sources.iter().any(|s| matches!(s.kind, skylyn::ra2::runtime::ability::Kind::Curtain | skylyn::ra2::runtime::ability::Kind::Shield)
                                && s.eta <= 450 && s.money_ok && !s.offsets.is_empty())
                            && so.units.iter().any(|unit| unit.raw == id.native && unit.ty == t
                                && unit.vehicle && unit.combat && unit.controllable && !unit.in_service
                                && !unit.harvester && !unit.yard_maker && !unit.carries
                                && !unit.suicide && unit.health_permille >= 500)
                            && so.walkable.contains(&(Cell(cell.0).x(), Cell(cell.0).y())))) =>
            {
                Order::move_to(&units, Cell(cell.0))
            }
            Request::WithdrawalMove { ty, at, cell }
                if AUTONOMOUS && self.combat && ty == t
                    && client::get(u, Prop::Cell) == Ok(at.0)
                    && self.observed_ability.is_some_and(|frame| frame.at == self.frame
                        && frame.super_ops.as_ref().is_some_and(|so| so.at == self.frame && so.complete
                            && so.sources.iter().any(|s| matches!(s.kind, skylyn::ra2::runtime::ability::Kind::Curtain | skylyn::ra2::runtime::ability::Kind::Shield))
                            && so.units.iter().any(|unit| unit.raw == id.native && unit.ty == t
                                && unit.vehicle && unit.controllable && !unit.in_service)
                            && so.walkable.contains(&(Cell(cell.0).x(), Cell(cell.0).y())))) =>
            {
                Order::move_to(&units, Cell(cell.0))
            }
            Request::WithdrawalStop { ty, at }
                if AUTONOMOUS && self.combat && ty == t
                    && client::get(u, Prop::Cell) == Ok(at.0)
                    && self.observed_ability.is_some_and(|frame| frame.at == self.frame
                        && frame.super_ops.as_ref().is_some_and(|so| so.at == self.frame && so.complete
                            && so.sources.iter().any(|s| matches!(s.kind, skylyn::ra2::runtime::ability::Kind::Curtain | skylyn::ra2::runtime::ability::Kind::Shield))
                            && so.units.iter().any(|unit| unit.raw == id.native && unit.ty == t
                                && unit.vehicle && unit.controllable && !unit.in_service))) =>
            {
                Order::stop(&units)
            }
            Request::ProtectedStrike { ty, at, target }
                if AUTONOMOUS && self.combat && ty == t
                    && client::get(u, Prop::Cell) == Ok(at.0)
                    && target > 0
                    && client::get(Techno(target), Prop::Owner).is_ok_and(|owner| owner != me.0)
                    && client::get(Techno(target), Prop::HealthPercent).is_ok_and(|hp| hp > 0)
                    && self.observed_ability.is_some_and(|frame| frame.at == self.frame
                        && frame.super_ops.as_ref().is_some_and(|so| so.at == self.frame && so.complete
                            && so.units.iter().any(|unit| unit.raw == id.native && unit.ty == t
                                && unit.vehicle && unit.combat && unit.controllable && !unit.in_service
                                && unit.invulnerable_left > 90)
                            && so.enemies.iter().any(|e| e.raw == target && e.visible && !e.invulnerable && e.hp > 0))) =>
            {
                Order::attack(&units, Techno(target))
            }
            Request::PackYard { ty, at }
                if AUTONOMOUS && self.economy && ty == t
                    && client::get(u, Prop::Cell) == Ok(at.0)
                    && self.observed_economy.is_some_and(|frame| frame.at == self.frame
                        && frame.yard_pack.as_ref().is_some_and(|yp| yp.at == self.frame && yp.complete
                            && yp.yards.iter().any(|y| y.id == id && y.ty == t && y.cell.0 == at.0
                                && y.construction_yard && y.orderable && !y.hand_controlled
                                && y.can_repack_yard && y.maker_ty > 0 && y.makes_a_yard
                                && ((y.health_permille <= 750 && y.visible_attackers >= 2)
                                    || (y.health_permille <= 400 && y.visible_attackers >= 1))))) =>
            {
                Order::new(Command::UndeployBuilding, 0, 0, &units)
            }
            Request::TogglePrimaryFactory { ty, at }
                if AUTONOMOUS && self.economy && ty == t
                    && client::get(u, Prop::Cell) == Ok(at.0)
                    && crate::adapter_facts::own_primary_selectable(u) == Ok(true)
                    && crate::adapter_facts::own_primary_factory(u) == Ok(false)
                    && self.observed_economy.is_some_and(|frame| frame.at == self.frame
                        && frame.regional_production.as_ref().is_some_and(|rp| rp.at == self.frame
                            && rp.complete && !rp.pending_primary_commands
                            && rp.producers.iter().any(|p| p.id == id && p.ty == t
                                && p.selectable && !p.primary && p.controllable
                                && !p.handoff && p.same_primary_group))) =>
            {
                Order::new(Command::TogglePrimaryFactory, 0, 0, &units)
            }
            Request::PlantC4 { ty, at, target }
                if AUTONOMOUS && self.combat && ty == t
                    && client::get(u, Prop::Cell) == Ok(at.0)
                    && target > 0
                    && !self.protected.contains(&target)
                    && crate::adapter_facts::c4_plantable_by(u, Techno(target)) == Ok(true)
                    && self.identities.is_some_and(|ledger| specialist::plant_c4_current(
                        me, self.delegation, ledger,
                        skylyn::ra2::runtime::specialist::Identity { id, ty: t },
                        target, self.observed_specialists)) =>
            {
                Order::new(Command::PlantC4, target, 0, &units)
            }
            _ => return false,
        };
        if AUTONOMOUS {
            client::log(&format!("proposal {} {:?}", id.native, cmd));
        }
        // Snapshot commitment was captured before Runtime::advance; accepted
        // purchases in this callback must also be reserved at the native gate.
        let new_commitment = match *cmd {
            Request::RepairVehicle{q}=>q.reserve,
            Request::Ability{q}=>match ability::debit(q,self.observed_ability){Some(d)=>d,None=>return false},
            Request::Queue(ty) | Request::QueueDefense(ty) | Request::Train(ty, _) => match purchase_cost(TypeRef(ty)) {
                Ok(cost) if cost > 0
                    && self.purchase_quotes.get(&ty) == Some(&Some(cost)) => cost,
                _ => return false,
            },
            _ => 0,
        };
        let (accepted, ticket) = if client::budget_left() >= PORT_SEND_FLOOR
            && u64::try_from(client::frame()).ok()==Some(self.frame)
            && (unselected(u) || selected_probe)
        {
            send_tracked(me, &order,u,domain,grant,dual)
        } else { (false, None) };
        self.native_ticket = ticket;
        if accepted { self.committed = self.committed.saturating_add(new_commitment); }
        accepted
    }
}
/// Reserve kept immediately before Runtime::advance for the planner/commit/
/// writer path. Below it the tick commits identities and explicitly defers
/// instead of starting a partial advance that would trap mid-commit.
const ADVANCE_RESERVE: i32 = MIN_BUDGET + 90_000;
/// Non-autonomous client seats also commit through the same W15/Gateway/
/// Host sink and must keep the writer floor plus enough fuel for the staged
/// advance (permission facts, minimal review, finalize, commit). Relative to
/// MIN_BUDGET so a future framework budget change stays coherent.
const ADVANCE_RESERVE_NON_AUTONOMOUS: i32 = MIN_BUDGET + 75_000;
fn advance_budget_allows(budget_left: i32) -> bool {
    budget_left >= ADVANCE_RESERVE
}
fn budget_deferral_log_due(skipped: u64, now: u64) -> bool {
    skipped == 1 || now % 600 < 15
}
/// TTL for logical intents staged from W15 collect proposals (logical ticks).
const STAGED_INTENT_TTL: u64 = 600;

/// Run-intent bridge stamp shared with the adapter main-thread helper.
fn run_intent_stamp(st: &State) -> QueueStamp {
    QueueStamp { session: st.session, grant: st.epoch, authority_epoch: st.epoch, rule_digest: 0 }
}
fn run_intent_config() -> intent_bridge::BridgeConfig {
    intent_bridge::BridgeConfig {
        max_orders_per_frame: 100,
        max_unit_entries_per_frame: 100,
        max_validations_per_frame: 100,
        ..intent_bridge::BridgeConfig::default()
    }
}
fn ensure_run_intents(st: &mut State) -> &mut intent_bridge::IntentBridge {
    let stamp = run_intent_stamp(st);
    let config = run_intent_config();
    st.run_intents.get_or_insert_with(|| intent_bridge::IntentBridge::new(stamp, config))
}
/// Current-fact validation context from the heavy-frame survey + authority
/// book, then bounded 100-order/100-unit drain into final-admission work.
/// Target legality itself stays with final W15/Gateway and Port checks.
fn drain_run_intents(st: &mut State, identities: &IdentityLedger,
    protected: &BTreeSet<i64>, now: u64, budget_left: i32) -> Vec<intent_bridge::StagedIntent> {
    let authority = st.run.as_ref().map(|session| session.authority.clone());
    let stamp = run_intent_stamp(st);
    let intents = ensure_run_intents(st);
    let _ = intents.observe_context(stamp);
    let Some(authority) = authority else { return Vec::new(); };
    let actor_live = |a: ActorId| identities.own(a.native).is_some_and(|i| i.id == a);
    let actor_authorized = |a: ActorId, d: Domain| {
        if protected.contains(&a.native) { return false; }
        if !identities.own(a.native).is_some_and(|i| i.id == a) { return false; }
        let book = authority.borrow();
        book.current_epoch(a).is_some_and(|epoch| book.admit(a, d, epoch).is_ok())
    };
    let target_valid = |_: &TargetRef| true;
    let quota_available = if AUTONOMOUS {
        budget_left >= ADVANCE_RESERVE
    } else {
        budget_left >= ADVANCE_RESERVE_NON_AUTONOMOUS
    };
    let ctx = ValidationContext {
        now,
        actor_live: &actor_live,
        actor_authorized: &actor_authorized,
        target_valid: &target_valid,
        quota_available,
    };
    intents.drain_batch(now, intent_bridge::BridgeBudget::new(100, 100), &ctx).intents
}
struct RunIntentGate {
    staged: Vec<intent_bridge::StagedIntent>,
    admitted: Vec<bool>,
    admitted_actors: BTreeSet<ActorId>,
    deferred: Vec<skylyn::core::Proposal<skylyn::ra2::runtime::Order>>,
}
pub(super) fn tick(st: &mut State, now: u64) {
    let Some(session) = st.run.as_ref() else {
        return;
    };
    let Some(me) = allowed_viewer().filter(|m| m.0 == session.viewer && now < session.expires)
    else {
        st.cancel();
        announce("SkyLyn: opening expired or authority lost");
        return;
    };
    // Production per-frame scheduler entry: one real-meter Tick callback;
    // due Strategy phase dispatches cheaply from the cached fixed-phase handle.
    // Non-due callbacks do only bounded projection work and return.
    let Some(_frame_guard) = frame_scheduler::host_frame_begin(me.0, st.session, now) else {
        return;
    };
    let strategy_slice = match frame_scheduler::host_planning_available() {
        Some(avail) if avail >= ADVANCE_RESERVE as u64 => frame_scheduler::host_next_phase_slice_with_estimate(
            frame_scheduler::Phase::Strategy, Some(avail)),
        _ => None,
    };
    let heavy = strategy_slice.is_some();
    if heavy {
        if st.run.as_ref().unwrap().identities.has_gap(){
        // Identity continuity across the gap is unproven. Preserve raw player
        // takeovers as fail-closed quarantines instead of deleting them: the
        // new ActorId may not be granted old authority/commands, but the AI is
        // also never allowed to take control of a possibly still-player-held
        // object merely because one survey was transiently incomplete. Exact
        // old ActorId holds cannot match new session/incarnation ids and are
        // pruned by the next complete live-actor retention check.
        st.session=st.session.saturating_add(1);
        st.epoch=st.epoch.saturating_add(1);
        let Some(session)=st.run.as_mut()else{return;};
        // Consume this hard gap once; withheld identities stay withheld until
        // re-observed, so a budget-deferred survey cannot re-bump the session.
        let _ = session.identities.consume_gap();
        let flags=(session.runtime.transport_events_enabled(),session.runtime.spy_events_enabled(),session.runtime.ability_events_enabled(),session.runtime.engineer_repair_events_enabled());
        let pending=session.runtime.suspend_production();
        let organization=session.runtime.suspend_organization();
        let lifecycle=session.runtime.suspend_lifecycle();
        session.runtime=Runtime::new(now,st.session,st.epoch);
        session.runtime.restore_production(pending);
        session.runtime.restore_organization(organization);
        session.runtime.restore_lifecycle(lifecycle);
        session.runtime.set_transport_events(flags.0);
        session.runtime.set_spy_events(flags.1);
        session.runtime.set_ability_events(flags.2);
        session.runtime.set_engineer_repair_events(flags.3);
        // Gap remains marked until a complete observation replaces identities.
        }
    }
    // KNOW-09: read the current complete RulesDigest before any rule-derived
    // projection/cache is consulted; a changed digest invalidates every
    // rule/role cache before survey builds this frame.
    // Explicit property-table capability probe: a legacy Host/Copilot pin
    // without RulesComplete is legacy; a Host that exposes it but returns
    // incomplete/error fails closed (never misclassified as legacy).
    let rules_supported = crate::adapter_facts::rules_supported();
    let rules_read = if rules_supported { Some(crate::adapter_facts::rules_complete()) } else { None };
    let rules_complete = matches!(rules_read, Some(Ok(true)));
    let rules_digest = if rules_complete { crate::adapter_facts::rules_digest().ok() } else { None };
    let rules_complete = rules_complete && rules_digest.is_some();
    let mut rules_changed = false;
    if let Some(d) = rules_digest {
        let changed = RULES_DIGEST.with(|c| {
            let mut c = c.borrow_mut();
            let changed = *c != Some(d);
            *c = Some(d);
            changed
        });
        if changed { invalidate(); rules_changed = true; }
    } else {
        let was_ready = RULES_DIGEST.with(|c| c.borrow_mut().take().is_some());
        if was_ready || rules_supported { invalidate(); }
        if AUTONOMOUS && now % 600 < 15 {
            client::log(if rules_supported {
                "skylyn rules incomplete or unreadable; decision publication withheld"
            } else {
                "skylyn rules version unavailable; conservative legacy rules path"
            });
        }
    }
    // IntentBridge: O(1) session/epoch/rule barrier and bounded expiry every
    // callback (including off-phase); staged intents survive across frames.
    {
        let stamp = run_intent_stamp(st);
        let intents = ensure_run_intents(st);
        let _ = intents.observe_context(stamp);
        if rules_changed { let _ = intents.invalidate_all(); }
        let _ = intents.expire_due(now, 32);
        let _ = intents.cleanup_invalid(32);
    }
    // Off-phase callbacks ONLY: advance at most 2 projection rows when the
    // callback still leaves the advance reserve plus headroom untouched.
    // Never run ProjectionSync on a heavy Strategy frame (survey+advance own
    // the full callback). Measured apply_slice cost is ~7k ops/row, so a
    // bounded 2-row slice with a reserve floor is safe; Phase::Strategy due
    // frames skip projection entirely.
    if !heavy {
        let threshold = if AUTONOMOUS {
            ADVANCE_RESERVE + 80_000
        } else {
            ADVANCE_RESERVE_NON_AUTONOMOUS + 130_000
        };
        if client::budget_left() >= threshold {
            let session = st.run.as_mut().unwrap();
            let ctx = projection_sync::ProjectionContext {
                match_id: 0,
                session: st.session,
                seat: me.0,
                authority_epoch: st.epoch,
                rule_digest: rules_digest.unwrap_or(0),
            };
            let _ = session.projection.observe_context(ctx);
            let mut authority_after_apply: Vec<i64> = Vec::new();
            if !session.pending_own_feed.is_empty()
                && session.projection.coverage().own_pending_rows == 0
                && !session.projection.own_page_pending()
            {
                let pending = std::mem::take(&mut session.pending_own_feed);
                if session.projection.queue_own_natives(now, false, pending.clone()).is_ok() {
                    authority_after_apply = pending.into_iter().map(|(native, _)| native).collect();
                }
            }
            let _ = session.projection.apply_slice(2, now);
            for native in authority_after_apply {
                if session.projection.own_key_for_native(native).is_some() {
                    let _ = session.projection.mark_authority_native(
                        projection_sync::EntityScope::Own, native, now,
                    );
                }
            }
        }
        return;
    }
    let mut identities = st.run.as_ref().unwrap().identities.clone();
    let fuel_before = client::budget_left();
    let Some((mut f, fresh_own_rows)) = survey(st, me, now, &mut identities) else {
        let deferred_census = OWN_CENSUS_DEFERRED.with(|c| c.replace(false));
        let session = st.run.as_mut().unwrap();
        session.skipped_snapshots += 1;
        if !deferred_census {
            session.identities.mark_gap();
            if AUTONOMOUS && now % 600 < 15 {
                client::log("skylyn incomplete survey");
            }
        }
        // Close this Strategy slice so a budget-deferred survey retries on the
        // next staggered period, not every frame via Drop's Backpressure retry.
        let _ = frame_scheduler::host_finish_slice(
            skylyn::core::budget::StepResult::Done, 0,
            fuel_before.saturating_sub(client::budget_left()).max(0) as u64,
        );
        return;
    };
    {
        // Exact-incarnation ManualHolds: prune holds for retired/dead actors
        // once a complete own census has identified the live ActorIds.
        // Include native-limbo owned actors so a player's exact takeover
        // is not dropped merely because the unit is a passenger/in transit.
        // During a partial rotation, withheld/unrefreshed actors must not be
        // treated as absent; only prune holds against a complete cycle.
        if !identities.has_withheld() {
            let live = identities.actors();
            st.holds.retain_live(HandId(me.0), &live);
        }
    }
    // Defer Persistent ProjectionStore feed work to an off-phase callback so
    // the heavy survey+advance frame keeps its full W15 commit reserve.
    st.run.as_mut().unwrap().pending_own_feed = fresh_own_rows;
    st.run.as_ref().unwrap().runtime.guard_production_snapshot(&mut f);
    if current_grant(me,st.delegation).is_none(){
        st.cancel();
        let _ = frame_scheduler::host_finish_slice(
            skylyn::core::budget::StepResult::Cancelled, 0,
            fuel_before.saturating_sub(client::budget_left()).max(0) as u64,
        );
        return;
    }
    // A projected legal front is kept whenever the callback can still review
    // and commit; Runtime's autonomous front respond gate and W15 commit
    // reserves reject unsafe starts. Only an actually starved writer clears it.
    if AUTONOMOUS && client::budget_left() < 155_000 {
        f.front = None;
    }
    if AUTONOMOUS && client::budget_left() < 155_000 {
        let session=st.run.as_mut().unwrap();
        session.skipped_snapshots += 1;
        if budget_deferral_log_due(session.skipped_snapshots, now) {
            client::log(&format!("skylyn budget-starved tick={now} left={} skipped={}", client::budget_left(), session.skipped_snapshots));
        }
        session.identities=identities; // census succeeded; no writer ran
        let _ = frame_scheduler::host_finish_slice(
            skylyn::core::budget::StepResult::Done, 0,
            fuel_before.saturating_sub(client::budget_left()).max(0) as u64,
        );
        return;
    }
    // These are autonomous-only planners; non-autonomous Copilot/manual views
    // must not pay their survey budgets or receive a latent safety order.
    // Optional avoidance/screen projections are large (invuln_avoid alone
    // measured ~212k ops). Never start them unless the survey left enough
    // headroom for the writer reserve after the projection.
    f.aux_production.invuln_avoid = if AUTONOMOUS && client::budget_left() >= 390_000 {
        intel::invuln_avoid::project(me, &f)
    } else {
        None
    };
    f.aux_production.screen_ops = if AUTONOMOUS && client::budget_left() >= 390_000 {
        intel::screen_ops::project(me, &f)
    } else {
        None
    };
    let Some(session) = st.run.as_ref() else {
        return;
    };
    if AUTONOMOUS && now % 600 < 15 {
        client::log(&format!(
            "skylyn snapshot seq={} own={} ops={} skipped={} cash={} assets={} offers={}",
            f.stamp.revision, f.own_handles.len(),
            fuel_before.saturating_sub(client::budget_left()), session.skipped_snapshots,
            f.cash, f.assets.len(), f.offers.len()
        ));
    }
    if AUTONOMOUS && f.front.is_some() && now % 600 < 30 {
        let front = f.front.as_ref().unwrap();
        client::log(&format!(
            "skylyn tactical frame={now} units={} contacts={} complete={} remaining_ops={}",
            front.units.len(),
            front.contacts.len(),
            front.complete,
            client::budget_left()
        ));
    }
    // Bind every payable product to the exact quote from this projection.
    // If the native price changes, the writer must refuse and resurvey rather
    // than book different debt from Runtime. Paid delivery needs no quote.
    let mut purchase_quotes: BTreeMap<i64, Option<i64>> = BTreeMap::new();
    let mut record = |ty, cost| {
        purchase_quotes.entry(ty).and_modify(|old| {
            if *old != Some(cost) { *old = None; }
        }).or_insert(Some(cost));
    };
    for q in &f.offers { record(q.product, q.cost); }
    for q in [f.defense.air, f.defense.ground, f.defense.ring].into_iter().flatten() {
        record(q.offer.product, q.offer.cost);
    }
    if let Some(d) = &f.district {
        if let Some((ty, cost)) = d.truck { record(ty, cost); }
        if let Some(r) = &d.roster {
            for c in &r.choices { record(c.ty, c.cost); }
        }
    }
    if let Some(a) = &f.aux_production.air {
        for c in &a.candidates { record(c.ty, c.cost); }
    }
    if let Some(s) = &f.aux_production.sea {
        for c in &s.candidates { record(c.ty, c.cost); }
    }
    if let Some(q)=&f.aux_production.expansion_recruit{record(q.ty,q.cost);}
    if let Some(q)=f.aux_production.recovery_maker{record(q.ty,q.cost);}
    if let Some(q)=f.aux_production.specialist_recruit{record(q.ty,q.cost);}
    let protected=st.protected.for_house(me.0);
    let mut writer = Port {
        native_ticket: None,
        authority: Some(session.authority.clone()),
        frame:f.now,
        protected:&protected,
        expansion_recruit:f.aux_production.expansion_recruit.as_ref(),
        recovery_maker:f.aux_production.recovery_maker,
        observed_expansion:f.aux_production.expansion.as_ref(),
        initial_sites:&f.aux_production.initial_sites,
        observed_long_game:f.aux_production.long_game.as_ref(),
        observed_ability:f.aux_production.ability.as_ref(),
        ability_hazards:session.runtime.ability_hazards(f.now),
        ability_protected:{let mut b=session.runtime.ability_protected();b.extend(protected.iter().copied());b},
        observed_economy:f.aux_production.economy.as_ref(),
        observed_maintenance:f.aux_production.maintenance.as_ref(),
        observed_ground_ops:f.aux_production.ground_ops.as_ref(),
        observed_hospital:f.aux_production.hospital.as_ref(),
        observed_theater:f.aux_production.theater.as_ref(),
        specialist_quote: f.aux_production.specialist_recruit,
        observed_specialists: f.aux_production.specialists.as_ref(),
        blocked_specialist: session.runtime.specialist_blocked(),
        observed_mobility: f.aux_production.operations.as_ref(),
        observed_invuln_avoid: f.aux_production.invuln_avoid.as_ref(),
        observed_screen_ops: f.aux_production.screen_ops.as_ref(),
        observed_front: f.front.as_ref(),
        defense_preflight: [f.defense.air, f.defense.ground, f.defense.ring]
            .map(|q| q.map(|q| (q.offer.product, q.site))),
        regional_preflight:f.aux_production.regional.as_ref().map(|q|(q.yard,q.product,q.site)),
        shipyard_preflight:f.aux_production.shipyard.map(|q|(q.offer.product,q.site)),
        auxiliary_quotes:f.aux_production.air.iter().flat_map(|a|a.candidates.iter().map(|c|(c.ty,Product::Aircraft)))
            .chain(f.aux_production.sea.iter().flat_map(|a|a.candidates.iter().map(|c|(c.ty,Product::Naval)))).collect(),
        committed: if AUTONOMOUS { session.runtime.committed_for(&f) } else { session.runtime.committed() },
        purchase_quotes,
        identities: Some(&identities),
        probe_actor: None,
        economy: session.economy,
        combat: session.combat,
        reinforce: session.reinforce,
        reserve: f.district.as_ref().and_then(|d| d.roster.as_ref()?.reserve),
        session: st.session,
        me: me.0,
        delegation: st.delegation,
    };
    {
        let authority=st.run.as_ref().unwrap().authority.clone();
        let runtime=&mut st.run.as_mut().unwrap().runtime;
        runtime.bind_actor_authority(authority, now);
        runtime.observe_rule_status(now, rules_digest, rules_complete, rules_supported);
    }
    {
        let session = st.run.as_mut().unwrap();
        // Reserve-aware optional intel: only run when its measured cost fits
        // above the advance reserve, so a tight callback does not defer advance.
        if intel::due(now) && client::budget_left() >= ADVANCE_RESERVE + 60_000 {
            if let Some(input) = intel::project(me, &f) {
                let coverage = input.coverage;
                if coverage.cells_complete && coverage.sources_complete && !coverage.budget_limited && coverage.fresh_sight {
                    let hostile = input.hostile_sources();
                    session.runtime.observe_intel(now, input.extent, &input.witness, &input.own, &hostile);
                }
            }
        }
    }
    let review_fuel=client::budget_left();
    let t_pre_advance = review_fuel;
    let starved = if AUTONOMOUS {
        !advance_budget_allows(t_pre_advance)
    } else {
        t_pre_advance < ADVANCE_RESERVE_NON_AUTONOMOUS
    };
    if starved {
        let session = st.run.as_mut().unwrap();
        session.skipped_snapshots += 1;
        if budget_deferral_log_due(session.skipped_snapshots, now) {
            client::log(&format!("skylyn advance-deferred tick={now} left={t_pre_advance}"));
        }
        session.identities = identities;
        let _ = frame_scheduler::host_finish_slice(
            skylyn::core::budget::StepResult::Done, 0,
            fuel_before.saturating_sub(client::budget_left()).max(0) as u64,
        );
        return;
    }
    // P0-D bridge: drain <=100 staged logical intents with fresh authority/facts;
    // only these may pass the W15 gate during this frame's advance.
    let staged_intents = drain_run_intents(st, &identities, &protected, now, client::budget_left());
    let State { run, run_intents, .. } = st;
    let session = run.as_mut().unwrap();
    session.runtime.set_fuel_probe(Some(Box::new(|_stage| i64::from(client::budget_left()))));
    let expansion_sample=AUTONOMOUS&&(f.aux_production.expansion_recruit.is_some()||f.aux_production.expansion.is_some());
    let gate_state = std::rc::Rc::new(std::cell::RefCell::new(RunIntentGate {
        staged: staged_intents.clone(),
        admitted: vec![false; staged_intents.len()],
        admitted_actors: BTreeSet::new(),
        deferred: Vec::new(),
    }));
    {
        let gate = gate_state.clone();
        session.runtime.set_admission_gate(Some(Box::new(
            move |proposal: &skylyn::core::Proposal<skylyn::ra2::runtime::Order>| {
                let mut state = gate.borrow_mut();
                if let Some(index) = state.staged.iter().position(|item|
                    intent_bridge::proposal_matches_staged(proposal, item))
                {
                    if state.admitted[index] { return false; }
                    if !state.admitted_actors.insert(proposal.actor) {
                        state.deferred.push(proposal.clone());
                        return false;
                    }
                    state.admitted[index] = true;
                    return true;
                }
                state.deferred.push(proposal.clone());
                false
            })));
    }
    let result = session.runtime.advance(&f, &mut writer);
    session.runtime.set_admission_gate(None);
    // Record real Host acceptance ONLY from the existing Gateway attempt
    // token/ticket; queued != submitted; un-admitted proposals return to queue.
    {
        let mut gate = gate_state.borrow_mut();
        let intents = run_intents.as_mut().expect("run intents bridge");
        for proposal in gate.deferred.drain(..) {
            let request = intent_bridge::StageIntent::from_any_proposal(&proposal, now, STAGED_INTENT_TTL);
            let _ = intents.stage_intent(request, now);
        }
        let admitted = std::mem::take(&mut gate.admitted);
        let staged = std::mem::take(&mut gate.staged);
        for (index, item) in staged.iter().enumerate() {
            if intents.stage(item.intent_id) != Some(IntentStage::AwaitingFinal) { continue; }
            let outcome = if !admitted.get(index).copied().unwrap_or(false) {
                intent_bridge::FinalSubmitResult::Deferred {
                    reason: PendingReason::DeferredByPolicy,
                    retry_at: Some(now.saturating_add(1)),
                }
            } else {
                let attempt = session.runtime.last_native_attempt(item.actor)
                    .filter(|a| a.action == item.order
                        && (item.task == skylyn::core::TaskId(0)
                            || (a.task == item.task
                                && (item.task_revision == 0 || a.revision == item.task_revision))));
                match attempt {
                    Some(token) if token.submitted && token.tick == now => {
                        intent_bridge::FinalSubmitResult::Accepted(intent_bridge::HostAcceptance {
                            actor: item.actor,
                            task: token.task,
                            task_revision: token.revision,
                            attempt_id: token.attempt_id,
                            tick: token.tick,
                            ticket: token.ticket,
                            accepted_units: 1,
                        })
                    }
                    Some(token) if !token.submitted && token.tick == now => {
                        intent_bridge::FinalSubmitResult::HostRejected { retry_at: None }
                    }
                    Some(_) => intent_bridge::FinalSubmitResult::Deferred {
                        reason: PendingReason::FinalBackpressure,
                        retry_at: Some(now.saturating_add(30)),
                    },
                    None => intent_bridge::FinalSubmitResult::Deferred {
                        reason: PendingReason::FinalBackpressure,
                        retry_at: Some(now.saturating_add(1)),
                    },
                }
            };
            if !matches!(outcome, intent_bridge::FinalSubmitResult::Accepted(_))
                && AUTONOMOUS && now % 300 < 15
            {
                client::log(&format!("skylyn intent deferred/rejected action={:?} task={:?} rev={} outcome={:?}",
                    item.order, item.task, item.task_revision, outcome));
            }
            let finalized = intents.finalize_drained(item, outcome, now);
            if finalized.is_err() && AUTONOMOUS && now % 300 < 15 {
                client::log(&format!("skylyn intent finalize error={:?} action={:?}", finalized, item.order));
            }
        }
        if AUTONOMOUS && now % 300 < 15 {
            let m = intents.metrics();
            client::log(&format!(
                "skylyn intents depth={} enq={} staged={} accepted={} refused={} back={} conflict={} rejected={} invalid={} deferred={} ready={} drained={}",
                m.depth, m.intents_enqueued, m.staged, m.submitted, m.refused, m.backpressure,
                m.conflict, m.rejected, m.invalidated, m.validation_deferred, m.validation_ready, m.drained
            ));
        }
    }
    if AUTONOMOUS&&client::budget_left()>=MIN_BUDGET{
        for outcome in session.runtime.ability_outcomes().iter().filter(|o|o.at==now){
            client::log(&format!("skylyn ability-witness sent={} activation={} observed={} kind={:?} center={} effect={:?}",
                outcome.sent,outcome.launched,outcome.at,outcome.kind,outcome.center.cell.0,outcome.effect));
        }
    }
    if AUTONOMOUS&&client::budget_left()>=MIN_BUDGET{
        for o in session.runtime.long_game_regroup_outcomes().iter().filter(|o|o.at==now){
            client::log(&format!("skylyn regroup-witness sent={} observed={} actor={:?} type={} post={} result={:?}",
                o.sent,o.at,o.actor,o.ty,o.post.cell.0,o.result));
        }
    }
    if AUTONOMOUS&&client::budget_left()>=MIN_BUDGET&&(now%600<15
        ||f.aux_production.long_game.as_ref().is_some_and(|g|g.ore_probe.is_some())){
        client::log(&format!("skylyn long-game tick={} posture={:?} ore-panels={:?} shared-sight={} regroup-active={} report={:?}",
            now,session.runtime.long_game_posture(now),session.runtime.long_game_ore_status(now),
            session.runtime.long_game_recent(now).len(),session.runtime.long_game_priority().len(),result));
    }
    if expansion_sample&&client::budget_left()>=MIN_BUDGET{
        client::log(&format!("skylyn expansion-review tick={now} recruit={} plot={} before_writer={} after_writer={} report={result:?}",
            f.aux_production.expansion_recruit.is_some(),f.aux_production.expansion.is_some(),review_fuel,client::budget_left()));
    }
    session.identities = identities;
    let _ = frame_scheduler::host_finish_slice(
        skylyn::core::budget::StepResult::Done,
        0,
        fuel_before.saturating_sub(client::budget_left()).max(0) as u64,
    );
    match result {
        Report::Complete => {
            st.cancel();
            announce("SkyLyn: opening complete")
        }
        Report::Stopped(reason) => {
            st.cancel();
            announce(&format!("SkyLyn: {reason}"))
        }
        Report::Submitted => client::log("SkyLyn: opening submitted"),
        Report::Observed => client::log("SkyLyn: opening effect observed"),
        Report::Waiting => {}
    }
}

#[cfg(test)]
mod own_census_gate_tests {
    use super::own_census_within_budget;

    #[test]
    fn large_own_census_defers_before_loops_instead_of_trapping() {
        // 17 own handles fit in a 441k/500k callback.
        assert!(own_census_within_budget(17, 441_000));
        assert!(own_census_within_budget(17, 500_000));
        // 200 own handles would need >1.6M: defer cleanly, never trap.
        assert!(!own_census_within_budget(200, 500_000));
        assert!(!own_census_within_budget(80, 500_000));
        // Boundary: 55 handles need 500k exactly.
        assert!(own_census_within_budget(55, 500_000));
        assert!(!own_census_within_budget(55, 499_999));
    }
}

#[cfg(test)]
mod budget_gate_tests {
    use super::{ADVANCE_RESERVE, advance_budget_allows, budget_deferral_log_due};

    #[test]
    fn budget_starved_tick_explicitly_defers_and_resumes_with_reserve() {
        // A starved tick yields explicitly before any Runtime advance instead
        // of overspending into a trap; the next callback with the reserve
        // resumes the same path. Deferral is never silent.
        assert_eq!(ADVANCE_RESERVE, 180_000);
        assert!(!advance_budget_allows(0));
        assert!(!advance_budget_allows(ADVANCE_RESERVE - 1));
        assert!(advance_budget_allows(ADVANCE_RESERVE));
        assert!(advance_budget_allows(ADVANCE_RESERVE + 1));
        assert!(budget_deferral_log_due(1, 1000));
        assert!(budget_deferral_log_due(7, 605));
        assert!(!budget_deferral_log_due(7, 1000));
    }
}

#[cfg(test)]
mod twelve_hour_authority_retention_tests {
    use skylyn::core::{ActorAuthorityBook, ActorFacts, ActorId, AuthorityDenial, Delegation, Domain, Fact, HandId};

    fn actor(native: i64) -> ActorId { ActorId { session: 7, native, incarnation: 1 } }
    fn delegation() -> Delegation {
        Delegation { production: true, forces: true, ..Default::default() }
    }

    #[test]
    fn limbo_actor_retained_in_complete_owned_census_keeps_grant_and_epoch() {
        let hand = HandId(2);
        let a = actor(42);
        let b = actor(43);
        let holds = skylyn::core::ManualHolds::default();
        let mut book = ActorAuthorityBook::new(hand, 1);
        let d = delegation();
        book.observe_frame(1, &d, [ActorFacts::owned(a, hand), ActorFacts::owned(b, hand)], &holds, true);
        let epoch = book.current_epoch(a).expect("authorized");
        assert!(book.admit(a, Domain::Forces, epoch).is_ok());
        // A limbo actor remains in Host's owned_alive facts (all-owned scan)
        // while its roster row disappears; complete census thus keeps it.
        book.observe_frame(2, &d, [ActorFacts::owned(a, hand)], &holds, true);
        assert_eq!(book.current_epoch(a), Some(epoch));
        assert!(book.admit(a, Domain::Forces, epoch).is_ok());
        assert_eq!(book.denied_reason(b), Some(skylyn::core::RevokeReason::NotObserved));
        // Only a genuinely absent owned-alive actor retires and invalidates its epoch.
        let before = book.current_epoch(a).unwrap();
        book.observe_frame(3, &d, std::iter::empty::<ActorFacts>(), &holds, true);
        assert_eq!(book.admit(a, Domain::Forces, before), Err(AuthorityDenial::NotObserved));
        assert_ne!(book.current_epoch(a), Some(before));
    }

    #[test]
    fn transient_revocation_read_error_with_previous_fact_does_not_bump_epoch() {
        let hand = HandId(2);
        let a = actor(44);
        let holds = skylyn::core::ManualHolds::default();
        let mut book = ActorAuthorityBook::new(hand, 1);
        let d = delegation();
        let good = ActorFacts::new(a, Fact::Known(hand), Some(false), Fact::Known(false));
        book.observe_frame(1, &d, [good.clone()], &holds, true);
        let epoch = book.current_epoch(a).unwrap();
        // Host fallback on Err passes the previous Known(false) Fact and
        // marks the actor not ready for new projection; active task epoch stays.
        book.observe_frame(2, &d, [good.clone()], &holds, false);
        assert_eq!(book.current_epoch(a), Some(epoch));
        assert!(book.admit(a, Domain::Forces, epoch).is_ok());
        // When a fresh read eventually reports Known(true), only then revoke.
        let revoked = ActorFacts::new(a, Fact::Known(hand), Some(false), Fact::Known(true));
        book.observe_frame(3, &d, [revoked], &holds, false);
        assert_eq!(book.denied_reason(a), Some(skylyn::core::RevokeReason::HostRevoked));
    }

    #[test]
    fn host_revocation_fact_only_fresh_ok_reads_authorize() {
        use super::{host_revocation_fact, client_role_revocation_fact};
        use vera20k_sdk::Status;
        let a = actor(45);
        let hand = HandId(2);
        let holds = skylyn::core::ManualHolds::default();
        // Ok(false) is the only authorizing fact; Ok(true) revokes; errors keep
        // the previous non-fresh fact (or Unknown) and never fabricate Ok(false).
        assert_eq!(host_revocation_fact(Ok(false), None), (Fact::Known(false), true));
        assert_eq!(host_revocation_fact(Ok(true), Some(Fact::Known(false))),
            (Fact::Known(true), true));
        assert_eq!(host_revocation_fact(Err(Status::Unsupported), None),
            (Fact::Unknown, false));
        assert_eq!(host_revocation_fact(Err(Status::Refused), Some(Fact::Known(false))),
            (Fact::Known(false), false));
        let (unknown, fresh) = host_revocation_fact(Err(Status::Unsupported), None);
        assert!(!fresh);
        let mut book = ActorAuthorityBook::new(hand, 1);
        book.observe_frame(1, &delegation(),
            [ActorFacts::new(a, Fact::Known(hand), Some(false), unknown)], &holds, true);
        assert_eq!(book.denied_reason(a),
            Some(skylyn::core::RevokeReason::HostRevokeUnknown));
        assert!(book.admit(a, Domain::Forces, book.current_epoch(a).unwrap()).is_err());
        // ClientCopilot role projection for the non-applicable StandardPlayer
        // team-script axis still requires owner/group/hold/delegation facts.
        assert_eq!(client_role_revocation_fact(), (Fact::Known(false), true));
    }
}
