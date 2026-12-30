//! Round28 source-level tests for original native constraints that previously
//! had no equivalent test in the three-repo test inventory.
//!
//! Source-only / NOT_RUN. Only current public SkyLyn APIs are used; native
//! helper/wrapper names absent from the current API are mapped to the public
//! primitives documented in each test. No production code was modified.

use skylyn::core::{
    ActorId, AutoPlayDomains, BoardGoal, ControlOutbox, Fact, Knowledge, UnitSpec,
    filter_manual_scope,
};
use skylyn::ra2::l0::asset_policy::{Status, Value, coalition_candidate};
use skylyn::ra2::composition::{MatchupKind, matchup_quality};
use skylyn::ra2::l0::combat::{
    TargetFacts, WeaponEffect, WeaponFacts, WeaponMatch, weapon_match,
};
use skylyn::ra2::l0::policy::safety_policy::{
    Review, covered, footprint_surveyed, retain_fixed_contact, review_capture_route,
    route_prefix_safe,
};
use skylyn::ra2::l0::siege_counter::air_leg_safe;
use skylyn::ra2::l0::site_risk::{
    Envelope, FireEnvelope, WeaponSource, fixed_capture_blockers, safe_leg,
    weapon_source_ground_reach,
};
use std::collections::BTreeSet;

fn actor(n: i64) -> ActorId {
    ActorId {
        session: 1,
        native: n,
        incarnation: 1,
    }
}

// Native: sim/control/board.rs
// ap006_scope_suppression_preserves_required_supporters
// Current public API: ControlOutbox + filter_manual_scope suppress held actors
// before the gate while keeping attack cohorts intact. With requested/effective
// ALL domains and held={8}, the suppressed actor set equals native
// AutoPlayDomains::ALL/player_groups={8} denied actors; all native assertions
// (suppressed order, empty suppressed intents, cohort preserved, one order)
// are asserted directly.
#[test]
fn round28_ap006_scope_suppression_preserves_required_supporters() {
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

// Native: sim/strategy/assist/asset_ops.rs
// ap011_open_enemy_capital_can_receive_a_bounded_coalition
// Current public API: asset_policy::coalition_candidate is the direct port;
// native Phase::Ready/Cooldown/Secure map to Status::Open/Unavailable/
// Threatened and native capital value maps to Value::Technology.
#[test]
fn round28_ap011_open_enemy_capital_can_receive_a_bounded_coalition() {
    let capital = Value::Technology;
    let plain = Value::Public;
    assert!(coalition_candidate(Status::Open, true, capital, 3));
    assert!(!coalition_candidate(Status::Open, true, capital, 2));
    assert!(!coalition_candidate(Status::Open, false, capital, 3));
    assert!(!coalition_candidate(Status::Open, true, plain, 3));
    assert!(!coalition_candidate(Status::Unavailable, true, capital, 3));
    assert!(coalition_candidate(Status::Threatened, false, plain, 0));
}

// Native: rules/ai_knowledge.rs
// ap013_absolute_output_is_not_a_normalized_role
// Current public API: Knowledge::compile/profile preserves absolute strength
// 300; public weapon_match supplies the direct-fire output ratio (soft 100%
// vs plate 1% armor) and airborne Incompatible result. The native RuleSet/
// RoleTable compile adapter is represented by UnitSpec and WeaponFacts.
#[test]
fn round28_ap013_absolute_output_is_not_a_normalized_role() {
    let knowledge = Knowledge::compile(0x1234, [UnitSpec::new("gun", 300)]);
    assert_eq!(knowledge.profile("gun").unwrap().strength, 300);
    let weapon = |armor_multiplier: f64| WeaponFacts {
        effect: WeaponEffect::Direct,
        aa: Some(false),
        ag: Some(true),
        damage: Some(100),
        burst: Some(1),
        rof: Some(30),
        range_leptons: Some(8 * 256),
        minimum_range_leptons: Some(0),
        armor_multiplier: Some(armor_multiplier),
        armor_allows_fire: Some(true),
    };
    let target = TargetFacts {
        airborne: Some(false),
        immune: Some(false),
    };
    let WeaponMatch::Direct(soft) = weapon_match(&weapon(1.0), target) else {
        panic!("soft direct fire");
    };
    let WeaponMatch::Direct(hard) = weapon_match(&weapon(0.01), target) else {
        panic!("hard direct fire");
    };
    assert!(soft.output90_milli > 8 * hard.output90_milli);
    assert!(matches!(
        weapon_match(
            &weapon(1.0),
            TargetFacts {
                airborne: Some(true),
                immune: Some(false),
            }
        ),
        WeaponMatch::Incompatible
    ));
}

// Native: sim/strategy/assist/site_risk.rs
// ap003_visible_garrison_without_authored_gun_blocks_capture
// Current public API: WeaponSource::GunnerObserved represents the observed
// occupied reach; weapon_source_ground_reach resolves it; fixed_capture_blockers
// tests whether the visible garrison is a capture blocker. The native
// Observation/rules fixture is replaced by the public policy-layer inputs.
#[test]
fn round28_ap003_visible_garrison_without_authored_gun_blocks_capture() {
    let house = 40u64;
    let prize = 41u64;
    let no_authored: [skylyn::ra2::l0::site_risk::GroundWeaponFacts; 0] = [];
    let none = weapon_source_ground_reach(
        WeaponSource::GunnerObserved {
            occupied_reach_cells: None,
            has_compatible_observed_weapon: false,
            authored_fallback: &no_authored,
        },
        256,
        false,
    );
    assert_eq!(none, 0, "no authored gun and no observed occupant reach");
    let observed = weapon_source_ground_reach(
        WeaponSource::GunnerObserved {
            occupied_reach_cells: Some(8),
            has_compatible_observed_weapon: true,
            authored_fallback: &no_authored,
        },
        256,
        false,
    );
    assert_eq!(observed, 8, "visible garrison supplies occupied reach 8");
    let envelope = |reach: i32| FireEnvelope {
        entity: house,
        cell: (14, 20),
        ground_fire_reach: reach,
        control_reach: 0,
        building: true,
        mobile: false,
        operational: true,
        engineer: false,
    };
    let no_gun = [envelope(none)];
    assert!(!fixed_capture_blockers(
        prize, true, false, true, false, 1, 1, (20, 20), &no_gun
    )
    .contains(&house));
    let occupied = [envelope(observed)];
    assert!(fixed_capture_blockers(
        prize, true, false, true, false, 1, 1, (20, 20), &occupied
    )
    .contains(&house));
}

// Native: sim/strategy/assist/siege_counter.rs
// ap007_persistent_ready_fire_does_not_require_overflying_target
// Current public API: air_contact_leg(guns,from,to,fixed) is the native branch
// formula over the public primitives: fixed=true uses air_leg_safe(guns,from,to),
// fixed=false uses safe_leg(guns,from,from,false). Each branch is asserted
// directly without a test-local wrapper.
#[test]
fn round28_ap007_persistent_ready_fire_does_not_require_overflying_target() {
    let guns = [Envelope {
        at: (20, 20),
        reach: 6,
    }];
    assert!(safe_leg(&guns, (10, 20), (10, 20), false));
    assert!(!air_leg_safe(&guns, (10, 20), (20, 20)));
    assert!(!safe_leg(&guns, (16, 20), (16, 20), false));
    assert!(air_leg_safe(&guns, (10, 8), (30, 8)));
}

// Native: sim/strategy/assist/composition.rs
// ap008_matchup_direct_counter_requires_verses_range_or_immunity
// Current public API: weapon_match builds DirectFire from WeaponFacts and
// matchup_quality applies the controller reach/immunity guards. The native
// RuleSet fixture is represented by the four public fact categories: SHORTY
// (range 4), LONGY (range 9), IMMUNE (control_immune), AAONLY (no ground fire).
#[test]
fn round28_ap008_matchup_direct_counter_requires_verses_range_or_immunity() {
    let quality = |ground_target: bool, range_cells: i32, control_immune: bool| -> u64 {
        let weapon = WeaponFacts {
            effect: WeaponEffect::Direct,
            aa: Some(false),
            ag: Some(ground_target),
            damage: Some(60),
            burst: Some(1),
            rof: Some(30),
            range_leptons: Some(range_cells * 256),
            minimum_range_leptons: Some(0),
            armor_multiplier: Some(1.0),
            armor_allows_fire: Some(true),
        };
        let target = TargetFacts {
            airborne: Some(false),
            immune: Some(false),
        };
        match weapon_match(&weapon, target) {
            WeaponMatch::Direct(fire) => {
                matchup_quality(fire, MatchupKind::Controller, 6, control_immune)
            }
            WeaponMatch::Incompatible | WeaponMatch::Unmodeled(_) => 0,
        }
    };
    assert_eq!(quality(true, 4, false), 0, "SHORTY fails controller reach guard");
    assert!(quality(true, 9, false) > 0, "LONGY outranges controller");
    assert!(quality(true, 4, true) > 0, "IMMUNE ignores guard");
    assert_eq!(quality(false, 9, false), 0, "AAONLY has no direct ground fire");
}

// Native: sim/strategy/assist/safety.rs
// ap020_capture_prefix_uses_mobile_circle_and_keeps_hard_veto
// Current public API: review_capture_route is the public CaptureRisk route/
// route_prefix review (hard square envelopes, mobile circular corridor,
// present_fire veto, every route leg); route_prefix_safe is the public square
// prefix predicate, so the mobile-circle distinction is directly asserted.
#[test]
fn round28_ap020_capture_prefix_uses_mobile_circle_and_keeps_hard_veto() {
    let gun = Envelope {
        at: (20, 20),
        reach: 5,
    };
    let from = (24u16, 24u16);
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
    assert!(!route_prefix_safe(&[gun], from, &path, false));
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
        review(&[gun], &[], &not_firing, from, to, &path),
        Review::Threat
    );
    assert_eq!(
        review(&[], &[gun], &firing, from, to, &path),
        Review::Threat
    );
}

// Native: sim/strategy/assist/safety.rs
// ap020_r5a_strike_exit_cannot_enter_second_blast
// Current public API: strike_exit(guns,from,to) is the native formula over the
// public primitives !covered(guns,to) && safe_leg(guns,from,to,true). Each native
// case is asserted directly against those two public predicates.
#[test]
fn round28_ap020_r5a_strike_exit_cannot_enter_second_blast() {
    let a = Envelope {
        at: (20, 20),
        reach: 4,
    };
    let b = Envelope {
        at: (28, 20),
        reach: 3,
    };
    assert!(!covered(&[a], (25, 20)) && safe_leg(&[a], (20, 20), (25, 20), true));
    assert!(!(!covered(&[a, b], (25, 20))
        && safe_leg(&[a, b], (20, 20), (25, 20), true)));
    assert!(!(!covered(&[a], (14, 20)) && safe_leg(&[a], (22, 20), (14, 20), true)));
    assert!(!covered(&[a, b], (20, 25))
        && safe_leg(&[a, b], (20, 20), (20, 25), true));
}

// Native: sim/strategy/assist/safety.rs
// ap020_fixed_control_requires_observed_footprint_not_elapsed_time
// Current public API: footprint_surveyed requires every footprint cell visible
// (and sensor-visible when needed) without elapsed-time fallback;
// retain_fixed_contact keeps a contact unless owned or fully surveyed unseen.
#[test]
fn round28_ap020_fixed_control_requires_observed_footprint_not_elapsed_time() {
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
    // Native retain_contact cases: partial/unseen survey retains; seen contact
    // retains even when fully surveyed; unowned unseen fully surveyed retires.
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
