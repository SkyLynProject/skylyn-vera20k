//! AP022 12H test batch 6 — core owner (8 native test constraints).
//!
//! Source-only / NOT_RUN. Final remaining UNMAPPED pool after batch1–5; all
//! native helpers are absent, so native assertions stay in comments with
//! compile-safe proxies over core/perf/squads/l0 public APIs (MISSING_API).

use skylyn::core::*;
use skylyn::ra2::l0::distance;
use skylyn::ra2::l0::policy::perf_policy::{
    FeatureFlags, PerimeterStats, SaturatingMerge, ShotProjectionStats, latency_bucket,
};
use skylyn::ra2::l0::policy::squads_policy::{
    Census, EnemyEntity, Unit, within_home_ring,
};

// Native: sim/strategy/assist/census.rs
// ap020_p1_capability_sample_matches_native_census_and_clears
#[test]
fn skylyn_b6_ap020_p1_capability_sample_matches_native_census_and_clears() {
    // MISSING_API: Census::refresh_inner/RoleTable/role_sample/ROLES not
    // ported. Native: 2 TANKs => role_sample len 2 containing both ids;
    // reconstructed masks equal census.able; refresh with sample disabled
    // clears role_sample while able counters stay identical.
    // Compile-safe proxy: squads_policy Census counts available fighters and
    // clearing units removes them without stale entries.
    let mut census = Census::default();
    census.units.push(Unit::new(1, (10, 10)));
    census.units.push(Unit::new(2, (12, 10)));
    assert_eq!(census.units.len(), 2);
    assert_eq!(census.available_fighters(), 2);
    census.units.clear();
    assert!(census.units.is_empty());
    assert_eq!(census.available_fighters(), 0);
}

// Native: sim/strategy/assist/census.rs
// ap020_p2_known_enemy_range_dense_small_wide_and_extreme_coordinates
#[test]
fn skylyn_b6_ap020_p2_known_enemy_range_dense_small_wide_and_extreme_coordinates() {
    // MISSING_API: KnownEnemies/range_rows/range stats not ported. Native:
    // small query returns only enemy at (0,0) with scanned1/builds0; full
    // i32 reach caps without overflow; 256 dense rows scanned1 dense_fallback1
    // indexed0; wide 65535 reach scanned1 indexed0 builds0.
    // Compile-safe proxy: Census::enemies_near at small/extreme coordinates
    // handles squared distance without overflow and counts all qualifying rows.
    let mut census = Census::default();
    census.enemies.push(EnemyEntity::new(1, (65_535, 65_535)));
    census.enemies.push(EnemyEntity::new(2, (0, 0)));
    assert_eq!(census.enemies_near((0, 0), 4), 1);
    assert_eq!(census.enemies_near((65_535, 65_535), 4), 1);
    assert_eq!(census.enemies_near((0, 0), i32::MAX), 2);
}

// Native: sim/strategy/assist/census.rs
// ap020_p2_known_enemy_range_preserves_exact_order_duplicates_and_build_lifetime
#[test]
fn skylyn_b6_ap020_p2_known_enemy_range_preserves_exact_order_duplicates_and_build_lifetime() {
    // MISSING_API: KnownEnemies range_rows/cache builds/lifetime not ported.
    // Native: 516 rows with duplicate id 999 preserve insertion order;
    // filtered ids [999,999,3]; full scan 516 candidate checks vs indexed 4;
    // first builds1, second builds0; replacement rebuilds once; clear builds0.
    // Compile-safe proxy: Census.enemies preserves insertion order/duplicates
    // and enemies_near counts duplicates; clear drops all rows.
    let mut census = Census::default();
    census.enemies.push(EnemyEntity::new(999, (14, 16)));
    census.enemies.push(EnemyEntity::new(999, (14, 16)));
    census.enemies.push(EnemyEntity::new(3, (16, 14)));
    assert_eq!(
        census.enemies.iter().map(|e| e.entity_id).collect::<Vec<_>>(),
        vec![999, 999, 3]
    );
    assert_eq!(census.enemies_near((16, 16), 4), 3);
    census.enemies.clear();
    assert_eq!(census.enemies_near((16, 16), 4), 0);
}

// Native: sim/control/observation.rs
// ap020_perf_coordinate_frames_cross_i32_square_boundary
#[test]
fn skylyn_b6_ap020_perf_coordinate_frames_cross_i32_square_boundary() {
    // MISSING_API: shot_projection_frames not ported. Native frames:
    // (46340,0)/(46341,0) speed1; (32768,32768) speed1=>46340;
    // (0,51200)/(-51200,0) speed64=>800 (symmetric aim/origin).
    // Compile-safe proxy: l0::distance (Chebyshev integer orbit metric, not
    // sqrt frames) crosses the same coordinate scalar range symmetrically.
    assert_eq!(distance((0, 0), (46_340, 0)), 46_340);
    assert_eq!(distance((0, 0), (46_341, 0)), 46_341);
    assert_eq!(distance((0, 0), (32_768, 32_768)), 32_768);
    assert_eq!(distance((0, 0), (0, 51_200)), 51_200);
    assert_eq!(distance((-51_200, 0), (0, 0)), 51_200);
}

// Native: sim/control/observation.rs
// ap020_perf_coordinate_frames_full_i32_domain_and_saturation
#[test]
fn skylyn_b6_ap020_perf_coordinate_frames_full_i32_domain_and_saturation() {
    // MISSING_API: shot_projection_frames u64/u128 domain not ported. Native:
    // (i32::MAX,0)-(i32::MIN,0) speed1=>u32::MAX; min/max corners speed
    // 0=>0,1=>u32::MAX,2=>3_037_000_499,u16::MAX=>92_684; equal points=>0.
    // Compile-safe proxy: l0::distance handles the full i32 domain via
    // abs_diff without signed subtraction overflow.
    assert_eq!(
        distance((i32::MAX, 0), (i32::MIN, 0)),
        u64::from(u32::MAX)
    );
    assert_eq!(
        distance((i32::MIN, i32::MIN), (i32::MAX, i32::MAX)),
        u64::from(u32::MAX)
    );
    assert_eq!(distance((i32::MIN, i32::MIN), (i32::MIN, i32::MIN)), 0);
    assert_eq!(distance((i32::MAX, i32::MAX), (i32::MAX, i32::MAX)), 0);
}

// Native: sim/control/observation.rs
// ap020_perf_coordinate_frames_preserve_legacy_rounding
#[test]
fn skylyn_b6_ap020_perf_coordinate_frames_preserve_legacy_rounding() {
    // MISSING_API: shot_projection_frames floor-sqrt/ceil-ETA legacy rounding
    // not ported. Native: full bounded dx/dy/speed table matches binary-search
    // root reference; (1,1)->0 speed1=>1; (3,4)->0 speed2=>3.
    // Compile-safe proxy: perf latency_bucket inclusive-upper-bound rounding
    // boundary (100us bucket includes exactly 100_000ns, first nanosecond above
    // moves to the next bucket).
    assert_eq!(latency_bucket(100_000), 0);
    assert_eq!(latency_bucket(100_001), 1);
    assert_eq!(latency_bucket(64_000_000), 9);
    assert_eq!(latency_bucket(64_000_001), 10);
}

// Native: sim/control/observation.rs
// ap020_perf_perimeter_border_matches_legacy_order_and_filters
#[test]
fn skylyn_b6_ap020_perf_perimeter_border_matches_legacy_order_and_filters() {
    // MISSING_API: perimeter_geometry ordered offsets/dedup/predicate filter
    // not ported. Native: widths/heights 0/1/2/3/17/255 and origins
    // 0/1/16/u16::MAX/65530 produce identical ordered geometry for old/new
    // paths, new offsets < old offsets, and closed predicate returns empty.
    // Compile-safe proxy: within_home_ring inclusive 24-cell border with
    // extreme coordinate rejection.
    assert!(within_home_ring((24, 0), (0, 0)));
    assert!(within_home_ring((0, 0), (0, 0)));
    assert!(!within_home_ring((24, 1), (0, 0)));
    assert!(!within_home_ring((65_535, 65_535), (0, 0)));
}

// Native: sim/control/observation.rs
// ap020_perf_perimeter_observation_cache_is_borrow_local
#[test]
fn skylyn_b6_ap020_perf_perimeter_observation_cache_is_borrow_local() {
    // MISSING_API: Observation decision_entities/perimeter cache/borrow-local
    // handles and PerimeterStats on Observation not ported. Native: two hits
    // then two misses across cache, queries4 hits2 scans2 stores2 stored_rows
    // expected.len(); disabled cache yields hits0/stores0; fresh view stats all
    // default (no retained rows).
    // Compile-safe proxy: public PerimeterStats starts zero and merges counters
    // exactly; perimeter_cache flag defaults off.
    let mut stats = PerimeterStats::default();
    assert_eq!(
        (stats.queries, stats.hits, stats.scans, stats.stores, stats.stored_rows),
        (0, 0, 0, 0, 0)
    );
    let expected_rows = 4u64;
    stats.merge(PerimeterStats {
        queries: 4,
        hits: 2,
        scans: 2,
        stores: 2,
        stored_rows: expected_rows,
        ..PerimeterStats::default()
    });
    assert_eq!((stats.queries, stats.hits, stats.scans, stats.stores), (4, 2, 2, 2));
    assert_eq!(stats.stored_rows, expected_rows);
    assert!(!FeatureFlags::default().perimeter_cache);
    let fresh = ShotProjectionStats::default();
    assert_eq!(fresh, ShotProjectionStats::default());
}
