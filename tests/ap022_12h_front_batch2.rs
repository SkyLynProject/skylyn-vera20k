//! AP022 12H test batch 2 — front owner (10 native test constraints).
//!
//! Source-only / NOT_RUN. Each test reads the native AP022 test constraint and
//! asserts it through the existing public SkyLyn L0 policy API. Wrapper-only
//! differences are documented in comments; all rows are IMPLEMENTED_SOURCE_NOT_RUN
//! unless marked MISSING_API in worklogs/audit/12H-TEST-BATCH2-IMPLEMENTED.csv.

use skylyn::core::Fact;
use skylyn::ra2::composition::{best_gap, matchup_need, pending_role_discount};
use skylyn::ra2::l0::combat::FireEstimate;
use skylyn::ra2::l0::doctrine_policy::{TheaterProfile, theater_profile};
use skylyn::ra2::l0::intelligence_policy::{Assessment, FireEstimateFacts, assess};
use skylyn::ra2::l0::safety_policy::{
    Review, footprint_surveyed, retain_fixed_contact, review_capture_route,
};
use skylyn::ra2::l0::site_risk::Envelope;
use skylyn::ra2::micro::DirectShot;

fn fire(volley: u64, rate: u64) -> FireEstimate {
    FireEstimate {
        volley_milli: volley,
        output90_milli: rate,
        ..FireEstimate::default()
    }
}

fn shot(volley: u64, rate: u64, hp: i32) -> DirectShot {
    DirectShot::read(fire(volley, rate), hp).expect("direct fire")
}

fn assess_fire(legal: bool, fire: FireEstimate, hp: i32) -> Assessment {
    assess(
        legal,
        FireEstimateFacts {
            uncertain: fire.uncertain,
            finish_ticks: fire.finish_ticks(hp),
            shots_to_finish: fire.shots_to_finish(hp),
            output90_milli: fire.output90_milli,
        },
        hp,
    )
}

// Native: src/sim/strategy/assist/doctrine.rs
// ap004_theater_uses_session_and_live_hostile_count
#[test]
fn skylyn_b2_ap004_theater_uses_session_and_live_hostile_count() {
    assert_eq!(theater_profile(false, 0), TheaterProfile::NoHostiles);
    assert_eq!(theater_profile(false, 1), TheaterProfile::Duel);
    assert_eq!(theater_profile(false, 7), TheaterProfile::MultiOpponent);
    assert_eq!(theater_profile(false, 119), TheaterProfile::MassOpponent);
    assert_eq!(theater_profile(true, 1), TheaterProfile::Campaign);
    assert_eq!(theater_profile(true, 119), TheaterProfile::Campaign);
}

// Native: src/sim/strategy/assist/doctrine.rs
// ap005_new_front_quota_is_not_proportional_to_the_number_of_houses
#[test]
fn skylyn_b2_ap005_new_front_quota_is_not_proportional_to_the_number_of_houses() {
    assert_eq!(theater_profile(false, 1).new_front_quota(), 2);
    assert_eq!(theater_profile(false, 7).new_front_quota(), 1);
    assert_eq!(theater_profile(false, 119).new_front_quota(), 1);
    assert_eq!(theater_profile(true, 119).new_front_quota(), 1);
}

// Native: src/sim/strategy/assist/composition.rs
// ap008_matchup_stock_floors_bound_remote_mass_and_local_need
#[test]
fn skylyn_b2_ap008_matchup_stock_floors_bound_remote_mass_and_local_need() {
    assert_eq!(matchup_need(0, 0, 100), 0);
    assert_eq!(matchup_need(0, 119, 100), 2);
    assert_eq!(matchup_need(1, 119, 4), 2);
    assert_eq!(matchup_need(200, 119, 4), 3);
    assert_eq!(matchup_need(200, 119, 1000), 8);
}

// Native: src/sim/behavior/engagement.rs
// ap015_a_large_slow_volley_and_unknown_special_effects_are_preserved
#[test]
fn skylyn_b2_ap015_a_large_slow_volley_and_unknown_special_effects_are_preserved() {
    let one = fire(500_000, 1_000);
    assert_eq!(assess_fire(true, one, 500), Assessment::Effective);
    assert!(!shot(500_000, 1_000, 500).slow());
    let special = FireEstimate {
        uncertain: true,
        ..fire(1000, 1000)
    };
    assert_eq!(assess_fire(true, special, 500), Assessment::Unresolved);
    assert!(DirectShot::read(special, 500).is_none());
    assert!(DirectShot::read(fire(0, 0), 500).is_none());
    assert!(DirectShot::read(one, 0).is_none());
}

// Native: src/sim/behavior/engagement.rs
// ap015_slow_rank_has_a_strict_threshold_and_keeps_native_ineligibility
#[test]
fn skylyn_b2_ap015_slow_rank_has_a_strict_threshold_and_keeps_native_ineligibility() {
    let exact = fire(1000, 5000);
    assert_eq!(assess_fire(true, exact, 100), Assessment::Effective);
    assert_eq!(assess_fire(true, exact, 101), Assessment::Slow);
    assert_eq!(assess_fire(false, exact, 101), Assessment::Ineligible);
    assert_eq!(
        assess_fire(true, FireEstimate::default(), 101),
        Assessment::NoOutput
    );
}

// Native: src/sim/behavior/engagement.rs
// ap015_strong_ready_contact_can_replace_only_a_weak_direct_shot
#[test]
fn skylyn_b2_ap015_strong_ready_contact_can_replace_only_a_weak_direct_shot() {
    let weak = shot(1_000, 3_000, 500);
    let soft = shot(100_000, 150_000, 125);
    assert!(weak.slow());
    assert!(soft.decisively_improves(weak));
    assert!(!weak.decisively_improves(soft));
    assert!(!soft.decisively_improves(soft));
    assert!(!shot(2_000, 3_000, 10).decisively_improves(weak));
    assert!(!shot(10_000, 15_000, 150).decisively_improves(weak));
}

// Native: src/sim/strategy/assist/intelligence.rs
// ap013_shadow_does_not_confuse_unknown_effect_with_weak_direct_fire
#[test]
fn skylyn_b2_ap013_shadow_does_not_confuse_unknown_effect_with_weak_direct_fire() {
    let base = FireEstimate {
        output90_milli: 1000,
        ..FireEstimate::default()
    };
    assert_eq!(assess_fire(true, base, 100), Assessment::Slow);
    assert_eq!(assess_fire(false, base, 100), Assessment::Ineligible);
    assert_eq!(
        assess_fire(true, FireEstimate { uncertain: true, ..base }, 100),
        Assessment::Unresolved
    );
    assert_eq!(
        assess_fire(true, FireEstimate::default(), 100),
        Assessment::NoOutput
    );
    assert_eq!(
        assess_fire(true, FireEstimate { output90_milli: 100_000, ..base }, 100),
        Assessment::Effective
    );
}

// Native: src/sim/strategy/assist/safety.rs
// ap020_fixed_control_requires_observed_footprint_not_elapsed_time
#[test]
fn skylyn_b2_ap020_fixed_control_requires_observed_footprint_not_elapsed_time() {
    // Existing public safety_policy primitives replace the private FixedControl
    // wrapper: retain_fixed_contact uses the exact !owned && (seen || !surveyed)
    // rule and footprint_surveyed requires every footprint cell to be observed.
    let partial = footprint_surveyed(
        (10, 10),
        (2, 2),
        false,
        |p| Fact::Known(p == (10, 10)),
        |_| Fact::Known(true),
    );
    let unseen = footprint_surveyed(
        (10, 10),
        (2, 2),
        false,
        |_| Fact::Known(false),
        |_| Fact::Known(true),
    );
    let all = footprint_surveyed(
        (10, 10),
        (2, 2),
        false,
        |_| Fact::Known(true),
        |_| Fact::Known(true),
    );
    assert!(!partial && !unseen && all);
    assert!(retain_fixed_contact(
        &Fact::Known(false),
        &Fact::Known(false),
        partial
    ));
    assert!(retain_fixed_contact(
        &Fact::Known(false),
        &Fact::Known(false),
        unseen
    ));
    assert!(retain_fixed_contact(
        &Fact::Known(false),
        &Fact::Known(true),
        all
    ));
    assert!(!retain_fixed_contact(
        &Fact::Known(false),
        &Fact::Known(false),
        all
    ));
    assert!(!retain_fixed_contact(
        &Fact::Known(true),
        &Fact::Known(false),
        unseen
    ));
    assert!(!footprint_surveyed(
        (u16::MAX, 10),
        (2, 1),
        false,
        |_| Fact::Known(true),
        |_| Fact::Known(true)
    ));
}

// Native: src/sim/strategy/assist/safety.rs
// ap020_capture_prefix_uses_mobile_circle_and_keeps_hard_veto
#[test]
fn skylyn_b2_ap020_capture_prefix_uses_mobile_circle_and_keeps_hard_veto() {
    // review_capture_route is the migrated CaptureRisk route/route_prefix:
    // hard envelopes use square safe_leg, mobile envelopes use the circle
    // corridor, present_fire vetoes immediately, and every prefix leg is checked.
    let gun = Envelope {
        at: (20, 20),
        reach: 5,
    };
    let from = (24, 24);
    let path = [(25u16, 24u16), (26u16, 24u16)];
    let to = path[1];
    let reachable = Fact::Known(true);
    let complete = Fact::Known(true);
    let not_firing = Fact::Known(false);
    let firing = Fact::Known(true);
    let review = |hard: &[Envelope],
                  mobile: &[Envelope],
                  present_fire: &Fact<bool>,
                  from: (u16, u16),
                  to: (u16, u16),
                  route: &[(u16, u16)]|
     -> Review {
        review_capture_route(
            100,
            100,
            from,
            to,
            route,
            &reachable,
            &complete,
            present_fire,
            hard,
            mobile,
        )
    };
    assert_eq!(
        review(&[], &[gun], &not_firing, from, to, &[to]),
        Review::ClearOfKnownThreats
    );
    assert_eq!(
        review(&[], &[gun], &not_firing, from, to, &path),
        Review::ClearOfKnownThreats
    );
    assert_eq!(
        review(&[gun], &[], &not_firing, from, to, &path),
        Review::Threat
    );
    assert_eq!(
        review(
            &[],
            &[gun],
            &not_firing,
            (30, 20),
            (30, 20),
            &[(20, 20), (30, 20)]
        ),
        Review::Threat
    );
    assert_eq!(
        review(&[gun], &[gun], &not_firing, from, to, &path),
        Review::Threat
    );
    assert_eq!(
        review(&[], &[gun], &firing, from, to, &path),
        Review::Threat
    );
}

// Native: src/sim/strategy/assist/composition.rs
// ap020_p1_pending_supply_discounts_only_one_meaningful_role
#[test]
fn skylyn_b2_ap020_p1_pending_supply_discounts_only_one_meaningful_role() {
    // SkyLyn normalized weights are fixed-point 0..=1000 in legacy ROLES order
    // and pending_role_discount returns the adjusted need array; best_gap exposes
    // the chosen role index (0 = AntiInfantry in legacy order).
    let need = [2i32, 2, 1, 0, 0, 4, 4];
    let weights: [u16; 7] = [500, 500, 100, 0, 0, 1000, 1000];
    assert_eq!(best_gap(&need, &weights), Some((0, 1000)));
    assert_eq!(
        pending_role_discount(need, &weights),
        Some([1, 2, 1, 0, 0, 4, 4])
    );
    assert_eq!(pending_role_discount([0; 7], &weights), None);
    assert_eq!(pending_role_discount([0, 0, 1, 0, 0, 0, 0], &weights), None);
}
