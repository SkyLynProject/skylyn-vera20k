//! AP022 12H test batch 2 — specialist owner (5 native test constraints).
//!
//! Source-only / NOT_RUN. AttackWatch, mining clear_witness, asset coalition
//! policy and expansion progress are already public in SkyLyn; all rows are
//! directly asserted against those production APIs.

use std::collections::BTreeSet;

use skylyn::ra2::l0::asset_policy::{Status, Value, coalition_candidate};
use skylyn::ra2::l0::mining::clear_witness;
use skylyn::ra2::l0::pilot_policy::AttackWatch;
use skylyn::ra2::expansion::expansion_progress;

// Native: src/sim/strategy/assist/pilots.rs
// ap007_attack_watch_counts_observed_motion_and_ignores_unlimited_ammo
#[test]
fn skylyn_b2_ap007_attack_watch_counts_observed_motion_and_ignores_unlimited_ammo() {
    let mut watch = AttackWatch::default();
    for now in (0..=900u64).step_by(15) {
        let at = (10 + (now / 150) as u16, 20);
        assert_eq!(
            watch.sample(now, 1, at, Some((8, (40, 20))), Some(0), Some(-1)),
            None
        );
        let ammo = if now == 900 { -1 } else { 5 };
        let stalled = watch.sample(now, 2, (10, 21), Some((8, (40, 20))), Some(0), Some(ammo));
        if now < 900 {
            assert_eq!(stalled, None);
        } else {
            assert_eq!(stalled, Some(8));
        }
    }
    // Paused/disabled observations do not accumulate a false stall.
    assert_eq!(
        watch.sample(5000, 1, (10, 20), Some((8, (40, 20))), Some(0), Some(-1)),
        None
    );
    assert!(watch.allowed(1, 8, 5000));
    watch.retain(&BTreeSet::new(), 5000);
    assert_eq!(watch.tracked_attacks(), 0);
    assert_eq!(watch.retry_holds(), 0);
}

// Native: src/sim/strategy/assist/pilots.rs
// ap007_attack_watch_is_actor_local_and_target_churn_is_not_progress
#[test]
fn skylyn_b2_ap007_attack_watch_is_actor_local_and_target_churn_is_not_progress() {
    let mut watch = AttackWatch::default();
    for now in (0..=900u64).step_by(15) {
        let target = if now % 30 == 0 {
            (8, (30, 20))
        } else {
            (9, (10, 20))
        };
        let stalled = watch.sample(now, 7, (20, 20), Some(target), Some(1), Some(-1));
        if now < 900 {
            assert_eq!(stalled, None);
        } else {
            assert_eq!(stalled, Some(8));
        }
        assert_eq!(
            watch.sample(
                now,
                10,
                (20, 21),
                Some((8, (30, 20))),
                Some(now as i32),
                Some(-1)
            ),
            None
        );
    }
    assert!(!watch.allowed(7, 8, 900));
    assert!(watch.allowed(10, 8, 900));
    assert!(watch.allowed(7, 9, 900));
    assert!(watch.allowed(7, 8, 1350));
}

// Native: src/sim/strategy/assist/orders/mining.rs
// ap020_p3_mine_clear_requires_separated_positive_observations
#[test]
fn skylyn_b2_ap020_p3_mine_clear_requires_separated_positive_observations() {
    let (a, open) = clear_witness(None, 100, true);
    assert!(!open);
    let (b, open) = clear_witness(a, 219, true);
    assert!(!open);
    assert!(clear_witness(b, 220, true).1);
    assert_eq!(clear_witness(b, 220, false), (None, false));
    assert!(!clear_witness(b, 1500, true).1);
    assert!(!clear_witness(None, 10000, true).1);
}

// Native: src/sim/strategy/assist/asset_ops.rs
// ap011_open_enemy_capital_can_receive_a_bounded_coalition
#[test]
fn skylyn_b2_ap011_open_enemy_capital_can_receive_a_bounded_coalition() {
    // Native Phase::Ready/Cooldown/Secure map to Status::Open/Unavailable/
    // Threatened; capital maps to Value >= Value::Technology.
    let capital = Value::Technology;
    let plain = Value::Public;
    assert!(coalition_candidate(Status::Open, true, capital, 3));
    assert!(!coalition_candidate(Status::Open, true, capital, 2));
    assert!(!coalition_candidate(Status::Open, false, capital, 3));
    assert!(!coalition_candidate(Status::Open, true, plain, 3));
    assert!(!coalition_candidate(
        Status::Unavailable,
        true,
        capital,
        3
    ));
    assert!(coalition_candidate(Status::Threatened, false, plain, 0));
}

// Native: src/sim/strategy/assist/expand.rs
// ap020_field_maker_lateral_motion_is_not_new_progress
#[test]
fn skylyn_b2_ap020_field_maker_lateral_motion_is_not_new_progress() {
    let site = (40, 40);
    let (best, at) = expansion_progress(site, (20, 40), 100, (25, 40), 150);
    assert_eq!((best, at), ((25, 40), 150));
    assert_eq!(
        expansion_progress(site, best, at, (20, 40), 200),
        (best, at)
    );
    assert_eq!(
        expansion_progress(site, best, at, (25, 42), 250),
        (best, at)
    );
    assert_eq!(
        expansion_progress(site, best, at, (25, 40), 300),
        (best, at)
    );
}
