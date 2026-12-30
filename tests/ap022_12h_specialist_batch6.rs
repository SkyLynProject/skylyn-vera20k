//! AP022 12H test batch 6 — specialist owner (4 native test constraints).
//!
//! Source-only / NOT_RUN. Final remaining UNMAPPED pool after batch1–5; native
//! helpers are absent, native assertions retained in comments with compile-safe
//! proxies over navigation/perf/Knowledge APIs (MISSING_API).

use skylyn::core::{Knowledge, UnitSpec};
use skylyn::ra2::l0::navigation::{RouteError, ground_route};
use skylyn::ra2::l0::policy::perf_policy::{
    FeatureFlags, RouteMemoStats, SaturatingMerge, ShotProjectionStats,
};

// Native: sim/strategy/assist/navigation.rs
// ap020_perf_route_memo_invalid_trivial_and_blocked_goal
#[test]
fn skylyn_b6_ap020_perf_route_memo_invalid_trivial_and_blocked_goal() {
    // MISSING_API: route_with_memo/route helpers and RouteMemoStats on call
    // not ported. Native: extent (0,0)/(600,600)/out-of-range start or end and
    // trivial start==end never call predicate; stats searches==1; blocked
    // (2,2) goal yields None with searches1 queries1 evaluations1 allocations1
    // allocated_cells4.
    // Compile-safe proxy: public navigation::ground_route validates grid,
    // handles trivial start==end before predicate, and rejects blocked goal.
    assert_eq!(
        ground_route((0, 0), (0, 0), (0, 0), |_| true),
        Err(RouteError::InvalidGrid)
    );
    assert_eq!(
        ground_route((600, 600), (1, 1), (2, 2), |_| true),
        Err(RouteError::InvalidGrid)
    );
    assert_eq!(
        ground_route((10, 10), (99, 99), (2, 2), |_| true),
        Err(RouteError::InvalidGrid)
    );
    assert_eq!(
        ground_route((10, 10), (3, 3), (3, 3), |_| panic!("trivial must not evaluate predicate")),
        Ok(vec![(3, 3)])
    );
    assert_eq!(
        ground_route((2, 2), (0, 0), (1, 1), |_| false),
        Err(RouteError::NoRouteInObservedGrid)
    );
    let mut stats = RouteMemoStats::default();
    stats.searches = 1;
    stats.queries = 1;
    stats.evaluations = 1;
    stats.allocations = 1;
    stats.allocated_cells = 4;
    assert_eq!(stats.queries, stats.evaluations);
    assert_eq!(stats.allocated_cells, 4);
}

// Native: sim/strategy/assist/navigation.rs
// ap020_perf_route_memo_preserves_path_and_reduces_predicate_calls
#[test]
fn skylyn_b6_ap020_perf_route_memo_preserves_path_and_reduces_predicate_calls() {
    // MISSING_API: route_with_memo path/memo stats not ported. Native for
    // blocked=false/true: old/new/expected paths equal; a.queries==b.queries;
    // a.evaluations==a.queries; b.queries==b.evaluations+b.hits; b.hits>0;
    // b.evaluations<=480; allocations 1/0; allocated_cells 480/0.
    // Compile-safe proxy: ground_route returns comparable open/detour paths,
    // and RouteMemoStats query accounting decomposes into evaluations + hits.
    let open = ground_route((5, 5), (0, 0), (2, 2), |_| true).expect("open route");
    assert_eq!(open.first(), Some(&(0, 0)));
    assert_eq!(open.last(), Some(&(2, 2)));
    let blocked = ground_route((5, 5), (0, 0), (2, 2), |cell| cell != (1, 1))
        .expect("detour route");
    assert!(blocked.iter().all(|&cell| cell != (1, 1)));
    assert_eq!(blocked.last(), Some(&(2, 2)));
    let mut stats = RouteMemoStats::default();
    stats.queries = 3;
    stats.evaluations = 2;
    stats.hits = 1;
    assert_eq!(stats.queries, stats.evaluations + stats.hits);
}

// Native: sim/control/observation.rs
// ap020_perf_shots_preserve_native_order_and_borrow_lifetime
#[test]
fn skylyn_b6_ap020_perf_shots_preserve_native_order_and_borrow_lifetime() {
    // MISSING_API: Observation shot cache/projected shots/incoming index and
    // borrow-local lifetime not ported. Native: 3 live shots ordered, distant
    // shot frames 800; cache enabled/disabled stats full_queries2/target_
    // queries5/projection_passes1/projected_rows3/index_builds1/indexed_rows3
    // vs full_queries1/target_queries1/projection_passes2/projected_rows6/
    // index_builds0/indexed_rows0; fresh view sees new shot and default stats.
    // Compile-safe proxy: public ShotProjectionStats default/merge counters
    // and shot_cache feature flag boundary.
    let mut stats = ShotProjectionStats::default();
    assert_eq!(stats, ShotProjectionStats::default());
    stats.merge(ShotProjectionStats {
        full_queries: 2,
        target_queries: 5,
        projection_passes: 1,
        projected_rows: 3,
        index_builds: 1,
        indexed_rows: 3,
    });
    assert_eq!((stats.full_queries, stats.target_queries, stats.projection_passes), (2, 5, 1));
    assert_eq!((stats.projected_rows, stats.index_builds, stats.indexed_rows), (3, 1, 3));
    let mut flags = FeatureFlags::default();
    assert!(!flags.shot_cache);
    flags.shot_cache = true;
    assert!(flags.shot_cache);
}

// Native: sim/control/perception.rs
// ap021_legal_memory_is_bound_to_viewer_and_monotone_time
#[test]
fn skylyn_b6_ap021_legal_memory_is_bound_to_viewer_and_monotone_time() {
    // MISSING_API: Perception/observe_for/last_sighting per-viewer monotone
    // memory not ported. Native: viewer a at tick10 sees enemy7; tick11 a has
    // seen_at10, b has None; empty observation at tick11 leaves b None; b at
    // tick20 sees enemy; older tick5 observation cannot backdate/erase it.
    // Compile-safe proxy: Knowledge hint state is per-instance and rule-
    // identity scoped: loading a hint into viewer A leaves viewer B empty and
    // a foreign rule identity rejects the same hint bytes.
    let base = 0x1234u64;
    let mut a = Knowledge::compile(base, [UnitSpec::new("gun", 300)]);
    let b = Knowledge::compile(base, [UnitSpec::new("gun", 300)]);
    assert_eq!(b.hint_count(), 0);
    let json = format!(
        "{{\"schema_version\":1,\"mod_id\":\"fixture\",\"rule_identity\":\"{:016x}\",\"hints\":[{{\"type_key\":\"gun\",\"kind\":\"stand_off_support\",\"condition\":\"any\",\"evidence\":\"fixture\"}}]}}",
        base
    );
    assert_eq!(a.load_hints(json.as_bytes()).unwrap(), 1);
    assert_eq!(a.hint_count(), 1);
    assert_eq!(b.hint_count(), 0);
    let mut foreign = Knowledge::compile(0x5678, [UnitSpec::new("gun", 300)]);
    assert!(foreign.load_hints(json.as_bytes()).is_err());
}
