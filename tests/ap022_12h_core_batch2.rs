//! AP022 12H test batch 2 — core owner (8 native test constraints).
//!
//! Source-only / NOT_RUN. Spatial-field, strategic-board, combat-result, and
//! mining-memory constraints assert existing public SkyLyn APIs. Fifth-pass
//! update: ap014_graph now directly calls the ported RegionGraph::build and
//! ap013 also asserts Knowledge::compile/profile strength directly. All rows
//! are IMPLEMENTED_SOURCE_NOT_RUN in 12H-TEST-BATCH2-IMPLEMENTED.csv.

use skylyn::core::{Fact, Knowledge, UnitSpec};
use skylyn::ra2::l0::combat::{
    TargetFacts, WeaponEffect, WeaponFacts, WeaponMatch, weapon_match,
};
use skylyn::ra2::l0::intelligence_policy::{
    AIR, CHANNELS, CONTROL, ComplexWeaponModes, GROUND, HostileSource, Layout,
    KnownIntelWitness, MAX_TILES, ObservedWeapon, ProjectileFacts, RegionGraph,
    TileKnowledge as FieldKnowledge,
    WeaponEffect as FieldWeaponEffect, build_field,
};
use skylyn::ra2::l0::mining::RaidDistricts;
use skylyn::ra2::l0::strategic_board_policy::{
    RegionChannels, RegionPolicy, Stall, TileKnowledge, core_pressure, region_policy, sole,
    waiting_for_front,
};

fn air_weapon(range_cells: i32) -> [Option<ObservedWeapon>; 1] {
    [Some(ObservedWeapon {
        range_cells,
        effect: FieldWeaponEffect::Direct,
        projectile: Some(ProjectileFacts {
            anti_ground: false,
            anti_air: true,
        }),
    })]
}

// Native: src/sim/control/spatial_field.rs
// ap014_field_matches_naive_tile_intersection
#[test]
fn skylyn_b2_ap014_field_matches_naive_tile_intersection() {
    // build_field with anti-air hostile weapons produces the same AIR channel
    // counts as the native Accumulator tile-intersection oracle.
    let layout = Layout::new((33, 25)).expect("layout");
    let sources = [
        ((0u16, 0u16), 17i32),
        ((20, 3), 6),
        ((32, 24), 100),
        ((14, 18), 0),
    ];
    let w0 = air_weapon(17);
    let w1 = air_weapon(6);
    let w2 = air_weapon(100);
    let w3 = air_weapon(0);
    let hostile = [
        HostileSource {
            cell: sources[0].0,
            type_known: true,
            building: false,
            operational: true,
            gunner: false,
            weapon_record_count: 1,
            occupied_reach: None,
            occupied_unknown: false,
            operational_unknown: false,
            complex_modes: ComplexWeaponModes::default(),
            weapons: &w0,
        },
        HostileSource {
            cell: sources[1].0,
            type_known: true,
            building: false,
            operational: true,
            gunner: false,
            weapon_record_count: 1,
            occupied_reach: None,
            occupied_unknown: false,
            operational_unknown: false,
            complex_modes: ComplexWeaponModes::default(),
            weapons: &w1,
        },
        HostileSource {
            cell: sources[2].0,
            type_known: true,
            building: false,
            operational: true,
            gunner: false,
            weapon_record_count: 1,
            occupied_reach: None,
            occupied_unknown: false,
            operational_unknown: false,
            complex_modes: ComplexWeaponModes::default(),
            weapons: &w2,
        },
        HostileSource {
            cell: sources[3].0,
            type_known: true,
            building: false,
            operational: true,
            gunner: false,
            weapon_record_count: 1,
            occupied_reach: None,
            occupied_unknown: false,
            operational_unknown: false,
            complex_modes: ComplexWeaponModes::default(),
            weapons: &w3,
        },
    ];
    let snapshot = build_field(99, (33, 25), &[], &hostile, &KnownIntelWitness::unavailable())
        .expect("field");
    let field = snapshot.field;
    for y in 0..layout.height {
        for x in 0..layout.width {
            let left = (x as u32 * layout.side) as i32;
            let top = (y as u32 * layout.side) as i32;
            let right = (left + layout.side as i32 - 1).min(i32::from(layout.extent.0) - 1);
            let bottom = (top + layout.side as i32 - 1).min(i32::from(layout.extent.1) - 1);
            let n = sources
                .iter()
                .filter(|(p, r)| {
                    i32::from(p.0) + r >= left
                        && i32::from(p.0) - r <= right
                        && i32::from(p.1) + r >= top
                        && i32::from(p.1) - r <= bottom
                })
                .count();
            assert_eq!(field.at(layout.center(x, y)).unwrap()[AIR], n as u32);
        }
    }
    assert!(
        Layout::new((u16::MAX, u16::MAX)).is_some_and(|l| l.width * l.height <= MAX_TILES)
    );
}

// Native: src/sim/control/spatial_field.rs
// ap014_rectangles_overlap_clip_and_keep_channels_separate
#[test]
fn skylyn_b2_ap014_rectangles_overlap_clip_and_keep_channels_separate() {
    let layout = Layout::new((19, 17)).expect("layout");
    let w0 = [Some(ObservedWeapon {
        range_cells: 9,
        effect: FieldWeaponEffect::Direct,
        projectile: Some(ProjectileFacts {
            anti_ground: true,
            anti_air: false,
        }),
    })];
    let w1 = [Some(ObservedWeapon {
        range_cells: 1,
        effect: FieldWeaponEffect::Direct,
        projectile: Some(ProjectileFacts {
            anti_ground: true,
            anti_air: false,
        }),
    })];
    let w2 = [Some(ObservedWeapon {
        range_cells: 0,
        effect: FieldWeaponEffect::MindControl,
        projectile: None,
    })];
    let hostile = [
        HostileSource {
            cell: (0, 0),
            type_known: true,
            building: false,
            operational: true,
            gunner: false,
            weapon_record_count: 1,
            occupied_reach: None,
            occupied_unknown: false,
            operational_unknown: false,
            complex_modes: ComplexWeaponModes::default(),
            weapons: &w0,
        },
        HostileSource {
            cell: (9, 9),
            type_known: true,
            building: false,
            operational: true,
            gunner: false,
            weapon_record_count: 1,
            occupied_reach: None,
            occupied_unknown: false,
            operational_unknown: false,
            complex_modes: ComplexWeaponModes::default(),
            weapons: &w1,
        },
        HostileSource {
            cell: (18, 16),
            type_known: true,
            building: false,
            operational: true,
            gunner: false,
            weapon_record_count: 1,
            occupied_reach: None,
            occupied_unknown: false,
            operational_unknown: false,
            complex_modes: ComplexWeaponModes::default(),
            weapons: &w2,
        },
    ];
    let field = build_field(7, (19, 17), &[], &hostile, &KnownIntelWitness::unavailable())
        .expect("field")
        .field;
    assert_eq!(field.at((0, 0)).unwrap()[GROUND], 1);
    assert_eq!(field.at((8, 8)).unwrap()[GROUND], 2);
    assert_eq!(field.at((18, 16)).unwrap()[GROUND], 0);
    assert_eq!(field.at((18, 16)).unwrap()[CONTROL], 1);
    assert!(field.at((19, 0)).is_none());
    assert_eq!(
        field.knowledge_at((0, 0)),
        Some(FieldKnowledge::Unknown)
    );
    assert_eq!(field.layout, layout);
}

// Native: src/sim/control/spatial_field.rs
// ap014_graph_requires_witnessed_leg_and_bounded_probes
#[test]
fn skylyn_b2_ap014_graph_requires_witnessed_leg_and_bounded_probes() {
    let layout = Layout::new((16, 8)).expect("layout");
    let g = RegionGraph::build(layout, 100, |p, water| !water && p.0 != 8, |_, _, _| true);
    assert!(g.ground.is_empty() && g.water.is_empty());
    let g = RegionGraph::build(layout, 100, |_, water| !water, |_, _, _| true);
    assert_eq!(g.ground, vec![(0, 1)]);
    let g = RegionGraph::build(layout, 2, |_, _| true, |_, _, _| true);
    assert!(g.budget_exhausted && g.ground.is_empty() && g.water.is_empty() && g.probes == 2);
}

// Native: src/sim/strategy/assist/strategic_board.rs
// ap017_stall_requires_continuous_samples_and_real_idle_surplus
#[test]
fn skylyn_b2_ap017_stall_requires_continuous_samples_and_real_idle_surplus() {
    let mut stall = Stall::default();
    assert!(!waiting_for_front(20, 9, false));
    assert!(!waiting_for_front(20, 20, true));
    assert!(waiting_for_front(20, 10, false));
    for t in [0, 300, 600] {
        assert!(!stall.sample(t, true));
    }
    assert!(stall.sample(900, true));
    assert!(!stall.sample(1200, false));
    assert!(!stall.sample(1500, true));
    assert!(!stall.sample(2400, true));
}

// Native: src/sim/strategy/assist/strategic_board.rs
// ap017_core_alarm_requires_sole_asset_and_local_compatible_pressure
#[test]
fn skylyn_b2_ap017_core_alarm_requires_sole_asset_and_local_compatible_pressure() {
    assert_eq!(sole(&[]), None);
    assert_eq!(sole(&[7]), Some(7));
    assert_eq!(sole(&[7, 8]), None);
    assert!(!core_pressure(30, 7, false));
    assert!(!core_pressure(0, 0, false));
    assert!(core_pressure(9, 7, false));
    assert!(core_pressure(20, 3, true));
}

// Native: src/sim/strategy/assist/strategic_board.rs
// ap017_board_distinguishes_ore_and_hostile_objectives
#[test]
fn skylyn_b2_ap017_board_distinguishes_ore_and_hostile_objectives() {
    // RegionChannels replaces the native u32 channel array; hostile_asset,
    // ground and friendly map to the same fields; policy == region_policy.
    let mut channels = RegionChannels::default();
    assert_eq!(
        region_policy(channels, TileKnowledge::Explored, 0),
        RegionPolicy::Bypass
    );
    assert_eq!(
        region_policy(channels, TileKnowledge::Visible, 4),
        RegionPolicy::Take
    );
    channels.hostile_asset = 1;
    assert_eq!(
        region_policy(channels, TileKnowledge::Visible, 0),
        RegionPolicy::Raid
    );
    channels.ground = 1;
    assert_eq!(
        region_policy(channels, TileKnowledge::Visible, 0),
        RegionPolicy::Contain
    );
    channels.friendly = 2;
    assert_eq!(
        region_policy(channels, TileKnowledge::Visible, 0),
        RegionPolicy::Contest
    );
    channels.ground = 4;
    assert_eq!(
        region_policy(channels, TileKnowledge::Visible, 0),
        RegionPolicy::Contain
    );
}

// Native: src/rules/ai_knowledge.rs
// ap013_absolute_output_is_not_a_normalized_role
#[test]
fn skylyn_b2_ap013_absolute_output_is_not_a_normalized_role() {
    let knowledge = Knowledge::compile(0x1234, [UnitSpec::new("gun", 300)]);
    assert_eq!(knowledge.profile("gun").unwrap().strength, 300);
    // Weapon-output and airborne-incompatibility assertions use public
    // weapon_match with the same soft (100%) vs plate (1%) armor multipliers.
    let weapon = |armor_multiplier: f64| WeaponFacts {
        effect: WeaponEffect::Direct,
        aa: Some(false),
        ag: Some(true),
        damage: Some(100),
        burst: Some(1),
        rof: Some(30),
        range_leptons: Some(8 * 256),
        minimum_range_leptons: Some(0),
        armor_multiplier: Some(armor_multiplier),
        armor_allows_fire: Some(true),
    };
    let target = TargetFacts {
        airborne: Some(false),
        immune: Some(false),
    };
    let WeaponMatch::Direct(soft) = weapon_match(&weapon(1.0), target) else {
        panic!("soft direct fire");
    };
    let WeaponMatch::Direct(hard) = weapon_match(&weapon(0.01), target) else {
        panic!("hard direct fire");
    };
    assert!(soft.output90_milli > 8 * hard.output90_milli);
    assert!(matches!(
        weapon_match(
            &weapon(1.0),
            TargetFacts {
                airborne: Some(true),
                immune: Some(false),
            }
        ),
        WeaponMatch::Incompatible
    ));
}

// Native: src/sim/strategy/assist/orders/mining.rs
// ap020_p3_recovery_raid_expiry_does_not_depend_on_visibility
#[test]
fn skylyn_b2_ap020_p3_recovery_raid_expiry_does_not_depend_on_visibility() {
    // RaidDistricts::expire removes expired districts and their clear samples
    // purely by tick, without visibility input. clear_samples is private here;
    // expiry/retention is asserted through raid_at/is_empty.
    let mut districts = RaidDistricts::default();
    districts.note_raid(100, (40, 40));
    districts.expire(3699);
    assert!(districts.raid_at((40, 40)));
    districts.expire(3700);
    assert!(!districts.raid_at((40, 40)));
    assert!(districts.is_empty());
}
