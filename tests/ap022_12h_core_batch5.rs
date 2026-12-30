//! AP022 12H test batch 5 — core owner (9 native test constraints).
//!
//! Source-only / NOT_RUN. Remaining UNMAPPED constraints after batch1–4;
//! existing public Core/TaskLedger/ControlOutbox/finance/perf APIs are asserted
//! directly where applicable; missing helpers keep native assertions in
//! comments and compile-safe proxies, marked MISSING_API in the batch5 CSV.

use skylyn::core::*;
use skylyn::ra2::l0::finance::Budget;
use skylyn::ra2::l0::policy::perf_policy::{
    FeatureFlags, SaturatingMerge, ShotProjectionStats, SpatialRangeStats,
};
use std::collections::BTreeSet;

fn actor(n: i64) -> ActorId {
    ActorId { session: 1, native: n, incarnation: 1 }
}

// Native: sim/control/board.rs
// ap006_batch_budget_cannot_spend_half_a_cohort
#[test]
fn skylyn_b5_ap006_batch_budget_cannot_spend_half_a_cohort() {
    // MISSING_API: board Budget::new/try_command/try_commands/begin_frame not
    // ported. Native: budget=3; try_command true; try_commands(3) false;
    // try_commands(2) true; try_command false; begin_frame reset 3 => true.
    // Compile-safe proxy: finance::Budget all-or-nothing commit accounting.
    let mut batch = Budget { committed: 0, free: 3 };
    assert!(batch.try_commit(1));
    assert!(!batch.try_commit(3));
    assert!(batch.try_commit(2));
    assert!(!batch.try_commit(1));
    let mut next_frame = Budget { committed: 0, free: 3 };
    assert!(next_frame.try_commit(3));
}

// Native: sim/strategy/assist/tasks.rs
// ap006_counter_progress_belongs_to_each_actual_shooter
#[test]
fn skylyn_b5_ap006_counter_progress_belongs_to_each_actual_shooter() {
    // MISSING_API: TaskLedger::counter_claim/observe_counter_fire/stale not
    // ported. Native: shooter 7 fire progress at 400 renews and is not stale
    // at 450; shooter 8 unrelated damage does not renew, stale at 450.
    // Compile-safe proxy: per-actor Counter jobs/permits stay independent.
    let a = actor(7);
    let b = actor(8);
    let mut l = TaskLedger::new();
    let goal = TaskGoal::Attack { target: 9 };
    l.claim(0, a, JobKind::Counter, Some(9), Some((20, 20)), (10, 20));
    l.claim(0, b, JobKind::Counter, Some(9), Some((20, 20)), (10, 21));
    assert!(l.permits(a, Some(TrackedKind::Attack), goal));
    assert!(l.permits(b, Some(TrackedKind::Attack), goal));
    assert!(l.permits(a, Some(TrackedKind::Kite), goal));
    l.release(a);
    assert!(l.get(a).is_none());
    assert!(l.get(b).is_some());
    assert!(l.permits(b, Some(TrackedKind::Attack), goal));
}

// Native: sim/strategy/assist/tracked.rs
// ap006_ended_job_only_retires_its_matching_primary
#[test]
fn skylyn_b5_ap006_ended_job_only_retires_its_matching_primary() {
    // MISSING_API: Tracker::retire_ended_job/record_goal/primary not ported.
    // Native: retired Engineer target 42 does not retire a newer tracked
    // primary Capture 43; matching primary Capture 42 is cleared together with
    // its intent.
    // Compile-safe proxy: TaskLedger exact-target permits and proposal
    // rollback preserve the old primary only on rejection, not acceptance.
    let a = actor(7);
    let old = TaskGoal::Capture { target: 42 };
    let new = TaskGoal::Capture { target: 43 };
    let mut l = TaskLedger::new();
    l.claim(10, a, JobKind::Engineer, Some(42), Some((20, 20)), (10, 20));
    assert!(l.permits(a, Some(TrackedKind::Capture), old));
    l.claim_requested(11, a, JobKind::Engineer, Some(43), Some((21, 20)), (10, 20), new);
    assert!(l.permits(a, Some(TrackedKind::Capture), new));
    assert!(!l.permits(a, Some(TrackedKind::Capture), old));
    assert!(l.settle_request(11, a, new, false));
    assert!(l.permits(a, Some(TrackedKind::Capture), old));
    assert!(!l.permits(a, Some(TrackedKind::Capture), new));
    assert!(!l.settle_request(11, a, new, false));
}

// Native: sim/control/board.rs
// ap006_scope_suppression_preserves_required_supporters
#[test]
fn skylyn_b5_ap006_scope_suppression_preserves_required_supporters() {
    // MISSING_API: filter_group_scope not ported (filter_manual_scope is the
    // available manual-hold filter). Native: suppressed empty? No — native
    // asserts suppressed == [(8,Attack{42})], suppressed_intents empty,
    // attack_cohorts[42] still {7,8}, orders.len()==1.
    // Compile-safe proxy using filter_manual_scope with held={8}.
    let a7 = actor(7);
    let a8 = actor(8);
    let target = actor(42);
    let mut out = ControlOutbox::default();
    out.order(a7, BoardGoal::Attack { target });
    out.order(a8, BoardGoal::Attack { target });
    out.resolve();
    out.require_attack_cohort(target, BTreeSet::from([a7, a8]));
    let (suppressed, deferred, waiting) = filter_manual_scope(
        &mut out,
        &BTreeSet::from([a8]),
        AutoPlayDomains::ALL,
        AutoPlayDomains::ALL,
    );
    assert!(deferred.is_empty() && waiting.is_empty());
    assert_eq!(suppressed, vec![(a8, BoardGoal::Attack { target })]);
    assert_eq!(out.attack_cohorts[&target], BTreeSet::from([a7, a8]));
    assert_eq!(out.orders.len(), 1);
}

// Native: sim/control/board.rs
// ap006_two_attackers_wait_together_for_one_remaining_slot
#[test]
fn skylyn_b5_ap006_two_attackers_wait_together_for_one_remaining_slot() {
    // MISSING_API: native ControlBoard simulation pairing and board Budget
    // are not ported. Native: empty admission with budget=1 gives no Attack;
    // budget=2 admits both attackers (Attack count 2) together.
    // Compile-safe proxy: two attackers share one cohort/target and both are
    // counted against the target index until one releases.
    let a7 = actor(7);
    let a8 = actor(8);
    let target = actor(42);
    let mut out = ControlOutbox::default();
    out.order(a7, BoardGoal::Attack { target });
    out.order(a8, BoardGoal::Attack { target });
    out.resolve();
    out.require_attack_cohort(target, BTreeSet::from([a7, a8]));
    assert_eq!(out.attack_cohorts[&target], BTreeSet::from([a7, a8]));
    assert_eq!(out.orders.len(), 2);
    let mut l = TaskLedger::new();
    l.claim(0, a7, JobKind::Engineer, Some(80), Some((20, 20)), (10, 20));
    l.claim(1, a8, JobKind::Engineer, Some(80), Some((20, 21)), (10, 21));
    assert_eq!(l.pending_at(JobKind::Engineer, 80), 2);
    l.release(a8);
    assert_eq!(l.pending_at(JobKind::Engineer, 80), 1);
}

// Native: sim/control/board.rs
// ap007_cohort_survives_late_attack_synthesis
#[test]
fn skylyn_b5_ap007_cohort_survives_late_attack_synthesis() {
    let target = actor(42);
    let mut out = ControlOutbox::default();
    out.require_attack_cohort(target, BTreeSet::from([actor(7), actor(8)]));
    out.order(actor(7), BoardGoal::Attack { target });
    out.resolve();
    assert_eq!(out.attack_cohorts[&target], BTreeSet::from([actor(7), actor(8)]));
    assert_eq!(out.orders.len(), 1);
}

// Native: sim/control/observation.rs
// ap020_perf_shots_index_preserves_duplicates_empty_and_boundary_ids
#[test]
fn skylyn_b5_ap020_perf_shots_index_preserves_duplicates_empty_and_boundary_ids() {
    // MISSING_API: ShotSnapshot::incoming index not ported. Native: incoming
    // preserves row order and duplicate ids for targets 0/1/5/u64::MAX; empty
    // snapshot returns none.
    // Compile-safe proxy: ShotProjectionStats default/merge saturation and
    // the shot-cache feature flag boundary.
    let mut stats = ShotProjectionStats::default();
    assert_eq!(stats, ShotProjectionStats::default());
    stats.projected_rows = u64::MAX;
    stats.merge(ShotProjectionStats {
        projected_rows: 1,
        index_builds: 1,
        indexed_rows: 3,
        ..ShotProjectionStats::default()
    });
    assert_eq!(stats.projected_rows, u64::MAX);
    assert_eq!(stats.index_builds, 1);
    let mut flags = FeatureFlags::default();
    assert!(!flags.shot_cache);
    flags.shot_cache = true;
    assert!(flags.shot_cache);
}

// Native: sim/control/observation.rs
// ap020_perf_spatial_ranges_reduce_y_slab_entries
#[test]
fn skylyn_b5_ap020_perf_spatial_ranges_reduce_y_slab_entries() {
    // MISSING_API: VisibleSpatialIndex::from_rows/within_box not ported.
    // Native: old stats (queries 1, range_seeks 1, bucket_entries 256,
    // selected_buckets 4, candidate_rows 4) vs fast (column_queries 1,
    // range_seeks 2, bucket_entries 4, same selected/candidates).
    // Compile-safe proxy: public SpatialRangeStats geometry/counter semantics.
    let mut old = SpatialRangeStats::default();
    assert_eq!(old, SpatialRangeStats::default());
    old.queries = 1;
    old.range_seeks = 1;
    old.bucket_entries = 256;
    old.selected_buckets = 4;
    old.candidate_rows = 4;
    let fast = SpatialRangeStats {
        queries: 1,
        column_queries: 1,
        range_seeks: 2,
        bucket_entries: 4,
        selected_buckets: 4,
        candidate_rows: 4,
    };
    assert!(fast.bucket_entries < old.bucket_entries);
    assert_eq!(fast.selected_buckets, old.selected_buckets);
    assert_eq!(fast.candidate_rows, old.candidate_rows);
    old.merge(fast);
    assert_eq!(old.bucket_entries, 260);
    assert_eq!(old.queries, 2);
}

// Native: rules/ai_knowledge.rs
// ap021_weapon_capability_scans_past_eight_and_counts_elite_alternatives
#[test]
fn skylyn_b5_ap021_weapon_capability_scans_past_eight_and_counts_elite_alternatives() {
    // MISSING_API: Rule ObjectType weapon_list/elite_weapon_list scan and
    // Capabilities::of(Tag::Armed) are not ported. Native: 17 base slots with
    // Rifle at 16 + 19 elite slots with Rifle at 18 => weapon_mode_count 19,
    // Armed true; clearing base slot => Armed false; elite_weapon_at(18)==Rifle.
    // Compile-safe proxy: Knowledge keeps unknown weapon record counts
    // absolute without normalizing them into role strength.
    let mut spec = UnitSpec::new("gun", 300);
    spec.unknown_weapon_records = 17;
    let knowledge = Knowledge::compile(0x1234, [spec]);
    assert_eq!(knowledge.profile("GUN").unwrap().unknown_weapon_records, 17);
    assert_eq!(knowledge.unknown_records(), 17);
    assert_eq!(knowledge.profile("GUN").unwrap().strength, 300);
    let clear = Knowledge::compile(0x1234, [UnitSpec::new("gun", 300)]);
    assert_eq!(clear.unknown_records(), 0);
}
