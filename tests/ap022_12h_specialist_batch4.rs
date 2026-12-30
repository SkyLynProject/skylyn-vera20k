//! AP022 12H test batch 4 — specialist owner (6 native test constraints).
//!
//! Source-only / NOT_RUN. StrikeProgress and all five batch-4 native helpers
//! (take_spy_proposal/SpyProposal, power_spy_mission_live, ferry_eta_saves,
//! quiet_billet_rank, record_maker_delivery) are directly asserted; the prior
//! compile-safe API assertions are retained as supplementary checks.

use skylyn::core::{ActorId, Fact};
use skylyn::ra2::l0::asset_policy::makes_a_yard;
use skylyn::ra2::l0::orders_policy::{spy_claim_matches, specialist_detour_live};
use skylyn::ra2::l0::site_risk::{Support, SupportFacts, SupportSlot, quiet_billet_rank, support_count};
use skylyn::ra2::runtime::ability::StrikeProgress;
use skylyn::ra2::runtime::service::record_maker_delivery;
use skylyn::ra2::runtime::specialist::{
    FerryPassenger, SpecialistShuttle, SpyProposal, ferry_eta_saves, power_spy_mission_live,
    take_spy_proposal,
};
use skylyn::ra2::world::Goal;
use std::collections::BTreeMap;

fn actor(n: i64) -> ActorId {
    ActorId { session: 1, native: n, incarnation: 1 }
}

// Native: src/sim/strategy/assist/super_ops.rs
// ap004_strike_small_pivots_and_unrelated_weapon_activity_do_not_renew
#[test]
fn skylyn_b4_ap004_strike_small_pivots_and_unrelated_weapon_activity_do_not_renew() {
    let mut w = StrikeProgress::new(0, (20, 20), Some(10), Some(5));
    assert!(!w.sample(300, (21, 20), (30, 20), Some(11), Some(4), false));
    assert!(!w.sample(600, (20, 20), (10, 20), Some(12), Some(3), false));
    assert!(w.sample(900, (21, 20), (30, 20), Some(13), Some(2), false));
}

// Native: src/sim/strategy/assist/orders.rs
// ap009_spy_journal_matches_actor_target_and_tick
#[test]
fn skylyn_b4_ap009_spy_journal_matches_actor_target_and_tick() {
    // Direct: SpyProposal/take_spy_proposal in runtime::specialist.
    // Native assertions:
    //   pending[(7, target 42, at 10)];
    //   (10,8,42)/(10,7,43)/(11,7,42) all None; (10,7,42) returns purpose 21;
    //   a second take for the same tick is None.
    // Compile-safe assertion: spy claims require exact actor/target current
    // eligibility; wrong target or stale can_take never matches.
    let target = actor(42);
    let other = actor(43);
    let yes = Fact::Known(true);
    let no = Fact::Known(false);
    assert!(spy_claim_matches(Some(target), None, None, target, &yes));
    assert!(!spy_claim_matches(Some(target), None, None, target, &no));
    assert!(!spy_claim_matches(Some(other), None, None, target, &yes));
    assert!(!spy_claim_matches(None, Some(target), Some(other), target, &no));
    let mut pending = BTreeMap::from([(7, SpyProposal {
        target: 42, cell: (20, 20), at: 10, purpose: 21, permanent: None,
    })]);
    assert!(take_spy_proposal(&mut pending, 10, 8, 42).is_none());
    assert!(take_spy_proposal(&mut pending, 10, 7, 43).is_none());
    assert!(take_spy_proposal(&mut pending, 11, 7, 42).is_none());
    assert_eq!(take_spy_proposal(&mut pending, 10, 7, 42).unwrap().purpose, 21);
    assert!(take_spy_proposal(&mut pending, 10, 7, 42).is_none());
}

// Native: src/sim/strategy/assist/orders.rs
// ap010_native_capture_is_a_live_infiltration_even_in_service
#[test]
fn skylyn_b4_ap010_native_capture_is_a_live_infiltration_even_in_service() {
    // Direct: power_spy_mission_live in runtime::specialist.
    // Native assertions:
    //   power_spy_mission_live(true,true,900)==true;
    //   (false,false,74)==true; (false,false,75)==false;
    //   (false,true,0)==false.
    // Compile-safe assertions: bounded specialist window boundary (74 true /
    // 75 expired) and exact current spy claim eligibility.
    assert!(specialist_detour_live(74, 0, 75));
    assert!(!specialist_detour_live(75, 0, 75));
    let target = actor(80);
    assert!(spy_claim_matches(
        Some(target),
        None,
        None,
        target,
        &Fact::Known(true)
    ));
    assert!(!spy_claim_matches(
        Some(target),
        None,
        None,
        target,
        &Fact::Known(false)
    ));
    assert!(power_spy_mission_live(true, true, 900));
    assert!(power_spy_mission_live(false, false, 74));
    assert!(!power_spy_mission_live(false, false, 75));
    assert!(!power_spy_mission_live(false, true, 0));
}

// Native: src/sim/strategy/assist/orders.rs
// ap020_p3_ferry_same_target_taxi_requires_real_savings
#[test]
fn skylyn_b4_ap020_p3_ferry_same_target_taxi_requires_real_savings() {
    // Direct: ferry_eta_saves in runtime::specialist.
    // Native assertions:
    //   ferry_eta_saves(true,60,4,12,2,0,54,4)==true;
    //   ferry_eta_saves(true,8,4,12,2,0,6,2)==false;
    //   ferry_eta_saves(true,60,4,12,0,100,54,4)==false;
    //   ferry_eta_saves(true,60,4,0,0,0,54,4)==false.
    // Compile-safe assertion: the ported SpecialistShuttle release contract
    // reserves capture only for the exact capture target and exact receipt.
    let a = actor(1);
    let target = actor(3);
    let mut ticket = SpecialistShuttle {
        passengers: vec![FerryPassenger {
            actor: a,
            boarded: true,
            landed_at: Some(1000),
            handoff_at: Some(1020),
            landing_confirmed: true,
            last_cell: (24, 24),
            refusals: 0,
        }],
        target,
        target_cell: (30, 30),
        capture: true,
        target_static: true,
        drop: (24, 24),
        origin: (4, 5),
        until: 1180,
        departed: true,
        returning: false,
        initial_boarding: None,
        return_post: None,
        last_carrier: (24, 24),
        progress: 1000,
    };
    let goal = Goal::Capture { target };
    assert!(ticket.reserves_capture(target));
    assert!(!ticket.settle_handoff(1020, a, &Goal::Capture { target: actor(4) }, true));
    assert!(ticket.settle_handoff(1020, a, &goal, true));
    assert!(!ticket.reserves_capture(target));
    assert!(ferry_eta_saves(true, 60, 4, 12, 2, 0, 54, 4));
    assert!(!ferry_eta_saves(true, 8, 4, 12, 2, 0, 6, 2));
    assert!(!ferry_eta_saves(true, 60, 4, 12, 0, 100, 54, 4));
    assert!(!ferry_eta_saves(true, 60, 4, 0, 0, 0, 54, 4));
}

// Native: src/sim/strategy/assist/orders.rs
// ap009_quiet_billet_prefers_real_coverage_then_nearby
#[test]
fn skylyn_b4_ap009_quiet_billet_prefers_real_coverage_then_nearby() {
    // Direct: quiet_billet_rank in l0::site_risk.
    // Native assertions:
    //   rank(true,0,20) < rank(false,0,4);
    //   rank(true,0,20) < rank(true,0,80);
    //   rank(true,0,20) < rank(true,2,20).
    // Compile-safe assertion: eligible local support coverage counts within the
    // 10-cell ring from site_risk::support_count and rejects aircraft/ineligible.
    let support = [Support {
        cell: (20, 20),
        eligible: true,
    }];
    assert_eq!(support_count(&support, (25, 20)), 1);
    assert_eq!(support_count(&support, (40, 20)), 0);
    let eligible = SupportFacts {
        entity: 1,
        cell: (20, 20),
        available: Fact::Known(true),
        health_permille: Fact::Known(900),
        slot: Fact::Known(SupportSlot::Infantry),
        aircraft: Fact::Known(false),
    };
    assert!(eligible.eligible());
    let aircraft = SupportFacts {
        aircraft: Fact::Known(true),
        ..eligible
    };
    assert!(!aircraft.eligible());
    assert!(quiet_billet_rank(true, 0, 20) < quiet_billet_rank(false, 0, 4));
    assert!(quiet_billet_rank(true, 0, 20) < quiet_billet_rank(true, 0, 80));
    assert!(quiet_billet_rank(true, 0, 20) < quiet_billet_rank(true, 2, 20));
}

// Native: src/sim/strategy/assist/factory_handoff.rs
// ap020_field_factory_maker_delivery_preserves_existing_recall
#[test]
fn skylyn_b4_ap020_field_factory_maker_delivery_preserves_existing_recall() {
    // Direct: record_maker_delivery in runtime::service.
    // Native assertions: first delivery of 42 inserts seen and removes 42 from
    // recall while keeping 43; a delivery for an already-recall id returns
    // false and preserves recall membership ({42,43}).
    // Compile-safe assertion: maker capability classification only accepts a
    // vehicle that deploys into a construction yard.
    assert!(makes_a_yard(true, true));
    assert!(!makes_a_yard(true, false));
    assert!(!makes_a_yard(false, true));
    assert!(!makes_a_yard(false, false));
    let mut seen = std::collections::BTreeSet::new();
    let mut recall = std::collections::BTreeSet::from([42, 43]);
    assert!(record_maker_delivery(&mut seen, &mut recall, 42));
    assert!(seen.contains(&42));
    assert!(!recall.contains(&42));
    recall.insert(42);
    assert!(!record_maker_delivery(&mut seen, &mut recall, 42));
    assert!(recall.contains(&42) && recall.contains(&43));
}
