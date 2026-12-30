//! AP022 12H test batch 5 — specialist owner (7 native test constraints).
//!
//! Source-only / NOT_RUN. Remaining UNMAPPED constraints after batch1–4;
//! DeliveryProgress is directly asserted; absent helpers keep native assertions
//! in comments with compile-safe proxies (MISSING_API in the batch5 CSV).

use skylyn::core::*;
use skylyn::ra2::l0::delivery_policy::DeliveryProgress;
use skylyn::ra2::l0::orders_policy::joint_prize_matches;
use skylyn::ra2::l0::policy::fallback_policy::VetoLedger;

fn actor(n: i64) -> ActorId {
    ActorId { session: 1, native: n, incarnation: 1 }
}

// Native: sim/strategy/assist/joint_ops.rs
// ap003_only_screen_requests_the_engineer_handoff
#[test]
fn skylyn_b5_ap003_only_screen_requests_the_engineer_handoff() {
    // MISSING_API: Director::screened_prize/ActiveOperation/Stage and
    // receipt_operation are not ported. Native: screened_prize None initially;
    // Assemble/Breach/Clear/Screen/Withdraw => Some(21) only at Screen.
    // Compile-safe proxy: exact joint prize identity/fact gating.
    let target = actor(21);
    let other = actor(22);
    let visible = Fact::Known(true);
    let capturable = Fact::Known(true);
    let owned = Fact::Known(false);
    assert!(joint_prize_matches(Some(target), target, &visible, &capturable, &owned));
    assert!(!joint_prize_matches(None, target, &visible, &capturable, &owned));
    assert!(!joint_prize_matches(Some(other), target, &visible, &capturable, &owned));
    assert!(!joint_prize_matches(
        Some(target),
        target,
        &Fact::Known(false),
        &capturable,
        &owned
    ));
}

// Native: sim/strategy/assist/tracked.rs
// ap005_aim_window_uses_the_previous_matching_admitted_target
#[test]
fn skylyn_b5_ap005_aim_window_uses_the_previous_matching_admitted_target() {
    // MISSING_API: Tracker/recent_native_attack/propose_goal not ported.
    // Native aim window: record Engage target 8 at 10 => recent_native_attack
    // true at 11 and 54, false at 55, wrong target 9 false; propose target 9
    // at 20 does not erase target 8's admitted native attack.
    // Compile-safe proxy: ControlBoard order history keeps the latest attempt
    // per actor; note its cooldown is 15 frames, not the native 45-frame aim
    // window, so only the latest-record semantics are asserted here.
    let a = actor(7);
    let g8 = BoardGoal::Attack { target: actor(8) };
    let g9 = BoardGoal::Attack { target: actor(9) };
    let mut recent = Vec::new();
    remember_order(&mut recent, None, a, g8, 10);
    assert!(order_history_contains(&recent, 11, a, &g8));
    assert!(order_history_contains(&recent, 10 + ORDER_ISSUE_COOLDOWN - 1, a, &g8));
    assert!(!order_history_contains(&recent, 10 + ORDER_ISSUE_COOLDOWN, a, &g8));
    assert!(!order_history_contains(&recent, 11, a, &g9));
    remember_order(&mut recent, None, a, g9, 20);
    assert!(!order_history_contains(&recent, 20, a, &g8));
    assert!(order_history_contains(&recent, 20, a, &g9));
}

// Native: sim/strategy/assist/mission.rs
// ap020_p3_only_soft_tracked_goals_can_yield_to_native_fire
#[test]
fn skylyn_b5_ap020_p3_only_soft_tracked_goals_can_yield_to_native_fire() {
    // MISSING_API: soft_fire_order/Goal::AttackMove/GuardAt/Stop variants are
    // not ported in this shape. Native: soft_fire_order true only for
    // AttackMove+AttackMove and Guard/GuardAt+Guard; Move/Move, Move+Dodge,
    // Move+Kite, Stop+Move, Attack+Attack, Guard+None, Guard+Avoid all false.
    // Compile-safe proxy: TaskLedger temporary interruptions (Dodge/Avoid and
    // Counter Kite) stay permitted while other intents remain job-scoped.
    let a = actor(7);
    let mut l = TaskLedger::new();
    let goal = TaskGoal::Capture { target: 42 };
    l.claim(10, a, JobKind::Engineer, Some(42), Some((20, 20)), (14, 20));
    assert!(l.permits(a, Some(TrackedKind::Capture), goal));
    assert!(!l.permits(a, Some(TrackedKind::Capture), TaskGoal::Capture { target: 43 }));
    assert!(l.permits(a, Some(TrackedKind::Dodge), TaskGoal::Capture { target: 43 }));
    assert!(l.permits(a, Some(TrackedKind::Avoid), TaskGoal::Capture { target: 43 }));
    let c = actor(9);
    l.claim(20, c, JobKind::Counter, Some(50), Some((5, 5)), (1, 1));
    assert!(l.permits(c, Some(TrackedKind::Kite), TaskGoal::Capture { target: 43 }));
    assert!(!l.permits(c, Some(TrackedKind::Capture), TaskGoal::Capture { target: 43 }));
    assert!(l.permits(c, Some(TrackedKind::Attack), TaskGoal::Attack { target: 50 }));
}

// Native: sim/strategy/assist/mission.rs
// ap020_p3_retreat_deadline_is_finite_and_not_refreshed
#[test]
fn skylyn_b5_ap020_p3_retreat_deadline_is_finite_and_not_refreshed() {
    // MISSING_API: retreat_held(now, deadline) not ported. Native:
    // retreat_held(149,Some(150))==true; 150 false; 151 false; 10,None false.
    // Compile-safe proxy: VetoLedger keeps a finite inclusive-exclusive
    // deadline per actor/target (VETO_FRAMES=180, not the native 150).
    let mut vetoes = VetoLedger::default();
    vetoes.veto(100, 17, 1);
    assert!(!vetoes.permits(17, 1, 279));
    assert!(vetoes.permits(17, 1, 280));
    assert!(vetoes.permits(17, 1, 280));
    assert!(vetoes.permits(18, 1, 100));
}

// Native: sim/strategy/assist/mission.rs
// ap020_p3_new_native_leg_is_not_old_waypoint_completion
#[test]
fn skylyn_b5_ap020_p3_new_native_leg_is_not_old_waypoint_completion() {
    // MISSING_API: native_override_activity/p3_settle_native not ported.
    // Native: settle Dodge at 130 => Resume; new native leg (14,10) or target
    // 77 or moved cell (13,10) is native activity; current cell only is not;
    // p3_settle_native true waits through 340 then Replans at 341; false
    // resumes; Wait/AlreadyRunning/Replan decisions unchanged.
    // Compile-safe proxy: a new TaskLedger proposal replaces the active goal
    // but only exact rejected settlement restores the old leg.
    let a = actor(7);
    let old = TaskGoal::Capture { target: 80 };
    let new = TaskGoal::Capture { target: 83 };
    let mut l = TaskLedger::new();
    l.claim(100, a, JobKind::Engineer, Some(80), Some((30, 30)), (2, 2));
    l.claim_requested(130, a, JobKind::Engineer, Some(83), Some((40, 40)), (2, 2), new);
    assert!(l.permits(a, Some(TrackedKind::Capture), new));
    assert!(!l.permits(a, Some(TrackedKind::Capture), old));
    assert!(l.settle_request(130, a, new, false));
    assert!(l.permits(a, Some(TrackedKind::Capture), old));
    assert!(!l.permits(a, Some(TrackedKind::Capture), new));
}

// Native: sim/strategy/assist/regional_production.rs
// ap021_delivery_quantity_survives_loss_of_undelivered_holders
#[test]
fn skylyn_b5_ap021_delivery_quantity_survives_loss_of_undelivered_holders() {
    let mut progress = DeliveryProgress::new(10);
    for id in 1..=6 {
        assert!(progress.observe_holder(id));
        assert!(progress.observe_delivery(id));
        assert!(!progress.observe_delivery(id));
    }
    for id in 7..=10 {
        assert!(progress.observe_holder(id));
    }
    for id in 7..=10 {
        progress.lose_holder(id);
    }
    assert_eq!(progress.remaining(), 4);
    assert!(!progress.observe_holder(1), "delivered identity cannot be credited twice");
    for id in 11..=14 {
        assert!(progress.observe_holder(id));
        assert!(progress.observe_delivery(id));
    }
    assert_eq!(progress.remaining(), 0);
    assert!(!progress.observe_holder(15));
}

// Native: sim/strategy/assist/operations.rs
// ap022_cross_operation_target_change_retires_old_attempt
#[test]
fn skylyn_b5_ap022_cross_operation_target_change_retires_old_attempt() {
    // MISSING_API: Director::sync_cross/cross_due/propose/scope_changed not
    // ported. Native: cross due at 10; after propose not due at 130; target
    // change to 8 gets a new goal id and is due at 130; scope change retires
    // cross (None).
    // Compile-safe proxy: a new TaskLedger target replaces the old attempt,
    // permits only the new target, and release clears the attempt.
    let a = actor(7);
    let old = TaskGoal::Capture { target: 80 };
    let new = TaskGoal::Capture { target: 81 };
    let mut l = TaskLedger::new();
    l.claim(100, a, JobKind::Engineer, Some(80), Some((20, 20)), (10, 20));
    assert!(l.permits(a, Some(TrackedKind::Capture), old));
    l.claim(130, a, JobKind::Engineer, Some(81), Some((30, 20)), (10, 20));
    assert!(!l.permits(a, Some(TrackedKind::Capture), old));
    assert!(l.permits(a, Some(TrackedKind::Capture), new));
    l.release(a);
    assert!(l.get(a).is_none());
}
