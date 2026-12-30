//! Capability-supply receipt aggregation migrated from Legacy
//! `assist/capability_receipt.rs`. It reuses host-projected contribution masks
//! and never credits a queued, held, or merely proposed product as live supply.

use std::collections::BTreeMap;

pub const CAPABILITY_ROLES: usize = 7;
pub type Coverage = [u32; CAPABILITY_ROLES];

fn add_mask(counts: &mut Coverage, mask: u8) {
    for role in 0..CAPABILITY_ROLES {
        if mask & (1u8 << role) != 0 {
            counts[role] = counts[role].saturating_add(1);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PotentialProfile {
    NotCombat,
    DynamicGunner,
    NoProfile,
    Static(u8),
}

/// Static profile only. A Gunner's actual contribution depends on its current
/// passenger and therefore cannot be inferred from its type-level table.
pub fn potential_profile(
    combat: bool,
    gunner: bool,
    weights: Option<&[u16; CAPABILITY_ROLES]>,
    role_floor: u16,
) -> PotentialProfile {
    if !combat { return PotentialProfile::NotCombat; }
    if gunner { return PotentialProfile::DynamicGunner; }
    let Some(weights) = weights else { return PotentialProfile::NoProfile; };
    let mut mask = 0u8;
    for (role, weight) in weights.iter().enumerate() {
        if *weight >= role_floor { mask |= 1u8 << role; }
    }
    PotentialProfile::Static(mask)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapabilitySlot {
    Infantry,
    Vehicle,
    Aircraft,
    Ship,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapabilitySquadRole {
    Defend,
    Scout,
    Harass,
    Attack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapabilityUnitFacts {
    pub actor: u64,
    pub available: bool,
    pub main_available: bool,
    pub detached: bool,
    pub scout: bool,
    pub elite: bool,
    pub slot: CapabilitySlot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoverageRecord {
    pub actor: u64,
    pub mask: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct CapabilitySquad<'a> {
    pub id: u64,
    pub role: CapabilitySquadRole,
    pub members: &'a [u64],
}

fn eligible(role: CapabilitySquadRole, unit: CapabilityUnitFacts) -> bool {
    match role {
        CapabilitySquadRole::Defend => unit.available && !unit.detached,
        CapabilitySquadRole::Scout => {
            unit.available && !unit.detached && unit.scout && !unit.elite
        }
        CapabilitySquadRole::Harass => unit.main_available
            && matches!(unit.slot, CapabilitySlot::Infantry | CapabilitySlot::Vehicle),
        CapabilitySquadRole::Attack => unit.main_available,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SquadCoverage {
    pub eligible_members: usize,
    pub coverage: Coverage,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CapabilityReceipt {
    pub sampled: Coverage,
    pub available: Coverage,
    pub main: Coverage,
    pub coverage_records: usize,
    pub missing_actors: usize,
    pub squads: BTreeMap<u64, SquadCoverage>,
}

pub fn aggregate_capability_receipt(
    records: &[CoverageRecord],
    units: &[CapabilityUnitFacts],
    squads: &[CapabilitySquad<'_>],
) -> CapabilityReceipt {
    let census: BTreeMap<_, _> = units.iter().copied()
        .map(|unit| (unit.actor, unit))
        .collect();
    let mut receipt = CapabilityReceipt {
        coverage_records: records.len(),
        squads: squads.iter().map(|squad| (squad.id, SquadCoverage::default())).collect(),
        ..CapabilityReceipt::default()
    };
    for record in records {
        add_mask(&mut receipt.sampled, record.mask);
        let Some(unit) = census.get(&record.actor).copied() else {
            receipt.missing_actors = receipt.missing_actors.saturating_add(1);
            continue;
        };
        if unit.available { add_mask(&mut receipt.available, record.mask); }
        if unit.main_available { add_mask(&mut receipt.main, record.mask); }
        for squad in squads {
            if !squad.members.contains(&record.actor) || !eligible(squad.role, unit) {
                continue;
            }
            let row = receipt.squads.entry(squad.id).or_default();
            row.eligible_members = row.eligible_members.saturating_add(1);
            add_mask(&mut row.coverage, record.mask);
        }
    }
    receipt
}

#[cfg(test)]
mod round21_capability_tests {
    use super::*;
    #[test]
    fn potential_profile_separates_not_combat_dynamic_gunner_and_static_floor() {
        let weights = [1000, 900, 249, 250, 0, 0, 0];
        assert_eq!(potential_profile(false, false, Some(&weights), 250), PotentialProfile::NotCombat);
        assert_eq!(potential_profile(true, true, Some(&weights), 250), PotentialProfile::DynamicGunner);
        assert_eq!(potential_profile(true, false, None, 250), PotentialProfile::NoProfile);
        let PotentialProfile::Static(mask) = potential_profile(true, false, Some(&weights), 250) else {
            panic!("static profile");
        };
        assert_eq!(mask, 0b0000_1011);
    }
    #[test]
    fn aggregate_counts_only_unit_eligibility_and_reports_missing_actors() {
        let records = [CoverageRecord { actor: 1, mask: 0b11 }, CoverageRecord { actor: 2, mask: 0b01 },
            CoverageRecord { actor: 99, mask: 0b111 }];
        let units = [
            CapabilityUnitFacts { actor: 1, available: true, main_available: true, detached: false,
                scout: false, elite: false, slot: CapabilitySlot::Vehicle },
            CapabilityUnitFacts { actor: 2, available: false, main_available: false, detached: false,
                scout: true, elite: false, slot: CapabilitySlot::Infantry },
        ];
        let squads = [
            CapabilitySquad { id: 10, role: CapabilitySquadRole::Attack, members: &[1, 2] },
            CapabilitySquad { id: 11, role: CapabilitySquadRole::Scout, members: &[1, 2] },
        ];
        let r = aggregate_capability_receipt(&records, &units, &squads);
        assert_eq!(r.coverage_records, 3);
        assert_eq!(r.missing_actors, 1);
        assert_eq!(r.sampled, [3, 2, 1, 0, 0, 0, 0]);
        assert_eq!(r.available, [1, 1, 0, 0, 0, 0, 0]);
        assert_eq!(r.main, [1, 1, 0, 0, 0, 0, 0]);
        assert_eq!(r.squads[&10].eligible_members, 1);
        assert_eq!(r.squads[&10].coverage, [1, 1, 0, 0, 0, 0, 0]);
        assert_eq!(r.squads[&11].eligible_members, 0,
            "detached/unavailable scout cannot fill a squad");
    }
}

