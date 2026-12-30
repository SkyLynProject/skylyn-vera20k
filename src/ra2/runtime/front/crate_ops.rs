//! Front-scope crate observation adapter and CrateAssist state owner.
//! Host projects only currently visible crate cells (adapter_facts::visible_crate
//! Ok(true)) and visible-empty cells (Ok(false)); Err/HIDDEN/unscanned cells
//! are omitted and therefore treated as hidden/unknown by CrateAssist. No SDK
//! reads happen here; actions still require Lead runtime Order/host admission.
use super::*;
use crate::core::{ActorId, CrateAction, CrateCell, CrateHost, CrateUnit, Resource, Tick};
use crate::core::crate_assist::CRATE_RETRY_FRAMES;
use std::collections::{BTreeMap, BTreeSet};

/// Host-projected current-frame crate facts for Front. `visible_crates` are
/// cells with visible_crate==Ok(true); `visible_empty` are currently visible
/// cells with Ok(false). Any cell absent from both is hidden/unknown and must
/// never confirm disappearance. Reach/safe sets are positive witnesses only.
#[derive(Clone, Debug, Default)]
pub struct CrateFrame {
    pub at: Tick,
    pub available: bool,
    pub visible_crates: BTreeSet<CrateCell>,
    pub visible_empty: BTreeSet<CrateCell>,
    pub units: Vec<CrateUnit>,
    pub reachable: BTreeSet<(ActorId, CrateCell)>,
    pub safe_legs: BTreeSet<(ActorId, CrateCell)>,
    pub safe_posts: BTreeSet<(ActorId, CrateCell)>,
    pub rally_or_base: Option<CrateCell>,
    /// Raw Host cell handles for every cell the current frame observed or
    /// can use as a move/stop target (scanned cells, own fighter cells, cores,
    /// and observed unit destinations). Runtime maps CrateAction coordinates
    /// back to the exact CellKey only through this bounded map; an absent key
    /// is rejected/rolled back rather than guessed.
    pub cell_keys: BTreeMap<CrateCell, CellKey>,
}
impl CrateFrame {
    pub fn is_cell_visible(&self, cell: CrateCell) -> bool {
        self.visible_crates.contains(&cell) || self.visible_empty.contains(&cell)
    }
    pub fn visible_crate_at(&self, cell: CrateCell) -> bool {
        self.visible_crates.contains(&cell)
    }
    pub fn cell_key(&self, cell: CrateCell) -> Option<CellKey> {
        self.cell_keys.get(&cell).copied()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrateMoveAdmit { PickupMove, ReturnMove }

fn current_crate_frame(theater: &crate::ra2::runtime::theater::Frame, now: Tick)
    -> Option<&CrateFrame>
{
    if theater.at != now { return None; }
    theater.crates.as_ref().filter(|c| c.at == now && c.available)
}
fn cell_coords(frame: &CrateFrame, key: CellKey) -> Option<CrateCell> {
    frame.cell_keys.iter().find_map(|(cell, raw)| (*raw == key).then_some(*cell))
}
fn actor_current(frame: &CrateFrame, theater: &crate::ra2::runtime::theater::Frame,
    actor: ActorId, ty: i64, at: CellKey, current_cell: CellKey, current_ty: i64) -> bool
{
    if !(ty > 0 && ty == current_ty && at == current_cell) { return false; }
    let Some(coords) = cell_coords(frame, at) else { return false; };
    frame.cell_key(coords) == Some(at)
        && theater.fighters.iter().find(|u| u.id == actor)
            .is_some_and(|u| u.ty == ty && u.at.cell == at)
        && frame.units.iter().find(|u| u.actor == actor)
            .is_some_and(|u| u.cell == coords && u.collector && u.controllable && !u.in_service)
}
/// Host admission for CrateMove: current available Host projection only;
/// exact actor/type/current cell; PickupMove needs a currently visible crate
/// cell with positive reachable+safe_legs evidence; any other known target
/// cell is a ReturnMove only with positive reachable+safe_posts evidence.
pub fn admit_crate_move(theater: &crate::ra2::runtime::theater::Frame, now: Tick,
    actor: ActorId, ty: i64, at: CellKey, cell: CellKey,
    current_cell: CellKey, current_ty: i64) -> Option<CrateMoveAdmit>
{
    let frame = current_crate_frame(theater, now)?;
    if !actor_current(frame, theater, actor, ty, at, current_cell, current_ty) { return None; }
    let coords = cell_coords(frame, cell)?;
    if frame.visible_crates.contains(&coords) {
        (frame.reachable.contains(&(actor, coords)) && frame.safe_legs.contains(&(actor, coords)))
            .then_some(CrateMoveAdmit::PickupMove)
    } else {
        (frame.reachable.contains(&(actor, coords)) && frame.safe_posts.contains(&(actor, coords)))
            .then_some(CrateMoveAdmit::ReturnMove)
    }
}
/// Host admission for CrateStop: same current-frame/exact-actor checks and
/// the observed and live destination must both equal the exact target cell.
/// Stop never requires crate visibility (a disappeared/fogged pickup target
/// can still be cancelled), but never accepts an unavailable/stale frame.
pub fn admit_crate_stop(theater: &crate::ra2::runtime::theater::Frame, now: Tick,
    actor: ActorId, ty: i64, at: CellKey, cell: CellKey,
    current_cell: CellKey, current_ty: i64, current_destination: Option<CellKey>) -> bool
{
    let Some(frame) = current_crate_frame(theater, now) else { return false; };
    if !actor_current(frame, theater, actor, ty, at, current_cell, current_ty) { return false; }
    let Some(coords) = cell_coords(frame, cell) else { return false; };
    current_destination == Some(cell)
        && frame.units.iter().find(|u| u.actor == actor)
            .is_some_and(|u| u.destination == Some(coords))
}

struct RuntimeCrateHost<'a> {
    frame: &'a CrateFrame,
    units: Vec<CrateUnit>,
    ordered: BTreeSet<ActorId>,
    /// Existing durable claims whose cell is currently hidden/unknown.
    /// Their prior positive reach witness is retained (fog never confirms
    /// loss); visible-empty cells are deliberately not included.
    retained_reach: BTreeSet<(ActorId, CrateCell)>,
}
impl CrateHost for RuntimeCrateHost<'_> {
    fn tick(&self) -> Tick { self.frame.at }
    fn visible_crate_cells(&self) -> Vec<CrateCell> {
        self.frame.visible_crates.iter().copied().collect()
    }
    fn is_cell_visible(&self, cell: CrateCell) -> bool { self.frame.is_cell_visible(cell) }
    fn visible_crate_at(&self, cell: CrateCell) -> bool { self.frame.visible_crate_at(cell) }
    fn units(&self) -> Vec<CrateUnit> { self.units.clone() }
    fn can_reach(&self, actor: ActorId, _from: CrateCell, to: CrateCell) -> bool {
        _from == to || self.frame.reachable.contains(&(actor, to))
            || self.retained_reach.contains(&(actor, to))
    }
    fn safe_leg(&self, actor: ActorId, _from: CrateCell, to: CrateCell) -> bool {
        self.frame.safe_legs.contains(&(actor, to))
    }
    fn safe_post(&self, actor: ActorId, cell: CrateCell) -> bool {
        self.frame.safe_posts.contains(&(actor, cell))
    }
    fn ordered_this_frame(&self, actor: ActorId) -> bool { self.ordered.contains(&actor) }
    fn rally_or_base(&self) -> Option<CrateCell> { self.frame.rally_or_base }
}

impl Runtime {
    /// Run one bounded native crate pass when the current Host provided an
    /// available current-frame CrateFrame. Unknown/unsupported crate facts
    /// leave state untouched (no sightings removal, no actions). Actors held
    /// by non-crate L2 tasks or specialist obligations are marked
    /// in-service/ordered so they cannot be claimed; actors whose own active
    /// crate task holds them keep Core claim/return ownership (the coarse
    /// Host !idle approximation is not allowed to invalidate that claim).
    /// Existing claims on currently hidden cells retain their prior positive
    /// reach witness until a visible-empty cell confirms disappearance.
    pub(in crate::ra2::runtime) fn plan_crates(&mut self, f: &HostSnapshot) -> Vec<CrateAction> {
        if f.stamp.tick != f.now { return Vec::new(); }
        let Some(frame) = f.aux_production.theater.as_ref()
            .filter(|t| t.at == f.now)
            .and_then(|t| t.crates.as_ref())
            .filter(|c| c.at == f.now && c.available) else { return Vec::new(); };
        let blocked = self.specialist_blocked();
        let mut units = frame.units.clone();
        let mut ordered = BTreeSet::new();
        let mut retained_reach = BTreeSet::new();
        for (&actor, claim) in &self.director.crate_assist.crate_claims {
            if claim.until > frame.at && !frame.is_cell_visible(claim.cell) {
                retained_reach.insert((actor, claim.cell));
            }
        }
        for unit in &mut units {
            let holder = self.l2.holder(&Resource::Actor(unit.actor));
            let crate_task = holder.and_then(|task| self.l2.task(task))
                .is_some_and(|task| matches!(task.spec.goal, Order::CrateMove { .. } | Order::CrateStop { .. }));
            if holder.is_some() && !crate_task {
                unit.in_service = true;
                unit.controllable = false;
                ordered.insert(unit.actor);
            } else if crate_task {
                // Our own crate task owns this unit's lifecycle through Core
                // claim/return state; Host's coarse !idle in_service is not
                // allowed to invalidate the active claim. Do not mark ordered:
                // a disappeared crate must still be able to emit Stop/Return.
                unit.in_service = false;
            }
            if blocked.contains(&unit.actor.native) {
                unit.in_service = true;
                unit.controllable = false;
                ordered.insert(unit.actor);
            }
        }
        let host = RuntimeCrateHost { frame, units, ordered, retained_reach };
        let mut assist = std::mem::take(&mut self.director.crate_assist);
        let mut tasks = std::mem::take(&mut self.director.crate_tasks);
        let actions = assist.step(&host, &mut tasks);
        self.director.crate_assist = assist;
        self.director.crate_tasks = tasks;
        actions
    }
    /// Undo the core claim/ledger state for an action whose real submission
    /// was refused by the Lead runtime/host gate.
    pub(in crate::ra2::runtime) fn rollback_crate_action(&mut self, action: CrateAction, now: Tick) {
        self.director.crate_assist.crate_claims.remove(&action.actor);
        self.director.crate_assist.crate_returns.remove(&action.actor);
        self.director.crate_tasks.release(action.actor);
        self.director.crate_assist.crate_retry_after.insert(
            (action.actor, action.cell), now.saturating_add(CRATE_RETRY_FRAMES));
    }
}

#[cfg(test)]
mod crate_adapter_tests {
    use super::*;
    use crate::core::{ActorId, CrateActionKind, CrateAssist, CrateHost, JobKind, TaskLedger};

    fn id(n: i64) -> ActorId { ActorId { session: 1, native: n, incarnation: 1 } }
    fn host(frame: &CrateFrame, units: Vec<CrateUnit>, ordered: BTreeSet<ActorId>) -> RuntimeCrateHost<'_> {
        RuntimeCrateHost { frame, units, ordered, retained_reach: BTreeSet::new() }
    }
    fn frame(tick: Tick, crates: &[(u16,u16)], empty: &[(u16,u16)]) -> CrateFrame {
        CrateFrame {
            at: tick, available: true,
            visible_crates: crates.iter().copied().collect(),
            visible_empty: empty.iter().copied().collect(),
            ..Default::default()
        }
    }
    fn unit(n: i64, x: u16, y: u16) -> CrateUnit {
        let mut u = CrateUnit::new(id(n), (x,y), 6);
        u.combat = true; u.collector = true;
        u
    }

    #[test]
    fn adapter_keeps_hidden_unknown_distinct_from_visible_empty(){
        let f = frame(10, &[(10,10)], &[(11,10)]);
        let h = host(&f, vec![], BTreeSet::new());
        assert_eq!(h.visible_crate_cells(), vec![(10,10)]);
        assert!(h.is_cell_visible((10,10)) && h.visible_crate_at((10,10)));
        assert!(h.is_cell_visible((11,10)) && !h.visible_crate_at((11,10)));
        // Absent/Err cells are hidden/unknown: not visible and not empty-proven.
        assert!(!h.is_cell_visible((12,10)) && !h.visible_crate_at((12,10)));
        assert!(!h.visible_crate_at((99,99)));
    }

    #[test]
    fn sighting_survives_fog_is_removed_only_by_visible_empty_and_claim_releases_on_disappearance(){
        let a = id(20);
        let mut assist = CrateAssist::default();
        let mut tasks = TaskLedger::default();
        // Frame 1: visible crate; actor can reach/safe leg and post at base.
        let mut f = frame(1, &[(10,10)], &[]);
        f.reachable.insert((a,(10,10)));f.safe_legs.insert((a,(10,10)));
        f.reachable.insert((a,(1,10)));f.safe_legs.insert((a,(1,10)));f.safe_posts.insert((a,(1,10)));
        f.rally_or_base=Some((1,10));
        let u = unit(20, 8, 10);
        let actions = assist.step(&host(&f, vec![u.clone()], BTreeSet::new()), &mut tasks);
        assert!(actions.iter().any(|act| act.actor==a && act.cell==(10,10) && act.kind==CrateActionKind::PickupMove));
        assert!(assist.crate_sightings.contains_key(&(10,10)));
        assert!(assist.crate_claims.contains_key(&a));
        assert!(tasks.active(a, JobKind::Crate));
        // Repeated visible frame does not duplicate pickup claim/action.
        f.at = 2;
        let repeat = assist.step(&host(&f, vec![u.clone()], BTreeSet::new()), &mut tasks);
        assert!(repeat.iter().all(|act| act.kind!=CrateActionKind::PickupMove));
        // Frame 3: crate disappears from a currently visible cell (Ok(false)).
        let mut fog_removed = frame(3, &[], &[(10,10)]);
        fog_removed.reachable.insert((a,(1,10)));fog_removed.safe_legs.insert((a,(1,10)));
        fog_removed.safe_posts.insert((a,(1,10)));fog_removed.rally_or_base=Some((1,10));
        let actions = assist.step(&host(&fog_removed, vec![u.clone()], BTreeSet::new()), &mut tasks);
        assert!(!assist.crate_sightings.contains_key(&(10,10)));
        assert!(!assist.crate_claims.contains_key(&a));
        assert!(assist.crate_retry_after.contains_key(&(a,(10,10))));
        assert!(!tasks.active(a, JobKind::Crate));
        assert!(actions.iter().any(|act| act.actor==a && act.cell==(1,10) && act.kind==CrateActionKind::ReturnMove));
        // Frame 4 (hidden/unscanned): a fresh sighting must survive since
        // is_cell_visible is false and disappearance is never inferred.
        let mut assist2 = CrateAssist::default();
        let mut tasks2 = TaskLedger::default();
        let _ = assist2.step(&host(&f, vec![u.clone()], BTreeSet::new()), &mut tasks2);
        let hidden = frame(4, &[], &[]);
        let _ = assist2.step(&host(&hidden, vec![u], BTreeSet::new()), &mut tasks2);
        assert!(assist2.crate_sightings.contains_key(&(10,10)));
    }
}

#[cfg(test)]
mod crate_wire_tests {
    use super::*;
    use crate::core::crate_assist::CRATE_RETRY_FRAMES;
    use crate::core::{Authority, CommandSink, Domain, Fact, JobKind, Resource, snapshot};
    use crate::ra2::runtime::{AuxiliaryLines, HostSnapshot, Line, Report, Runtime, theater, mobility::TargetDomain};
    use crate::ra2::runtime::front::rotation::Post;
    use crate::ra2::CellKey;

    fn id(n: i64) -> ActorId { ActorId { session: 1, native: n, incarnation: 1 } }
    fn key(x: u16, y: u16) -> CellKey { CellKey(1 + i64::from(x) + 512 * i64::from(y)) }
    fn post(x: u16, y: u16) -> Post { Post { cell: key(x, y), xy: (x, y) } }
    #[derive(Default)] struct Sink { orders: Vec<Order>, reject: bool }
    impl CommandSink<Order> for Sink {
        fn submit(&mut self, _: ActorId, action: &Order) -> bool {
            if self.reject { return false; }
            self.orders.push(*action);
            true
        }
    }
    fn host(now: u64, a: ActorId, crates: &[(u16,u16)], empty: &[(u16,u16)]) -> HostSnapshot {
        let at = post(8, 10);
        let mut frame = CrateFrame { at: now, available: true, rally_or_base: Some((2,10)), ..Default::default() };
        let mut unit = CrateUnit::new(a, (8,10), 6);
        unit.combat = true; unit.collector = true;
        frame.units.push(unit);
        frame.cell_keys.insert((8,10), at.cell);
        frame.cell_keys.insert((2,10), key(2,10));
        frame.reachable.insert((a,(2,10)));
        frame.safe_posts.insert((a,(2,10)));
        for &c in crates {
            frame.visible_crates.insert(c);
            frame.cell_keys.insert(c, key(c.0,c.1));
            frame.reachable.insert((a,c));
            frame.safe_legs.insert((a,c));
        }
        for &c in empty { frame.visible_empty.insert(c); frame.cell_keys.insert(c,key(c.0,c.1)); }
        let mut f = HostSnapshot {
            native_production: None,
            stamp: snapshot::SnapshotStamp { tick: now, revision: 1, host_generation: Fact::Unknown },
            own_handles: vec![a.native], own_types: vec![(a,70)],
            auxiliary: AuxiliaryLines::default(), native_land: None,
            defense: Default::default(), aux_production: Default::default(),
            own_pages: 1, autonomous: true, power: Some(100), now,
            auth: Authority { epoch: 1, allowed: [(a, Domain::Forces)].into_iter().collect() },
            assets: vec![], offers: vec![], cash: 0, line: Line::Empty, site: None, front: None, district: None,
        };
        f.aux_production.theater = Some(theater::Frame {
            at: now, contacts_complete: true, fighters_complete: true,
            fighters: vec![theater::Fighter { id: a, ty: 70, at, domain: TargetDomain::Land,
                hp: 1000, cost: 100, strength: 100, idle: true, attacking: false }],
            crates: Some(frame), ..Default::default()
        });
        f.aux_production.ground_ops = Some(crate::ra2::runtime::ground_ops::Frame {
            at: now, scene: true, strikes_checked: true, strikes_complete: true,
            projectile_catalog_complete: Some(true),
            incoming_coverage: Some(std::collections::BTreeMap::from([(a,
                crate::ra2::runtime::ground_ops::IncomingTargetCoverage { ty: 70,
                    state: crate::ra2::runtime::ground_ops::IncomingCoverage::Empty })])),
            ..Default::default() });
        f
    }

    #[test]
    fn pickup_submits_and_establishes_real_claim_and_l2_reservation() {
        let a = id(20);
        let mut rt = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        let f1 = host(1, a, &[(10,10)], &[]);
        assert_eq!(rt.advance(&f1, &mut sink), Report::Submitted);
        assert!(matches!(sink.orders.as_slice(), [Order::CrateMove { cell, .. }] if cell.0 == key(10,10).0));
        assert!(rt.director.crate_assist.crate_claims.contains_key(&a));
        assert!(rt.director.crate_tasks.active(a, JobKind::Crate));
        assert!(rt.l2.holder(&Resource::Actor(a)).is_some());
        assert!(rt.l2.holder(&Resource::Shared("crate.cell:10:10".into())).is_some());
        let f2 = host(2, a, &[(10,10)], &[]);
        assert_eq!(rt.advance(&f2, &mut sink), Report::Waiting);
        assert_eq!(sink.orders.len(), 1);
        assert!(rt.director.crate_assist.crate_claims.contains_key(&a));
        assert!(rt.l2.holder(&Resource::Actor(a)).is_some());
    }

    #[test]
    fn rejected_submission_rolls_back_claim_ledger_l2_and_sets_retry() {
        let a = id(20);
        let mut rt = Runtime::new(1, 1, 1);
        let mut sink = Sink { reject: true, ..Default::default() };
        let f1 = host(1, a, &[(10,10)], &[]);
        assert_eq!(rt.advance(&f1, &mut sink), Report::Waiting);
        assert!(!rt.director.crate_assist.crate_claims.contains_key(&a));
        assert!(!rt.director.crate_tasks.active(a, JobKind::Crate));
        assert!(rt.l2.holder(&Resource::Actor(a)).is_none());
        assert!(rt.l2.holder(&Resource::Shared("crate.cell:10:10".into())).is_none());
        assert_eq!(rt.director.crate_assist.crate_retry_after.get(&(a,(10,10))),
            Some(&(1 + CRATE_RETRY_FRAMES)));
    }

    #[test]
    fn visible_empty_releases_claim_and_return_move_is_recorded_in_core_state() {
        let a = id(20);
        let mut rt = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        assert_eq!(rt.advance(&host(1, a, &[(10,10)], &[]), &mut sink), Report::Submitted);
        assert_eq!(rt.advance(&host(2, a, &[], &[(10,10)]), &mut sink), Report::Submitted);
        assert!(!rt.director.crate_assist.crate_claims.contains_key(&a));
        assert!(rt.director.crate_assist.crate_returns.contains_key(&a));
        assert!(sink.orders.iter().any(|o| matches!(o, Order::CrateMove { cell, .. } if *cell == key(2,10))));
    }
}
