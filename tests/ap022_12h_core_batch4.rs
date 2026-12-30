//! AP022 12H test batch 4 — core owner (10 native test constraints).
//!
//! Source-only / NOT_RUN. TaskLedger core API directly asserts the remaining
//! task-index/refusal/identity tests; wrapper gaps keep native assertions in
//! comments and use the closest public TaskLedger/ManualHolds behavior.
//! Fifth-pass update: new core APIs did not add yield_engineer_to_ferry,
//! TaskLedger::permits/TrackedKind, yard_retry_due or
//! bind_admitted_expansion_plot. Sixth-pass update: all four are now ported
//! and directly asserted (TrackedKind/permits, yield_engineer_to_ferry,
//! yard_result_pending/yard_retry_due, MakerJourney/bind_admitted_expansion_plot).

use skylyn::core::*;
use std::collections::BTreeMap;

fn actor(n: i64) -> ActorId {
    ActorId { session: 1, native: n, incarnation: 1 }
}

fn assert_target_projection(l: &TaskLedger) {
    let mut expected = BTreeMap::<(JobKind, u64), usize>::new();
    for (_, job) in l.entries() {
        if let Some(target) = job.target {
            *expected.entry((job.kind, target)).or_default() += 1;
        }
    }
    assert_eq!(l.target_index_counts(), Some(&expected));
}

// Native: src/sim/strategy/assist/tasks.rs
// ap020_p2_task_target_index_bound_rearms_only_after_drain
#[test]
fn skylyn_b4_ap020_p2_task_target_index_bound_rearms_only_after_drain() {
    let mut l = TaskLedger::with_target_index(Some(true));
    for n in 0..=TARGET_INDEX_MAX_JOBS as u64 {
        l.claim(1, actor(n as i64), JobKind::Engineer, Some(n), None, (0, 0));
    }
    assert!(l.target_index_counts().is_none());
    assert_eq!(l.pending_at(JobKind::Engineer, 42), 1);
    assert!(!l.reserved(JobKind::Engineer, 42, actor(42)));
    l.release(actor(0));
    assert!(l.target_index_counts().is_none());
    for n in 1..=TARGET_INDEX_MAX_JOBS as u64 {
        l.release(actor(n as i64));
    }
    let empty: BTreeMap<(JobKind, u64), usize> = BTreeMap::new();
    assert_eq!(l.target_index_counts(), Some(&empty));
    l.claim(2, actor(1), JobKind::Engineer, Some(42), None, (0, 0));
    let mut expected = BTreeMap::<(JobKind, u64), usize>::new();
    expected.insert((JobKind::Engineer, 42), 1);
    assert_eq!(l.target_index_counts(), Some(&expected));
    let audit = l.target_audit();
    assert_eq!((audit.cap_drops, audit.cap_rearms), (1, 1));
}

// Native: src/sim/strategy/assist/tasks.rs
// ap020_p2_task_target_index_preserves_exclusion_and_key_replacements
#[test]
fn skylyn_b4_ap020_p2_task_target_index_preserves_exclusion_and_key_replacements() {
    let mut l = TaskLedger::with_target_index(Some(true));
    for n in 1..=40u64 {
        l.claim(1, actor(n as i64), JobKind::Crate, None, Some((1, 1)), (0, 0));
    }
    l.claim(2, actor(1), JobKind::Engineer, Some(80), None, (0, 0));
    assert_eq!(l.pending_at(JobKind::Engineer, 80), 1);
    assert!(!l.reserved(JobKind::Engineer, 80, actor(1)));
    assert!(l.reserved(JobKind::Engineer, 80, actor(2)));
    l.claim(3, actor(2), JobKind::Engineer, Some(80), None, (0, 0));
    assert!(l.reserved(JobKind::Engineer, 80, actor(1)));
    l.claim(4, actor(2), JobKind::Bridge, Some(80), None, (0, 0));
    assert_eq!(l.pending_at(JobKind::Engineer, 80), 1);
    assert_eq!(l.pending_at(JobKind::Bridge, 80), 1);
    l.claim(5, actor(2), JobKind::Bridge, Some(80), Some((2, 2)), (0, 0));
    assert_eq!(l.pending_at(JobKind::Bridge, 80), 1);
    assert_eq!(l.pending_at(JobKind::Engineer, 81), 0);
    assert_target_projection(&l);
    l.release(actor(1));
    assert_eq!(l.pending_at(JobKind::Engineer, 80), 0);
    assert_target_projection(&l);
    assert!(l.target_audit().adds > 0 || l.target_audit().indexed > 0);
}

// Native: src/sim/strategy/assist/tasks.rs
// ap016_refusal_terminal_feedback_matches_exact_assignment
#[test]
fn skylyn_b4_ap016_refusal_terminal_feedback_matches_exact_assignment() {
    let mut l = TaskLedger::new();
    l.claim(10, actor(7), JobKind::Engineer, Some(80), Some((30, 30)), (2, 2));
    let goal = TaskGoal::Capture { target: 80 };
    assert!(l.refused(actor(7), TaskGoal::Capture { target: 81 }).is_none());
    assert!(l.refused(actor(7), goal).is_none());
    assert!(l.refused(actor(7), goal).is_none());
    let end = l.refused(actor(7), goal).unwrap();
    assert_eq!(end.actor, actor(7));
    assert_eq!(end.job.target, Some(80));
    assert_eq!(end.reason, TaskEndReason::RefusalsExhausted);
    assert!(end.needs_replan());
    assert!(l.get(actor(7)).is_none());
    assert!(l.refused(actor(7), goal).is_none());
}

// Native: src/sim/strategy/assist/tasks.rs
// ap021_persistent_task_identity_survives_refresh_and_rollback_not_reacquisition
#[test]
fn skylyn_b4_ap021_persistent_task_identity_survives_refresh_and_rollback_not_reacquisition() {
    let mut l = TaskLedger::new();
    l.claim(10, actor(7), JobKind::Engineer, Some(80), Some((30, 30)), (2, 2));
    let old = l.get(actor(7)).unwrap().id;
    l.claim(11, actor(7), JobKind::Engineer, Some(80), Some((30, 30)), (3, 3));
    assert_eq!(l.get(actor(7)).unwrap().id, old);
    let goal = TaskGoal::Capture { target: 81 };
    l.claim_requested(12, actor(7), JobKind::Engineer, Some(81), Some((40, 40)), (3, 3), goal);
    let proposal = l.get(actor(7)).unwrap().id;
    assert_ne!(proposal, old);
    assert!(l.settle_request(12, actor(7), goal, false));
    assert_eq!(l.get(actor(7)).unwrap().id, old);
    l.release(actor(7));
    l.claim(13, actor(7), JobKind::Engineer, Some(80), Some((30, 30)), (3, 3));
    assert!(l.get(actor(7)).unwrap().id > proposal);
    assert!(!l.settle_request(12, actor(7), goal, false));
}

// Native: src/sim/strategy/assist/tasks.rs
// ap016_unconfirmed_end_is_not_a_retry_or_success
#[test]
fn skylyn_b4_ap016_unconfirmed_end_is_not_a_retry_or_success() {
    let mut l = TaskLedger::new();
    l.claim(10, actor(7), JobKind::Spy, Some(80), Some((30, 30)), (2, 2));
    let job = l.get(actor(7)).unwrap();
    let end = JobEnd {
        actor: actor(7),
        job,
        reason: TaskEndReason::Unconfirmed,
    };
    assert!(!end.needs_replan());
    assert_ne!(end.reason, TaskEndReason::EffectObserved);
    assert!(!JobEnd { reason: TaskEndReason::ScopeReleased, ..end }.needs_replan());
    assert!(JobEnd { reason: TaskEndReason::NoProgress, ..end }.needs_replan());
}

// Native: src/sim/strategy/assist/tasks.rs
// ap020_p3_ferry_scope_release_cannot_restore_old_job
#[test]
fn skylyn_b4_ap020_p3_ferry_scope_release_cannot_restore_old_job() {
    // Direct TaskLedger API. Native assertions:
    //   yield(20,7,80,9)==true; release(7);
    //   settle_request(20,7,Enter{9},false)==false; get(7)==None;
    //   claim Bridge 80; yield(40,7,80,9)==false.
    let mut l = TaskLedger::new();
    let a = actor(7);
    l.claim(10, a, JobKind::Engineer, Some(80), Some((30, 30)), (2, 2));
    assert!(l.yield_engineer_to_ferry(20, a, 80, 9));
    l.release(a);
    assert!(!l.settle_request(20, a, TaskGoal::Enter { target: 9 }, false));
    assert!(l.get(a).is_none());
    l.claim(30, a, JobKind::Bridge, Some(80), Some((30, 30)), (2, 2));
    assert!(!l.yield_engineer_to_ferry(40, a, 80, 9));
}

// Native: src/sim/strategy/assist/tasks.rs
// ap020_p3_ferry_transfer_rolls_back_exact_engineer_job
#[test]
fn skylyn_b4_ap020_p3_ferry_transfer_rolls_back_exact_engineer_job() {
    // Direct TaskLedger API. Native assertions:
    //   yield(20,7,80,9)==true removes engineer job;
    //   wrong tick/target Enter receipts are rejected;
    //   rejected exact Enter receipt restores original target/assigned_at/
    //   last_progress/phase; accepted exact Enter removes job.
    let mut l = TaskLedger::with_target_index(Some(true));
    let a = actor(7);
    l.claim(10, a, JobKind::Engineer, Some(80), Some((30, 30)), (2, 2));
    let original = l.get(a).unwrap();
    assert!(!l.yield_engineer_to_ferry(20, a, 81, 9));
    assert!(l.yield_engineer_to_ferry(20, a, 80, 9));
    assert!(l.get(a).is_none());
    assert!(!l.yield_engineer_to_ferry(20, a, 80, 10));
    assert!(!l.settle_request(19, a, TaskGoal::Enter { target: 9 }, true));
    assert!(!l.settle_request(20, a, TaskGoal::Enter { target: 10 }, true));
    assert!(l.settle_request(20, a, TaskGoal::Enter { target: 9 }, false));
    let restored = l.get(a).unwrap();
    assert_eq!(restored.kind, original.kind);
    assert_eq!(restored.target, original.target);
    assert_eq!(restored.assigned_at, original.assigned_at);
    assert_eq!(restored.last_progress, original.last_progress);
    assert_eq!(restored.phase, original.phase);
    assert_target_projection(&l);
    assert!(l.yield_engineer_to_ferry(30, a, 80, 9));
    assert!(l.settle_request(30, a, TaskGoal::Enter { target: 9 }, true));
    assert!(l.get(a).is_none());
    assert_target_projection(&l);
}

// Native: src/sim/strategy/assist/orders.rs
// ap009_observed_delivery_job_survives_unqueued_first_click
#[test]
fn skylyn_b4_ap009_observed_delivery_job_survives_unqueued_first_click() {
    // Direct TaskLedger permits/TrackedKind. Native assertions:
    //   settle_request(10,7,Capture42,false)==true; get(7).target==Some(42);
    //   permits(7,Some(Capture),Capture42)==true; wrong target 43==false.
    let mut l = TaskLedger::new();
    let a = actor(7);
    let goal = TaskGoal::Capture { target: 42 };
    l.claim(10, a, JobKind::Engineer, Some(42), Some((20, 20)), (14, 20));
    l.claim_requested(10, a, JobKind::Engineer, Some(42), Some((20, 20)), (14, 20), goal);
    assert!(l.settle_request(10, a, goal, false));
    assert_eq!(l.get(a).unwrap().target, Some(42));
    assert!(l.permits(a, Some(TrackedKind::Capture), goal));
    assert!(!l.permits(a, Some(TrackedKind::Capture), TaskGoal::Capture { target: 43 }));
}

// Native: src/sim/strategy/assist/expand.rs
// ap020_p3_preflight_admitted_plot_preserves_yard_retry
#[test]
fn skylyn_b4_ap020_p3_preflight_admitted_plot_preserves_yard_retry() {
    // Direct TaskLedger yard result/retry + MakerJourney binding API.
    // Native assertions: admitted Deploy settles exact request and updates
    // actual journey; later yard_site(170,...,journey.0) gives
    // yard_retry_due(170)==true; same-site receipt does not advance progress.
    let mut l = TaskLedger::new();
    let mut journey: MakerJourney = ((80, 80), (79, 80), 10);
    let a = actor(17);
    let actual = (79, 80);
    l.yard_site(10, a, journey.0, actual);
    l.yard_site(20, a, actual, actual);
    l.yard_requested(20, a);
    assert!(l.yard_result_pending(21, a, Some(20)));
    assert!(!l.yard_result_pending(21, a, None));
    assert!(!l.yard_result_pending(170, a, Some(20)));
    assert!(l.settle_request(20, a, TaskGoal::Deploy, true));
    bind_admitted_expansion_plot(&mut journey, actual, 20);
    assert_eq!(journey, (actual, actual, 20));
    assert!(!l.yard_retry_due(169, a));
    l.yard_site(170, a, journey.0, actual);
    assert!(l.yard_retry_due(170, a));
    bind_admitted_expansion_plot(&mut journey, actual, 170);
    assert_eq!(journey.2, 20, "same-site receipt is not travel progress");
}

// Native: src/sim/control/board.rs
// ap019_unload_respects_independent_occupant_reservations
#[test]
fn skylyn_b4_ap019_unload_respects_independent_occupant_reservations() {
    let hand = HandId(1);
    let mut holds = ManualHolds::default();
    assert!(holds.reserve(hand, actor(7)));
    assert!(holds.reserve(hand, actor(9)));
    assert!(holds.contains(hand, actor(7)));
    assert!(holds.contains(hand, actor(9)));
    assert!(!holds.contains(hand, actor(5)));
    assert!(!holds.contains(hand, actor(8)));
    let empty = ManualHolds::default();
    assert!(!empty.contains(hand, actor(7)));
    assert!(!holds.contains(HandId(2), actor(7)));
}
