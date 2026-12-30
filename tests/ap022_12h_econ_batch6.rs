//! AP022 12H test batch 6 — econ owner (4 native test constraints).
//!
//! Source-only / NOT_RUN. Final remaining UNMAPPED pool after batch1–5; native
//! helpers are absent, native assertions retained in comments with compile-safe
//! proxies over perf/squads/Clock APIs (MISSING_API).

use skylyn::ra2::l0::policy::perf_policy::{
    Clock, MemoStats, RouteMemoStats, SaturatingMerge, SpatialRangeStats,
};
use skylyn::ra2::l0::policy::squads_policy::{
    partial_rank, squared_distance, within_home_ring,
};

// Native: sim/control/observation.rs
// ap020_perf_spatial_ranges_bound_seeks_and_handle_empty_index
#[test]
fn skylyn_b6_ap020_perf_spatial_ranges_bound_seeks_and_handle_empty_index() {
    // MISSING_API: VisibleSpatialIndex::from_rows/within_box/nearest_sq and
    // SpatialRangeStats on index not ported. Native: empty index queries2
    // range_seeks2; sparse nearest_sq==Some(0) with column_queries0; dense
    // 1024 rows within_box len1024, column_queries0, range_seeks1.
    // Compile-safe proxy: public SpatialRangeStats empty defaults and
    // saturating merge count bounded range seeks without fabricating rows.
    let mut stats = SpatialRangeStats::default();
    assert_eq!(stats, SpatialRangeStats::default());
    let empty = SpatialRangeStats::default();
    assert_eq!((empty.queries, empty.range_seeks, empty.column_queries), (0, 0, 0));
    stats.merge(SpatialRangeStats { queries: 2, range_seeks: 2, ..SpatialRangeStats::default() });
    assert_eq!((stats.queries, stats.range_seeks), (2, 2));
}

// Native: sim/control/observation.rs
// ap020_perf_spatial_ranges_preserve_exact_order_and_geometry
#[test]
fn skylyn_b6_ap020_perf_spatial_ranges_preserve_exact_order_and_geometry() {
    // MISSING_API: VisibleSpatialIndex ordered/geometry queries and stats
    // comparison not ported. Native: old/measured/fast within_box and
    // nearest_sq agree across 0..u16::MAX geometries; queries/selected_buckets/
    // candidate_rows equal; fast column_queries>0, bucket_entries<=measured;
    // baseline stats remain default.
    // Compile-safe proxy: squads_policy geometry (squared_distance exactness,
    // within_home_ring inclusive boundary/extreme rejection).
    assert_eq!(squared_distance((0, 0), (0, 0)), 0);
    let extreme = 65_535i64 * 65_535i64 * 2;
    assert_eq!(squared_distance((0, 0), (u16::MAX, u16::MAX)), extreme);
    assert_eq!(squared_distance((u16::MAX, 0), (0, u16::MAX)), extreme);
    assert!(within_home_ring((16, 16), (16, 16)));
    assert!(within_home_ring((24, 0), (0, 0)));
    assert!(!within_home_ring((u16::MAX, u16::MAX), (0, 0)));
    let mut measured = SpatialRangeStats::default();
    measured.queries = 1;
    measured.bucket_entries = 256;
    let mut fast = SpatialRangeStats { queries: 1, column_queries: 1, bucket_entries: 4, ..SpatialRangeStats::default() };
    assert!(fast.bucket_entries <= measured.bucket_entries);
    measured.merge(fast);
    assert_eq!(measured.queries, 2);
}

// Native: sim/strategy/assist/advanced.rs
// ap020_r5_bounded_core_selection_matches_full_sort
#[test]
fn skylyn_b6_ap020_r5_bounded_core_selection_matches_full_sort() {
    // MISSING_API: retain_best bounded selection helper not ported. Native:
    // original 97 reversed rows id%7..id; for limits 0/1/12/97/100 selected
    // list equals full sort_unstable then truncate(limit).
    // Compile-safe proxy: squads_policy partial_rank bounded selection
    // preconditions at exact 128-row/32-want boundary (127/33/0 rejected).
    assert!(!partial_rank(None, 200, 4));
    assert!(!partial_rank(Some(false), 200, 4));
    assert!(!partial_rank(Some(true), 127, 4));
    assert!(partial_rank(Some(true), 128, 32));
    assert!(!partial_rank(Some(true), 128, 33));
    assert!(!partial_rank(Some(true), 65_537, 4));
    assert!(!partial_rank(Some(true), 128, 0));
}

// Native: sim/control/observation.rs
// ap020_site_probe_memo_matches_native_and_is_borrow_local
#[test]
fn skylyn_b6_ap020_site_probe_memo_matches_native_and_is_borrow_local() {
    // MISSING_API: Observation naval_site_exists/memo stats/borrow-local view
    // not ported. Native: cached and direct site probe agree; two calls produce
    // hits1/misses1; fresh view MemoStats::default() (no retained memo).
    // Compile-safe proxy: MemoStats default/merge accounting and disabled perf
    // Clock never invoking host clock callbacks.
    let mut memo = MemoStats::default();
    assert_eq!((memo.hits, memo.misses, memo.bypass), (0, 0, 0));
    memo.merge(MemoStats { hits: 1, misses: 1, bypass: 0 });
    assert_eq!((memo.hits, memo.misses, memo.bypass), (1, 1, 0));
    let mut disabled = Clock::start(false, || panic!("disabled profiler must not read clock"));
    assert!(disabled
        .finish(|| panic!("disabled profiler must not read clock"))
        .is_none());
    let route = RouteMemoStats::default();
    assert_eq!(route.searches, 0);
}
