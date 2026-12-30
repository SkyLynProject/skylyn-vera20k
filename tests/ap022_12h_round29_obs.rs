//! AP022 12H Round29 — mapping evidence for the five remaining internal
//! native Observation helpers (all statuses are audit suggestions; this file
//! does not modify INTERFACE/INV root tables).
//!
//! None of these helpers is a Host ABI property:
//! - `intent_on_cooldown` is pure board-side accepted-intent debounce; its
//!   exact pure helper now lives in `core::control_board`.
//! - `decision_profile_enabled`, `decision_route_memo_enabled`, and
//!   `record_route_memo` only switch timing/memoization diagnostics; they do
//!   not change route results or StandardPlayer decisions. SkyLyn equivalent
//!   building blocks live in `l0::policy::perf_policy`.
//! - `own_route_prefix` is consumed by front safety/counter helpers, but its
//!   producer requires an actual current native route prefix observation.
//!   SkyLyn has the pure consumer `counter_prefix_safe`, not a Host path
//!   property; tests below assert only the consumer behavior.
//!
//! All tests are source-only / NOT_RUN.

use skylyn::core::control_board::{
    BoardIntent, INTENT_ISSUE_COOLDOWN, intent_on_cooldown, remember_queued_intent,
};
use skylyn::ra2::l0::policy::perf_policy::{
    Clock, FeatureFlags, RouteMemoStats, SaturatingMerge,
};
use skylyn::ra2::l0::policy::site_receipt_policy::INTENT_ISSUE_COOLDOWN as RECEIPT_COOLDOWN;
use skylyn::ra2::l0::siege_counter::{
    CounterGoal, CounterMission, counter_native_matches, counter_prefix_safe,
};

#[test]
fn round29_intent_cooldown_core_matches_native_boundary_and_receipt_constant() {
    // Native board.rs INTENT_ISSUE_COOLDOWN = 15, shared with the typed
    // placement-receipt timeout SITE_PLACEMENT_SETTLE_FRAMES = 16.
    assert_eq!(INTENT_ISSUE_COOLDOWN, 15);
    assert_eq!(RECEIPT_COOLDOWN, INTENT_ISSUE_COOLDOWN);
    let intent = BoardIntent::QueueProduction { type_id: 22 };
    let other = BoardIntent::QueueProduction { type_id: 23 };
    let mut recent = Vec::new();
    assert!(!intent_on_cooldown(&recent, 100, &intent));
    // Only a Queued receipt reaches remember_queued_intent; Deferred/Refused
    // must not be recorded. A same-tick duplicate is held for ticks 100..=114.
    remember_queued_intent(&mut recent, intent.clone(), 100);
    assert!(intent_on_cooldown(&recent, 100, &intent));
    assert!(intent_on_cooldown(&recent, 114, &intent));
    assert!(!intent_on_cooldown(&recent, 115, &intent));
    assert!(!intent_on_cooldown(&recent, 100, &other));
    // Same type/cell tuple for a superweapon is exact; a different cell is not.
    let sw = BoardIntent::LaunchSuperWeapon { sw_type_id: 3, cell: (10, 12) };
    let sw_elsewhere = BoardIntent::LaunchSuperWeapon { sw_type_id: 3, cell: (10, 13) };
    remember_queued_intent(&mut recent, sw, 105);
    assert!(!intent_on_cooldown(&recent, 105, &sw_elsewhere));
}

#[test]
fn round29_route_prefix_consumer_is_present_but_producer_still_required() {
    // Native advanced.rs::counter_route_allowed uses both the continuing
    // native mission match and counter_prefix_safe over obs.own_route_prefix.
    assert!(counter_native_matches(
        CounterGoal::Attack { target: 7 },
        Some(CounterMission::Attack),
        Some(7),
        None,
    ));
    assert!(!counter_native_matches(
        CounterGoal::Attack { target: 7 },
        Some(CounterMission::Move),
        Some(7),
        None,
    ));
    // Consumer contract only: self steps are ignored, an unsafe leg vetoes
    // the whole observed prefix, and an empty prefix is safe without calling
    // the leg predicate. Supplying the real observed prefix remains a Host /
    // specialist observation task; the destination cell is not a substitute.
    let route = [(4u16, 4u16), (5, 4), (5, 5)];
    assert!(counter_prefix_safe((3, 4), &route, |a, b| {
        a.0 <= b.0 && a.1 <= b.1
    }));
    assert!(!counter_prefix_safe((3, 4), &route, |a, _| a != (4, 4)));
    assert!(counter_prefix_safe((3, 4), &[(3, 4), (4, 4)], |_, _| true));
    assert!(counter_prefix_safe((3, 4), &[], |_, _| panic!("no segment")));
}

#[test]
fn round29_profile_and_route_memo_helpers_are_diagnostic_only() {
    // Native decision_profile_enabled feeds perf::Clock::start and gates
    // route-memo stats collection only. SkyLyn Clock preserves the disabled
    // no-host-clock-call contract and returns phase timings only when enabled.
    let mut disabled = Clock::start(false, || panic!("disabled profiler must not read clock"));
    assert!(disabled
        .finish(|| panic!("disabled profiler must not read clock"))
        .is_none());
    let mut enabled = Clock::start(true, || 1_000u128);
    enabled.stamp(0, || 1_250);
    let phases = enabled.finish(|| 1_400).expect("enabled profiler closes");
    assert_eq!(phases[0], 250);
    assert_eq!(phases[6], 150);

    // Native decision_route_memo_enabled gates only the memoized search
    // implementation (same path as route; per native test). SkyLyn carries
    // the explicit flag in FeatureFlags without changing any Host/policy path.
    let mut flags = FeatureFlags::default();
    assert!(!flags.route_memo);
    flags.route_memo = true;
    assert!(flags.route_memo);

    // Native record_route_memo merges a RouteMemoStats delta into the borrow-
    // local profile cache and is a no-op when profiling is disabled. SkyLyn
    // has the saturating aggregate delta type; stats never enter commands or
    // simulation state.
    let mut stats = RouteMemoStats::default();
    stats.merge(RouteMemoStats {
        searches: 1,
        queries: 2,
        evaluations: 1,
        hits: 1,
        allocations: 1,
        allocated_cells: 4,
    });
    assert_eq!(stats.searches, 1);
    assert_eq!(stats.queries, 2);
    assert_eq!(stats.evaluations, 1);
    assert_eq!(stats.hits, 1);
    assert_eq!(stats.allocations, 1);
    assert_eq!(stats.allocated_cells, 4);
}
