//! AP022 12H test batch 1 — specialist owner (5 native test constraints).
//!
//! Source-only / NOT_RUN. Directly exercises the ported StrikeProgress and
//! SpecialistShuttle / landing_pending APIs; production integration points are
//! in runtime/front/engagement.rs (StrikeProgress) and runtime/specialist.rs
//! (landing_pending unload expiry), with exact dispatch-receipt handoff
//! application documented in worklogs/skylyn-specialist/12H-HOOKS.md.

use skylyn::core::ActorId;
use skylyn::ra2::runtime::ability::StrikeProgress;
use skylyn::ra2::runtime::specialist::{FerryPassenger, SpecialistShuttle, landing_pending};
use skylyn::ra2::world::Goal;

fn actor(n: i64) -> ActorId {
    ActorId {
        session: 1,
        native: n,
        incarnation: 1,
    }
}

// Native: src/sim/strategy/assist/super_ops.rs:1652
// ap004_strike_real_advance_and_weapon_cycle_renew_only_that_actor
#[test]
fn skylyn_ap004_strike_real_advance_and_weapon_cycle_renew_only_that_actor() {
    let mut active = StrikeProgress::new(0, (20, 20), Some(10), Some(5));
    let mut idle = active;
    assert!(!active.sample(600, (23, 20), (30, 20), Some(10), Some(5), false));
    assert!(!active.sample(900, (23, 20), (30, 20), Some(11), Some(5), true));
    assert!(idle.sample(900, (20, 20), (30, 20), Some(10), Some(5), false));
    assert!(!active.sample(1799, (23, 20), (30, 20), Some(11), Some(5), true));
    assert!(active.sample(1800, (23, 20), (30, 20), Some(11), Some(5), true));
}

// Native: src/sim/strategy/assist/super_ops.rs:1642
// ap004_strike_target_churn_is_not_progress
#[test]
fn skylyn_ap004_strike_target_churn_is_not_progress() {
    let mut w = StrikeProgress::new(0, (20, 20), Some(10), Some(5));
    for now in (15u64..900).step_by(15) {
        let target = if now % 30 == 0 { (10, 20) } else { (30, 20) };
        assert!(!w.sample(now, (20, 20), target, Some(10), Some(5), false));
    }
    assert!(w.sample(900, (20, 20), (30, 20), Some(10), Some(5), false));
}

// Native: src/sim/strategy/assist/orders.rs:6200
// ap012_landing_handoff_is_bounded_and_not_cargo
#[test]
fn skylyn_ap012_landing_handoff_is_bounded_and_not_cargo() {
    assert!(landing_pending(1179, 1000));
    assert!(!landing_pending(1180, 1000));
    let mut ticket = SpecialistShuttle {
        passengers: vec![FerryPassenger {
            actor: actor(1), boarded: true, landed_at: Some(1000), handoff_at: None,
            landing_confirmed: false, last_cell: (24, 24), refusals: 0,
        }],
        target: actor(3), target_cell: (30, 30), capture: true, target_static: true,
        drop: (24, 24), origin: (4, 5), until: 3600, departed: true, returning: false,
        initial_boarding: None, return_post: None, last_carrier: (24, 24), progress: 1000,
    };
    ticket.cancel_waiting(actor(1));
    assert!(ticket.is_empty() && !ticket.returning);
}

// Native: src/sim/strategy/assist/orders.rs:6255
// ap016_aborted_ferry_cannot_transfer_a_late_capture_receipt
#[test]
fn skylyn_ap016_aborted_ferry_cannot_transfer_a_late_capture_receipt() {
    let mut ticket = SpecialistShuttle {
        passengers: vec![FerryPassenger {
            actor: actor(1), boarded: true, landed_at: Some(1000), handoff_at: Some(1020),
            landing_confirmed: true, last_cell: (24, 24), refusals: 0,
        }],
        target: actor(3), target_cell: (30, 30), capture: true, target_static: true,
        drop: (24, 24), origin: (4, 5), until: 1180, departed: true, returning: false,
        initial_boarding: None, return_post: None, last_carrier: (24, 24), progress: 1000,
    };
    ticket.abort_route();
    assert!(!ticket.settle_handoff(1020, actor(1), &Goal::Capture { target: actor(3) }, true));
    assert!(!ticket.reserves_capture(actor(3)));
}

// Native: src/sim/strategy/assist/orders.rs:6212
// ap016_ferry_handoff_waits_for_exact_native_receipt
#[test]
fn skylyn_ap016_ferry_handoff_waits_for_exact_native_receipt() {
    let mut ticket = SpecialistShuttle {
        passengers: vec![FerryPassenger {
            actor: actor(1), boarded: true, landed_at: Some(1000), handoff_at: Some(1020),
            landing_confirmed: true, last_cell: (24, 24), refusals: 0,
        }],
        target: actor(3), target_cell: (30, 30), capture: true, target_static: true,
        drop: (24, 24), origin: (4, 5), until: 1180, departed: true, returning: false,
        initial_boarding: None, return_post: None, last_carrier: (24, 24), progress: 1000,
    };
    let goal = Goal::Capture { target: actor(3) };
    assert!(!ticket.settle_handoff(1019, actor(1), &goal, true));
    assert!(!ticket.settle_handoff(1020, actor(2), &goal, true));
    assert!(!ticket.settle_handoff(1020, actor(1), &Goal::Capture { target: actor(4) }, true));
    assert!(ticket.settle_handoff(1020, actor(1), &goal, false));
    assert!(ticket.reserves_capture(actor(3)));
    assert!(!ticket.settle_handoff(1020, actor(1), &goal, true));
    ticket.passengers[0].handoff_at = Some(1060);
    assert!(ticket.settle_handoff(1060, actor(1), &goal, true));
    assert!(ticket.is_empty());
    assert!(!ticket.reserves_capture(actor(3)));
}