//! Living-army availability projection migrated from Legacy
//! `assist/readiness.rs`. Native ownership tables project one fact record per
//! unit; this module partitions temporary, exclusive, borrowed, and detached
//! actors without issuing orders.

use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadinessSlot {
    Aircraft,
    Vehicle,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadinessUnitFacts {
    pub actor: u64,
    pub slot: ReadinessSlot,
    pub controllable: bool,
    pub combat: bool,
    pub points: i32,
    pub in_service: bool,

    pub charge_rotating: bool,
    pub crate_claimed: bool,
    pub crate_returning: bool,
    pub shuttle_carrier_or_passenger: bool,
    pub tracked_task: bool,
    pub superweapon_reserved: bool,
    pub specialist_waypoint: bool,
    pub returning_specialist: bool,
    pub cover_detail: bool,
    pub repair_ifv_pending: bool,
    pub tank_bunker_occupant: bool,

    pub escort_guard: bool,
    pub asset_guard: bool,
    pub mine_clearance_lease: bool,
    pub asset_muster: bool,
    pub joint_operation: bool,

    pub safety_reserved: bool,
    pub out_of_ammo: bool,
    pub field_healer: bool,
    pub native_repair_service: bool,
    pub tracked_hold: bool,
    pub avoid_retreat_hold: bool,
    pub recon_reserved: bool,
    pub warp_in_progress: bool,
    pub superweapon_transition: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadinessProjection {
    pub unavailable: BTreeSet<u64>,
    pub exclusive: BTreeSet<u64>,
    pub detached: BTreeSet<u64>,
    pub borrowed_defenders: BTreeSet<u64>,
}

fn initial_unavailable(unit: ReadinessUnitFacts) -> bool {
    unit.charge_rotating || unit.crate_claimed || unit.crate_returning
        || unit.shuttle_carrier_or_passenger || unit.tracked_task
        || unit.superweapon_reserved || unit.specialist_waypoint
        || unit.returning_specialist || unit.cover_detail
        || unit.repair_ifv_pending || unit.tank_bunker_occupant
}

fn borrowed(unit: ReadinessUnitFacts) -> bool {
    unit.escort_guard || unit.asset_guard || unit.mine_clearance_lease || unit.asset_muster
}

fn native_service(unit: ReadinessUnitFacts) -> bool {
    unit.safety_reserved
        || unit.slot == ReadinessSlot::Aircraft && unit.out_of_ammo
        || unit.field_healer
        || unit.slot == ReadinessSlot::Vehicle && unit.native_repair_service
}

/// Rebuild the readiness sets in the same ownership order as Legacy. Borrowed
/// defenders are recorded before the general borrowed set is made unavailable,
/// so guard strength remains visible without returning to the main army.
pub fn project_readiness(units: &[ReadinessUnitFacts]) -> ReadinessProjection {
    let mut projection = ReadinessProjection::default();
    let mut borrowed_units = BTreeSet::new();

    for unit in units.iter().copied() {
        if initial_unavailable(unit) {
            projection.unavailable.insert(unit.actor);
            projection.exclusive.insert(unit.actor);
        }
        if borrowed(unit) { borrowed_units.insert(unit.actor); }
        if unit.joint_operation { projection.detached.insert(unit.actor); }
        let service = unit.controllable && unit.combat && native_service(unit);
        if service { projection.exclusive.insert(unit.actor); }
        // A unit actually providing a native service is unavailable even
        // when it is not controllable/combat: only the exclusive lease
        // requires controllable combat. Tracked/retreat holds are unavailable
        // for the same reason.
        if native_service(unit) || unit.tracked_hold || unit.avoid_retreat_hold {
            projection.unavailable.insert(unit.actor);
        }
    }

    for unit in units.iter().copied() {
        if unit.combat && unit.controllable && !unit.in_service && unit.points > 0
            && !projection.unavailable.contains(&unit.actor)
            && borrowed_units.contains(&unit.actor)
        {
            projection.borrowed_defenders.insert(unit.actor);
        }
    }
    projection.unavailable.extend(borrowed_units.iter().copied());
    projection.exclusive.extend(borrowed_units);

    for unit in units.iter().copied() {
        if unit.recon_reserved {
            projection.exclusive.insert(unit.actor);
            projection.unavailable.insert(unit.actor);
        }
        if unit.warp_in_progress {
            projection.exclusive.insert(unit.actor);
            projection.unavailable.insert(unit.actor);
        } else if unit.superweapon_transition {
            projection.unavailable.insert(unit.actor);
        }
    }
    projection
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadinessCounts {
    pub roster: usize,
    pub available: usize,
    pub raw_points: i64,
    pub available_points: i64,
    pub attack_members: usize,
}

/// Compact counterpart of Legacy's periodic readiness report. The host marks
/// the actual attack-squad membership and supplies only living census actors.
pub fn readiness_counts(
    units: &[ReadinessUnitFacts],
    projection: &ReadinessProjection,
    attack_members: &BTreeSet<u64>,
) -> ReadinessCounts {
    let mut out = ReadinessCounts::default();
    for unit in units.iter().filter(|unit| unit.combat && unit.points > 0) {
        out.roster = out.roster.saturating_add(1);
        out.raw_points = out.raw_points.saturating_add(i64::from(unit.points));
        let available = unit.controllable
            && !projection.unavailable.contains(&unit.actor)
            && !projection.detached.contains(&unit.actor);
        if available {
            out.available = out.available.saturating_add(1);
            out.available_points = out.available_points.saturating_add(i64::from(unit.points));
            if attack_members.contains(&unit.actor) {
                out.attack_members = out.attack_members.saturating_add(1);
            }
        }
    }
    out
}

#[cfg(test)]
mod round21_readiness_tests {
    use super::*;
    fn unit(actor: u64, slot: ReadinessSlot) -> ReadinessUnitFacts {
        ReadinessUnitFacts { actor, slot, controllable: true, combat: true, points: 100,
            in_service: false, charge_rotating: false, crate_claimed: false,
            crate_returning: false, shuttle_carrier_or_passenger: false, tracked_task: false,
            superweapon_reserved: false, specialist_waypoint: false, returning_specialist: false,
            cover_detail: false, repair_ifv_pending: false, tank_bunker_occupant: false,
            escort_guard: false, asset_guard: false, mine_clearance_lease: false,
            asset_muster: false, joint_operation: false, safety_reserved: false,
            out_of_ammo: false, field_healer: false, native_repair_service: false,
            tracked_hold: false, avoid_retreat_hold: false, recon_reserved: false,
            warp_in_progress: false, superweapon_transition: false }
    }
    #[test]
    fn borrowed_guard_stays_in_borrowed_but_not_available() {
        let mut guard = unit(1, ReadinessSlot::Other);
        guard.escort_guard = true;
        let mut ready = unit(2, ReadinessSlot::Vehicle);
        ready.points = 0;
        let projection = project_readiness(&[guard, ready]);
        assert!(projection.borrowed_defenders.contains(&1));
        assert!(projection.unavailable.contains(&1));
        assert!(projection.exclusive.contains(&1));
        assert!(!projection.borrowed_defenders.contains(&2));
        let counts = readiness_counts(&[guard, ready], &projection, &BTreeSet::new());
        assert_eq!(counts.roster, 1);
        assert_eq!(counts.available, 0);
        assert_eq!(counts.raw_points, 100);
    }
    #[test]
    fn exclusive_disability_needs_controllable_combat_and_native_service() {
        let mut flying = unit(3, ReadinessSlot::Aircraft);
        flying.out_of_ammo = true;
        let mut manual = unit(4, ReadinessSlot::Vehicle);
        manual.controllable = false;
        manual.native_repair_service = true;
        let mut warp = unit(5, ReadinessSlot::Other);
        warp.superweapon_transition = true;
        let projection = project_readiness(&[flying, manual, warp]);
        assert!(projection.exclusive.contains(&3));
        assert!(projection.unavailable.contains(&3));
        assert!(projection.unavailable.contains(&4));
        assert!(!projection.exclusive.contains(&4), "non-controllable service is not a lease");
        assert!(projection.unavailable.contains(&5));
        assert!(!projection.exclusive.contains(&5));
    }
}
