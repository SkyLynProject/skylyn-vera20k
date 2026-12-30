//! Rule-projected weapon effectiveness for Site Risk and siege-counter decisions.
//!
//! This module deliberately does not parse INI or query a live engine. The
//! native adapter resolves the current RuleSet into these typed facts; this
//! pure layer preserves the legacy decision semantics and is independently
//! testable.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WarheadProjection {
    pub mind_control: bool,
    pub locomotor: bool,
    pub ivan_bomb: bool,
    pub parasite: bool,
    pub bomb_disarm: bool,
    pub temporal: bool,
    pub can_fire: bool,
    /// Positive target-specific interaction multiplier, scaled by 1000.
    pub multiplier_milli: u32,
}

impl WarheadProjection {
    pub fn damages_target(self) -> bool {
        !self.mind_control && !self.locomotor && !self.ivan_bomb
            && !self.parasite && !self.bomb_disarm && !self.temporal
            && self.can_fire && self.multiplier_milli > 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectileProjection {
    pub anti_ground: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WeaponProjection {
    pub never_use: bool,
    pub suicide: bool,
    pub damage: i32,
    pub spawner: bool,
    pub range_leptons: i32,
    pub minimum_range_leptons: i32,
    pub anti_ground_projectile: bool,
    pub warhead: Option<WarheadProjection>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MissileProjection {
    pub damage: i32,
    pub warhead: Option<WarheadProjection>,
}


/// Legacy `mind_control_reach`: any usable weapon with a Mind Control
/// Warhead contributes its maximum rounded-up range. Unlike ground damage,
/// it does not require positive weapon damage or an AG projectile.
pub fn mind_control_reach(
    weapons: &[(WeaponProjection, LauncherProjection)],
    leptons_per_cell: i32,
) -> Option<i32> {
    if leptons_per_cell <= 0 { return None; }
    weapons.iter().filter_map(|(weapon, _launcher)| {
        if weapon.never_use
            || !weapon.warhead.is_some_and(|head| head.mind_control)
        {
            return None;
        }
        Some(max_range_cells(weapon.range_leptons, leptons_per_cell))
    }).max()
}

/// Engine-independent facts needed to mirror Legacy `dangerous_battery` and
/// `battery_reach`. `mind_control_reach: Some(0)` still identifies a control
/// building, matching the Legacy Option-based classification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatteryRulesProjection {
    pub is_building: bool,
    pub is_base_defense: bool,
    pub mind_control_reach: Option<i32>,
    pub weapons: Vec<(WeaponProjection, LauncherProjection)>,
}

impl BatteryRulesProjection {
    /// Build a complete battery projection from the weapon facts resolved for
    /// this object. Mind Control classification is derived from the same
    /// observed weapon list, preventing callers from forgetting the control
    /// envelope while still keeping native RuleSet lookup outside this crate.
    pub fn from_weapons(
        is_building: bool,
        is_base_defense: bool,
        weapons: Vec<(WeaponProjection, LauncherProjection)>,
        leptons_per_cell: i32,
    ) -> Self {
        let mind_control_reach = mind_control_reach(&weapons, leptons_per_cell);
        Self { is_building, is_base_defense, mind_control_reach, weapons }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BatteryAssessment {
    pub dangerous: bool,
    pub reach: i32,
}

/// Legacy `ground_reach`: this is the generic AG battery envelope, not
/// target-armour-specific damage. Keep it distinct from `valid_ground_reach`.
pub fn battery_ground_reach(
    weapons: &[(WeaponProjection, LauncherProjection)],
    leptons_per_cell: i32,
) -> i32 {
    if leptons_per_cell <= 0 { return 0; }
    weapons.iter().filter_map(|(weapon, _launcher)| {
        if weapon.never_use || weapon.damage <= 0 || !weapon.anti_ground_projectile {
            return None;
        }
        let range = max_range_cells(weapon.range_leptons, leptons_per_cell);
        (range > 0).then_some(range)
    }).max().unwrap_or(0)
}

/// Mirrors Legacy `dangerous_battery` and `battery_reach` exactly at the
/// projection boundary. Power/operational state is deliberately absent:
/// temporarily unpowered batteries still constrain long-term settlement.
pub fn assess_battery(
    facts: &BatteryRulesProjection,
    leptons_per_cell: i32,
) -> BatteryAssessment {
    let control = facts.mind_control_reach.unwrap_or(0);
    BatteryAssessment {
        dangerous: facts.is_building
            && (facts.is_base_defense || facts.mind_control_reach.is_some()),
        reach: battery_ground_reach(&facts.weapons, leptons_per_cell)
            .max(control.max(0)),
    }
}

/// Resolved launcher rule facts. `spawned_missile` is present only when the
/// launcher's Spawns value resolves to a known missile family in RuleSet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct LauncherProjection {
    pub spawned_missile: Option<MissileProjection>,
}

pub fn max_range_cells(range_leptons: i32, leptons_per_cell: i32) -> i32 {
    if leptons_per_cell <= 0 { return 0; }
    let range = range_leptons.max(0);
    range / leptons_per_cell + i32::from(range % leptons_per_cell != 0)
}

/// Mirrors legacy `effective_ground_warhead`: when a spawner resolves to a
/// missile family, evaluate the missile's real damage/warhead and do not fall
/// back to the launcher's placeholder warhead if that missile is ineffective.
pub fn effective_ground_warhead(
    weapon: WeaponProjection,
    launcher: LauncherProjection,
) -> bool {
    if weapon.spawner {
        if let Some(missile) = launcher.spawned_missile {
            return missile.damage > 0
                && missile.warhead.is_some_and(WarheadProjection::damages_target);
        }
    }
    weapon.warhead.is_some_and(WarheadProjection::damages_target)
}

/// Maximum usable anti-ground reach against this specific target. Gunners
/// are excluded from type-level slots because the legacy path resolves their
/// current occupant weapon separately.
fn weapon_ground_reach(
    weapon: WeaponProjection,
    launcher: LauncherProjection,
    leptons_per_cell: i32,
) -> i32 {
    if leptons_per_cell <= 0 || weapon.never_use || weapon.suicide
        || weapon.damage <= 0 || !weapon.anti_ground_projectile
        || !effective_ground_warhead(weapon, launcher)
        || weapon.minimum_range_leptons >= weapon.range_leptons
    {
        return 0;
    }
    max_range_cells(weapon.range_leptons, leptons_per_cell)
}

/// Type-level weapon slots. Gunner is intentionally excluded: its weapon
/// belongs to the current occupant and must be resolved through observation.
pub fn valid_ground_reach(
    gunner: bool,
    weapons: &[(WeaponProjection, LauncherProjection)],
    leptons_per_cell: i32,
) -> i32 {
    if gunner { return 0; }
    weapons.iter().map(|(weapon, launcher)|
        weapon_ground_reach(*weapon, *launcher, leptons_per_cell)
    ).max().unwrap_or(0)
}

/// Resolve a Gunner's current occupant weapon. `None` means no current
/// occupant weapon is positively observed and therefore contributes no reach.
/// Do not pass the Gunner object's weapon slots here.
pub fn occupant_ground_reach(
    occupant_weapon: Option<(WeaponProjection, LauncherProjection)>,
    leptons_per_cell: i32,
) -> i32 {
    occupant_weapon.map_or(0, |(weapon, launcher)|
        weapon_ground_reach(weapon, launcher, leptons_per_cell)
    )
}


/// Local counter-battery policy migrated from native `siege_counter.rs`
/// L64–212 (battery focus), L467–523 (counter choice/desired count),
/// L608–621 (solo tower veto) and the pure AA corridor helpers L336–406.
/// All inputs are currently observed/rules-resolved facts supplied by the
/// host; none of these functions authorizes or issues a native order.
pub const COUNTER_CAP: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Counter { Standoff, Air, Heavy }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Battery {
    pub id: u64,
    pub cell: (u16, u16),
    pub reach: i32,
    pub nearby_guns: usize,
}

fn battery_distance(a: (u16, u16), b: (u16, u16)) -> i32 {
    i32::from(a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)))
}

/// One currently visible enemy battery fact. The host proves operational
/// status and rule-projected reach; unknown or hidden contacts are omitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryCandidate {
    pub id: u64,
    pub cell: (u16, u16),
    pub reach: i32,
    pub dangerous: bool,
    pub operational: bool,
    pub incident: bool,
    pub clearance: bool,
    pub near_army: bool,
    pub invulnerable: bool,
    pub capture_prize: bool,
}

/// Native `batteries`/`focus`: local relevant battery, then incident,
/// clearance, distance to the current front, longer reach and stable id.
/// `nearby_guns` counts batteries within 16 cells of the chosen one.
pub fn focus_battery(fronts: &[(u16, u16)], rows: &[BatteryCandidate]) -> Option<Battery> {
    let mut guns: Vec<(u64, (u16, u16), i32, bool, bool)> = rows.iter().filter_map(|r| {
        if !r.dangerous || !r.operational || r.invulnerable || r.capture_prize { return None; }
        if r.reach < 7 && !r.clearance { return None; }
        let near_front = fronts.iter().any(|&at| battery_distance(at, r.cell) <= 22);
        (near_front || r.near_army || r.incident || r.clearance)
            .then_some((r.id, r.cell, r.reach, r.incident, r.clearance))
    }).collect();
    guns.sort_unstable_by_key(|&(id, cell, reach, incident, clearance)| (
        !incident, !clearance,
        fronts.iter().map(|&at| battery_distance(cell, at)).min().unwrap_or(0),
        std::cmp::Reverse(reach), id));
    let &(id, cell, reach, _, _) = guns.first()?;
    let nearby_guns = guns.iter().filter(|&&(_, other, _, _, _)|
        battery_distance(other, cell) <= 16).count();
    Some(Battery { id, cell, reach, nearby_guns })
}

/// Rule-projected counters considered for one visible battery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CounterCandidate {
    pub ty: i64,
    pub price: i64,
    pub owned: usize,
    pub flying: bool,
    pub vehicle: bool,
    pub strength: i32,
    /// Current rule/occupant reach of the candidate against the battery.
    pub reach_vs_battery: i32,
    /// The host proves a surveyed/reachable air corridor for this battery.
    pub air_ok: bool,
    /// Native CanBuild + producer + house-ownership facts.
    pub buildable: bool,
}

/// Native `viable`: air with a clear corridor, then true winning-range
/// standoff, then heavy armour as the explicit fallback.
pub fn viable_counter(c: &CounterCandidate, defense_reach: i32) -> Option<(Counter, i32)> {
    if !c.buildable || c.strength <= 0 || c.reach_vs_battery <= 0 { return None; }
    if c.flying { return c.air_ok.then_some((Counter::Air, c.reach_vs_battery)); }
    if c.reach_vs_battery > defense_reach.saturating_add(1) {
        return Some((Counter::Standoff, c.reach_vs_battery));
    }
    (c.vehicle && c.strength >= 600).then_some((Counter::Heavy, c.reach_vs_battery))
}

pub fn desired_count(kind: Counter, reach: i32, towers: usize) -> usize {
    let base = match kind { Counter::Standoff => 2, Counter::Air => 3, Counter::Heavy => 6 };
    // Per-kind caps from native desired count: standoff is capped at four,
    // air at five and heavy armour at eight.
    let cap = match kind { Counter::Standoff => COUNTER_CAP, Counter::Air => 5, Counter::Heavy => 8 };
    (base + usize::from(reach >= 11) + usize::from(towers >= 3)).min(cap)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CounterChoice { pub ty: i64, pub kind: Counter, pub range: i32, pub price: i64 }

/// Native `choice` ordering with max-by-key: standoff outranks hazardous air
/// which outranks heavy armour; then longer range/strength; then fewer owned,
/// lower price and smaller stable type id.
pub fn choose_counter(candidates: &[CounterCandidate], defense_reach: i32) -> Option<CounterChoice> {
    candidates.iter().filter(|c| c.price > 0).filter_map(|c| {
        let (kind, range) = viable_counter(c, defense_reach)?;
        let priority = match kind { Counter::Standoff => 3u8, Counter::Air => 2, Counter::Heavy => 1 };
        Some(((priority, range, if kind == Counter::Heavy { c.strength } else { 0 },
            std::cmp::Reverse(c.owned), std::cmp::Reverse(c.price), std::cmp::Reverse(c.ty)),
            CounterChoice { ty: c.ty, kind, range, price: c.price }))
    }).max_by_key(|(key, _)| *key).map(|(_, choice)| choice)
}

/// Native `avoid_solo_tower_attack` L608–621: a single ground unit whose
/// reach does not outrange a dangerous operational tower (reach >= 7) must
/// not take a solo Attack; synchronized charges and standoff/air are the
/// commanders' paths and are represented by the caller's inputs.
pub fn avoid_solo_tower_attack(hostile_range: i32, friendly_range: i32,
    dangerous_operational: bool, flying: bool) -> bool {
    dangerous_operational && !flying && hostile_range >= 7
        && friendly_range <= hostile_range.saturating_add(1)
}

/// Native `aa_margin` L336–341: fixed buildings need a foundation-sized safety
/// margin around the AA reach; mobile guns only need two cells.
pub fn aa_margin(is_building: bool, max_foundation: u16) -> i32 {
    if is_building { 2 + i32::from(max_foundation.max(1)) } else { 2 }
}

/// Native `surveyed_air_leg` L372–382: sample the already revealed corridor
/// at most every four cells; unknown territory never proves an AA-free leg.
pub fn surveyed_air_leg(from: (u16, u16), to: (u16, u16),
    in_playfield: impl Fn((u16, u16)) -> bool, revealed: impl Fn((u16, u16)) -> bool) -> bool {
    let dx = i32::from(to.0) - i32::from(from.0);
    let dy = i32::from(to.1) - i32::from(from.1);
    let n = ((dx.abs().max(dy.abs()) + 3) / 4).max(1);
    (0..=n).all(|i| {
        let (Ok(x), Ok(y)) = (u16::try_from(i32::from(from.0) + dx * i / n),
            u16::try_from(i32::from(from.1) + dy * i / n)) else { return false; };
        in_playfield((x, y)) && revealed((x, y))
    })
}

/// Native `surveyed_air_target` L384–391: the target must be visible and two
/// of its four 8-cell approaches must be revealed. A visible tower alone
/// does not prove the absence of AA outside the scout's view.
pub fn surveyed_air_target(to: (u16, u16), visible: impl Fn((u16, u16)) -> bool,
    in_playfield: impl Fn((u16, u16)) -> bool, revealed: impl Fn((u16, u16)) -> bool) -> bool {
    if !visible(to) { return false; }
    [(8i32, 0i32), (-8, 0), (0, 8), (0, -8)].into_iter().filter_map(|(dx, dy)| {
        let x = u16::try_from(i32::from(to.0) + dx).ok()?;
        let y = u16::try_from(i32::from(to.1) + dy).ok()?;
        in_playfield((x, y)).then(|| revealed((x, y)))
    }).filter(|seen| *seen).take(2).count() >= 2
}

/// Native `air_sortie_safe` L396–406 facts. Outbound and return legs are
/// separate because an airport-bound sortie must also get home.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AirSortieFacts {
    pub out_of_ammo: bool,
    pub surveyed_target: bool,
    pub surveyed_outbound: bool,
    pub surveyed_return: bool,
    pub safe_outbound: bool,
    pub safe_return: bool,
    pub airport_bound: bool,
    pub dock_known: bool,
}

pub fn air_sortie_safe(f: AirSortieFacts) -> bool {
    if f.out_of_ammo || !f.surveyed_target || !f.surveyed_outbound || !f.safe_outbound {
        return false;
    }
    if f.airport_bound { f.dock_known && f.surveyed_return && f.safe_return } else { true }
}

/// Leg clearance for a fixed envelope list, reusing site_risk::safe_leg.
pub fn air_leg_safe(guns: &[crate::ra2::l0::site_risk::Envelope],
    from: (u16, u16), to: (u16, u16)) -> bool {
    crate::ra2::l0::site_risk::safe_leg(guns, from, to, false)
}

/// Native `siege_counter.rs::next_air_cursor` L719–721: cyclic cursor over
/// the current mobile-air list, returning 0 for an empty list.
pub fn next_air_cursor(cursor: usize, len: usize) -> usize {
    if len == 0 { 0 } else { (cursor % len + 1) % len }
}

/// Native `composition.rs::siege_range` L3656–3681 over resolved weapon
/// projections. Burst/ROF and full armor interaction are not present in
/// `WeaponProjection`; the positive damage/warhead/AG gate is preserved
/// conservatively and missing projections never create range. This is a rule
/// classification only, not a firing permission.
pub fn siege_range(gunner: bool, weapons: &[(WeaponProjection, LauncherProjection)],
    leptons_per_cell: i32) -> i32 {
    if gunner || leptons_per_cell <= 0 { return 0; }
    weapons.iter().filter_map(|(weapon, launcher)| {
        if weapon.never_use || weapon.suicide { return None; }
        if weapon.minimum_range_leptons >= weapon.range_leptons { return None; }
        let direct = !weapon.spawner && weapon.anti_ground_projectile
            && weapon.damage > 0 && effective_ground_warhead(*weapon, *launcher);
        let missile = weapon.spawner && launcher.spawned_missile.is_some_and(|m|
            m.damage > 0 && m.warhead.is_some_and(WarheadProjection::damages_target));
        (direct || missile).then(|| max_range_cells(weapon.range_leptons, leptons_per_cell))
    }).max().unwrap_or(0)
}

/// Rule facts for native `composition.rs::ground_siege_type` L3685–3690.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SiegePlatform {
    pub vehicle: bool,
    pub naval: bool,
    pub jumpjet: bool,
    pub balloon_hover: bool,
    pub spawned: bool,
    pub resource_gatherer: bool,
    pub speed: i32,
    pub airborne: bool,
    pub gunner: bool,
}
pub fn ground_siege_type(platform: SiegePlatform,
    weapons: &[(WeaponProjection, LauncherProjection)], leptons_per_cell: i32) -> bool {
    platform.vehicle && !platform.naval && !platform.jumpjet && !platform.balloon_hover
        && !platform.spawned && !platform.resource_gatherer && platform.speed > 0
        && !platform.airborne && siege_range(platform.gunner, weapons, leptons_per_cell) >= 8
}

/// Native `advanced.rs::counter_native_matches` L571–579 over the pure
/// counter goal/mission vocabulary. `None` means no current native mission;
/// only exact Attack+target or Move+destination matches are accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CounterGoal { Attack { target: u64 }, Move { cell: (u16, u16) }, Stop }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CounterMission { Attack, Move, None, Other }
pub fn counter_native_matches(goal: CounterGoal, mission: Option<CounterMission>,
    attack: Option<u64>, destination: Option<(u16, u16)>) -> bool {
    match goal {
        CounterGoal::Attack { target } => mission == Some(CounterMission::Attack) && attack == Some(target),
        CounterGoal::Move { cell } => mission == Some(CounterMission::Move) && destination == Some(cell),
        CounterGoal::Stop => false,
    }
}

/// Native `advanced.rs::counter_prefix_safe` L583–592: review only the
/// currently observed route prefix; self-steps are ignored and any veto
/// rejects the whole prefix. Empty routes are safe without calling `allowed`.
pub fn counter_prefix_safe(from: (u16, u16), route: &[(u16, u16)],
    mut allowed: impl FnMut((u16, u16), (u16, u16)) -> bool) -> bool {
    let mut last = from;
    for &next in route {
        if next == last { continue; }
        if !allowed(last, next) { return false; }
        last = next;
    }
    true
}

/// Native `advanced.rs::core_output_gap` L156–158: positive current HP with
/// insufficient ready output is an output gap; None/0 HP never claims one.
pub fn core_output_gap(hp: Option<i32>, ready_output: u64) -> bool {
    hp.is_some_and(|v| v > 0 && ready_output < (v as u64).saturating_mul(1000))
}
/// Native `advanced.rs::core_relief_slot` L163–165: at most one observed
/// approaching responder is credited; real ready fire is always a slot.
pub fn core_relief_slot(gap: bool, ready: bool, pending: usize) -> bool {
    gap && (ready || pending == 0)
}
#[cfg(test)]
mod tests {
    use super::*;

    fn head() -> WarheadProjection {
        WarheadProjection {
            mind_control: false, locomotor: false, ivan_bomb: false,
            parasite: false, bomb_disarm: false, temporal: false,
            can_fire: true, multiplier_milli: 1000,
        }
    }
    fn weapon() -> WeaponProjection {
        WeaponProjection {
            never_use: false, suicide: false, damage: 100, spawner: false,
            range_leptons: 18, minimum_range_leptons: 5,
            anti_ground_projectile: true, warhead: Some(head()),
        }
    }

    #[test]
    fn range_rounds_up_and_clamps_negative_values() {
        assert_eq!(max_range_cells(18, 10), 2);
        assert_eq!(max_range_cells(20, 10), 2);
        assert_eq!(max_range_cells(-1, 10), 0);
        assert_eq!(max_range_cells(20, 0), 0);
    }

    #[test]
    fn spawner_uses_resolved_missile_warhead_not_placeholder() {
        let mut launcher = weapon();
        launcher.spawner = true;
        launcher.warhead = Some(WarheadProjection { can_fire: false, ..head() });
        let resolved = LauncherProjection {
            spawned_missile: Some(MissileProjection { damage: 50, warhead: Some(head()) }),
        };
        assert!(effective_ground_warhead(launcher, resolved));
    }

    #[test]
    fn ineffective_resolved_missile_does_not_fall_back_to_placeholder() {
        let mut launcher = weapon();
        launcher.spawner = true;
        launcher.warhead = Some(head());
        let resolved = LauncherProjection {
            spawned_missile: Some(MissileProjection {
                damage: 50,
                warhead: Some(WarheadProjection { can_fire: false, ..head() }),
            }),
        };
        assert!(!effective_ground_warhead(launcher, resolved));
    }

    #[test]
    fn spawner_without_resolved_family_keeps_normal_weapon_semantics() {
        let mut gun = weapon();
        gun.spawner = true;
        assert!(effective_ground_warhead(gun, LauncherProjection::default()));
    }

    #[test]
    fn valid_reach_applies_projectile_warhead_minimum_range_and_gunner_gates() {
        let good = (weapon(), LauncherProjection::default());
        assert_eq!(valid_ground_reach(false, &[good], 10), 2);
        assert_eq!(valid_ground_reach(true, &[good], 10), 0);

        let mut no_ring = weapon();
        no_ring.minimum_range_leptons = no_ring.range_leptons;
        assert_eq!(valid_ground_reach(false, &[(no_ring, LauncherProjection::default())], 10), 0);

        let mut aa_only = weapon();
        aa_only.anti_ground_projectile = false;
        assert_eq!(valid_ground_reach(false, &[(aa_only, LauncherProjection::default())], 10), 0);
    }

    #[test]
    fn special_warheads_and_zero_interaction_are_not_ground_damage() {
        let mut w = weapon();
        w.warhead = Some(WarheadProjection { mind_control: true, ..head() });
        assert_eq!(valid_ground_reach(false, &[(w, LauncherProjection::default())], 10), 0);
        w.warhead = Some(WarheadProjection { multiplier_milli: 0, ..head() });
        assert_eq!(valid_ground_reach(false, &[(w, LauncherProjection::default())], 10), 0);
    }

    #[test]
    fn gunner_reach_uses_only_current_occupant_weapon() {
        let occupant = weapon();
        assert_eq!(valid_ground_reach(true, &[(occupant, LauncherProjection::default())], 10), 0);
        assert_eq!(
            occupant_ground_reach(Some((occupant, LauncherProjection::default())), 10),
            2
        );
        assert_eq!(occupant_ground_reach(None, 10), 0);
    }

    #[test]
    fn invalid_current_occupant_weapon_does_not_create_gunner_reach() {
        let mut occupant = weapon();
        occupant.never_use = true;
        assert_eq!(
            occupant_ground_reach(Some((occupant, LauncherProjection::default())), 10),
            0
        );
    }


    #[test]
    fn battery_rules_match_legacy_building_and_control_classification() {
        let gun = weapon();
        let base = BatteryRulesProjection {
            is_building: true, is_base_defense: true,
            mind_control_reach: None,
            weapons: vec![(gun, LauncherProjection::default())],
        };
        let assessment = assess_battery(&base, 10);
        assert!(assessment.dangerous);
        assert_eq!(assessment.reach, 2);

        let control_tower = BatteryRulesProjection {
            is_building: true, is_base_defense: false,
            mind_control_reach: Some(7), weapons: Vec::new(),
        };
        let assessment = assess_battery(&control_tower, 10);
        assert!(assessment.dangerous);
        assert_eq!(assessment.reach, 7);

        let mobile_control_unit = BatteryRulesProjection {
            is_building: false, is_base_defense: false,
            mind_control_reach: Some(7), weapons: Vec::new(),
        };
        assert!(!assess_battery(&mobile_control_unit, 10).dangerous);
    }

    #[test]
    fn battery_reach_is_max_of_generic_ground_and_control_range() {
        let gun = weapon();
        let facts = BatteryRulesProjection {
            is_building: true, is_base_defense: true,
            mind_control_reach: Some(1),
            weapons: vec![(gun, LauncherProjection::default())],
        };
        assert_eq!(assess_battery(&facts, 10).reach, 2);

        let facts = BatteryRulesProjection {
            mind_control_reach: Some(9), ..facts
        };
        assert_eq!(assess_battery(&facts, 10).reach, 9);
    }

    #[test]
    fn battery_ground_reach_does_not_apply_target_specific_warhead_filter() {
        let mut gun = weapon();
        gun.warhead = Some(WarheadProjection { can_fire: false, ..head() });
        assert_eq!(battery_ground_reach(&[(gun, LauncherProjection::default())], 10), 2);
        assert_eq!(valid_ground_reach(false, &[(gun, LauncherProjection::default())], 10), 0);
    }


    #[test]
    fn mind_control_reach_uses_warhead_not_damage_or_projectile() {
        let mut control = weapon();
        control.damage = 0;
        control.anti_ground_projectile = false;
        control.warhead = Some(WarheadProjection {
            mind_control: true, ..head()
        });
        assert_eq!(
            mind_control_reach(&[(control, LauncherProjection::default())], 10),
            Some(2)
        );
    }

    #[test]
    fn mind_control_reach_preserves_some_zero_and_excludes_never_use() {
        let mut control = weapon();
        control.range_leptons = 0;
        control.warhead = Some(WarheadProjection {
            mind_control: true, ..head()
        });
        assert_eq!(
            mind_control_reach(&[(control, LauncherProjection::default())], 10),
            Some(0)
        );
        control.never_use = true;
        assert_eq!(
            mind_control_reach(&[(control, LauncherProjection::default())], 10),
            None
        );
    }


    #[test]
    fn battery_projection_derives_mind_control_from_its_weapon_slots() {
        let mut control = weapon();
        control.damage = 0;
        control.anti_ground_projectile = false;
        control.warhead = Some(WarheadProjection {
            mind_control: true, ..head()
        });
        let facts = BatteryRulesProjection::from_weapons(
            true, false, vec![(control, LauncherProjection::default())], 10,
        );
        assert_eq!(facts.mind_control_reach, Some(2));
        let assessment = assess_battery(&facts, 10);
        assert!(assessment.dangerous);
        assert_eq!(assessment.reach, 2);
    }

    #[test]
    fn battery_projection_does_not_classify_mobile_control_units_as_batteries() {
        let mut control = weapon();
        control.warhead = Some(WarheadProjection {
            mind_control: true, ..head()
        });
        let facts = BatteryRulesProjection::from_weapons(
            false, false, vec![(control, LauncherProjection::default())], 10,
        );
        assert_eq!(facts.mind_control_reach, Some(2));
        assert!(!assess_battery(&facts, 10).dangerous);
    }


    fn battery_row(id: u64, x: u16, y: u16, reach: i32) -> BatteryCandidate {
        BatteryCandidate { id, cell: (x, y), reach, dangerous: true, operational: true,
            incident: false, clearance: false, near_army: false, invulnerable: false, capture_prize: false }
    }

    #[test]
    fn focus_battery_prefers_local_incident_then_reach_and_counts_nearby_guns() {
        let fronts = [(20u16, 20u16)];
        let mut far = battery_row(1, 70, 70, 12);
        far.near_army = false; // 50+ cells from the front and no local witness
        let local_short = battery_row(2, 30, 20, 8);
        let mut local_long = battery_row(3, 28, 20, 14);
        let mut incident = battery_row(4, 24, 20, 9);
        incident.incident = true;
        // Incident beats longer reach; an unpowered or invulnerable battery is
        // not operational and never becomes the focus.
        let focus = focus_battery(&fronts, &[far, local_short, local_long, incident]).unwrap();
        assert_eq!(focus.id, 4);
        assert_eq!(focus.reach, 9);
        assert_eq!(focus.nearby_guns, 4 - 1); // local_short/local_long/incident are within 16 of each other; far excluded
        local_long.operational = false;
        assert_eq!(focus_battery(&fronts, &[local_long]).map(|b| b.id), None);
        local_long.operational = true;
        assert_eq!(focus_battery(&fronts, &[local_long, local_short]).map(|b| b.id), Some(3));
        // Reach below 7 needs clearance or control; plain short tower is not a target.
        let short = battery_row(5, 21, 20, 6);
        assert_eq!(focus_battery(&fronts, &[short]), None);
        let mut cleared = short;
        cleared.clearance = true;
        assert_eq!(focus_battery(&fronts, &[cleared]).map(|b| b.id), Some(5));
    }

    #[test]
    fn counter_choice_ranks_standoff_air_heavy_and_counts_are_bounded() {
        let base = CounterCandidate { ty: 10, price: 800, owned: 0, flying: false, vehicle: false,
            strength: 300, reach_vs_battery: 0, air_ok: false, buildable: true };
        let standoff = CounterCandidate { ty: 12, price: 900, reach_vs_battery: 9, owned: 1, ..base };
        let heavy = CounterCandidate { ty: 11, price: 900, vehicle: true, strength: 600, reach_vs_battery: 6, owned: 0, ..base };
        let air = CounterCandidate { ty: 13, price: 700, flying: true, air_ok: true, reach_vs_battery: 8, owned: 2, ..base };
        let damaged_air = CounterCandidate { air_ok: false, ..air };
        let too_short = CounterCandidate { reach_vs_battery: 5, ..base };
        // Standoff outranks clear air, which outranks heavy armour.
        assert_eq!(choose_counter(&[heavy, air, standoff], 6).map(|c| c.kind), Some(Counter::Standoff));
        assert_eq!(choose_counter(&[heavy, air], 6).map(|c| c.kind), Some(Counter::Air));
        assert_eq!(choose_counter(&[heavy, damaged_air, too_short], 6).map(|c| c.ty), Some(11));
        // A non-standoff candidate with reach <= defense+1 must be heavy vehicle.
        let light = CounterCandidate { reach_vs_battery: 6, vehicle: false, strength: 900, ..base };
        assert_eq!(viable_counter(&light, 6), None);
        assert_eq!(viable_counter(&standoff, 6), Some((Counter::Standoff, 9)));
        assert_eq!(choose_counter(&[], 6), None);
        // Candidate reach equal to the tower reach + 1 is not winning range.
        let edge = CounterCandidate { reach_vs_battery: 7, ..base };
        assert_eq!(viable_counter(&edge, 6), None);
        assert_eq!(desired_count(Counter::Standoff, 10, 1), 2);
        assert_eq!(desired_count(Counter::Standoff, 11, 3), 4);
        assert_eq!(desired_count(Counter::Air, 11, 3), 5);
        assert_eq!(desired_count(Counter::Heavy, 11, 3), 8);
    }

    #[test]
    fn solo_tower_veto_matches_threat_range_and_privileges_standoff_or_air() {
        // 16 from Ring(15).threat_reach, 7 from Ring(6): tower reach >= 7 and
        // own reach <= tower+1 blocks the solo attack.
        assert!(avoid_solo_tower_attack(16, 7, true, false));
        assert!(avoid_solo_tower_attack(7, 8, true, false));
        // Winning range (> tower+1), aircraft, low towers, and non-dangerous
        // targets are not blocked by this rule.
        assert!(!avoid_solo_tower_attack(16, 18, true, false));
        assert!(!avoid_solo_tower_attack(16, 7, true, true));
        assert!(!avoid_solo_tower_attack(6, 3, true, false));
        assert!(!avoid_solo_tower_attack(16, 7, false, false));
    }

    #[test]
    fn air_sortie_clearance_surveys_target_and_both_legs() {
        let in_map = |c: (u16, u16)| c.0 < 200 && c.1 < 200;
        let revealed_all = |_: (u16, u16)| true;
        assert!(surveyed_air_leg((10, 10), (30, 10), in_map, revealed_all));
        assert!(surveyed_air_target((30, 10), |c| c == (30, 10), in_map, revealed_all));
        // Two of four approaches revealed is enough; one is not.
        let revealed_right = |c: (u16, u16)| c.0 == 38;
        assert!(!surveyed_air_target((30, 10), |_| true, in_map, revealed_right));
        let revealed_right_down = |c: (u16, u16)| c.0 == 38 || c.1 == 18;
        assert!(surveyed_air_target((30, 10), |_| true, in_map, revealed_right_down));
        // Farther cells reveal holes in the corridor.
        let hole = |c: (u16, u16)| c.0 != 22;
        assert!(!surveyed_air_leg((10, 10), (30, 10), in_map, hole));
        let base = AirSortieFacts { out_of_ammo: false, surveyed_target: true,
            surveyed_outbound: true, surveyed_return: true, safe_outbound: true,
            safe_return: true, airport_bound: true, dock_known: true };
        assert!(air_sortie_safe(base));
        assert!(!air_sortie_safe(AirSortieFacts { out_of_ammo: true, ..base }));
        assert!(!air_sortie_safe(AirSortieFacts { surveyed_return: false, ..base }));
        assert!(!air_sortie_safe(AirSortieFacts { dock_known: false, ..base }));
        assert!(!air_sortie_safe(AirSortieFacts { safe_outbound: false, ..base }));
        // A persistent (non-airport-bound) aircraft does not require a return dock.
        let persistent = AirSortieFacts { airport_bound: false, dock_known: false, surveyed_return: false, safe_return: false, ..base };
        assert!(air_sortie_safe(persistent));
        assert_eq!(aa_margin(true, 2), 4);
        assert_eq!(aa_margin(false, 0), 2);
        let guns = [crate::ra2::l0::site_risk::Envelope { at: (20, 10), reach: 5 }];
        assert!(air_leg_safe(&guns, (10, 10), (30, 10)) == false);
        assert!(air_leg_safe(&[], (10, 10), (30, 10)));
    }
}
