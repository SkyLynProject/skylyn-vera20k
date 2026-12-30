//! Native crate pickup assist state machine (orders.rs::crates + tasks.rs
//! crate trip lifecycle), ported as a pure core model. Host facts are supplied
//! through the CrateHost trait/closure (visible crate cells, current cell
//! visibility, units, tick, reach/safety/destination); core never calls SDK.
//! Claims are durable only in this state and TaskLedger; no command/lease is
//! minted here beyond TaskLedger::Crate bookkeeping.

use crate::core::{crate_trip_frames, ActorId, JobKind, TaskGoal, TaskLedger, Tick, TrackedKind, CRATE_MAX_TRIP_FRAMES};
use std::collections::{BTreeMap, BTreeSet};

pub type CrateCell = (u16, u16);

/// Native thresholds/lifetimes from assist/orders.rs and tasks.rs.
pub const CRATE_SEEK_CELLS: i32 = 8;
pub const CRATE_MEMORY_FRAMES: Tick = 3600;
pub const CRATE_CLAIM_FRAMES: Tick = CRATE_MAX_TRIP_FRAMES;
pub const CRATE_RUNNER_SPEED: i32 = 6;
pub const CRATE_RUNNERS: usize = 4;
pub const CRATE_RETRY_FRAMES: Tick = 900;
pub const CRATE_RETURN_FRAMES: Tick = 1200;
pub const CRATE_RETURN_NEAR_COMBAT: i32 = 26;
pub const CRATE_RETURN_MIN_DIST: i32 = 4;
pub const CRATE_REMOTE_SPEED: i32 = 9;
pub const CRATE_IMMEDIATE_CELLS: i32 = 3;

/// Squared Euclidean cell distance using i64 so u16 map coordinates never
/// overflow; ordering matches native squared_distance for in-range cells.
pub fn crate_dist_sq(a: CrateCell, b: CrateCell) -> i64 {
    let dx = i64::from(a.0.abs_diff(b.0));
    let dy = i64::from(a.1.abs_diff(b.1));
    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
}

pub fn crate_sighting_fresh(now: Tick, last_seen: Tick) -> bool {
    now.saturating_sub(last_seen) <= CRATE_MEMORY_FRAMES
}

/// A sighting is a valid lead while a live crate claim/trip covers its cell
/// or while the sighting is no older than 3600 frames (inclusive).
pub fn crate_lead_valid(now: Tick, last_seen: Tick, active_trip: bool) -> bool {
    active_trip || crate_sighting_fresh(now, last_seen)
}

pub fn crate_runner_in_range(remote: bool, distance_squared: i64, near: i32) -> bool {
    remote || distance_squared <= i64::from(near.saturating_mul(near))
}

/// Dedicated scouts cross the known map; fast non-attack fighters (Speed>=9)
/// may also run remotely; ordinary fighters are limited to detour range.
pub fn remote_crate_runner(scout: bool, speed: i32, in_attack: bool) -> bool {
    scout || (speed >= CRATE_REMOTE_SPEED && !in_attack)
}

pub fn crate_runner_available(claimed: usize, cap: usize) -> bool {
    claimed < cap
}

pub fn crate_runner_cap(immediately_reachable: bool) -> usize {
    CRATE_RUNNERS + if immediately_reachable { 2 } else { 0 }
}

/// Host-provided own-unit projection for crate eligibility/racing/returns.
/// Adapter fields map native Unit/Traits/ObjectType/Observation queries:
/// collector = crate_collector_type; held/asset_guard/shuttle_busy/repair_busy/
/// air_needed/under_attack/mobile_aa/home_guard/attack_squad/joint_reserved map
/// the corresponding selection/air/squad facts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrateUnit {
    pub actor: ActorId,
    pub cell: CrateCell,
    pub speed: i32,
    pub scout: bool,
    pub combat: bool,
    pub yard_maker: bool,
    pub irreplaceable: bool,
    pub health_permille: i32,
    pub controllable: bool,
    pub in_service: bool,
    pub collector: bool,
    pub held: bool,
    pub asset_guard: bool,
    pub shuttle_busy: bool,
    pub repair_busy: bool,
    pub air_needed: bool,
    pub under_attack: bool,
    pub mobile_aa: bool,
    pub home_guard: bool,
    pub attack_squad: bool,
    pub joint_reserved: bool,
    pub holds_or_fights: bool,
    pub has_attack_target: bool,
    pub destination: Option<CrateCell>,
    pub firing: bool,
    pub elite: bool,
}
impl CrateUnit {
    pub fn new(actor: ActorId, cell: CrateCell, speed: i32) -> Self {
        Self {
            actor, cell, speed,
            scout: false, combat: false, yard_maker: false, irreplaceable: false,
            health_permille: 1000, controllable: true, in_service: false,
            collector: true, held: false, asset_guard: false, shuttle_busy: false,
            repair_busy: false, air_needed: false, under_attack: false,
            mobile_aa: false, home_guard: false, attack_squad: false,
            joint_reserved: false, holds_or_fights: false, has_attack_target: false,
            destination: None, firing: false, elite: false,
        }
    }
}

/// Host fact source for the crate state machine. Only visible crate cells and
/// current fog visibility may reveal/confirm crates; hidden crate slots are
/// never queried to confirm disappearance.
pub trait CrateHost {
    fn tick(&self) -> Tick;
    /// Crate cells currently visible to this house (native Observation::crate_cells).
    fn visible_crate_cells(&self) -> Vec<CrateCell>;
    /// Native Observation::is_cell_visible for this house.
    fn is_cell_visible(&self, cell: CrateCell) -> bool;
    /// Native Observation::visible_crate_at: false for hidden cells and for
    /// visible cells with no crate overlay.
    fn visible_crate_at(&self, cell: CrateCell) -> bool {
        self.is_cell_visible(cell) && self.visible_crate_cells().contains(&cell)
    }
    fn units(&self) -> Vec<CrateUnit>;
    fn can_reach(&self, _actor: ActorId, _from: CrateCell, _to: CrateCell) -> bool { true }
    fn safe_leg(&self, _actor: ActorId, _from: CrateCell, _to: CrateCell) -> bool { true }
    fn safe_post(&self, _actor: ActorId, _cell: CrateCell) -> bool { true }
    fn destination(&self, actor: ActorId) -> Option<CrateCell> {
        self.units().into_iter().find(|unit| unit.actor == actor).and_then(|unit| unit.destination)
    }
    fn ordered_this_frame(&self, _actor: ActorId) -> bool { false }
    fn rally_or_base(&self) -> Option<CrateCell> { None }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrateClaim {
    pub cell: CrateCell,
    pub until: Tick,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrateReturn {
    pub post: CrateCell,
    pub until: Tick,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrateActionKind {
    PickupMove,
    ReturnMove,
    Stop,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrateAction {
    pub actor: ActorId,
    pub cell: CrateCell,
    pub kind: CrateActionKind,
}

#[derive(Clone, Debug, Default)]
pub struct CrateAssist {
    pub crate_sightings: BTreeMap<CrateCell, Tick>,
    pub crate_claims: BTreeMap<ActorId, CrateClaim>,
    pub crate_returns: BTreeMap<ActorId, CrateReturn>,
    pub crate_retry_after: BTreeMap<(ActorId, CrateCell), Tick>,
}
impl CrateAssist {
    fn schedule_return(&mut self, id: ActorId, unit_map: &BTreeMap<ActorId, &CrateUnit>,
        units: &[CrateUnit], host: &impl CrateHost, tick: Tick)
    {
        // Returning to a nearby friendly combat formation first, otherwise
        // to rally/base; only if reachable/safe and farther than 4 cells.
        if let Some(unit) = unit_map.get(&id).copied() {
            if unit.controllable && !unit.in_service && !unit.yard_maker && unit.collector {
                let near_limit = i64::from(CRATE_RETURN_NEAR_COMBAT * CRATE_RETURN_NEAR_COMBAT);
                let nearby = units.iter()
                    .filter(|other| other.actor != id && other.combat
                        && other.controllable && !other.in_service
                        && !self.crate_claims.contains_key(&other.actor)
                        && !self.crate_returns.contains_key(&other.actor)
                        && crate_dist_sq(unit.cell, other.cell) <= near_limit)
                    .min_by_key(|other| (crate_dist_sq(unit.cell, other.cell), other.actor))
                    .map(|other| other.cell);
                let post = nearby
                    .filter(|cell| host.can_reach(id, unit.cell, *cell)
                        && host.safe_post(id, *cell))
                    .or_else(|| host.rally_or_base()
                        .filter(|cell| host.can_reach(id, unit.cell, *cell)
                            && host.safe_post(id, *cell)));
                if let Some(post) = post {
                    let min_dist = i64::from(CRATE_RETURN_MIN_DIST * CRATE_RETURN_MIN_DIST);
                    if crate_dist_sq(unit.cell, post) > min_dist {
                        self.crate_returns.insert(id, CrateReturn {
                            post, until: tick.saturating_add(CRATE_RETURN_FRAMES),
                        });
                    }
                }
            }
        }
    }
    pub fn active_claim_cells(&self, now: Tick) -> BTreeSet<CrateCell> {
        self.crate_claims.values().filter(|claim| now < claim.until)
            .map(|claim| claim.cell).collect()
    }
    pub fn claim_occupies(&self, cell: CrateCell, now: Tick) -> bool {
        self.crate_claims.values().any(|claim| claim.cell == cell && now < claim.until)
    }
    /// Native sighting update: refresh visible crate cells at now; retain a
    /// sighting while its lead is valid and either the cell is behind fog
    /// (never confirm disappearance) or the currently visible cell still has
    /// a crate. Only currently visible absence removes the sighting.
    pub fn update_sightings(&mut self, now: Tick, visible_cells: &BTreeSet<CrateCell>,
        is_cell_visible: impl Fn(CrateCell) -> bool,
        visible_crate_at: impl Fn(CrateCell) -> bool)
    {
        for &cell in visible_cells {
            if is_cell_visible(cell) {
                self.crate_sightings.insert(cell, now);
            }
        }
        let active = self.active_claim_cells(now);
        self.crate_sightings.retain(|cell, seen| {
            crate_lead_valid(now, *seen, active.contains(cell))
                && (!is_cell_visible(*cell) || visible_crate_at(*cell))
        });
    }

    /// One native crates() pass. Returns pure Move/Stop intents for the
    /// adapter to submit through the existing tracked/task owner; no command
    /// or SDK call is made here. Claim expiry and task state are recorded in
    /// TaskLedger (JobKind::Crate) while CrateAssist owns sighting/claim/return
    /// maps and retry cooldowns.
    pub fn step(&mut self, host: &impl CrateHost, tasks: &mut TaskLedger) -> Vec<CrateAction> {
        let tick = host.tick();
        let units = host.units();
        let unit_map: BTreeMap<ActorId, &CrateUnit> =
            units.iter().map(|unit| (unit.actor, unit)).collect();
        let live: BTreeSet<ActorId> = units.iter().map(|unit| unit.actor).collect();
        let visible_cells: BTreeSet<CrateCell> = host.visible_crate_cells().into_iter()
            .filter(|cell| host.is_cell_visible(*cell)).collect();
        let prior_cells: BTreeSet<CrateCell> = self.crate_sightings.keys().copied().collect();
        self.update_sightings(tick, &visible_cells,
            |cell| host.is_cell_visible(cell),
            |cell| host.visible_crate_at(cell));
        let cells: Vec<CrateCell> = self.crate_sightings.keys().copied().collect();
        let mut actions = Vec::new();

        // Return-to-formation orders live only while the actor remains a live,
        // controllable collector that is still far (>4 cells) from its post.
        self.crate_returns.retain(|id, ret| {
            let Some(unit) = unit_map.get(id) else { return false; };
            live.contains(id) && tick < ret.until && !unit.yard_maker
                && unit.controllable && !unit.in_service && unit.collector
                && crate_dist_sq(unit.cell, ret.post) > i64::from(CRATE_RETURN_MIN_DIST * CRATE_RETURN_MIN_DIST)
        });
        self.crate_retry_after.retain(|(id, _), until| live.contains(id) && tick < *until);

        // Invalid collector/claim release: remove active claim + return, put
        // actor/cell on 900-frame retry, cancel its crate task, and Stop if it
        // is still walking to that exact cell.
        let mut invalid: Vec<(ActorId, CrateCell, bool, bool)> = Vec::new();
        for (&id, claim) in &self.crate_claims {
            let Some(unit) = unit_map.get(&id) else { continue; };
            let valid = unit.collector && host.can_reach(id, unit.cell, claim.cell);
            if !valid || !unit.controllable || unit.in_service || unit.air_needed {
                invalid.push((id, claim.cell, unit.controllable, unit.in_service));
            }
        }
        for (id, cell, controllable, in_service) in invalid {
            self.crate_claims.remove(&id);
            self.crate_returns.remove(&id);
            tasks.release(id);
            self.crate_retry_after.insert((id, cell), tick.saturating_add(CRATE_RETRY_FRAMES));
            if controllable && !in_service && host.destination(id) == Some(cell)
                && !host.ordered_this_frame(id)
            {
                actions.push(CrateAction { actor: id, cell, kind: CrateActionKind::Stop });
            }
            self.schedule_return(id, &unit_map, &units, host, tick);
        }

        // Finished/expired/lost claims. A crate claim ends when the actor is
        // gone, becomes a yard maker, reaches its trip expiry or the sighting
        // is gone, or its TaskLedger crate job is no longer active.
        let finished: Vec<ActorId> = self.crate_claims.iter().filter_map(|(&id, claim)| {
            let dead_actor = !live.contains(&id)
                || units.iter().any(|unit| unit.actor == id && unit.yard_maker);
            (dead_actor || claim.until <= tick
                || !self.crate_sightings.contains_key(&claim.cell)
                || !tasks.active(id, JobKind::Crate)).then_some(id)
        }).collect();
        for id in finished {
            let removed_cell = self.crate_claims.remove(&id).map(|claim| claim.cell);
            if let Some(cell) = removed_cell {
                if prior_cells.contains(&cell) || cells.contains(&cell) {
                    self.crate_retry_after.insert((id, cell), tick.saturating_add(CRATE_RETRY_FRAMES));
                    let stop = unit_map.get(&id).is_some_and(|unit|
                        unit.controllable && !unit.in_service)
                        && host.destination(id) == Some(cell)
                        && !host.ordered_this_frame(id);
                    if stop {
                        actions.push(CrateAction { actor: id, cell, kind: CrateActionKind::Stop });
                    }
                }
            }
            tasks.release(id);
            self.schedule_return(id, &unit_map, &units, host, tick);
        }

        // Issue return moves (Avoid kind natively), unless already ordered or
        // already walking to the exact post.
        for (&id, ret) in &self.crate_returns {
            if host.ordered_this_frame(id) || host.destination(id) == Some(ret.post) {
                continue;
            }
            actions.push(CrateAction { actor: id, cell: ret.post, kind: CrateActionKind::ReturnMove });
        }
        if cells.is_empty() { return actions; }

        let scouts: BTreeSet<ActorId> = units.iter().filter(|u| u.scout)
            .map(|u| u.actor).collect();
        let attackers: BTreeSet<ActorId> = units.iter().filter(|u| u.attack_squad)
            .map(|u| u.actor).collect();
        let mut detail: Vec<(ActorId, CrateCell, i32)> = units.iter().filter_map(|unit| {
            if !(unit.scout || unit.combat) || unit.yard_maker || unit.irreplaceable
                || unit.health_permille < 600 || unit.held || unit.asset_guard
                || unit.shuttle_busy || unit.repair_busy || unit.air_needed
                || (unit.under_attack && (unit.mobile_aa || unit.home_guard))
                || !unit.controllable || unit.in_service
                || self.crate_returns.contains_key(&unit.actor)
                || unit.joint_reserved
            {
                return None;
            }
            let destination = host.destination(unit.actor);
            let idle = unit.scout || !unit.holds_or_fights
                || (!unit.has_attack_target && destination.is_none())
                || (!unit.has_attack_target && !unit.firing
                    && cells.iter().any(|cell| crate_dist_sq(unit.cell, *cell) <= 4));
            if !idle { return None; }
            if !unit.collector
                || (unit.elite && !cells.iter().any(|cell|
                    crate_dist_sq(unit.cell, *cell) <= 4))
            {
                return None;
            }
            let near = cells.iter().any(|cell|
                crate_dist_sq(unit.cell, *cell)
                    <= i64::from(CRATE_SEEK_CELLS * CRATE_SEEK_CELLS));
            if unit.speed < CRATE_RUNNER_SPEED && !near { return None; }
            Some((unit.actor, unit.cell, unit.speed))
        }).collect();
        detail.sort_by_key(|(id, _, speed)| {
            (if scouts.contains(id) { 0u8 } else { 1u8 }, -*speed, *id)
        });
        if detail.is_empty() { return actions; }

        let anchor = host.rally_or_base().unwrap_or((0, 0));
        let mut crates = cells;
        crates.sort_by_key(|cell| {
            let cell = *cell;
            let closest = detail.iter()
                .map(|(_, from, speed)| crate_dist_sq(*from, cell)
                    / i64::from((*speed).max(1)))
                .min().unwrap_or(i64::MAX);
            let adjacent = detail.iter().any(|(_, from, _)|
                crate_dist_sq(*from, cell)
                    <= i64::from(CRATE_IMMEDIATE_CELLS * CRATE_IMMEDIATE_CELLS));
            (!adjacent, !visible_cells.contains(&cell), closest,
                crate_dist_sq(anchor, cell), cell)
        });
        let mut sent = BTreeSet::new();
        for cell in crates {
            if !self.crate_sightings.contains_key(&cell) { continue; }
            let immediately_reachable = detail.iter().any(|(_, from, _)|
                crate_dist_sq(*from, cell)
                    <= i64::from(CRATE_IMMEDIATE_CELLS * CRATE_IMMEDIATE_CELLS));
            let cap = crate_runner_cap(immediately_reachable);
            if !crate_runner_available(self.crate_claims.len(), cap) { continue; }
            if self.claim_occupies(cell, tick) { continue; }
            let picked = detail.iter()
                .filter(|(actor, _, _)| {
                    !sent.contains(actor)
                        && !self.crate_claims.contains_key(actor)
                        && !self.crate_retry_after.contains_key(&(*actor, cell))
                        && !host.ordered_this_frame(*actor)
                        && tasks.permits(*actor, Some(TrackedKind::Move),
                            TaskGoal::Move { cell })
                })
                .filter(|(actor, from, speed)| {
                    let remote = remote_crate_runner(scouts.contains(actor), *speed,
                        attackers.contains(actor));
                    crate_runner_in_range(remote, crate_dist_sq(*from, cell), CRATE_SEEK_CELLS)
                        && host.can_reach(*actor, *from, cell)
                        && host.safe_leg(*actor, *from, cell)
                })
                .min_by_key(|(actor, from, speed)| {
                    (crate_dist_sq(*from, cell) / i64::from((*speed).max(1)), *actor)
                })
                .copied();
            let Some((actor, from, _)) = picked else { continue; };
            sent.insert(actor);
            let duration = crate_trip_frames(from, cell).min(CRATE_CLAIM_FRAMES);
            self.crate_claims.insert(actor, CrateClaim {
                cell,
                until: tick.saturating_add(duration),
            });
            tasks.claim_requested(tick, actor, JobKind::Crate, None,
                Some(cell), from, TaskGoal::Move { cell });
            actions.push(CrateAction { actor, cell, kind: CrateActionKind::PickupMove });
        }
        actions
    }
}

#[cfg(test)]
mod crate_assist_tests {
    use super::*;

    fn actor(n: i64) -> ActorId {
        ActorId { session: 1, native: n, incarnation: 1 }
    }
    fn cell(x: u16, y: u16) -> CrateCell { (x, y) }
    fn scout(n: i64, at: CrateCell, speed: i32) -> CrateUnit {
        let mut unit = CrateUnit::new(actor(n), at, speed);
        unit.scout = true;
        unit
    }
    fn combat(n: i64, at: CrateCell) -> CrateUnit {
        let mut unit = CrateUnit::new(actor(n), at, 5);
        unit.combat = true;
        unit
    }
    struct TestHost {
        tick: Tick,
        crates: BTreeSet<CrateCell>,
        visible: BTreeSet<CrateCell>,
        units: Vec<CrateUnit>,
        destinations: BTreeMap<ActorId, CrateCell>,
        ordered: BTreeSet<ActorId>,
        blocked: BTreeSet<(ActorId, CrateCell)>,
        rally: Option<CrateCell>,
    }
    impl TestHost {
        fn new(tick: Tick, units: Vec<CrateUnit>, crates: &[CrateCell]) -> Self {
            let crates: BTreeSet<CrateCell> = crates.iter().copied().collect();
            Self {
                tick,
                visible: crates.clone(),
                crates,
                units,
                destinations: BTreeMap::new(),
                ordered: BTreeSet::new(),
                blocked: BTreeSet::new(),
                rally: None,
            }
        }
    }
    impl CrateHost for TestHost {
        fn tick(&self) -> Tick { self.tick }
        fn visible_crate_cells(&self) -> Vec<CrateCell> { self.crates.iter().copied().collect() }
        fn is_cell_visible(&self, cell: CrateCell) -> bool { self.visible.contains(&cell) }
        fn units(&self) -> Vec<CrateUnit> { self.units.clone() }
        fn can_reach(&self, actor: ActorId, _from: CrateCell, to: CrateCell) -> bool {
            !self.blocked.contains(&(actor, to))
        }
        fn destination(&self, actor: ActorId) -> Option<CrateCell> {
            self.destinations.get(&actor).copied().or_else(|| {
                self.units.iter().find(|u| u.actor == actor).and_then(|u| u.destination)
            })
        }
        fn ordered_this_frame(&self, actor: ActorId) -> bool { self.ordered.contains(&actor) }
        fn rally_or_base(&self) -> Option<CrateCell> { self.rally }
    }

    #[test]
    fn crate_lead_thresholds_and_visible_sighting_lifecycle() {
        assert!(crate_lead_valid(3600, 0, false));
        assert!(!crate_lead_valid(3601, 0, false));
        assert!(crate_lead_valid(3601, 0, true));
        assert!(crate_sighting_fresh(3600, 0));
        assert!(!crate_sighting_fresh(3601, 0));
        assert_eq!(crate_trip_frames((10, 20), (100, 20)), 1680);
        assert_eq!(crate_trip_frames((0, 0), (200, 200)), CRATE_MAX_TRIP_FRAMES);

        let c1 = cell(20, 10);
        let c2 = cell(30, 10);
        let c3 = cell(40, 10);
        let mut s = CrateAssist::default();
        // Visible crate updates sighting timestamp.
        s.update_sightings(100, &BTreeSet::from([c1]), |_| true, |c| c == c1);
        assert_eq!(s.crate_sightings.get(&c1), Some(&100));
        // Hidden absence must not confirm disappearance (lead stays fresh).
        s.update_sightings(101, &BTreeSet::new(), |_| false, |_| false);
        assert_eq!(s.crate_sightings.get(&c1), Some(&100));
        // Currently visible absence removes immediately.
        s.update_sightings(102, &BTreeSet::new(), |_| true, |_| false);
        assert!(!s.crate_sightings.contains_key(&c1));

        // Hidden freshness is inclusive at 3600, expires at 3601.
        s.update_sightings(100, &BTreeSet::from([c2]), |_| true, |c| c == c2);
        s.update_sightings(3700, &BTreeSet::new(), |_| false, |_| false);
        assert_eq!(s.crate_sightings.get(&c2), Some(&100));
        s.update_sightings(3701, &BTreeSet::new(), |_| false, |_| false);
        assert!(!s.crate_sightings.contains_key(&c2));

        // Active claim keeps a stale hidden lead until claim expiry.
        let a = actor(7);
        s.crate_sightings.insert(c3, 1000);
        s.crate_claims.insert(a, CrateClaim { cell: c3, until: 5000 });
        s.update_sightings(4800, &BTreeSet::new(), |_| false, |_| false);
        assert_eq!(s.crate_sightings.get(&c3), Some(&1000));
        s.crate_claims.remove(&a);
        s.update_sightings(4801, &BTreeSet::new(), |_| false, |_| false);
        assert!(!s.crate_sightings.contains_key(&c3));
    }

    #[test]
    fn visible_scout_claims_nearby_crate_once_and_fogged_or_distant_fighter_ignored() {
        let dog = actor(11);
        let crate_cell = cell(13, 10);
        let mut host = TestHost::new(100,
            vec![scout(11, cell(10, 10), 6)], &[crate_cell]);
        let mut tasks = TaskLedger::new();
        let mut assist = CrateAssist::default();
        let actions = assist.step(&host, &mut tasks);
        assert_eq!(actions, vec![CrateAction {
            actor: dog, cell: crate_cell, kind: CrateActionKind::PickupMove,
        }]);
        let expected_until = 100 + crate_trip_frames(cell(10, 10), crate_cell);
        assert_eq!(assist.crate_claims.get(&dog),
            Some(&CrateClaim { cell: crate_cell, until: expected_until }));
        assert!(tasks.active(dog, JobKind::Crate));
        assert_eq!(tasks.get(dog).unwrap().cell, Some(crate_cell));
        // Repeated pass while the walk is already active: no duplicate move.
        let again = assist.step(&host, &mut tasks);
        assert!(again.is_empty());
        assert_eq!(assist.crate_claims.len(), 1);

        // Fogged crate: never a job despite existing crate cell.
        let hidden = cell(20, 10);
        let mut hidden_host = TestHost::new(1,
            vec![scout(11, cell(10, 10), 6)], &[hidden]);
        hidden_host.visible.clear();
        let mut tasks2 = TaskLedger::new();
        let mut assist2 = CrateAssist::default();
        assert!(assist2.step(&hidden_host, &mut tasks2).is_empty());
        assert!(assist2.crate_sightings.is_empty());

        // Distant ordinary fighter is outside CRATE_SEEK_CELLS and not a
        // remote runner; near crate at its feet would still be eligible.
        let fighter = actor(12);
        let far_crate = cell(30, 10);
        let host_far = TestHost::new(1,
            vec![combat(12, cell(11, 10))], &[far_crate]);
        let mut tasks3 = TaskLedger::new();
        let mut assist3 = CrateAssist::default();
        assert!(assist3.step(&host_far, &mut tasks3).is_empty());
        let near_crate = cell(14, 10);
        let host_near = TestHost::new(1,
            vec![combat(12, cell(11, 10))], &[near_crate]);
        let mut tasks4 = TaskLedger::new();
        let mut assist4 = CrateAssist::default();
        assert_eq!(assist4.step(&host_near, &mut tasks4), vec![CrateAction {
            actor: fighter, cell: near_crate, kind: CrateActionKind::PickupMove,
        }]);
    }

    #[test]
    fn racing_occupancy_and_claim_expiry_allow_next_runner() {
        let slow_near = actor(8);
        let fast_far = actor(9);
        let crate_cell = cell(20, 10);
        // Arrival = squared distance / speed: slow_near 16/6=2 beats 100/12=8.
        let host0 = TestHost::new(0, vec![
            scout(8, cell(16, 10), 6),
            scout(9, cell(10, 10), 12),
        ], &[crate_cell]);
        let mut tasks = TaskLedger::new();
        let mut assist = CrateAssist::default();
        let actions = assist.step(&host0, &mut tasks);
        assert_eq!(actions, vec![CrateAction {
            actor: slow_near, cell: crate_cell, kind: CrateActionKind::PickupMove,
        }]);
        let until = crate_trip_frames(cell(16, 10), crate_cell);
        assert_eq!(assist.crate_claims.get(&slow_near),
            Some(&CrateClaim { cell: crate_cell, until }));
        assert!(!assist.crate_claims.contains_key(&fast_far));

        // Occupied cell blocks the other runner while claim is active.
        let mut host1 = TestHost::new(1, host0.units.clone(), &[crate_cell]);
        host1.visible = BTreeSet::from([crate_cell]);
        let actions = assist.step(&host1, &mut tasks);
        assert!(actions.is_empty());
        assert_eq!(assist.crate_claims.len(), 1);

        // Claim expires exactly at until; visible crate sighting remains, old
        // runner is retry-blocked, and the free runner takes the new claim.
        let mut host2 = TestHost::new(until, host0.units.clone(), &[crate_cell]);
        host2.visible = BTreeSet::from([crate_cell]);
        let actions = assist.step(&host2, &mut tasks);
        assert_eq!(actions, vec![CrateAction {
            actor: fast_far, cell: crate_cell, kind: CrateActionKind::PickupMove,
        }]);
        assert!(!assist.crate_claims.contains_key(&slow_near));
        assert!(assist.crate_claims.contains_key(&fast_far));
        assert_eq!(assist.crate_retry_after.get(&(slow_near, crate_cell)),
            Some(&(until + CRATE_RETRY_FRAMES)));
    }

    #[test]
    fn lost_crate_creates_return_to_nearby_combat_and_return_lifetime_drops() {
        let scout_actor = actor(21);
        let combat_actor = actor(22);
        let crate_cell = cell(20, 10);
        let post = cell(5, 10);
        let mut host = TestHost::new(0, vec![
            scout(21, cell(10, 10), 6),
            combat(22, post),
        ], &[crate_cell]);
        let mut tasks = TaskLedger::new();
        let mut assist = CrateAssist::default();
        assert_eq!(assist.step(&host, &mut tasks), vec![CrateAction {
            actor: scout_actor, cell: crate_cell, kind: CrateActionKind::PickupMove,
        }]);
        // Crate is still currently visible at its cell but is gone: confirm
        // disappearance, finish claim, release task, and regroup to combat.
        host.tick = 1;
        host.crates.clear();
        host.visible = BTreeSet::from([crate_cell]);
        let actions = assist.step(&host, &mut tasks);
        assert_eq!(actions, vec![CrateAction {
            actor: scout_actor, cell: post, kind: CrateActionKind::ReturnMove,
        }]);
        assert!(!assist.crate_sightings.contains_key(&crate_cell));
        assert!(!assist.crate_claims.contains_key(&scout_actor));
        assert_eq!(assist.crate_returns.get(&scout_actor),
            Some(&CrateReturn { post, until: 1 + CRATE_RETURN_FRAMES }));
        assert!(!tasks.active(scout_actor, JobKind::Crate));
        assert_eq!(combat_actor, actor(22));
        // Already walking to the exact post suppresses duplicate return move.
        host.tick = 2;
        host.destinations.insert(scout_actor, post);
        let actions = assist.step(&host, &mut tasks);
        assert!(actions.is_empty());
        assert!(assist.crate_returns.contains_key(&scout_actor));
        // Moving within 4 cells of post drops the return appointment.
        host.units[0].cell = post;
        let actions = assist.step(&host, &mut tasks);
        assert!(actions.is_empty());
        assert!(!assist.crate_returns.contains_key(&scout_actor));
        // Return retention also expires at its 1200-frame boundary.
        assist.crate_returns.insert(scout_actor,
            CrateReturn { post, until: 1201 });
        host.tick = 1200;
        host.units[0].cell = cell(10, 10);
        host.destinations.clear();
        let actions = assist.step(&host, &mut tasks);
        assert_eq!(actions, vec![CrateAction {
            actor: scout_actor, cell: post, kind: CrateActionKind::ReturnMove,
        }]);
        host.tick = 1201;
        let actions = assist.step(&host, &mut tasks);
        assert!(actions.is_empty());
        assert!(!assist.crate_returns.contains_key(&scout_actor));
    }

    #[test]
    fn invalid_claim_releases_to_retry_and_stop_and_cap_limits_far_claims() {
        let a = actor(31);
        let crate_cell = cell(20, 10);
        let mut host = TestHost::new(0,
            vec![scout(31, cell(10, 10), 6)], &[crate_cell]);
        let mut tasks = TaskLedger::new();
        let mut assist = CrateAssist::default();
        assert_eq!(assist.step(&host, &mut tasks).len(), 1);
        // Unreachable collector becomes invalid while crate is still visible;
        // it is released to 900-frame retry and receives Stop if walking there.
        host.tick = 1;
        host.blocked.insert((a, crate_cell));
        host.destinations.insert(a, crate_cell);
        let actions = assist.step(&host, &mut tasks);
        assert_eq!(actions, vec![CrateAction {
            actor: a, cell: crate_cell, kind: CrateActionKind::Stop,
        }]);
        assert!(!assist.crate_claims.contains_key(&a));
        assert_eq!(assist.crate_retry_after.get(&(a, crate_cell)), Some(&901));
        assert!(assist.crate_sightings.contains_key(&crate_cell));

        // Simultaneous far claims cap at CRATE_RUNNERS=4; extra nearby crates
        // would lift the cap by two. Six far crates with six scouts => 4.
        let far_units: Vec<CrateUnit> = (0..6).map(|i|
            scout(40 + i, cell(i as u16, 0), 6)).collect();
        let far_crates: Vec<CrateCell> = (0..6).map(|i| cell(100 + i as u16, 100)).collect();
        let far_host = TestHost::new(5, far_units.clone(), &far_crates);
        let mut far_tasks = TaskLedger::new();
        let mut far_assist = CrateAssist::default();
        let actions = far_assist.step(&far_host, &mut far_tasks);
        assert_eq!(actions.len(), CRATE_RUNNERS);
        assert_eq!(far_assist.crate_claims.len(), CRATE_RUNNERS);

        // Six crates each within 3 cells of an idle scout => cap 4+2=6.
        let near_units: Vec<CrateUnit> = (0..6).map(|i|
            scout(50 + i, cell(i as u16 * 10, 0), 6)).collect();
        let near_crates: Vec<CrateCell> = (0..6).map(|i| cell(i as u16 * 10, 0)).collect();
        let near_host = TestHost::new(5, near_units, &near_crates);
        let mut near_tasks = TaskLedger::new();
        let mut near_assist = CrateAssist::default();
        let actions = near_assist.step(&near_host, &mut near_tasks);
        assert_eq!(actions.len(), CRATE_RUNNERS + 2);
        assert_eq!(near_assist.crate_claims.len(), CRATE_RUNNERS + 2);
    }
}
