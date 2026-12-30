//! AP022 12H test batch 1 — econ owner (2 native test constraints).
//!
//! Source-only / NOT_RUN. spy_liquidity_bonus and match_new_maker are now
//! ported to L0 policy modules; native assertions call the real APIs directly.

use skylyn::core::{ActorId, Fact};
use skylyn::ra2::l0::asset_recovery_policy::{match_new_maker, MakerMatch};
use skylyn::ra2::l0::orders_policy::{spy_claim_matches, spy_liquidity_bonus};
use skylyn::ra2::l0::strategic_board_policy::{CoreAssets, sole};
use std::collections::BTreeSet;

fn actor(n: i64) -> ActorId {
    ActorId {
        session: 1,
        native: n,
        incarnation: 1,
    }
}

// Native: src/sim/strategy/assist/orders.rs:2625
// ap005_cash_infiltration_bonus_requires_our_own_liquidity_pressure
#[test]
fn skylyn_ap005_cash_infiltration_bonus_requires_our_own_liquidity_pressure() {
    // Native assertions restored against the ported policy function.
    assert_eq!(spy_liquidity_bonus(23, 1499, false, None, 100), 4);
    assert_eq!(spy_liquidity_bonus(23, 4000, true, None, 100), 4);
    assert_eq!(spy_liquidity_bonus(23, 1500, false, None, 100), 0);
    assert_eq!(spy_liquidity_bonus(23, 1000, true, Some(90), 100), 0);
    assert_eq!(spy_liquidity_bonus(21, 1000, true, None, 100), 0);
    assert_eq!(spy_liquidity_bonus(2, 1000, true, None, 100), 0);
    // Spy claims are target-specific and only valid while the exact actor/target claim is current; unknown can_take never qualifies through the primary claim path.
    let target = actor(9);
    let other = actor(8);
    let known_true = Fact::Known(true);
    let known_false = Fact::Known(false);
    assert!(spy_claim_matches(
        Some(target),
        None,
        None,
        target,
        &known_true
    ));
    assert!(!spy_claim_matches(
        Some(target),
        None,
        None,
        target,
        &known_false
    ));
    assert!(!spy_claim_matches(
        Some(other),
        None,
        None,
        target,
        &known_true
    ));
    assert!(spy_claim_matches(
        None,
        Some(target),
        Some(target),
        target,
        &known_false
    ));
    assert!(!spy_claim_matches(
        None,
        Some(target),
        Some(other),
        target,
        &known_false
    ));
}

// Native: src/sim/strategy/assist/asset_recovery.rs:293
// ap020_p3_asset_pack_distinguishes_absence_from_ambiguity
#[test]
fn skylyn_ap020_p3_asset_pack_distinguishes_absence_from_ambiguity() {
    // Native assertions restored against the ported asset_recovery policy.
    assert_eq!(match_new_maker(std::iter::empty()), MakerMatch::Missing);
    assert_eq!(match_new_maker([17].into_iter()), MakerMatch::Unique(17));
    assert_eq!(match_new_maker([17, 18].into_iter()), MakerMatch::Ambiguous);
    assert_eq!(sole(&[]), None);
    assert_eq!(sole(&[17]), Some(17));
    assert_eq!(sole(&[17, 18]), None);
    let ambiguous = CoreAssets {
        yards: vec![17, 18],
        refineries: vec![21],
        ground_factories: vec![],
    };
    assert_eq!(ambiguous.sole_assets(), BTreeSet::from([21]));
    let unique = CoreAssets {
        yards: vec![17],
        refineries: vec![21],
        ground_factories: vec![],
    };
    assert_eq!(unique.sole_assets(), BTreeSet::from([17, 21]));
}
