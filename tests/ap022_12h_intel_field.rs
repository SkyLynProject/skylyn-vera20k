//! AP-014 F4: witnessed intelligence field + RegionGraph construction.
//! Source-only assertions; compile/test execution is NOT_RUN in Round 18.

use skylyn::ra2::l0::intelligence_policy::{
    AIR, ComplexWeaponModes, FRIENDLY, GRAPH_PROBES, GROUND, HOSTILE_ASSET, HostileSource,
    KnownIntelWitness, Layout, MAX_SOURCES, OWN_ASSET, ObservedWeapon, OwnSource,
    ProjectileFacts, RegionGraph, TileKnowledge, WeaponEffect, build_field,
};

fn ground_weapon(range_cells: i32) -> [Option<ObservedWeapon>; 1] {
    [Some(ObservedWeapon {
        range_cells,
        effect: WeaponEffect::Direct,
        projectile: Some(ProjectileFacts {
            anti_ground: true,
            anti_air: false,
        }),
    })]
}

fn all_ground_map(layout: Layout, budget: usize) -> KnownIntelWitness {
    let mut witness = KnownIntelWitness::with_budget(budget);
    for x in 0..layout.extent.0 {
        for y in 0..layout.extent.1 {
            witness.witness_ground_cell((x, y));
        }
    }
    for y in 0..layout.height {
        for x in 0..layout.width {
            let a = layout.center(x, y);
            if x + 1 < layout.width {
                witness.witness_ground_link(a, layout.center(x + 1, y));
            }
            if y + 1 < layout.height {
                witness.witness_ground_link(a, layout.center(x, y + 1));
            }
        }
    }
    witness
}

#[test]
fn witnessed_known_ground_map_builds_field_and_region_edges() {
    let extent: (u16, u16) = (24, 16);
    let layout = Layout::new(extent).expect("layout");
    let witness = all_ground_map(layout, 1000);
    let own = [OwnSource { cell: (4, 4), building: true }];
    let weapons = ground_weapon(6);
    let hostile = [HostileSource {
        cell: (12, 4),
        type_known: true,
        building: false,
        operational: true,
        gunner: false,
        weapon_record_count: 1,
        occupied_reach: None,
        occupied_unknown: false,
        operational_unknown: false,
        complex_modes: ComplexWeaponModes::default(),
        weapons: &weapons,
    }];
    let snapshot = build_field(300, extent, &own, &hostile, &witness).expect("field");
    assert_eq!(snapshot.own, 1);
    assert_eq!(snapshot.hostile, 1);
    assert!(!snapshot.truncated);
    assert_eq!(snapshot.known_tiles, layout.tile_count());
    assert_eq!(snapshot.field.knowledge_at((4, 4)), Some(TileKnowledge::Visible));
    let own_tile = snapshot.field.at((4, 4)).expect("own tile");
    assert_eq!(own_tile[FRIENDLY], 1);
    assert_eq!(own_tile[OWN_ASSET], 1);
    assert!(snapshot.field.covered_tiles(GROUND) > 0);
    let hostile_tile = snapshot.field.at((12, 4)).expect("hostile tile");
    assert!(hostile_tile[GROUND] >= 1);
    assert_eq!(hostile_tile[AIR], 0);
    let expected_edges =
        (layout.width - 1) * layout.height + layout.width * (layout.height - 1);
    assert_eq!(snapshot.graph.ground.len(), expected_edges);
    assert!(snapshot.graph.ground.contains(&(0, 1)));
    assert!(snapshot.graph.ground.contains(&(0, 3)));
    assert!(snapshot.graph.water.is_empty());
    assert!(snapshot.graph.witnessed);
    assert!(!snapshot.graph.is_unknown());
    assert!(snapshot.graph.ground_witnessed);
    assert!(!snapshot.graph.ground_unknown);
    assert!(!snapshot.graph.water_witnessed);
    assert!(snapshot.graph.water_unknown);
    assert!(!snapshot.graph.budget_exhausted);
    assert!(snapshot.graph.probes > 0 && snapshot.graph.probes <= 1000);
}

#[test]
fn water_legs_require_both_cell_witness_and_reachability_link() {
    let layout = Layout::new((16, 8)).expect("layout");
    let mut witness = KnownIntelWitness::with_budget(100);
    for x in 4..=12 {
        witness.witness_water_cell((x, 4));
    }
    witness.witness_water_link((4, 4), (12, 4));
    let snapshot = build_field(1, (16, 8), &[], &[], &witness).expect("field");
    assert_eq!(snapshot.graph.water, vec![(0, 1)]);
    assert!(snapshot.graph.ground.is_empty());
    assert_eq!(snapshot.graph.probes, 9);
    assert!(snapshot.graph.witnessed);
    assert!(!snapshot.graph.budget_exhausted);
    assert!(snapshot.graph.water_witnessed);
    assert!(!snapshot.graph.water_unknown);
    assert!(!snapshot.graph.ground_witnessed);
    assert!(snapshot.graph.ground_unknown);
    assert_eq!(snapshot.field.knowledge_at(layout.center(0, 0)), Some(TileKnowledge::Visible));
    assert_eq!(snapshot.field.knowledge_at(layout.center(1, 0)), Some(TileKnowledge::Visible));

    let mut no_link = KnownIntelWitness::with_budget(100);
    for x in 4..=12 {
        no_link.witness_water_cell((x, 4));
    }
    let snapshot = build_field(1, (16, 8), &[], &[], &no_link).expect("field");
    assert!(snapshot.graph.water.is_empty());
    assert!(snapshot.graph.ground.is_empty());
    assert!(snapshot.graph.is_unknown());
    assert!(snapshot.graph.budget_exhausted);
    assert!(snapshot.graph.ground_unknown);
    assert!(snapshot.graph.water_unknown);
    assert_eq!(snapshot.graph.probes, 0);
}

#[test]
fn probe_budget_exhaustion_is_explicit_and_bounded() {
    let layout = Layout::new((16, 8)).expect("layout");
    let mut witness = KnownIntelWitness::with_budget(2);
    for x in 4..=12 {
        witness.witness_ground_cell((x, 4));
    }
    witness.witness_ground_link((4, 4), (12, 4));
    let snapshot = build_field(5, (16, 8), &[], &[], &witness).expect("field");
    assert!(snapshot.graph.witnessed);
    assert!(snapshot.graph.budget_exhausted);
    assert_eq!(snapshot.graph.probes, 2);
    assert!(snapshot.graph.ground.is_empty());
    assert!(snapshot.graph.water.is_empty());
    assert!(snapshot.graph.ground_witnessed);
    assert!(snapshot.graph.water_unknown);
    // Field visibility is sampled independently from the graph probe budget.
    assert_eq!(snapshot.known_tiles, 2);
    assert_eq!(snapshot.field.knowledge_at(layout.center(0, 0)), Some(TileKnowledge::Visible));
    assert_eq!(snapshot.field.knowledge_at(layout.center(1, 0)), Some(TileKnowledge::Visible));

    // Ground-only domain: at the exact ceiling the completed ground edge is
    // kept and no unavailable water leg consumes probes.
    let mut exact = KnownIntelWitness::with_budget(9);
    for x in 4..=12 {
        exact.witness_ground_cell((x, 4));
    }
    exact.witness_ground_link((4, 4), (12, 4));
    let snapshot = build_field(5, (16, 8), &[], &[], &exact).expect("field");
    assert!(!snapshot.graph.budget_exhausted);
    assert_eq!(snapshot.graph.probes, 9);
    assert_eq!(snapshot.graph.ground, vec![(0, 1)]);
    assert!(snapshot.graph.water.is_empty());
    assert!(snapshot.graph.ground_witnessed);
    assert!(snapshot.graph.water_unknown);

    // Both domains witnessed: the ground leg consumes exactly 9 probes and
    // the following water leg is explicitly exhausted, keeping the ground edge.
    let mut both = KnownIntelWitness::with_budget(9);
    for x in 4..=12 {
        both.witness_ground_cell((x, 4));
        both.witness_water_cell((x, 4));
    }
    both.witness_ground_link((4, 4), (12, 4));
    both.witness_water_link((4, 4), (12, 4));
    let snapshot = build_field(5, (16, 8), &[], &[], &both).expect("field");
    assert!(snapshot.graph.budget_exhausted);
    assert_eq!(snapshot.graph.probes, 9);
    assert_eq!(snapshot.graph.ground, vec![(0, 1)]);
    assert!(snapshot.graph.water.is_empty());
    assert!(snapshot.graph.ground_witnessed && snapshot.graph.water_witnessed);

    assert_eq!(KnownIntelWitness::with_budget(usize::MAX).probes_budget, GRAPH_PROBES);
    assert!(RegionGraph::default().is_unknown());
}

#[test]
fn unknown_cells_block_legs_and_memory_alone_is_not_sight() {
    let mut missing_center = KnownIntelWitness::with_budget(100);
    for x in 4..=11 {
        missing_center.witness_ground_cell((x, 4));
    }
    missing_center.witness_ground_link((4, 4), (12, 4));
    let snapshot = build_field(7, (16, 8), &[], &[], &missing_center).expect("field");
    assert_eq!(snapshot.field.knowledge_at((4, 4)), Some(TileKnowledge::Visible));
    assert_eq!(snapshot.field.knowledge_at((12, 4)), Some(TileKnowledge::Unknown));
    assert_eq!(snapshot.known_tiles, 1);
    assert!(snapshot.graph.ground.is_empty());
    assert!(snapshot.graph.witnessed);
    assert!(!snapshot.graph.budget_exhausted);
    assert!(snapshot.graph.probes > 0);

    let mut explored_only = KnownIntelWitness::with_budget(100);
    for x in 4..=11 {
        explored_only.witness_ground_cell((x, 4));
    }
    explored_only.observe_explored((12, 4));
    explored_only.witness_ground_link((4, 4), (12, 4));
    let snapshot = build_field(7, (16, 8), &[], &[], &explored_only).expect("field");
    assert_eq!(snapshot.field.knowledge_at((12, 4)), Some(TileKnowledge::Explored));
    assert!(snapshot.graph.ground.is_empty());
    assert!(snapshot.graph.witnessed);
    assert!(!snapshot.graph.budget_exhausted);
}

#[test]
fn hidden_tile_is_not_inferred_from_visible_neighbours() {
    let witness_layout = Layout::new((24, 16)).expect("layout");
    let mut witness = KnownIntelWitness::with_budget(1000);
    for x in 4..=12 {
        witness.witness_ground_cell((x, 4));
    }
    witness.witness_ground_link((4, 4), (12, 4));
    // A link to the hidden tile without its cell witnesses must not create an edge.
    witness.witness_ground_link((12, 4), (20, 4));
    let snapshot = build_field(11, (24, 16), &[], &[], &witness).expect("field");
    assert_eq!(snapshot.field.knowledge_at((4, 4)), Some(TileKnowledge::Visible));
    assert_eq!(snapshot.field.knowledge_at((12, 4)), Some(TileKnowledge::Visible));
    assert_eq!(snapshot.field.knowledge_at((20, 4)), Some(TileKnowledge::Unknown));
    assert_eq!(snapshot.known_tiles, 2);
    assert_eq!(snapshot.graph.ground, vec![(0, 1)]);
    assert!(snapshot.graph.ground.iter().all(|&(a, b)| a != 2 && b != 2 && a != 5 && b != 5));
    let hidden = snapshot.field.at((20, 4)).expect("hidden tile still in map");
    assert!(hidden.iter().all(|&value| value == 0));
    assert_eq!(witness_layout.tile_count(), 6);
}

#[test]
fn missing_zone_grid_is_explicit_unknown_not_safe_empty_map() {
    let mut witness = KnownIntelWitness::with_budget(100);
    for x in 4..=12 {
        witness.witness_ground_cell((x, 4));
    }
    witness.witness_ground_link((4, 4), (12, 4));
    witness.zone_grid = false;
    assert!(!witness.cell_known((4, 4), false));
    assert!(!witness.connected((4, 4), (12, 4), false));
    let snapshot = build_field(13, (16, 8), &[], &[], &witness).expect("field");
    assert!(snapshot.graph.is_unknown());
    assert!(snapshot.graph.budget_exhausted);
    assert_eq!(snapshot.graph.probes, 0);
    assert!(snapshot.graph.ground.is_empty());
    assert!(snapshot.graph.water.is_empty());
    assert!(snapshot.graph.ground_unknown && snapshot.graph.water_unknown);
    // Visible cells still inform Field knowledge; they never fake graph edges.
    assert_eq!(snapshot.field.knowledge_at((4, 4)), Some(TileKnowledge::Visible));
    assert!(snapshot.known_tiles >= 1);

    let none = KnownIntelWitness::unavailable();
    let snapshot = build_field(13, (16, 8), &[], &[], &none).expect("field");
    assert!(snapshot.graph.is_unknown());
    assert!(snapshot.graph.budget_exhausted);
    assert_eq!(snapshot.graph.probes, 0);
    assert!(snapshot.graph.ground_unknown && snapshot.graph.water_unknown);
    assert_eq!(snapshot.known_tiles, 0);
    assert_eq!(snapshot.field.knowledge_at((4, 4)), Some(TileKnowledge::Unknown));
}

#[test]
fn empty_sources_and_empty_graph_are_not_proof_of_safety() {
    let layout = Layout::new((16, 8)).expect("layout");
    // Legal zone grid exists, but no cell or leg is witnessed: empty edges
    // are missing witnesses, never proof of safety or disconnection.
    let witness = KnownIntelWitness::with_budget(100);
    let snapshot = build_field(17, (16, 8), &[], &[], &witness).expect("field");
    assert_eq!(snapshot.own, 0);
    assert_eq!(snapshot.hostile, 0);
    assert_eq!(snapshot.known_tiles, 0);
    assert!(snapshot.graph.is_unknown());
    assert!(snapshot.graph.budget_exhausted);
    assert_eq!(snapshot.graph.probes, 0);
    assert!(snapshot.graph.ground_unknown && snapshot.graph.water_unknown);
    assert!(snapshot.graph.ground.is_empty());
    assert!(snapshot.graph.water.is_empty());
    for y in 0..layout.height {
        for x in 0..layout.width {
            let center = layout.center(x, y);
            assert_eq!(snapshot.field.knowledge_at(center), Some(TileKnowledge::Unknown));
            assert!(snapshot.field.at(center).expect("tile").iter().all(|&v| v == 0));
        }
    }
    assert!(build_field(17, (0, 0), &[], &[], &witness).is_none());
    assert!(build_field(17, (0, 8), &[], &[], &witness).is_none());
    assert!(Layout::new((0, 8)).is_none());
}

#[test]
fn cross_boundary_witness_and_sources_are_ignored() {
    let mut witness = KnownIntelWitness::with_budget(100);
    for x in 4..=12 {
        witness.witness_ground_cell((x, 4));
    }
    witness.witness_ground_link((4, 4), (12, 4));
    witness.witness_ground_cell((200, 200));
    witness.witness_ground_link((4, 4), (200, 200));
    witness.observe_explored((201, 201));
    let outside = [OwnSource { cell: (100, 100), building: true }];
    let snapshot = build_field(19, (16, 8), &outside, &[], &witness).expect("field");
    assert_eq!(snapshot.own, 0);
    assert!(snapshot.field.at((100, 100)).is_none());
    assert!(snapshot.field.at((200, 200)).is_none());
    assert_eq!(snapshot.graph.ground, vec![(0, 1)]);
    assert!(snapshot.graph.ground.iter().all(|&(a, b)| a < 2 && b < 2));
    assert_eq!(snapshot.field.knowledge_at((4, 4)), Some(TileKnowledge::Visible));
    assert_eq!(snapshot.field.knowledge_at((12, 4)), Some(TileKnowledge::Visible));
    assert_eq!(snapshot.field.covered_tiles(FRIENDLY), 0);
}

#[test]
fn source_cap_is_bounded_and_marks_truncation() {
    let mut own = Vec::with_capacity(MAX_SOURCES + 1);
    for i in 0..=MAX_SOURCES {
        own.push(OwnSource {
            cell: ((i % 16) as u16, ((i / 16) % 8) as u16),
            building: false,
        });
    }
    assert_eq!(own.len(), MAX_SOURCES + 1);
    let snapshot = build_field(
        23,
        (16, 8),
        &own,
        &[],
        &KnownIntelWitness::with_budget(100),
    )
    .expect("field");
    assert_eq!(snapshot.own, MAX_SOURCES);
    assert!(snapshot.truncated);
}

#[test]
fn from_witnesses_keeps_probe_ceiling_and_adjacency_validation() {
    let layout = Layout::new((16, 8)).expect("layout");
    let graph = RegionGraph::from_witnesses(
        layout,
        &[(0, 1), (0, 0), (0, 2), (1, 0)],
        &[(0, 1), (0, 1)],
        GRAPH_PROBES + 5,
        false,
    );
    assert_eq!(graph.ground, vec![(0, 1), (1, 0)]);
    assert_eq!(graph.water, vec![(0, 1)]);
    assert_eq!(graph.probes, GRAPH_PROBES);
    assert!(graph.budget_exhausted);
    assert!(graph.witnessed);
    assert!(graph.ground_witnessed && graph.water_witnessed);
    assert!(!graph.ground_unknown && !graph.water_unknown);
}

#[test]
fn unknown_weapon_slots_are_unresolved_not_silent() {
    let weapons = [
        None,
        Some(ObservedWeapon {
            range_cells: 2,
            effect: WeaponEffect::Direct,
            projectile: Some(ProjectileFacts {
                anti_ground: true,
                anti_air: false,
            }),
        }),
    ];
    let missing: [Option<ObservedWeapon>; 0] = [];
    let hostile = [
        HostileSource {
            cell: (4, 4),
            type_known: true,
            building: false,
            operational: true,
            gunner: false,
            weapon_record_count: 3,
            occupied_reach: None,
            occupied_unknown: false,
            operational_unknown: false,
            complex_modes: ComplexWeaponModes::default(),
            weapons: &weapons,
        },
        HostileSource {
            cell: (12, 4),
            type_known: true,
            building: false,
            operational: true,
            gunner: false,
            weapon_record_count: 1,
            occupied_reach: None,
            occupied_unknown: false,
            operational_unknown: false,
            complex_modes: ComplexWeaponModes::default(),
            weapons: &missing,
        },
    ];
    let snapshot = build_field(80, (16, 8), &[], &hostile, &KnownIntelWitness::unavailable())
        .expect("field");
    // Slot 0 None + slot 2 declared-but-missing on source 1, slot 0 missing
    // on source 2: all three are explicit unknown slots, never silent.
    assert_eq!(snapshot.unknown_weapon_slots, 3);
    assert!(snapshot.truncated);
    assert!(snapshot.field.at((4, 4)).expect("tile")[UNRESOLVED] >= 1);
    assert!(snapshot.field.at((4, 4)).expect("tile")[GROUND] >= 1);
    assert!(snapshot.field.at((12, 4)).expect("tile")[UNRESOLVED] >= 1);
    assert_eq!(snapshot.hostile, 2);
}

#[test]
fn occupied_unknown_and_operational_unknown_are_conservative() {
    let ground = ground_weapon(3);
    let occupied = [HostileSource {
        cell: (4, 4),
        type_known: true,
        building: true,
        operational: true,
        gunner: false,
        weapon_record_count: 1,
        occupied_reach: None,
        occupied_unknown: true,
        operational_unknown: false,
        complex_modes: ComplexWeaponModes::default(),
        weapons: &ground,
    }];
    let snapshot = build_field(81, (16, 8), &[], &occupied, &KnownIntelWitness::unavailable())
        .expect("field");
    let tile = snapshot.field.at((4, 4)).expect("tile");
    assert!(snapshot.unknown_sources >= 1);
    assert_eq!(tile[HOSTILE_ASSET], 1);
    assert!(tile[UNRESOLVED] >= 1);
    assert!(tile[GROUND] >= 1);

    let none_weapon: [Option<ObservedWeapon>; 1] = [None];
    let op_unknown = [HostileSource {
        cell: (12, 4),
        type_known: true,
        building: true,
        operational: false,
        gunner: false,
        weapon_record_count: 1,
        occupied_reach: None,
        occupied_unknown: false,
        operational_unknown: true,
        complex_modes: ComplexWeaponModes::default(),
        weapons: &none_weapon,
    }];
    let snapshot = build_field(81, (16, 8), &[], &op_unknown, &KnownIntelWitness::unavailable())
        .expect("field");
    let tile = snapshot.field.at((12, 4)).expect("tile");
    assert!(snapshot.unknown_sources >= 1);
    assert!(snapshot.unknown_weapon_slots >= 1);
    assert!(snapshot.truncated);
    assert!(tile[UNRESOLVED] >= 1);
}

#[test]
fn known_ground_without_reach_witness_is_unknown_not_witnessed_empty_graph() {
    let mut witness = KnownIntelWitness::with_budget(100);
    for x in 4..=12 {
        witness.witness_ground_cell((x, 4));
    }
    // No ground_links (no GroundReachBetween witness) and no water links.
    let snapshot = build_field(82, (16, 8), &[], &[], &witness).expect("field");
    assert!(snapshot.graph.is_unknown());
    assert!(snapshot.graph.ground_unknown && snapshot.graph.water_unknown);
    assert!(!snapshot.graph.ground_witnessed && !snapshot.graph.water_witnessed);
    assert!(snapshot.graph.budget_exhausted);
    assert_eq!(snapshot.graph.probes, 0);
    assert!(snapshot.graph.ground.is_empty());
    assert!(snapshot.graph.water.is_empty());
    // Field walkability/visibility is still present; only reach is Unknown.
    assert!(snapshot.known_tiles >= 1);
}
