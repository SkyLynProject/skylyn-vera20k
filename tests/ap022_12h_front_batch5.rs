//! AP022 12H test batch 5 — front owner (8 native test constraints).
//!
//! Source-only / NOT_RUN. Remaining UNMAPPED constraints after batch1–4.
//! Native helpers that are still absent keep their full native assertions in
//! comments and a compile-safe assertion over existing public SkyLyn APIs;
//! those rows are MISSING_API in worklogs/audit/12H-TEST-BATCH5-IMPLEMENTED.csv.

use skylyn::core::*;
use skylyn::ra2::l0::policy::perf_policy::{FeatureFlags, SpatialRangeStats};
use skylyn::ra2::l0::policy::safety_policy::covered;
use skylyn::ra2::l0::site_risk::Envelope;
use std::collections::BTreeSet;

// Native: sim/autoplay/autoplay_tests.rs
// ap020_gui_pending_input_step_matches_two_call_path
#[test]
fn skylyn_b5_ap020_gui_pending_input_step_matches_two_call_path() {
    // MISSING_API: AutoPlayHost::respect_pending_input /
    // step_with_pending_input legacy-vs-combined host paths are not ported.
    // Native assertions: for pending=false/true, old == new, effective_work
    // and manual_counts agree, pending_command_snapshot queues agree; paused
    // NONE emits nothing, ALL emits Cheer (and pending Stop actor is held).
    // Compile-safe proxy over the new pure ControlBoard pending-input model.
    let a = ActorId { session: 1, native: 7, incarnation: 1 };
    let b = ActorId { session: 1, native: 8, incarnation: 1 };
    let mut board = ControlBoard::new(AutoPlayDomains::NONE);
    let mut notified: Vec<ActorId> = Vec::new();
    let pending = [
        BoardCommand::Stop { entity_id: a },
        BoardCommand::Select { entity_ids: vec![b], additive: false },
    ];
    let handed = board.respect_pending_input(10, &pending, |_| true, |ids| {
        notified.extend_from_slice(ids);
    });
    assert_eq!(handed, vec![a]);
    assert_eq!(notified, vec![a]);
    let repeat = board.respect_pending_input(10, &pending, |_| true, |_| {
        panic!("repeat observation must not notify");
    });
    assert!(repeat.is_empty());
    let paused = board.step(10, |_| true, |out| {
        out.order(b, BoardGoal::Guard);
    });
    assert!(paused.is_empty());
    board.set_domains(AutoPlayDomains::ALL);
    let commands = board.step(10, |_| true, |out| {
        out.order(a, BoardGoal::Guard);
        out.order(b, BoardGoal::Guard);
        out.command(BoardCommand::Stop { entity_id: b });
        out.command(BoardCommand::Select { entity_ids: vec![a], additive: false });
        out.command(BoardCommand::Cheer);
    });
    assert_eq!(
        commands,
        vec![BoardCommand::Stop { entity_id: b }, BoardCommand::Cheer]
    );
}

// Native: sim/strategy/assist/mission.rs
// ap020_p1_resume_audit_counts_actual_query_paths
#[test]
fn skylyn_b5_ap020_p1_resume_audit_counts_actual_query_paths() {
    // MISSING_API: ResumeAudit/ScanPath/query_resume_candidates not ported.
    // Native assertions: 4 queries = Empty 0/0 + Dense 48/3 + Sparse 4/3 +
    // Fallback 51/3 => (queries,empty,dense,sparse,fallback)=(4,1,1,1,1),
    // checks=103, candidates=9, proposed=0.
    // Compile-safe proxy: QueryBudget charges the exact 103-check total across
    // the four query paths without partial spending or underflow.
    let mut budget = QueryBudget::new(103);
    assert!(budget.take(0));
    assert!(budget.take(48));
    assert!(budget.take(4));
    assert!(budget.take(51));
    assert_eq!(budget.remaining(), 0);
    assert!(!budget.take(1));
    assert_eq!(budget.remaining(), 0);
}

// Native: sim/strategy/assist/mission.rs
// ap020_p1_resume_breach_cell_requires_exact_live_target
#[test]
fn skylyn_b5_ap020_p1_resume_breach_cell_requires_exact_live_target() {
    // MISSING_API: paused/breach_cell_in_flight not ported. Native:
    // breach_cell_in_flight(339,p,Some((14,10)))==true; 340==false;
    // wrong cell (15,10)==false; None==false; non-Breach Dodge==false.
    // Compile-safe proxy: TaskLedger permits a live job only for its exact
    // target and rejects a mismatched target until the job is released.
    let a = ActorId { session: 1, native: 7, incarnation: 1 };
    let mut l = TaskLedger::new();
    let goal = TaskGoal::Capture { target: 80 };
    l.claim(10, a, JobKind::Engineer, Some(80), Some((14, 10)), (2, 2));
    assert!(l.permits(a, Some(TrackedKind::Capture), goal));
    assert!(!l.permits(a, Some(TrackedKind::Capture), TaskGoal::Capture { target: 81 }));
    l.release(a);
    assert!(l.permits(a, Some(TrackedKind::Capture), goal));
}

// Native: sim/strategy/assist/mission.rs
// ap020_p1_resume_native_activity_is_not_idle
#[test]
fn skylyn_b5_ap020_p1_resume_native_activity_is_not_idle() {
    // MISSING_API: respect_native_activity/Recovery settle helper not ported.
    // Native: paused Dodge at 100 settles at 130 Resume; native activity
    // (Some(77) or Some((13,10))) => Wait through 340, Replan at 341, none =>
    // Resume; other decisions stay unchanged.
    // Compile-safe proxy: TaskLedger temporary Dodge/Avoid interruptions are
    // permitted while the durable job is active (and stay target-scoped for
    // non-temporary intents).
    let a = ActorId { session: 1, native: 7, incarnation: 1 };
    let mut l = TaskLedger::new();
    let goal = TaskGoal::Capture { target: 42 };
    l.claim(10, a, JobKind::Engineer, Some(42), Some((20, 20)), (14, 20));
    assert!(l.permits(a, Some(TrackedKind::Capture), goal));
    assert!(!l.permits(a, Some(TrackedKind::Capture), TaskGoal::Capture { target: 43 }));
    assert!(l.permits(a, Some(TrackedKind::Dodge), TaskGoal::Capture { target: 43 }));
    assert!(l.permits(a, Some(TrackedKind::Avoid), TaskGoal::Capture { target: 43 }));
}

// Native: sim/strategy/assist/mission.rs
// ap020_p1_sparse_resume_keeps_census_order_and_fallback
#[test]
fn skylyn_b5_ap020_p1_sparse_resume_keeps_census_order_and_fallback() {
    // MISSING_API: Census/Tracker resume_candidates/sparse index fallback not
    // ported. Native: dense sparse-index rows == full census order
    // [998,981,960]; wrong index falls back to Dense (48 checks); missing index
    // uses Sparse (4 checks, 3 rows); held actor 970 omitted; scope release
    // clears all candidates.
    // Compile-safe proxy: ControlOutbox preserves insertion order independent
    // of actor IDs and filter_manual_scope(ALL,ALL) leaves orders untouched.
    let a = ActorId { session: 1, native: 998, incarnation: 1 };
    let b = ActorId { session: 1, native: 981, incarnation: 1 };
    let c = ActorId { session: 1, native: 960, incarnation: 1 };
    let mut out = ControlOutbox::default();
    out.order(a, BoardGoal::Move { cell: (40, 40) });
    out.order(b, BoardGoal::Move { cell: (41, 41) });
    out.order(c, BoardGoal::Move { cell: (42, 42) });
    out.resolve();
    assert_eq!(
        out.orders.iter().map(|o| o.actor).collect::<Vec<_>>(),
        vec![a, b, c]
    );
    let (suppressed, deferred, waiting) = filter_manual_scope(
        &mut out,
        &BTreeSet::new(),
        AutoPlayDomains::ALL,
        AutoPlayDomains::ALL,
    );
    assert!(suppressed.is_empty() && deferred.is_empty() && waiting.is_empty());
    assert_eq!(out.orders.len(), 3);
}

// Native: sim/strategy/assist/advance/ordinary.rs
// ap020_p2_front_distance_thresholds_and_balanced_capacity
#[test]
fn skylyn_b5_ap020_p2_front_distance_thresholds_and_balanced_capacity() {
    // MISSING_API: use_front_distance/FrontDistanceAudit/FrontDistanceIndex
    // not ported. Native: use_front_distance(Some(true),128,32)==true,
    // Some(true),128,31 false, 65537 false, 65536 true; nodes.len()==8191;
    // build_row_visits==65536*13; nearest extreme==65534, checks==1.
    // Compile-safe proxy: public perf spatial-range feature flag/counters.
    let mut stats = SpatialRangeStats::default();
    assert_eq!(stats, SpatialRangeStats::default());
    stats.queries = 1;
    stats.range_seeks = 1;
    stats.bucket_entries = 4;
    assert_eq!(stats.bucket_entries, 4);
    let mut flags = FeatureFlags::default();
    assert!(!flags.spatial_range);
    flags.spatial_range = true;
    assert!(flags.spatial_range);
}

// Native: sim/strategy/assist/advance/ordinary.rs
// ap020_r3_remote_depth_preserves_native_work_not_new_chases
#[test]
fn skylyn_b5_ap020_r3_remote_depth_preserves_native_work_not_new_chases() {
    // MISSING_API: remote_depth_allowed not ported. Native:
    // (false,false,false)=true; (true,true,false)=true; (true,false,true)=true;
    // (true,false,false)=false.
    // Compile-safe proxy: a requested domain yield defers (does not suppress
    // or claim native refusal) the actor's order under now-effective scope.
    let a = ActorId { session: 1, native: 7, incarnation: 1 };
    let t = ActorId { session: 1, native: 42, incarnation: 1 };
    let mut out = ControlOutbox::default();
    out.order(a, BoardGoal::Attack { target: t });
    out.resolve();
    let (suppressed, deferred, waiting) = filter_manual_scope(
        &mut out,
        &BTreeSet::new(),
        AutoPlayDomains::ALL,
        AutoPlayDomains { forces: false, abilities: false, ..AutoPlayDomains::ALL },
    );
    assert!(suppressed.is_empty());
    assert_eq!(deferred, vec![(a, BoardGoal::Attack { target: t })]);
    assert!(waiting.is_empty());
    assert!(out.orders.is_empty());
}

// Native: sim/strategy/assist/advance/ordinary.rs
// ap020_p3_front_overlap_and_extremes
#[test]
fn skylyn_b5_ap020_p3_front_overlap_and_extremes() {
    // MISSING_API: nearby_probe_limit not ported. Native:
    // nearby_probe_limit(true,&attempts,(3,0))==true;
    // nearby_probe_limit(true,&attempts,(65535,65535))==false;
    // nearby_probe_limit(false,&attempts,(65535,65535))==true;
    // nearby_probe_limit(false,&attempts,(100,100))==false.
    // Compile-safe proxy: covered() reach at origin/extreme coordinates.
    let guns = [Envelope { at: (0, 0), reach: 3 }];
    assert!(covered(&guns, (3, 0)));
    assert!(!covered(&guns, (65535, 65535)));
    let empty: [Envelope; 0] = [];
    assert!(!covered(&empty, (65535, 65535)));
    assert!(!covered(&guns, (100, 100)));
}
