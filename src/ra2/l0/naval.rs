//! Maritime observation memory adapted from legacy assist/naval.rs.
//! Remembered contacts and unexplained damage are search evidence only.
use crate::core::{ActorId,Fact,Tick};
use std::collections::{BTreeMap,BTreeSet};
pub type Cell=(u16,u16);
#[derive(Clone,Debug)]
pub struct Contact {pub cell:Cell,pub seen:Tick}
#[derive(Clone,Debug)]
pub struct HullSample {pub cell:Cell,pub hp:Fact<i32>,pub water:Fact<bool>,
    pub sensed:Fact<bool>,pub explained:Fact<bool>}
#[derive(Clone,Debug)]
pub struct MaritimeFrame {
    pub observed_at:Tick,
    pub visible_hostile:BTreeMap<ActorId,Cell>,
    pub own:BTreeSet<ActorId>,
    pub hulls:BTreeMap<ActorId,HullSample>,
    pub swept:BTreeSet<Cell>,
}
#[derive(Default)]
pub struct MaritimeMemory {
    last:Option<Tick>,
    contacts:BTreeMap<ActorId,Contact>,
    unexplained:BTreeMap<Cell,(Cell,Tick)>,
    hp:BTreeMap<ActorId,i32>,
}
impl MaritimeMemory {
    pub fn observe(&mut self,now:Tick,f:&MaritimeFrame){
        if f.observed_at!=now{return;}
        if self.last.is_some_and(|t|now<t){*self=Self::default();}
        if self.last.is_some_and(|t|now-t<15){return;}
        self.last=Some(now);
        for (&id,&cell) in &f.visible_hostile{
            if !f.own.contains(&id){self.contacts.insert(id,Contact{cell,seen:now});}
        }
        let mut hp=BTreeMap::new();
        for (&id,h) in &f.hulls{
            if !f.own.contains(&id)||h.water.known()!=Some(&true){continue;}
            let Some(&v)=h.hp.known() else{continue;};
            if v<=0{continue;}
            hp.insert(id,v);
            if self.hp.get(&id).is_some_and(|&old|v<old)
                &&h.sensed.known()==Some(&false)&&h.explained.known()==Some(&false){
                self.unexplained.insert((h.cell.0/24,h.cell.1/24),(h.cell,now));
            }
        }
        self.hp=hp;
        self.contacts.retain(|id,c|!f.own.contains(id)&&now.saturating_sub(c.seen)<=5400
            &&(now.saturating_sub(c.seen)<=180||!f.swept.contains(&c.cell)));
        self.unexplained.retain(|_,(cell,seen)|now.saturating_sub(*seen)<=1800
            &&(now.saturating_sub(*seen)<=180||!f.swept.contains(cell)));
    }
    /// Only locations, deliberately no attackable entity IDs.
    pub fn search_cells(&self,now:Tick)->BTreeSet<Cell>{
        self.contacts.values().filter(|c|now>=c.seen&&now-c.seen<=5400).map(|c|c.cell)
            .chain(self.unexplained.values().filter(|(_,t)|now>=*t&&now-*t<=1800).map(|(c,_)|*c)).collect()
    }
}
/// Legacy bounded water posts; unknown terrain never counts as water.
pub fn water_posts(at:Cell,long:bool,known_water:impl Fn(Cell)->bool)->Vec<Cell>{
    let mut result=BTreeSet::new();
    for r in [1i32,2,4,6,8,10,12,16,20,24]{
        if !long&&r>12{break;}
        let d=if r>12{r*2/3}else{r};
        for (dx,dy) in [(r,0),(-r,0),(0,r),(0,-r),(d,d),(-d,d),(d,-d),(-d,-d)]{
            if let (Ok(x),Ok(y))=(u16::try_from(i32::from(at.0)+dx),u16::try_from(i32::from(at.1)+dy)){
                if known_water((x,y)){result.insert((x,y));}
            }
        }
    }
    result.into_iter().collect()
}
pub fn shore_connection(entries:&[Cell],posts:&[Cell],target:Cell,reach:i32,min_distance:i32,
    safe_connected:impl Fn(Cell,Cell)->Fact<bool>)->bool{
    reach>1&&posts.iter().any(|&p|{
        let d=i32::from(p.0.abs_diff(target.0).max(p.1.abs_diff(target.1)));
        d>min_distance&&d<=reach-1&&entries.iter().any(|&e|safe_connected(e,p).known()==Some(&true))
    })
}

#[derive(Clone,Debug)]
pub struct SearchPost {
    pub cell:crate::ra2::world::CellKey,
    pub xy:Cell,
    pub detector:Fact<bool>,
    pub reachable:Fact<bool>,
    pub safe:Fact<bool>,
}
#[derive(Clone,Debug)]
pub struct SearchSurvey {
    pub observed_at:Tick,
    pub posts:BTreeMap<ActorId,Vec<SearchPost>>,
}
pub fn search_candidates(w:&crate::ra2::world::World,m:&MaritimeMemory,s:&SearchSurvey)
    ->Vec<(ActorId,crate::ra2::world::CellKey,Cell)>{
    use crate::core::Domain;
    use crate::ra2::world::Mode;
    if s.observed_at!=w.tick{return vec![];}
    // A detector survey alone must not turn an arbitrary land actor into a
    // naval search unit. Require a same-tick maritime observation that
    // identifies the actor as ours and confirms it is currently afloat.
    let Some(maritime)=w.maritime.as_ref().filter(|f|f.observed_at==w.tick) else {
        return vec![];
    };
    let cells=m.search_cells(w.tick);
    let mut result=Vec::new();
    for (&actor,posts) in &s.posts{
        let Some(u)=w.actors.get(&actor) else{continue;};
        let Some(hull)=maritime.hulls.get(&actor) else{continue;};
        if !maritime.own.contains(&actor)||hull.water.known()!=Some(&true)
            ||!w.authority.permits(actor,Domain::Forces)||u.position.known().is_none()
            ||!u.movement.known().is_some_and(|m|m.contains(&Mode::Native)){continue;}
        let Some(xy)=u.xy else{continue;};
        for p in posts{
            if cells.contains(&p.xy)&&[&p.detector,&p.reachable,&p.safe].iter().all(|f|f.known()==Some(&true)){
                let d=super::distance(xy,(i32::from(p.xy.0),i32::from(p.xy.1)));
                result.push((d,actor,p.cell,p.xy));
            }
        }
    }
    result.sort_unstable();result.dedup();
    result.into_iter().map(|(_,a,c,xy)|(a,c,xy)).collect()
}


/// Search-task completion is based on an explicit swept-area observation,
/// never on arrival alone. Stale or missing maritime observations preserve
/// the movement evidence without promoting it to search completion.
pub fn search_task_evidence(
    now: Tick,
    target: Cell,
    frame: Option<&MaritimeFrame>,
    movement: crate::core::Evidence,
) -> crate::core::Evidence {
    if frame.is_some_and(|f| f.observed_at == now && f.swept.contains(&target)) {
        crate::core::Evidence::Satisfied
    } else if movement == crate::core::Evidence::Satisfied {
        crate::core::Evidence::Pending
    } else {
        movement
    }
}


/// Return only targets that are positively visible to this actor in the
/// current maritime and combat observations. Historical contacts remain
/// search evidence and are never promoted to fire authorization.
pub fn visible_fire_targets(
    w: &crate::ra2::world::World,
    actor: ActorId,
) -> Vec<(ActorId, Cell)> {
    use crate::core::Domain;
    use crate::ra2::combat::{CombatFrame, TargetPresence};
    use crate::ra2::world::Mode;

    let Some(maritime) = w.maritime.as_ref().filter(|f| f.observed_at == w.tick) else {
        return Vec::new();
    };
    let Some(combat) = CombatFrame::current(w) else {
        return Vec::new();
    };
    let Some(unit) = w.actors.get(&actor) else {
        return Vec::new();
    };
    let Some(hull) = maritime.hulls.get(&actor) else {
        return Vec::new();
    };
    if !maritime.own.contains(&actor)
        || hull.water.known() != Some(&true)
        || !w.authority.permits(actor, Domain::Forces)
        || unit.position.known().is_none()
        || !unit.movement.known().is_some_and(|m| m.contains(&Mode::Native))
    {
        return Vec::new();
    }

    if !combat.actors.contains_key(&actor) {
        return Vec::new();
    };
    let mut targets = Vec::new();
    for (&target, &cell) in &maritime.visible_hostile {
        if target.session != actor.session || maritime.own.contains(&target) {
            continue;
        }
        let Some(TargetPresence::Hostile { xy, .. }) = combat.targets.get(&target) else {
            continue;
        };
        if *xy != (i32::from(cell.0), i32::from(cell.1)) {
            continue;
        }
        let Some(contact) = combat.contact(actor, target) else {
            continue;
        };
        if contact.compatible.known() == Some(&true)
            && contact.in_range.known() == Some(&true)
        {
            targets.push((target, cell));
        }
    }
    targets.sort_unstable();
    targets
}

fn cell_distance(a: Cell, b: Cell) -> i32 {
    i32::from(a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)))
}

/// Native `naval.rs::long_shore_priority` (L304–306).
pub fn long_shore_priority(urgent_sea: bool, already_covered: bool, reach: i32, output90_milli: u64) -> bool {
    !urgent_sea && !already_covered && reach >= 12 && output90_milli > 0
}

/// Native `naval.rs::shore_posts` (L225–235): the short water ring plus the
/// bounded long-range shore positions at 16/20/24 cells.
pub fn shore_posts(at: Cell, known_water: impl Fn(Cell) -> bool) -> Vec<Cell> {
    water_posts(at, true, known_water)
}

/// One currently visible candidate for native `naval.rs::shore_support`
/// (L196–221).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShoreSupportFacts {
    pub entity: u64,
    pub cell: Cell,
    pub control: bool,
    pub clearance: bool,
    pub dangerous_battery: bool,
    pub operational: bool,
    pub invulnerable: bool,
    pub capture_prize: bool,
    pub near_land_combat: bool,
    pub has_shore_post: bool,
}

/// Native `shore_support` ordering: control or clearance or an operational
/// dangerous battery, local to the land front/push/army or a clearance gun,
/// excluding invulnerable/capture prizes, sorted by `(!control, !clearance,
/// id)`, first 24, requiring a shore post, first 8.
pub fn select_shore_support(fronts: &[Cell], push_target: Option<Cell>,
    rows: &[ShoreSupportFacts]) -> Vec<u64> {
    let mut ranked: Vec<(bool, bool, u64, bool)> = rows.iter().filter_map(|r| {
        if r.invulnerable || r.capture_prize { return None; }
        let battery = r.dangerous_battery && r.operational;
        if !r.control && !r.clearance && !battery { return None; }
        let local = r.clearance
            || fronts.iter().any(|&at| cell_distance(at, r.cell) <= 24)
            || push_target.is_some_and(|at| cell_distance(at, r.cell) <= 24)
            || r.near_land_combat;
        local.then_some((!r.control, !r.clearance, r.entity, r.has_shore_post))
    }).collect();
    ranked.sort_unstable();
    ranked.into_iter().take(24).filter(|r| r.3).map(|r| r.2).take(8).collect()
}

/// Native `naval.rs::prospective_shore_range` (L293–302) without inventing a
/// producer: the caller supplies a real producer's water entries and the
/// conservative safe-connection witness; reach must be at least 12.
pub fn prospective_shore_range(target: Cell, producer_entries: &[Cell], reach: i32, danger: i32,
    known_water: impl Fn(Cell) -> bool,
    safe_connected: impl Fn(Cell, Cell) -> Fact<bool>) -> Option<i32> {
    if reach < 12 { return None; }
    let posts = shore_posts(target, known_water);
    if posts.is_empty() { return None; }
    shore_connection(producer_entries, &posts, target, reach, danger, safe_connected).then_some(reach)
}

/// Current visible naval/land/air contact facts used by the landing policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LandingThreat {
    pub entity: u64,
    pub cell: Cell,
    pub reach: i32,
    pub visible: bool,
    pub invulnerable: bool,
    pub airborne_or_naval: bool,
    pub capture_prize: bool,
    pub can_hurt: bool,
}

/// Native `naval.rs::landing_threats` (L324–336): a visible, vulnerable,
/// non-naval/non-airborne, non-prize hostile within 18 cells of an active
/// landing drop.
pub fn landing_threats(landings: &[(u64, Cell)], visible: &[LandingThreat]) -> Vec<u64> {
    if landings.is_empty() { return Vec::new(); }
    visible.iter().filter(|t| t.visible && !t.invulnerable && !t.airborne_or_naval && !t.capture_prize
        && landings.iter().any(|&(_, drop)| cell_distance(drop, t.cell) <= 18))
        .map(|t| t.entity).collect()
}

/// Caller-projected facts for native `naval.rs::landing_support` (L340–373).
#[derive(Clone, Copy)]
pub struct LandingSupportFacts<'a> {
    pub unit_combat: bool,
    pub unit_cell: Cell,
    pub destination: Option<Cell>,
    pub previous_carrier: Option<u64>,
    pub visible: &'a [LandingThreat],
    pub known_water: &'a dyn Fn(Cell) -> bool,
    pub connected: &'a dyn Fn(Cell) -> bool,
    pub safe_leg: &'a dyn Fn(Cell) -> bool,
}

/// An unused combat ship may cover a real pending landing only from a
/// connected safe water post that can answer a currently visible matching
/// threat near the drop; ranking keeps current destination/previous carrier
/// and shortest post distances.
pub fn select_landing_support(landings: &[(u64, Cell)], facts: &LandingSupportFacts<'_>) -> Option<(u64, Cell)> {
    if !facts.unit_combat || landings.is_empty() { return None; }
    let mut best: Option<((bool, bool, i32, i32, u64, Cell), (u64, Cell))> = None;
    for &(carrier, drop) in landings {
        let contacts: Vec<(Cell, i32)> = facts.visible.iter().filter_map(|t| {
            if cell_distance(t.cell, drop) > 18 || !t.visible || !t.can_hurt || t.invulnerable
                || t.capture_prize || t.reach <= 0 { return None; }
            Some((t.cell, t.reach.saturating_add(2)))
        }).collect();
        if contacts.is_empty() { continue; }
        for post in water_posts(drop, false, facts.known_water) {
            if !(facts.connected)(post) || !(facts.safe_leg)(post) { continue; }
            let useful = contacts.iter().any(|&(at, reach)| cell_distance(at, post) <= reach);
            if !useful { continue; }
            let rank = (facts.destination != Some(post), facts.previous_carrier != Some(carrier),
                cell_distance(facts.unit_cell, post), cell_distance(drop, post), carrier, post);
            if best.as_ref().is_none_or(|(old, _)| rank < *old) { best = Some((rank, (carrier, post))); }
        }
    }
    best.map(|(_, value)| value)
}

/// Remembered sea contact facts for native `naval.rs::search_cell` (L671–695).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RememberedSeaContact {
    pub id: u64,
    pub cell: Cell,
    pub visible: bool,
    pub underwater: bool,
    pub sensed: bool,
    pub weapon_output_milli: u64,
    pub connected: bool,
    pub known_water: bool,
    pub previous_target: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnexplainedSea { pub cell: Cell, pub connected: bool, pub sensed: bool }

/// Native `search_cell`: a remembered contact supplies a water search only.
/// Sensors try first, then a matching weapon hull; unexplained own damage is
/// a location marker (entity 0) that never becomes an attack target. A hull
/// already tasked on the same contact keeps continuity over a nearer one.
pub fn select_search_cell(unit_cell: Cell, sensor_sight: u32, unexplained: &[UnexplainedSea],
    remembered: &[RememberedSeaContact]) -> Option<(u64, Cell)> {
    let recalled = remembered.iter().filter(|r| {
        if r.visible && !(r.underwater && sensor_sight > 0 && !r.sensed) { return false; }
        if sensor_sight == 0 && r.weapon_output_milli == 0 { return false; }
        if !r.connected || !r.known_water { return false; }
        cell_distance(unit_cell, r.cell) > i32::try_from(sensor_sight.max(1)).unwrap_or(i32::MAX) / 2
    }).min_by_key(|r| (!r.previous_target, cell_distance(unit_cell, r.cell), r.id, r.cell))
        .map(|r| (r.id, r.cell));
    recalled.or_else(|| {
        if sensor_sight == 0 { return None; }
        unexplained.iter().filter(|u| u.connected && !u.sensed)
            .min_by_key(|u| (cell_distance(unit_cell, u.cell), u.cell))
            .map(|u| (0, u.cell))
    })
}

/// F6/W13 native ferry-capture/taxi planning (assist/orders.rs L5058-5326),
/// adapted to caller-supplied legal visible/own facts. No hidden terrain or
/// foreign reads: every reachability/safety/visibility flag is a positive Host
/// fact, and Unknown/false never authorizes a plan.
pub const FERRY_LEASE: u64 = 3600;
pub const FERRY_STALL: u64 = 450;
pub const FERRY_ORDERS: usize = 8;
pub const FERRY_MAX_OBJECTIVES: usize = 18;
pub const FERRY_PROBE_HEAD: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FerryPassenger {
    pub actor: u64,
    pub ty: i64,
    pub cell: Cell,
    pub engineer: bool,
    pub speed: i32,
    pub size: i32,
    pub eligible: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FerryTarget {
    pub entity: u64,
    pub ty: i64,
    pub cell: Cell,
    pub capture: bool,
    pub building: bool,
    pub visible: bool,
    pub invulnerable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FerryDropOption {
    pub pickup: Cell,
    pub drop: Cell,
    pub drop_visible: bool,
    pub carrier_reach_pickup: bool,
    pub carrier_reach_drop: bool,
    pub carrier_safe_pickup: bool,
    pub carrier_safe_drop: bool,
    pub passenger_reach_pickup: bool,
    pub passenger_safe_pickup: bool,
    pub passenger_approachable_drop: bool,
    pub passenger_safe_exit: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FerryDestination {
    pub origin: Cell,
    pub drop: Cell,
    pub eta: i64,
}

/// Native orders.rs L5055-5073: lower-bound travel cost in speed-scaled ticks.
pub fn ferry_eta(person_speed: i32, boat_speed: i32, person_pickup: i32,
    boat_pickup: i32, trip: i32, exit: i32) -> i64 {
    let eta = |distance: i32, speed: i32| {
        i64::from(distance.max(0)) * 100 / i64::from(speed.max(1))
    };
    eta(person_pickup, person_speed).max(eta(boat_pickup, boat_speed))
        + eta(trip, boat_speed) + eta(exit, person_speed) + 45
}

/// Native >=20% savings gate. When the walking route is not known/usable
/// (`walking == false`), a legal ferry route is allowed; zero speeds refuse.
pub fn ferry_eta_saves(walking: bool, walk: i32, person_speed: i32, boat_speed: i32,
    person_pickup: i32, boat_pickup: i32, trip: i32, exit: i32) -> bool {
    if person_speed <= 0 || boat_speed <= 0 { return false; }
    if !walking { return true; }
    let ride = ferry_eta(person_speed, boat_speed, person_pickup, boat_pickup, trip, exit);
    let walk = i64::from(walk.max(0)) * 100 / i64::from(person_speed);
    ride.saturating_mul(5) < walk.saturating_mul(4)
}

/// Native ceil(Size) passenger footprint. Invalid/non-positive/NaN inputs are
/// rejected via i32::MAX rather than becoming a phantom capacity match.
pub fn ferry_size(size: f64) -> i32 {
    if !size.is_finite() || size <= 0.0 || size > f64::from(i32::MAX) {
        return i32::MAX;
    }
    size.ceil() as i32
}

pub fn ferry_made_progress(previous: Cell, current: Cell, target: Cell) -> bool {
    cell_distance(current, target) < cell_distance(previous, target)
}

/// Native objective probe order: always review the first six entries, then a
/// bounded rotating tail so later targets are not starved forever.
pub fn ferry_probe_objectives<T: Copy>(targets: Vec<T>, round: u64) -> Vec<T> {
    let len = targets.len();
    if len <= FERRY_MAX_OBJECTIVES { return targets; }
    let mut out = Vec::with_capacity(FERRY_MAX_OBJECTIVES);
    out.extend_from_slice(&targets[..FERRY_PROBE_HEAD]);
    let tail = len - FERRY_PROBE_HEAD;
    let want = FERRY_MAX_OBJECTIVES - FERRY_PROBE_HEAD;
    let start = (round as usize).wrapping_mul(want) % tail;
    for i in 0..want {
        out.push(targets[FERRY_PROBE_HEAD + (start + i) % tail]);
    }
    out
}

/// Native passenger order for one ferry attempt: eligible/speed/size valid,
/// capture takes engineers only and taxi takes non-engineers only, nearest to
/// the carrier then actor/type; first six are stable and the tail rotates.
pub fn order_ferry_passengers(rows: &[FerryPassenger], carrier: Cell,
    capture: bool, round: u64) -> Vec<FerryPassenger> {
    let mut ordered: Vec<FerryPassenger> = rows.iter().copied().filter(|p| {
        p.eligible && p.speed > 0 && p.size > 0
            && if capture { p.engineer } else { !p.engineer }
    }).collect();
    ordered.sort_by_key(|p| (cell_distance(p.cell, carrier), p.actor, p.ty));
    if ordered.len() > FERRY_PROBE_HEAD {
        let tail = ordered.len() - FERRY_PROBE_HEAD;
        let head = ordered[..FERRY_PROBE_HEAD].to_vec();
        let rest = ordered[FERRY_PROBE_HEAD..].to_vec();
        let start = (round as usize).saturating_mul(24) % tail;
        ordered.clear();
        ordered.extend(head);
        for i in 0..tail { ordered.push(rest[(start + i) % tail]); }
    }
    ordered
}

/// Select one capture engineer or capacity-bounded taxi cohort. A contested
/// lone taxi passenger is refused unless a local ally is present; capture
/// still needs exactly one engineer.
pub fn select_ferry_cohort(carrier: Cell, capacity: i32, target: &FerryTarget,
    rows: &[FerryPassenger], round: u64, contested: bool, local_ally: bool,
) -> Vec<FerryPassenger> {
    if capacity <= 0 || !target.visible || target.invulnerable { return Vec::new(); }
    let ordered = order_ferry_passengers(rows, carrier, target.capture, round);
    if target.capture {
        return ordered.into_iter()
            .filter(|p| p.engineer && p.size > 0 && p.size <= capacity)
            .take(1).collect();
    }
    let mut out = Vec::new();
    let mut total = 0i32;
    for p in ordered {
        if p.engineer { continue; }
        let Some(next) = total.checked_add(p.size) else { continue; };
        if next > capacity { continue; }
        total = next;
        out.push(p);
    }
    if contested && out.len() < 2 && !local_ally { return Vec::new(); }
    out
}

/// Choose the best legal/safe/visible ferry option with a saving ETA. Every
/// positive option fact and the capture/taxi role match are required.
pub fn select_ferry_destination(target: FerryTarget, carrier: Cell,
    boat_speed: i32, capacity: i32, passenger: FerryPassenger, walking: bool,
    options: &[FerryDropOption]) -> Option<FerryDestination> {
    if !target.visible || target.invulnerable || target.entity == 0 || target.ty <= 0 {
        return None;
    }
    if !passenger.eligible || passenger.speed <= 0 || boat_speed <= 0
        || capacity <= 0 || passenger.size <= 0 || passenger.size > capacity {
        return None;
    }
    if target.capture { if !passenger.engineer { return None; } }
    else if passenger.engineer { return None; }
    let walk = cell_distance(passenger.cell, target.cell);
    let mut best: Option<((i64, Cell, Cell), FerryDestination)> = None;
    for opt in options {
        if !(opt.drop_visible && opt.carrier_reach_pickup && opt.carrier_reach_drop
            && opt.carrier_safe_pickup && opt.carrier_safe_drop
            && opt.passenger_reach_pickup && opt.passenger_safe_pickup
            && opt.passenger_approachable_drop && opt.passenger_safe_exit) { continue; }
        let person_pickup = cell_distance(passenger.cell, opt.pickup);
        let boat_pickup = cell_distance(carrier, opt.pickup);
        let trip = cell_distance(opt.pickup, opt.drop);
        let exit = cell_distance(opt.drop, target.cell);
        if !ferry_eta_saves(walking, walk, passenger.speed, boat_speed,
            person_pickup, boat_pickup, trip, exit) { continue; }
        let eta = ferry_eta(passenger.speed, boat_speed, person_pickup, boat_pickup, trip, exit);
        let key = (eta, opt.pickup, opt.drop);
        if best.as_ref().is_none_or(|(best_key, _)| key < *best_key) {
            best = Some((key, FerryDestination { origin: opt.pickup, drop: opt.drop, eta }));
        }
    }
    best.map(|(_, destination)| destination)
}

#[cfg(test)]
mod decision_tests {
    use super::*;

    fn known_all(_: Cell) -> bool { true }
    fn none_water(_: Cell) -> bool { false }

    #[test]
    fn shore_posts_include_long_ring_and_prospective_range_needs_connection() {
        let posts = shore_posts((10, 10), known_all);
        assert!(posts.contains(&(11, 10)));
        assert!(posts.contains(&(26, 10)));
        assert!(posts.contains(&(30, 10)));
        assert!(posts.contains(&(34, 10)));
        assert!(!posts.contains(&(10, 10)));
        assert!(shore_posts((10, 10), none_water).is_empty());
        let entries = [(40u16, 10u16)];
        let safe = |from: Cell, _to: Cell| Fact::Known(from == (40, 10));
        // The minimum reach is 12; at reach 12 the closer water posts within
        // reach-1=11 still qualify, so the prospective reach itself is returned.
        assert_eq!(prospective_shore_range((10, 10), &entries, 11, -1, known_all, safe), None);
        assert_eq!(prospective_shore_range((10, 10), &entries, 12, -1, known_all, safe), Some(12));
        assert_eq!(prospective_shore_range((10, 10), &entries, 13, -1, known_all, safe), Some(13));
        assert_eq!(prospective_shore_range((10, 10), &entries, 13, -1, known_all, |_, _| Fact::Unknown), None);
    }

    #[test]
    fn shore_support_rows_rank_control_then_clearance_and_require_local_shore_post() {
        let fronts = [(100u16, 100u16)];
        let row = |entity: u64, cell: Cell, control: bool, clearance: bool| ShoreSupportFacts {
            entity, cell, control, clearance, dangerous_battery: false, operational: true,
            invulnerable: false, capture_prize: false, near_land_combat: false, has_shore_post: true };
        let far = row(1, (10, 10), true, false); // 90 cells from front: not local
        let prize = ShoreSupportFacts { capture_prize: true, ..row(2, (110, 100), true, false) };
        let battery_low = row(3, (110, 100), false, false); // no control/clearance/battery
        let cleared = row(4, (110, 100), false, true);
        let controlled = row(5, (110, 100), true, false);
        let no_post = ShoreSupportFacts { has_shore_post: false, ..row(6, (110, 100), false, true) };
        let selected = select_shore_support(&fronts, None, &[far, prize, battery_low, no_post, cleared, controlled]);
        assert_eq!(selected, vec![5, 4]);
        // near_land_combat or clearance makes a remote battery/control local.
        let nearby = ShoreSupportFacts { near_land_combat: true, ..row(7, (10, 10), true, false) };
        assert_eq!(select_shore_support(&fronts, None, &[nearby]), vec![7]);
        let push = row(8, (10, 10), false, true);
        assert_eq!(select_shore_support(&fronts, Some((20, 10)), &[push]), vec![8]);
        assert!(long_shore_priority(false, false, 12, 1));
        assert!(!long_shore_priority(true, false, 12, 1));
        assert!(!long_shore_priority(false, true, 12, 1));
        assert!(!long_shore_priority(false, false, 11, 1));
        assert!(!long_shore_priority(false, false, 12, 0));
    }

    #[test]
    fn landing_threats_and_support_respect_drop_radius_and_water_post() {
        let landings = [(50u64, (20u16, 20u16))];
        let ok = LandingThreat { entity: 9, cell: (30, 20), reach: 8, visible: true,
            invulnerable: false, airborne_or_naval: false, capture_prize: false, can_hurt: true };
        let air = LandingThreat { entity: 10, airborne_or_naval: true, ..ok };
        let far = LandingThreat { entity: 11, cell: (50, 50), ..ok };
        let fog = LandingThreat { entity: 12, visible: false, ..ok };
        let prize = LandingThreat { entity: 13, capture_prize: true, ..ok };
        let threats = [ok, air, far, fog, prize];
        assert_eq!(landing_threats(&landings, &threats), vec![9]);
        assert!(landing_threats(&[], &threats).is_empty());
        let water = |c: Cell| matches!(c, (21, 20) | (20, 21) | (18, 20) | (20, 18));
        let connected = |_: Cell| true;
        let safe = |_: Cell| true;
        let facts = LandingSupportFacts { unit_combat: true, unit_cell: (18, 20),
            destination: None, previous_carrier: None, visible: &threats,
            known_water: &water, connected: &connected, safe_leg: &safe };
        // (20,21) is a known-water post 2 cells from the unit, 1 from the drop,
        // and 10 from the threat (reach 8 + 2); (18,20) is 12 away, not useful.
        assert_eq!(select_landing_support(&landings, &facts), Some((50, (20, 21))));
        let blocked = LandingSupportFacts { safe_leg: &|_| false, ..facts };
        assert_eq!(select_landing_support(&landings, &blocked), None);
        let non_combat = LandingSupportFacts { unit_combat: false, ..facts };
        assert_eq!(select_landing_support(&landings, &non_combat), None);
        // A threat outside reach+2 of the available post is not useful.
        let distant = [LandingThreat { cell: (45, 20), ..ok }];
        let unusable = LandingSupportFacts { visible: &distant, ..facts };
        assert_eq!(select_landing_support(&landings, &unusable), None);
    }

    #[test]
    fn search_cell_requires_sensor_or_weapon_and_prefers_continuity_then_unexplained_marker() {
        let base = RememberedSeaContact { id: 7, cell: (30, 10), visible: false, underwater: true,
            sensed: false, weapon_output_milli: 0, connected: true, known_water: true, previous_target: false };
        // A sensor-less unarmed hull cannot search.
        assert_eq!(select_search_cell((20, 10), 0, &[], &[base]), None);
        // A previously tasked target keeps continuity over a nearer contact.
        let tasked = RememberedSeaContact { id: 8, cell: (22, 10), visible: false,
            underwater: false, sensed: true, weapon_output_milli: 1000, connected: true, known_water: true, previous_target: true };
        assert_eq!(select_search_cell((20, 10), 0, &[], &[base, tasked]), Some((8, (22, 10))));
        // A visible submerged unsensed contact still needs a sensor search.
        let visible_sub = RememberedSeaContact { visible: true, ..base };
        assert_eq!(select_search_cell((20, 10), 5, &[], &[visible_sub]), Some((7, (30, 10))));
        let visible_surface = RememberedSeaContact { visible: true, underwater: false, id: 8,
            weapon_output_milli: 1000, ..tasked };
        assert_eq!(select_search_cell((20, 10), 5, &[], &[visible_surface]), None);
        // Unexplained damage yields a location-only marker (entity 0), and only
        // with a sensor hull; already-sensed or disconnected cells are skipped.
        let unknown = [UnexplainedSea { cell: (25, 10), connected: true, sensed: false },
            UnexplainedSea { cell: (21, 10), connected: false, sensed: false },
            UnexplainedSea { cell: (22, 10), connected: true, sensed: true }];
        assert_eq!(select_search_cell((20, 10), 5, &unknown, &[]), Some((0, (25, 10))));
        assert_eq!(select_search_cell((20, 10), 0, &unknown, &[]), None);
    }
    #[test]
    fn ferry_eta_eta_saves_size_and_progress_match_native_thresholds(){
        assert_eq!(ferry_eta(10,20,10,20,40,10), 45+100+200+100);
        // Walking 10 cells at speed 10 =100; taxi ride must be <80% walking.
        assert!(ferry_eta_saves(true,10,10,20,0,0,6,0));
        assert!(!ferry_eta_saves(true,10,10,20,0,0,100,0));
        assert!(ferry_eta_saves(false,100,10,20,0,0,1000,0)); // route walls -> ferry only
        assert!(!ferry_eta_saves(true,10,0,20,0,0,1,0));
        assert!(!ferry_eta_saves(true,10,10,0,0,0,1,0));
        assert_eq!(ferry_size(1.0),1); assert_eq!(ferry_size(1.2),2);
        assert_eq!(ferry_size(f64::NAN),i32::MAX);
        assert!(ferry_made_progress((10,10),(8,10),(0,10)));
        assert!(!ferry_made_progress((10,10),(12,10),(0,10)));
        // Native Chebyshev progress: a detour that only shrinks Euclidean
        // distance while increasing the max-axis distance is not progress.
        assert!(!ferry_made_progress((5,5),(6,3),(0,0)));
    }
    #[test]
    fn ferry_destination_requires_visible_safe_legal_drop_and_saving_eta(){
        let target=FerryTarget{entity:90,ty:900,cell:(20,20),capture:true,building:true,visible:true,invulnerable:false};
        let p=FerryPassenger{actor:30,ty:50,cell:(5,10),engineer:true,speed:10,size:1,eligible:true};
        let route=FerryDropOption{pickup:(4,10),drop:(15,20),drop_visible:true,
            carrier_reach_pickup:true,carrier_reach_drop:true,carrier_safe_pickup:true,
            carrier_safe_drop:true,passenger_reach_pickup:true,passenger_safe_pickup:true,
            passenger_approachable_drop:true,passenger_safe_exit:true};
        // Walking route from passenger start to target is long, ferry saves.
        let dest=select_ferry_destination(target,(10,10),20,2,p,false,&[route]).unwrap();
        assert_eq!(dest.origin,(4,10)); assert_eq!(dest.drop,(15,20));
        // Unknown/unsafe/not-visible or unreachable drop is rejected.
        let mut bad=route; bad.drop_visible=false;
        assert!(select_ferry_destination(target,(10,10),20,2,p,false,&[bad]).is_none());
        let mut bad=route; bad.carrier_safe_drop=false;
        assert!(select_ferry_destination(target,(10,10),20,2,p,false,&[bad]).is_none());
        let mut bad=route; bad.passenger_approachable_drop=false;
        assert!(select_ferry_destination(target,(10,10),20,2,p,false,&[bad]).is_none());
        let hidden=FerryTarget{visible:false,..target};
        assert!(select_ferry_destination(hidden,(10,10),20,2,p,false,&[route]).is_none());
        let invuln=FerryTarget{invulnerable:true,..target};
        assert!(select_ferry_destination(invuln,(10,10),20,2,p,false,&[route]).is_none());
        // Engineer cannot take a taxi target; combat passenger cannot capture.
        let taxi=FerryTarget{capture:false,..target};
        assert!(select_ferry_destination(taxi,(10,10),20,2,p,false,&[route]).is_none());
        let combat=FerryPassenger{engineer:false,..p};
        assert!(select_ferry_destination(target,(10,10),20,2,combat,false,&[route]).is_none());
        let combat_taxi=FerryTarget{capture:false,..target};
        assert!(select_ferry_destination(combat_taxi,(10,10),20,2,combat,false,&[route]).is_some());
        // Size over capacity/old Host ineligible rejected.
        let big=FerryPassenger{size:3,..p};
        assert!(select_ferry_destination(target,(10,10),20,2,big,false,&[route]).is_none());
        let bad_actor=FerryPassenger{eligible:false,..p};
        assert!(select_ferry_destination(target,(10,10),20,2,bad_actor,false,&[route]).is_none());
    }
    #[test]
    fn ferry_cohort_orders_engineers_first_capacity_contested_and_rotation(){
        let target=FerryTarget{entity:90,ty:900,cell:(20,20),capture:false,building:true,visible:true,invulnerable:false};
        let p=|actor:u64,x:u16,eng:bool,size:i32|FerryPassenger{actor,ty:70,cell:(x,10),engineer:eng,speed:10,size,eligible:true};
        let rows=[p(21,4,false,1),p(20,4,false,1),p(30,5,true,1),p(22,4,false,2)];
        let ordered=order_ferry_passengers(&rows,(5,10),false,0);
        // Taxi excludes engineer; nearer/id order then size capacity.
        assert_eq!(ordered.iter().map(|p|p.actor).collect::<Vec<_>>(),vec![20,21,22]);
        assert_eq!(ordered[0].actor,20);
        let cohort=select_ferry_cohort((5,10),2,&target,&rows,0,false,false);
        assert_eq!(cohort.iter().map(|p|p.actor).collect::<Vec<_>>(),vec![20,21]);
        assert!(select_ferry_cohort((5,10),1,&target,&rows,0,true,false).is_empty(),"contested lone taxi refused");
        let local_taxi=select_ferry_cohort((5,10),1,&target,&rows,0,true,true);
        assert_eq!(local_taxi.len(),1,"local ally allows one taxi passenger");
        let capture=FerryTarget{capture:true,..target};
        let eng=select_ferry_cohort((5,10),2,&capture,&rows,0,true,false);
        assert_eq!(eng.iter().map(|p|p.actor).collect::<Vec<_>>(),vec![30]);
        // Rotation only touches tail after head six; probe cap 18.
        let many:Vec<_>=(1..=13).map(|i|p(i,4,false,1)).collect();
        let a=order_ferry_passengers(&many,(5,10),false,0);
        let b=order_ferry_passengers(&many,(5,10),false,1);
        assert_eq!(&a[..6],&b[..6]); assert_ne!(a[6..],b[6..]);
        let cap=ferry_probe_objectives((0..30).collect::<Vec<u8>>(),0);
        assert_eq!(cap.len(),18); assert_eq!(ferry_probe_objectives(Vec::<u8>::new(),0).len(),0);
    }
}
