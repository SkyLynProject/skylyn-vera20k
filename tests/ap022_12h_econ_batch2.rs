//! AP022 12H test batch 2 — econ owner (7 native test constraints).
//!
//! Source-only / NOT_RUN. Doctrine loans/capacity, strategy economy signals,
//! foundation reserve, technology caps and native role preference are asserted
//! through existing public SkyLyn L0 policy APIs.

use skylyn::ra2::l0::build_candidates::prefer_native_candidate;
use skylyn::ra2::l0::doctrine_policy::TheaterProfile;
use skylyn::ra2::l0::economy::foundation_reserve;
use skylyn::ra2::l0::strategy_policy::{Director, Objective, Signals};
use skylyn::ra2::l0::technology::{automatic_tech_allowed, declared_tech_allowed};

// Native: src/sim/strategy/assist/doctrine.rs
// ap004_discretionary_loan_keeps_a_ground_reserve
#[test]
fn skylyn_b2_ap004_discretionary_loan_keeps_a_ground_reserve() {
    assert_eq!(TheaterProfile::Duel.new_super_loan(12, true), 8);
    assert_eq!(TheaterProfile::MultiOpponent.new_super_loan(12, true), 4);
    assert_eq!(TheaterProfile::MassOpponent.new_super_loan(12, true), 3);
    assert_eq!(TheaterProfile::Campaign.new_super_loan(12, true), 6);
    assert_eq!(TheaterProfile::Campaign.new_super_loan(2, false), 0);
    assert_eq!(TheaterProfile::Campaign.new_super_loan(2, true), 2);
    assert_eq!(TheaterProfile::NoHostiles.new_super_loan(100, true), 0);
    for profile in [
        TheaterProfile::Duel,
        TheaterProfile::MultiOpponent,
        TheaterProfile::MassOpponent,
        TheaterProfile::Campaign,
    ] {
        for ground in 3..=120usize {
            assert!(profile.new_super_loan(ground, true) < ground);
        }
    }
}

// Native: src/sim/strategy/assist/doctrine.rs
// ap008_capacity_reserve_is_bounded_and_price_based
#[test]
fn skylyn_b2_ap008_capacity_reserve_is_bounded_and_price_based() {
    assert_eq!(TheaterProfile::Duel.capacity_reserve(700), 0);
    assert_eq!(TheaterProfile::MultiOpponent.capacity_reserve(700), 700);
    assert_eq!(TheaterProfile::MassOpponent.capacity_reserve(700), 1400);
    assert_eq!(TheaterProfile::Campaign.capacity_reserve(700), 0);
    assert_eq!(TheaterProfile::MassOpponent.capacity_reserve(-1), 0);
    assert_eq!(
        TheaterProfile::MassOpponent.capacity_reserve(i32::MAX),
        i32::MAX
    );
}

// Native: src/sim/strategy/assist/strategy.rs
// ap008_untagged_field_operation_requires_missing_builder_and_never_owned_yard
#[test]
fn skylyn_b2_ap008_untagged_field_operation_requires_missing_builder_and_never_owned_yard() {
    let mut director = Director::default();
    let signals = Signals {
        field_without_builder: true,
        fighters: 5,
        credits: 1500,
        ..Signals::default()
    };
    let _ = director.observe(0, signals);
    assert!(director.field_operation());
    assert_ne!(director.objective(), Objective::RecoverYard);
    let _ = director.observe(
        400,
        Signals {
            yards: 1,
            field_without_builder: false,
            ..signals
        },
    );
    assert!(!director.field_operation());
    let _ = director.observe(401, signals);
    assert!(!director.field_operation());
    assert_eq!(director.objective(), Objective::RecoverYard);
}

// Native: src/sim/strategy/assist/strategy.rs
// ap020_r5f_alternate_income_does_not_invent_mining_or_expansion
#[test]
fn skylyn_b2_ap020_r5f_alternate_income_does_not_invent_mining_or_expansion() {
    let mut director = Director::default();
    let signals = Signals {
        yards: 1,
        alternate_income: true,
        credits: 5000,
        income_per_minute: Some(1200),
        fighters: 6,
        far_ore_stock: 10000,
        ..Signals::default()
    };
    assert!(signals.economy_ok());
    assert!(!signals.can_expand());
    assert!(!signals.economy_ok_for_preparation());
    let _ = director.observe(0, signals);
    let _ = director.observe(600, signals);
    assert!(!director.recovering_income());
    let lost = Signals {
        alternate_income: false,
        ..signals
    };
    let _ = director.observe(601, lost);
    assert!(director.recovering_income());
}

// Native: src/sim/strategy/assist/build.rs
// ap011_local_siege_keeps_a_real_economy_reserve
#[test]
fn skylyn_b2_ap011_local_siege_keeps_a_real_economy_reserve() {
    assert_eq!(foundation_reserve(1400, 700, false), 4900);
    assert_eq!(foundation_reserve(1400, 700, true), 2100);
}

// Native: src/sim/strategy/assist/build/tests.rs
// ap020_r5b_declared_cap_never_unlocks_research
#[test]
fn skylyn_b2_ap020_r5b_declared_cap_never_unlocks_research() {
    assert!(automatic_tech_allowed(Some(3), 3));
    assert!(!automatic_tech_allowed(Some(3), 5));
    assert!(!automatic_tech_allowed(Some(3), -1));
    assert!(automatic_tech_allowed(None, 5)); // still requires native Yes
    assert!(!declared_tech_allowed(None, 5)); // speculation fails closed
    assert!(!declared_tech_allowed(Some(3), 5));
    assert!(declared_tech_allowed(Some(3), 2));
}

// Native: src/sim/strategy/assist/build/tests.rs
// ap020_r5f_native_role_preference_only_falls_back_on_failure
#[test]
fn skylyn_b2_ap020_r5f_native_role_preference_only_falls_back_on_failure() {
    assert_eq!(prefer_native_candidate(&[1, 2, 3], |_| true), Some(1));
    assert_eq!(prefer_native_candidate(&[1, 2, 3], |n| n == 2), Some(2));
    assert_eq!(prefer_native_candidate(&[1, 2, 3], |n| n == 3), Some(3));
    assert_eq!(prefer_native_candidate(&[1, 2, 3], |_| false), Some(1));
    let empty: [u8; 0] = [];
    assert_eq!(prefer_native_candidate(&empty, |_| true), None);
}
