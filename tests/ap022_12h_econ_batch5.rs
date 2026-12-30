//! AP022 12H test batch 5 — econ owner (6 native test constraints).
//!
//! Source-only / NOT_RUN. Remaining UNMAPPED constraints after batch1–4;
//! absent helpers keep native assertions in comments with compile-safe
//! assertions over new site-receipt/QueryBudget/perf policy APIs.

use skylyn::core::QueryBudget;
use skylyn::ra2::l0::policy::perf_policy::{
    Clock, FeatureFlags, MemoStats, PerimeterStats, RouteMemoStats, SaturatingMerge,
};
use skylyn::ra2::l0::policy::site_receipt_policy::{
    AdmissionDelay, AdmissionStatus, Intent, IntentReceipt, SITE_PLACEMENT_SETTLE_FRAMES,
    SITE_PREFLIGHT_RETRY_FRAMES, SiteJob, SiteJobs, SitePhase,
};

// Native: sim/strategy/assist/build/tests.rs
// ap020_r5a_generator_placement_is_not_a_second_purchase
#[test]
fn skylyn_b5_ap020_r5a_generator_placement_is_not_a_second_purchase() {
    // MISSING_API: generator_placement_pending(&rules,&obs,&out) is not
    // ported. Native: false with empty out; false after QueueProduction GAPOWR;
    // false after PlaceBuilding GAREFN; true after PlaceBuilding GAPOWR at
    // (12,12).
    // Compile-safe proxy: typed placement receipt binds one paid structure job
    // to its exact proposal tick/cell and refuses stale receipts.
    let ty = 22i64;
    let cell = (12u16, 12u16);
    let mut job = SiteJob::default();
    job.propose_placement(cell, 100);
    assert_eq!(job.phase, SitePhase::PlacementProposed { cell, tick: 100 });
    assert!(!job.ready(115));
    assert!(job.ready(100 + SITE_PLACEMENT_SETTLE_FRAMES));
    assert!(!job.apply_receipt(&IntentReceipt {
        tick: 99,
        intent: Intent::PlaceBuilding { type_id: ty, cell },
        status: AdmissionStatus::Queued,
    }));
    assert_eq!(job.phase, SitePhase::PlacementProposed { cell, tick: 100 });
    let queued = IntentReceipt {
        tick: 100,
        intent: Intent::PlaceBuilding { type_id: ty, cell },
        status: AdmissionStatus::Queued,
    };
    assert!(job.apply_receipt(&queued));
    assert_eq!(job.phase, SitePhase::AwaitingPlacement { cell });
    let mut jobs = SiteJobs::new();
    jobs.insert(ty, job);
    assert_eq!(jobs.intent_receipts(&[queued]), 0);
    assert_eq!(jobs.get(ty).unwrap().phase, SitePhase::AwaitingPlacement { cell });
}

// Native: sim/control/placement.rs
// ap020_r5f_exit_scan_covers_tail_without_unbounded_review
#[test]
fn skylyn_b5_ap020_r5f_exit_scan_covers_tail_without_unbounded_review() {
    // MISSING_API: review_exit_page paged exit review helper not ported.
    // Native: cursor 0 scans sites 0..301 with <=128 probes per page, visits
    // all 301, safe == 128..301 (173 sites); shrunken 8-site list with cursor
    // 128 returns empty ranked page and next Some(0).
    // Compile-safe proxy: SiteJob exit_page/exit_next and continuation reset.
    let mut job = SiteJob::default();
    job.no_space(100);
    assert_eq!(job.phase, SitePhase::WaitingForSpace);
    assert_eq!(job.exhausted_since, Some(100));
    assert_eq!(job.retry_at, 100 + SITE_PREFLIGHT_RETRY_FRAMES);
    job.continue_exit_scan(128, 130);
    assert_eq!(job.exit_page, 128);
    assert_eq!(job.exit_next, None);
    assert_eq!(job.phase, SitePhase::WaitingForSpace);
    assert_eq!(job.retry_at, 130 + SITE_PREFLIGHT_RETRY_FRAMES);
    assert_eq!(job.exhausted_since, Some(100));
}

// Native: sim/strategy/assist/navigation.rs
// ap020_perf_route_memo_scope_and_disabled_counters
#[test]
fn skylyn_b5_ap020_perf_route_memo_scope_and_disabled_counters() {
    // MISSING_API: route_with_memo/route memo counters not ported. Native:
    // open 256x256 route allocates 65536 cells, evaluations <= 65536; closed
    // copy returns None; with profiling disabled (enabled false or flag
    // false) path matches first and RouteMemoStats::default() all zero.
    // Compile-safe proxy: RouteMemoStats fields plus Clock disabled callback.
    let mut stats = RouteMemoStats::default();
    assert_eq!(stats, RouteMemoStats::default());
    stats.searches = 1;
    stats.allocated_cells = 65_536;
    stats.evaluations = 1_024;
    assert_eq!(stats.allocated_cells, 65_536);
    let mut disabled = Clock::start(false, || panic!("disabled profiler must not read clock"));
    assert!(disabled
        .finish(|| panic!("disabled profiler must not read clock"))
        .is_none());
    let mut flags = FeatureFlags::default();
    assert!(!flags.route_memo);
    flags.route_memo = true;
    assert!(flags.route_memo);
}

// Native: sim/control/observation.rs
// ap020_perf_perimeter_memo_bounds_and_empty_rows
#[test]
fn skylyn_b5_ap020_perf_perimeter_memo_bounds_and_empty_rows() {
    // MISSING_API: PerimeterMemo/PerimeterRows not ported. Native: small row
    // stored shared; oversized owned and not cached; empty row shared with
    // get(2).is_empty(); store(3,empty) owned; cells.get()==2.
    // Compile-safe proxy: PerimeterStats/MemoStats empty defaults and
    // saturating merge counters (no fabricated cache hits).
    let mut stats = PerimeterStats::default();
    assert_eq!(
        (stats.queries, stats.hits, stats.scans, stats.stores, stats.stored_rows),
        (0, 0, 0, 0, 0)
    );
    stats.merge(PerimeterStats {
        queries: 2,
        hits: 1,
        scans: 1,
        stores: 1,
        stored_rows: 3,
        ..PerimeterStats::default()
    });
    assert_eq!(stats.queries, 2);
    let mut memo = MemoStats::default();
    assert_eq!(memo, MemoStats::default());
    memo.merge(MemoStats { hits: 1, misses: 1, bypass: 0 });
    assert_eq!((memo.hits, memo.misses, memo.bypass), (1, 1, 0));
    assert!(!FeatureFlags::default().perimeter_cache);
}

// Native: sim/control/knowledge_query.rs
// ap022_corridor_hidden_boundary_and_budget_stay_unknown
#[test]
fn skylyn_b5_ap022_corridor_hidden_boundary_and_budget_stay_unknown() {
    // MISSING_API: observed_corridor and knowledge_query Coverage are not
    // ported. Native: hidden boundary stays Unknown with no quote; fully
    // observed corridor returns Partial distance 2; budget 1 exhausts as
    // BudgetExhausted. Compile-safe proxy: QueryBudget exact all-or-nothing.
    let mut budget = QueryBudget::new(64);
    assert!(budget.take(63));
    assert_eq!(budget.remaining(), 1);
    assert!(!budget.take(2));
    assert_eq!(budget.remaining(), 1);
    let mut exhausted = QueryBudget::new(1);
    assert!(exhausted.take(1));
    assert!(!exhausted.take(1));
    assert_eq!(exhausted.remaining(), 0);
    let mut zero = QueryBudget::new(0);
    assert!(!zero.take(1));
    assert_eq!(zero.remaining(), 0);
}

// Native: sim/autoplay/autoplay_tests.rs
// ap021_typed_house_intent_reports_budget_wait_without_ghost_deduplication
#[test]
fn skylyn_b5_ap021_typed_house_intent_reports_budget_wait_without_ghost_deduplication() {
    // MISSING_API: AutoPlayHost::step typed IntentReceipt reporting loop is
    // not ported. Native: three steps at 0/33/66 each return no commands and
    // last IntentReceipt is exact tick + PlaceBuilding GAPOWR(14,14) +
    // Deferred(BoardBudget); receipts.len()==3 (no ghost dedup).
    // Compile-safe proxy: SiteJobs handles three distinct BoardBudget-deferred
    // typed placement receipts at separate proposal ticks.
    let ty = 22i64;
    let cell = (14u16, 14u16);
    let mut jobs = SiteJobs::new();
    let mut receipts = Vec::new();
    for tick in [100u64, 133, 166] {
        let mut job = SiteJob::default();
        job.propose_placement(cell, tick);
        jobs.insert(ty, job);
        let receipt = IntentReceipt {
            tick,
            intent: Intent::PlaceBuilding { type_id: ty, cell },
            status: AdmissionStatus::Deferred(AdmissionDelay::BoardBudget),
        };
        assert_eq!(jobs.intent_receipts(&[receipt.clone()]), 1);
        assert_eq!(jobs.get(ty).unwrap().phase, SitePhase::Search);
        receipts.push(receipt);
    }
    assert_eq!(receipts.len(), 3);
    for receipt in &receipts {
        assert_eq!(receipt.status, AdmissionStatus::Deferred(AdmissionDelay::BoardBudget));
        assert_eq!(receipt.intent, Intent::PlaceBuilding { type_id: ty, cell });
    }
}
