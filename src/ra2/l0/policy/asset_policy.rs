//! Strategic capture candidates from legacy assist/asset_ops.rs.
//! Survey memory only supports reconnaissance. The actual capture task,
//! native attempt and ownership receipt belong to the existing L2/CaptureBook.
use crate::core::{ActorId, Fact, Tick};
use crate::ra2::{capture::Ownership, world::World};
use crate::ra2::l0::site_risk::{Cell, cell_distance};
use std::collections::{BTreeMap, BTreeSet};

pub const SURVEY_INTERVAL: Tick = 30;
pub const CAPTURE_SETTLE: Tick = 90;
pub const TECH_WINDOW: Tick = 3600;
pub const MAX_SITES: usize = 2048;
pub const MAX_APPROACHES: usize = 32768;
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Value { Public, Utility, Technology, Barracks, Factory, Yard }
impl Value {
    pub fn score(self) -> i32 {
        match self { Self::Public => 25, Self::Utility => 32, Self::Technology => 45,
            Self::Barracks => 60, Self::Factory => 80, Self::Yard => 100 }
    }
    pub fn capital(self) -> bool { self >= Self::Technology }
}
#[derive(Clone, Debug)]
pub struct Site {
    pub cell: Cell,
    pub value: Option<Value>,
    pub visible: Fact<bool>,
    pub capturable: Fact<bool>,
    pub hostile: Fact<bool>,
    pub public: Fact<bool>,
    pub foreign_yard: Fact<bool>,
    pub easy_capture: Fact<bool>,
    pub income: Fact<bool>,
    pub cash_amount: Fact<u32>,
    pub cash_delay: Fact<u32>,
    pub repair_or_hospital: Fact<bool>,
    pub health: Fact<u32>,
    pub max_health: Fact<u32>,
    pub cost: Fact<u32>,
    pub site_safe: Fact<bool>,
    pub walled: Fact<bool>,
}
#[derive(Clone, Debug)]
pub struct AssetFrame {
    pub observed_at: Tick,
    pub sites: BTreeMap<ActorId, Site>,
    /// Positive current native route/safety review of each actual engineer.
    pub approaches: BTreeMap<(ActorId, ActorId), Fact<bool>>,
    /// Positive identity retirement from complete legal footprint observation,
    /// not an absent ID, mere timeout or unknown shroud.
    pub retired: BTreeSet<ActorId>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status { Unseen, Threatened, Open, Owned, Unavailable, Unresolved }

fn yes(f: &Fact<bool>) -> bool { f.known() == Some(&true) }
fn no(f: &Fact<bool>) -> bool { f.known() == Some(&false) }

pub fn current(w: &World) -> Option<&AssetFrame> {
    w.asset_ops.as_ref().filter(|f| f.observed_at == w.tick && f.sites.len() <= MAX_SITES
        && f.approaches.len() <= MAX_APPROACHES && f.retired.len() <= MAX_SITES)
}
fn ownership(w: &World, target: ActorId) -> Option<Ownership> {
    w.capture.as_ref().filter(|f| f.observed_at == w.tick)
        .and_then(|f| f.ownership.get(&target)).copied()
}
pub fn status(w: &World, target: ActorId) -> Status {
    if ownership(w,target) == Some(Ownership::Own) { return Status::Owned; }
    if ownership(w,target) == Some(Ownership::Destroyed) { return Status::Unavailable; }
    let Some(frame) = current(w) else { return Status::Unresolved; };
    if frame.retired.contains(&target) { return Status::Unavailable; }
    let Some(s) = frame.sites.get(&target) else { return Status::Unseen; };
    if !yes(&s.visible) { return Status::Unseen; }
    if no(&s.capturable) { return Status::Unavailable; }
    if !yes(&s.capturable) || s.hostile.known().is_none() { return Status::Unresolved; }
    if no(&s.site_safe) || yes(&s.walled) { return Status::Threatened; }
    if yes(&s.site_safe) && no(&s.walled) { Status::Open } else { Status::Unresolved }
}

pub fn security_priority(value: Value, income: bool, distance_sq: u32, local: usize,
    joint: bool) -> Option<i32> {
    if value >= Value::Factory || (income && distance_sq <= 28*28)
        || (value >= Value::Technology && distance_sq <= 28*28)
        || distance_sq <= 20*20 || (joint && local >= 3) {
        Some(value.score() + if income { 35 } else { 0 })
    } else { None }
}
pub fn coalition_candidate(status: Status, hostile: bool, value: Value, local: usize) -> bool {
    status == Status::Threatened || (status == Status::Open && hostile && value.capital() && local >= 3)
}
pub fn muster_capacity(defenders: usize) -> usize { defenders.saturating_sub(3).min(2) }
pub fn retry_delay(failures: u8) -> Tick { 360 * u64::from(failures.clamp(1, 4)) }

pub fn travel_penalty(value: Option<Value>, distance: i32) -> i32 {
    let (near, far) = match value { Some(Value::Yard) => (110i32, 45i32),
        Some(Value::Factory) => (115, 60), _ => (120, 120) };
    let d = distance.max(0);
    d.min(40).saturating_mul(near).saturating_add(d.saturating_sub(40).max(0).saturating_mul(far))
}

// ---- Runtime asset maintenance and disposal (AP022 orders.rs repairs /
// sell_hard_to_hold, dodge.rs sell_doomed_strike_building). Pure policy only:
// the Host reads rules/Health and admits the native command; Runtime owns the
// bounded attempt and its observed effect or refusal settlement.
pub const REPAIR_HEALTH_PERMILLE: i32 = 900;
pub const REPAIR_CORE_PERMILLE: i32 = 950;
pub const REPAIR_REARM_FRAMES: Tick = 900;
pub const SALE_ATTEMPTS: u32 = 3;
pub const SALE_GAP_FRAMES: Tick = 60;
pub const SALE_THREAT_CELLS: i32 = 10;
pub const HOLDLESS_CELLS: i32 = 36;
pub const HOLDLESS_HEALTH: u16 = 120;

/// Native `repair_wrench_allowed`: only a repairable non-occupiable building
/// uses the sidebar wrench. Occupied civilian structures need an engineer.
pub fn repair_wrench_allowed(building: bool, repairable: bool, can_be_occupied: bool) -> bool {
    building && repairable && !can_be_occupied
}

pub fn repair_permille(health: i64, strength: i64) -> Option<i32> {
    if health <= 0 || strength <= 0 || health > strength { return None; }
    i32::try_from(health.checked_mul(1000)?.checked_div(strength)?).ok()
}

/// Native `core_repair_priority`: last yard, other yard, production, income,
/// then power. A building with none of these roles has no early core repair.
pub fn core_repair_priority(yard: bool, last_yard: bool, producer: bool,
    income: bool, power: bool) -> Option<u8> {
    if yard { Some(if last_yard { 0 } else { 1 }) }
    else if producer { Some(2) }
    else if income { Some(3) }
    else if power { Some(4) }
    else { None }
}

/// Native `repairs`: only a building once observed whole is maintained, or a
/// currently targeted core building below 950 permille through the early
/// core-repair pass. A still-under-construction or damaged captured structure
/// never consumes a wrench merely because its health is low.
pub fn repair_ready(permille: i32, whole: bool, targeted: bool, priority: Option<u8>) -> bool {
    if !(1..1000).contains(&permille) { return false; }
    (whole && (permille < REPAIR_HEALTH_PERMILLE
        || targeted && permille < REPAIR_CORE_PERMILLE))
        || (targeted && priority.is_some() && permille < REPAIR_CORE_PERMILLE)
}

/// Native `sell_hard_to_hold`: distant, dying, under current visible attack
/// and not a strategic asset. All four facts are positive requirements.
pub fn sell_hard_to_hold(far: bool, dying: bool, threatened: bool, strategic: bool) -> bool {
    far && dying && threatened && !strategic
}

pub fn sale_eligible(distance: i32, permille: i32, strategic: bool, threatened: bool) -> bool {
    sell_hard_to_hold(distance > HOLDLESS_CELLS,
        (1..=i32::from(HOLDLESS_HEALTH)).contains(&permille), threatened, strategic)
}

/// Native `should_pack_captured_yard`: emergency packing needs material damage
/// and more than one visible attacker, or a nearly destroyed building under
/// any attack. A single passing scout never uproots a forward base.
pub fn should_pack_captured_yard(health_permille: u16, attackers: usize) -> bool {
    (health_permille <= 750 && attackers >= 2)
        || (health_permille <= 400 && attackers >= 1)
}

#[cfg(test)]
mod runtime_asset_policy_tests {
    use super::*;

    #[test]
    fn repair_wrench_excludes_occupied_and_unrepairable_buildings() {
        assert!(repair_wrench_allowed(true, true, false));
        assert!(!repair_wrench_allowed(true, true, true));
        assert!(!repair_wrench_allowed(true, false, false));
        assert!(!repair_wrench_allowed(false, true, false));
    }

    #[test]
    fn core_repair_priority_orders_last_yard_production_income_power() {
        assert_eq!(core_repair_priority(true, true, true, true, true), Some(0));
        assert_eq!(core_repair_priority(true, false, true, true, true), Some(1));
        assert_eq!(core_repair_priority(false, true, true, true, true), Some(2));
        assert_eq!(core_repair_priority(false, false, false, true, true), Some(3));
        assert_eq!(core_repair_priority(false, false, false, false, true), Some(4));
        assert_eq!(core_repair_priority(false, false, false, false, false), None);
    }

    #[test]
    fn repair_requires_whole_history_except_targeted_core_or_power() {
        assert_eq!(repair_permille(500, 1000), Some(500));
        assert_eq!(repair_permille(1001, 1000), None);
        assert_eq!(repair_permille(0, 1000), None);
        assert!(repair_ready(899, true, false, Some(2)));
        assert!(!repair_ready(900, true, false, Some(2)));
        assert!(repair_ready(949, true, true, Some(2)));
        assert!(!repair_ready(950, true, true, Some(2)));
        assert!(!repair_ready(500, false, false, Some(2)));
        assert!(repair_ready(500, false, true, Some(0)));
        assert!(!repair_ready(500, false, true, None));
    }

    #[test]
    fn sale_requires_all_positive_holdless_conditions() {
        assert!(sell_hard_to_hold(true, true, true, false));
        assert!(!sell_hard_to_hold(false, true, true, false));
        assert!(!sell_hard_to_hold(true, false, true, false));
        assert!(!sell_hard_to_hold(true, true, false, false));
        assert!(!sell_hard_to_hold(true, true, true, true));
        assert!(sale_eligible(37, 120, false, true));
        assert!(!sale_eligible(36, 120, false, true));
        assert!(!sale_eligible(37, 121, false, true));
        assert!(!sale_eligible(37, 120, true, true));
        assert!(!sale_eligible(37, 120, false, false));
    }

    #[test]
    fn emergency_pack_thresholds_match_native() {
        assert!(!should_pack_captured_yard(751, 2));
        assert!(should_pack_captured_yard(750, 2));
        assert!(!should_pack_captured_yard(750, 1));
        assert!(should_pack_captured_yard(400, 1));
        assert!(!should_pack_captured_yard(401, 1));
    }
}

/// Score only currently visible rule-resolved asset facts. Unknown values are
/// not substituted with zero; a partial profile remains unresolved.
pub fn capture_priority(w: &World, target: ActorId, from: Cell, short_income: bool) -> Option<i32> {
    let frame = current(w)?;
    if !matches!(status(w,target), Status::Open | Status::Threatened) { return None; }
    let s = frame.sites.get(&target)?;
    let hostile = *s.hostile.known()?;
    let public = *s.public.known()?;
    let foreign = *s.foreign_yard.known()?;
    let easy = *s.easy_capture.known()?;
    let income = *s.income.known()?;
    let repair = *s.repair_or_hospital.known()?;
    let amount = *s.cash_amount.known()?;
    let delay = (*s.cash_delay.known()?).max(1);
    let max_hp = *s.max_health.known()?;
    let hp = *s.health.known()?;
    if hp == 0 || max_hp == 0 || hp > max_hp { return None; }
    let cost = *s.cost.known()?;
    let recurring = (u64::from(amount) * 900 / u64::from(delay)).min(6000) as i32;
    let capital = (u64::from(cost) * u64::from(hp) / u64::from(max_hp)).min(4000) as i32;
    Some(s.value.map_or(10, Value::score) * 100 + capital
        + if hostile && easy {1800} else {0}
        + if foreign {3500} else {0}
        + if public {4500} else {0}
        + if income && short_income {4000} else {0}
        + if recurring > 0 {3000 + recurring.min(4000)} else {0}
        + if repair {1500} else {0}
        + if !hostile {1800} else {0}
        - travel_penalty(s.value, cell_distance(from, s.cell)))
}

/// Existing capture implementation supports positively hostile, currently
/// capturable targets. Nonhostile public structures may be ranked but not
/// passed to a native Capture until that ownership capability is supported.
pub fn admitted(w: &World, actor: ActorId, target: ActorId) -> bool {
    status(w,target) == Status::Open
        && ownership(w,target) == Some(Ownership::Hostile)
        && crate::ra2::capture::eligible(w,actor,target)
        && current(w).and_then(|f| f.approaches.get(&(actor,target))).is_some_and(yes)
}

#[derive(Clone, Copy, Debug)]
struct Sighting { cell: Cell, value: Value, hostile: bool, last_seen: Tick }
#[derive(Default)]
pub struct AssetMemory {
    session: Option<u64>,
    last: Option<Tick>,
    sites: BTreeMap<ActorId, Sighting>,
}
impl AssetMemory {
    /// Caller names the observation subject's session. A rewind or identity
    /// change clears memory. New facts are visible contacts, never fog reads.
    pub fn observe(&mut self, w: &World, session: u64) {
        if self.session != Some(session) || self.last.is_some_and(|at| w.tick < at) {
            *self = Self { session: Some(session), ..Self::default() };
        }
        let Some(f) = current(w) else { return; };
        self.last = Some(w.tick);
        self.sites.retain(|id,s| id.session == session && !f.retired.contains(id)
            && !matches!(ownership(w,*id), Some(Ownership::Own | Ownership::Destroyed))
            && w.tick.saturating_sub(s.last_seen) < TECH_WINDOW);
        for (&id, site) in &f.sites {
            if id.session != session || !yes(&site.visible) || f.retired.contains(&id)
                || matches!(ownership(w,id), Some(Ownership::Own | Ownership::Destroyed)) { continue; }
            if no(&site.capturable) { self.sites.remove(&id); continue; }
            if !yes(&site.capturable) { continue; }
            let (Some(value), Some(&hostile)) = (site.value, site.hostile.known()) else { continue; };
            if self.sites.len() >= MAX_SITES && !self.sites.contains_key(&id) { continue; }
            self.sites.insert(id, Sighting { cell: site.cell, value, hostile, last_seen: w.tick });
        }
    }
    /// Only cells for revisiting, no attackable entity IDs or current ownership
    /// claims. Already visible entries are not re-scouted within this cadence.
    pub fn recon_cells(&self, now: Tick) -> Vec<Cell> {
        let mut ranked: Vec<_> = self.sites.values().filter(|s|
            now >= s.last_seen && (SURVEY_INTERVAL..TECH_WINDOW).contains(&(now - s.last_seen))
                && (!s.hostile || s.value >= Value::Factory || s.value == Value::Public))
            .map(|s| (std::cmp::Reverse(s.value), s.cell)).collect();
        ranked.sort_unstable();
        let mut seen = BTreeSet::new();
        ranked.into_iter().map(|(_, at)| at).filter(|at| seen.insert(*at)).collect()
    }
}

// ---- Captured / forward construction-yard packing (AP022 asset_recovery.rs
// pack L221-292, orders.rs::should_pack_captured_yard L1532-1534). Host owns
// can_repack_yard / deploy-site admission / route witnesses; Runtime owns the
// serialized pending conversion and exact successor identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackFacts {
    pub pending_pack: bool,
    pub own_yards: usize,
    pub construction_yard: bool,
    pub hand_controlled: bool,
    pub orderable: bool,
    pub can_repack_yard: bool,
    pub retry_blocked: bool,
    pub yard_committed: bool,
    pub anchor_exists: bool,
    pub anchor_yard: bool,
    pub remote: bool,
    pub captured: bool,
    pub emergency: bool,
    pub isolated_home: bool,
    pub undeploys_into_makes_yard: bool,
    pub origin_known: bool,
    pub exit_route_safe: bool,
    pub tracked_admits: bool,
}

/// All positive native conditions for one serialized UndeployBuilding request.
/// A packed yard must never be the last yard; captured remote yards are
/// retrieval prizes, and emergency packing additionally requires an isolated
/// damaged yard (orders.rs::should_pack_captured_yard). The post-pack exact
/// new maker identity and native can_repack gate remain mandatory at Host.
pub fn pack_admitted(f: PackFacts) -> bool {
    !f.pending_pack && f.own_yards > 1 && f.construction_yard && !f.hand_controlled
        && f.orderable && f.can_repack_yard && !f.retry_blocked && !f.yard_committed
        && f.anchor_exists && f.anchor_yard && f.remote
        && (f.captured || (f.emergency && f.isolated_home))
        && f.undeploys_into_makes_yard && f.origin_known && f.exit_route_safe
        && f.tracked_admits
}

/// Rule-derived yard-maker check: DeploysInto target must classify as a
/// ConstructionYard; no hard-coded type names.
pub fn makes_a_yard(is_vehicle: bool, deploys_into_construction_yard: bool) -> bool {
    is_vehicle && deploys_into_construction_yard
}

#[cfg(test)]
mod pack_policy_tests {
    use super::*;
    fn base() -> PackFacts {
        PackFacts{pending_pack:false,own_yards:2,construction_yard:true,hand_controlled:false,
            orderable:true,can_repack_yard:true,retry_blocked:false,yard_committed:false,
            anchor_exists:true,anchor_yard:true,remote:true,captured:true,emergency:false,
            isolated_home:true,undeploys_into_makes_yard:true,origin_known:true,
            exit_route_safe:true,tracked_admits:true}
    }
    #[test]
    fn pack_requires_last_yard_protection_and_all_positive_evidence() {
        assert!(pack_admitted(base()));
        assert!(!pack_admitted(PackFacts{own_yards:1,..base()}));
        assert!(!pack_admitted(PackFacts{pending_pack:true,..base()}));
        assert!(!pack_admitted(PackFacts{construction_yard:false,..base()}));
        assert!(!pack_admitted(PackFacts{can_repack_yard:false,..base()}));
        assert!(!pack_admitted(PackFacts{remote:false,..base()}));
        assert!(!pack_admitted(PackFacts{captured:false,..base()}));
        assert!(!pack_admitted(PackFacts{exit_route_safe:false,..base()}));
        assert!(!pack_admitted(PackFacts{anchor_exists:false,..base()}));
        assert!(!pack_admitted(PackFacts{undeploys_into_makes_yard:false,..base()}));
    }
    #[test]
    fn emergency_pack_needs_damage_and_isolation_but_not_capture_provenance() {
        let emergency=PackFacts{captured:false,emergency:true,..base()};
        assert!(pack_admitted(emergency));
        assert!(!pack_admitted(PackFacts{isolated_home:false,..emergency}));
        assert!(!pack_admitted(PackFacts{captured:false,emergency:false,..base()}));
    }
    #[test]
    fn yard_maker_is_rule_driven() {
        assert!(makes_a_yard(true,true));
        assert!(!makes_a_yard(true,false));
        assert!(!makes_a_yard(false,true));
    }
}

/// Exact stock production kind (not the guest's tactical building role).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StrikeFactory {
    #[default]
    None,
    Building,
    Infantry,
    Unit,
    Aircraft,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StrikeFacility {
    pub factory: StrikeFactory,
    pub power: bool,
    pub refinery: bool,
    pub income: bool,
    pub excluded: bool,
}
impl StrikeFacility {
    pub fn critical(self) -> bool {
        self.factory != StrikeFactory::None || self.power || self.refinery || self.income
    }
    pub fn replaces(self, target: Self) -> bool {
        (target.factory == StrikeFactory::None || self.factory == target.factory)
            && (!target.power || self.power)
            && (!target.refinery || self.refinery)
            && (!target.income || self.income)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StrikeWarning {
    pub cell: (u16, u16),
    pub kinds: u8,
    pub radius: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StrikeSite {
    pub actor: ActorId,
    pub cell: (u16, u16),
    pub facility: StrikeFacility,
}

/// AP022 policy, separate from the stock receiver. None for warnings means
/// the public enumeration was incomplete; never infer a safe replacement.
pub fn nuclear_sale_candidate(
    target: StrikeSite,
    hp: i64,
    strength: i64,
    damage: i32,
    warnings: Option<&[StrikeWarning]>,
    sites: &[StrikeSite],
) -> bool {
    let Some(warnings) = warnings else { return false; };
    if target.facility.excluded || hp <= 0 || strength <= 0 || hp > strength
        || damage <= 0 || i128::from(damage) * 100 < i128::from(strength) * 125
        || !warnings.iter().any(|w| w.cell == target.cell && w.kinds & 1 != 0)
        || warnings.iter().any(|w| !(1..=7).contains(&w.kinds) || w.radius == 0)
    {
        return false;
    }
    !target.facility.critical() || sites.iter().any(|site| {
        site.actor != target.actor && site.facility.replaces(target.facility)
            && warnings.iter().all(|w| {
                let distance = site.cell.0.abs_diff(w.cell.0).max(site.cell.1.abs_diff(w.cell.1));
                u32::from(distance) > u32::from(w.radius) + 4
            })
    })
}

/// Immutable native rules; no engine action or strategic value is encoded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EngineerTypeFacts {
    pub building: bool,
    pub repairable: bool,
    pub considered_vehicle: bool,
    pub bridge_hut: bool,
    pub occupiable: bool,
    pub capturable: bool,
}
/// Current legal observation. Foreign mission and warping are deliberately
/// not read; an actor-specific native gate is required before dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineerSiteFacts {
    pub ty: EngineerTypeFacts,
    pub own: bool,
    pub allied: bool,
    pub passive: bool,
    pub ready: bool,
    pub hp: i64,
    pub strength: i64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineerSiteMode { Capture, Repair }

/// AP022 engineering_sites: do not consume an engineer on an intact or
/// not-red own/passive occupiable building. The same raw native facts can
/// support a different guest's repair threshold without changing the Host.
pub fn engineering_site_policy(f: EngineerSiteFacts, condition_red: Option<f64>) -> Option<EngineerSiteMode> {
    if !f.ready || !f.ty.building || !f.ty.repairable || f.ty.considered_vehicle
        || f.ty.bridge_hut || f.hp <= 0 || f.strength <= 0 || f.hp > f.strength {
        return None;
    }
    if f.ty.occupiable && (f.own || f.passive) {
        let red = condition_red.filter(|v| v.is_finite() && (0.0..=1.0).contains(v))?;
        return (f.hp < f.strength && f.hp as f64 <= f.strength as f64 * red)
            .then_some(EngineerSiteMode::Repair);
    }
    (!f.own && !f.allied && f.ty.capturable).then_some(EngineerSiteMode::Capture)
}

/// Prospective stock capture estimate only. Ares/unknown resolved threshold
/// never earns an easy-capture bonus; actual actor pair admission is separate.
pub fn easy_capture_policy(f: EngineerSiteFacts, level: Option<f32>) -> bool {
    if engineering_site_policy(f, None) != Some(EngineerSiteMode::Capture) {
        return false;
    }
    level.is_some_and(|v| v.is_finite() && (0.0..=1.0).contains(&v)
        && f.hp as f64 / f.strength as f64 <= f64::from(v))
}
