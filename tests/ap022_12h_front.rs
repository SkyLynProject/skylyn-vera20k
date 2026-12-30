//! AP022 12H test batch 1 — front owner (15 native test constraints).
//!
//! All tests are source-only / NOT_RUN. The nine formerly MISSING_API Front
//! rows are now ported and directly asserted below (see per-test comments);
//! supplemental shared-layer checks stay clearly marked. test-author syncs
//! worklogs/audit/12H-TEST-BATCH1-IMPLEMENTED.csv.

use skylyn::core::{ActorId, Fact};
use skylyn::ra2::composition::{matchup_quality, MatchupKind};
use skylyn::ra2::l0::combat::{
    FireEstimate, TargetFacts, WeaponEffect, WeaponFacts, WeaponMatch, weapon_match,
};
use skylyn::ra2::l0::doctrine_policy::{TheaterProfile, theater_garrison, theater_profile};
use skylyn::ra2::l0::fallback_policy::VetoLedger;
use skylyn::ra2::l0::intelligence_policy::{OwnTarget, select_pairs};
use skylyn::ra2::l0::naval::long_shore_priority;
use skylyn::ra2::l0::orders_policy::joint_prize_matches;
use skylyn::ra2::l0::roles::{ObjectKind, RuleUnit, product_offer};
use skylyn::ra2::l0::safety_policy::{
    ControlResponses, Review, counter_finish_window, covered, exposure, review_capture_route,
    standoff_post_safe,
};
use skylyn::ra2::l0::siege_counter::{
    CounterGoal, CounterMission, LauncherProjection, SiegePlatform, WarheadProjection,
    WeaponProjection, air_leg_safe, core_output_gap, core_relief_slot, counter_native_matches,
    counter_prefix_safe, ground_siege_type, max_range_cells, next_air_cursor, siege_range,
    valid_ground_reach,
};
use skylyn::ra2::l0::site_risk::{Envelope, safe_leg};
use skylyn::ra2::l0::strategy_policy::ARMY_TO_ATTACK;
use skylyn::ra2::micro::DirectShot;
use skylyn::ra2::Role;

fn actor(n: i64) -> ActorId {
    ActorId {
        session: 1,
        native: n,
        incarnation: 1,
    }
}

// Native: src/sim/strategy/assist/siege_counter.rs:1025
// ap007_persistent_ready_fire_does_not_require_overflying_target
#[test]
fn skylyn_ap007_persistent_ready_fire_does_not_require_overflying_target() {
    // Native air_contact_leg(guns, from, to, fixed) is
    // safe_leg(guns, from, if fixed { to } else { from }, false).
    // Both public primitives exist in skylyn (air_leg_safe is the fixed leg).
    let guns = [Envelope {
        at: (20, 20),
        reach: 6,
    }];
    let air_contact_leg = |from: (u16, u16), to: (u16, u16), fixed: bool| {
        if fixed {
            air_leg_safe(&guns, from, to)
        } else {
            safe_leg(&guns, from, from, false)
        }
    };
    assert!(air_contact_leg((10, 20), (20, 20), false));
    assert!(!air_contact_leg((10, 20), (20, 20), true));
    assert!(!air_contact_leg((16, 20), (20, 20), false));
    assert!(air_contact_leg((10, 8), (30, 8), true));
}

// Native: src/sim/strategy/assist/composition.rs:1411
// ap008_matchup_direct_counter_requires_verses_range_or_immunity
#[test]
fn skylyn_ap008_matchup_direct_counter_requires_verses_range_or_immunity() {
    // Native categories: SHORTY (range 4) fails the controller reach guard,
    // LONGY (range 9) outranges it, IMMUNE ignores the guard via psionic
    // immunity, and AAONLY has no direct ground projectile.
    let quality = |ag: bool, range_cells: i32, control_immune: bool| -> u64 {
        let weapon = WeaponFacts {
            effect: WeaponEffect::Direct,
            aa: Some(false),
            ag: Some(ag),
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
    assert_eq!(quality(true, 4, false), 0);
    assert!(quality(true, 9, false) > 0);
    assert!(quality(true, 4, true) > 0);
    assert_eq!(quality(false, 9, false), 0);
}

// Native: src/sim/strategy/assist/squads.rs:849
// ap008_theater_reserve_needs_real_sites_and_main_fist_surplus
#[test]
fn skylyn_ap008_theater_reserve_needs_real_sites_and_main_fist_surplus() {
    // Direct native port: `theater_garrison` / `theater_profile` (squads.rs:849).
    // Native assertions:
    //   theater_garrison(60,1,MassOpponent)==7; theater_garrison(60,5,Duel)==7;
    //   theater_garrison(60,5,MultiOpponent)==9;
    //   theater_garrison(60,5,MassOpponent)==11;
    //   theater_garrison(60,5,Campaign)==7;
    //   theater_garrison(5,8,MassOpponent)==1;
    //   theater_garrison(12,8,MassOpponent)==4;
    //   theater_garrison(20,8,MassOpponent)<=20-ARMY_TO_ATTACK.
    assert_eq!(theater_garrison(60, 1, TheaterProfile::MassOpponent), 7);
    assert_eq!(theater_garrison(60, 5, TheaterProfile::Duel), 7);
    assert_eq!(theater_garrison(60, 5, TheaterProfile::MultiOpponent), 9);
    assert_eq!(theater_garrison(60, 5, TheaterProfile::MassOpponent), 11);
    assert_eq!(theater_garrison(60, 5, TheaterProfile::Campaign), 7);
    assert_eq!(theater_garrison(5, 8, TheaterProfile::MassOpponent), 1);
    assert_eq!(theater_garrison(12, 8, TheaterProfile::MassOpponent), 4);
    assert!(theater_garrison(20, 8, TheaterProfile::MassOpponent) <= 20 - ARMY_TO_ATTACK);
    assert_eq!(theater_profile(false, 1), TheaterProfile::Duel);
    assert_eq!(theater_profile(false, 5), TheaterProfile::MultiOpponent);
    assert_eq!(theater_profile(false, 8), TheaterProfile::MassOpponent);
    assert_eq!(theater_profile(true, 5), TheaterProfile::Campaign);
}

// Native: src/sim/strategy/assist/siege_counter.rs:1012
// ap010_mobile_air_cursor_visits_tail_when_order_budget_is_four
#[test]
fn skylyn_ap010_mobile_air_cursor_visits_tail_when_order_budget_is_four() {
    // Direct native port: next_air_cursor(cursor,len)=(cursor%len+1)%len
    // (siege_counter.rs:1012). Production scheduler cursor is live in
    // runtime/mobility.rs Sortie Launch tie-break (runtime_12h_w15 coverage).
    assert_eq!(next_air_cursor(23, 5), 4);
    assert_eq!(next_air_cursor(23, 0), 0);
    let mut cursor = 0usize;
    let mut visited = std::collections::BTreeSet::new();
    for _round in 0..3 {
        for _ in 0..4 {
            visited.insert(cursor);
            cursor = next_air_cursor(cursor, 12);
        }
    }
    assert_eq!(visited.len(), 12);
    assert_eq!(cursor, 0);
    // Supplemental shared-layer rotation check (not part of native test):
    let own: Vec<OwnTarget> = (0..12)
        .map(|i| OwnTarget {
            actor: actor(i + 1),
            target: None,
        })
        .collect();
    let tail = select_pairs(&[], &own, 8, true);
    assert_eq!(tail.visited_own, 4);
    assert_eq!(tail.next_own_cursor, 12);
    let wrapped = select_pairs(&[], &own, 12, true);
    assert_eq!(wrapped.visited_own, 0);
    assert_eq!(wrapped.next_own_cursor, 0);
    assert!(wrapped.pairs.is_empty());
}

// Native: src/sim/strategy/assist/naval.rs:767
// ap011_long_shore_support_preserves_urgent_sea_response
#[test]
fn skylyn_ap011_long_shore_support_preserves_urgent_sea_response() {
    assert!(long_shore_priority(false, false, 25, 1000));
    assert!(!long_shore_priority(true, false, 25, 1000));
    assert!(!long_shore_priority(false, true, 25, 1000));
    assert!(!long_shore_priority(false, false, 8, 1000));
    assert!(!long_shore_priority(false, false, 25, 0));
}

// Native: src/sim/strategy/assist/composition.rs:4685
// ap011_naval_range_does_not_satisfy_ground_artillery_stock
#[test]
fn skylyn_ap011_naval_range_does_not_satisfy_ground_artillery_stock() {
    // Direct native ports: siege_range / ground_siege_type (composition.rs:4685).
    // Native rules: land and sea share the same gun range; only the non-naval
    // ground vehicle satisfies ground_siege_type. Note the L0 projection keeps
    // the conservative damage/AG/warhead gate (HOOK W03-1 for full ROF/armor).
    // Supplemental shared role check: land offer has GroundCombat, sea not.
    let head = WarheadProjection {
        mind_control: false,
        locomotor: false,
        ivan_bomb: false,
        parasite: false,
        bomb_disarm: false,
        temporal: false,
        can_fire: true,
        multiplier_milli: 1000,
    };
    let gun = WeaponProjection {
        never_use: false,
        suicide: false,
        damage: 60,
        spawner: false,
        range_leptons: 10 * 256,
        minimum_range_leptons: 0,
        anti_ground_projectile: true,
        warhead: Some(head),
    };
    let launcher = LauncherProjection::default();
    let weapons = [(gun, launcher)];
    assert_eq!(max_range_cells(10 * 256, 256), 10);
    assert_eq!(valid_ground_reach(false, &weapons, 256), 10);

    let unit = |naval: bool| RuleUnit {
        kind: Fact::Known(ObjectKind::Vehicle),
        armed: Fact::Known(true),
        engineer: Fact::Known(false),
        infiltrate: Fact::Known(false),
        harvester: Fact::Known(false),
        gatherer: Fact::Known(false),
        resource_destination: Fact::Known(false),
        passengers: Fact::Known(0),
        open_topped: Fact::Known(false),
        spawned: Fact::Known(false),
        yard_maker: Fact::Known(false),
        naval: Fact::Known(naval),
        factory: Fact::Known(None),
        power: Fact::Known(0),
    };
    let quality = Fact::Known(180_000u64);
    let delivery = Fact::Known(true);
    let land = product_offer(&unit(false), quality.clone(), delivery.clone())
        .expect("land vehicle offer");
    let sea = product_offer(&unit(true), quality, delivery).expect("sea vehicle offer");
    assert_eq!(siege_range(false, &weapons, 256), 10);
    let platform = |naval: bool| SiegePlatform { vehicle: true, naval, speed: 6, ..Default::default() };
    assert!(ground_siege_type(platform(false), &weapons, 256));
    assert!(!ground_siege_type(platform(true), &weapons, 256));
    assert!(!ground_siege_type(SiegePlatform { vehicle: false, ..platform(false) }, &weapons, 256));
    assert!(land.roles.contains(&Role::GroundCombat));
    assert!(!sea.roles.contains(&Role::GroundCombat));
}

// Native: src/sim/behavior/engagement.rs:107
// ap015_rules_armor_output_drives_the_replacement_not_type_names
#[test]
fn skylyn_ap015_rules_armor_output_drives_the_replacement_not_type_names() {
    // Beam: Damage=100, ROF=30, Range=8, Ground, Verses 100% vs none and 1%
    // vs heavy. BRAVO has Strength=100 and CHARLIE has Strength=500.
    let estimate = |hp: i32, armor_multiplier: f64| -> DirectShot {
        let weapon = WeaponFacts {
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
        let answer = weapon_match(&weapon, target);
        assert!(matches!(answer, WeaponMatch::Direct(_)));
        let mut result = FireEstimate::default();
        result.add(answer);
        DirectShot::read(result, hp).expect("direct shot")
    };
    assert!(estimate(100, 1.0).decisively_improves(estimate(500, 0.01)));
}

// Native: src/sim/strategy/assist/advanced.rs:2446
// ap020_p3_counter_native_mission
#[test]
fn skylyn_ap020_p3_counter_native_mission() {
    // Direct native port: counter_native_matches(CounterGoal, CounterMission,
    // attack, destination) (advanced.rs:2446). Native assertions:
    assert!(counter_native_matches(CounterGoal::Attack { target: 7 }, Some(CounterMission::Attack), Some(7), None));
    assert!(!counter_native_matches(CounterGoal::Attack { target: 7 }, Some(CounterMission::Move), Some(7), None));
    assert!(!counter_native_matches(CounterGoal::Attack { target: 7 }, Some(CounterMission::Attack), Some(8), None));
    assert!(counter_native_matches(CounterGoal::Move { cell: (3, 4) }, Some(CounterMission::Move), None, Some((3, 4))));
    assert!(!counter_native_matches(CounterGoal::Move { cell: (3, 4) }, Some(CounterMission::Attack), None, Some((3, 4))));
    assert!(!counter_native_matches(CounterGoal::Move { cell: (3, 4) }, None, None, Some((3, 4))));
    assert!(!counter_native_matches(CounterGoal::Stop, None, None, None));
    assert!(!counter_native_matches(CounterGoal::Stop, Some(CounterMission::Attack), Some(7), None));
    // Supplemental shared orders-layer check (not part of native test):
    let target = actor(7);
    let other = actor(8);
    let known_true = Fact::Known(true);
    let known_false = Fact::Known(false);
    assert!(joint_prize_matches(
        Some(target),
        target,
        &known_true,
        &known_true,
        &known_false
    ));
    assert!(!joint_prize_matches(
        Some(other),
        target,
        &known_true,
        &known_true,
        &known_false
    ));
    assert!(!joint_prize_matches(
        None,
        target,
        &known_true,
        &known_true,
        &known_false
    ));
    assert!(!joint_prize_matches(
        Some(target),
        target,
        &known_false,
        &known_true,
        &known_false
    ));
}

// Native: src/sim/strategy/assist/advanced.rs:2459
// ap020_p3_counter_prefix_veto
#[test]
fn skylyn_ap020_p3_counter_prefix_veto() {
    // Direct native port: counter_prefix_safe (advanced.rs:2459). Includes the
    // origin self-step then checks prefix segments; veto rejects whole prefix.
    let route = [(1, 1), (2, 1), (3, 1), (4, 1)];
    let mut checked = Vec::new();
    assert!(!counter_prefix_safe((1, 1), &route, |a, b| {
        checked.push((a, b));
        b != (3, 1)
    }));
    assert_eq!(checked, vec![((1, 1), (2, 1)), ((2, 1), (3, 1))]);
    assert!(counter_prefix_safe((1, 1), &route, |_, _| true));
    assert!(counter_prefix_safe((1, 1), &[], |_, _| panic!("no segment")));
    // Supplemental production route-review check (not part of native test):
    let now = 100;
    let from = (1, 1);
    let to = (4, 1);
    let route = [(2, 1), (3, 1), (4, 1)];
    let reachable = Fact::Known(true);
    let complete = Fact::Known(true);
    let no_fire = Fact::Known(false);
    let blocking = [Envelope {
        at: (3, 1),
        reach: 0,
    }];
    assert_eq!(
        review_capture_route(
            now,
            now,
            from,
            to,
            &route,
            &reachable,
            &complete,
            &no_fire,
            &blocking,
            &[]
        ),
        Review::Threat
    );
    assert_eq!(
        review_capture_route(
            now,
            now,
            from,
            to,
            &route,
            &reachable,
            &complete,
            &no_fire,
            &[],
            &[]
        ),
        Review::ClearOfKnownThreats
    );
    assert_eq!(
        review_capture_route(
            now,
            now,
            from,
            (2, 1),
            &[(2, 1)],
            &reachable,
            &complete,
            &no_fire,
            &blocking,
            &[]
        ),
        Review::ClearOfKnownThreats
    );
    assert_eq!(
        review_capture_route(
            now,
            now,
            from,
            from,
            &[],
            &reachable,
            &complete,
            &no_fire,
            &[],
            &[]
        ),
        Review::ClearOfKnownThreats
    );
}

// Native: src/sim/strategy/assist/safety.rs:3197
// ap020_p3_standoff_allows_only_outside_real_reach
#[test]
fn skylyn_ap020_p3_standoff_allows_only_outside_real_reach() {
    // Direct native port: standoff_post_safe/covered (safety.rs:3197).
    // Native assertions: (19,20) outside reach 5 safe; (20,20) unsafe;
    // a near controller/blocker at (20,20) makes (19,20) unsafe.
    // Note: the checked native source line 3201 passes &[(20,20)] where the
    // current native fn signature expects &[Envelope]; this test encodes the
    // intended adjacent-controller envelope (reach 1) constraint.
    let target = Envelope {
        at: (25, 20),
        reach: 5,
    };
    assert!(standoff_post_safe((19, 20), &[], target, &[], &[]));
    assert!(!standoff_post_safe((20, 20), &[], target, &[], &[]));
    let near_controller = [Envelope {
        at: (20, 20),
        reach: 1,
    }];
    assert!(covered(&near_controller, (19, 20)));
    assert!(!standoff_post_safe((19, 20), &[], target, &near_controller, &[]));
    let is_covered = |guns: &[Envelope], at: (u16, u16)| exposure(guns, at).0 > 0;
    assert!(!is_covered(std::slice::from_ref(&target), (19, 20)));
    assert!(is_covered(std::slice::from_ref(&target), (20, 20)));
}

// Native: src/sim/strategy/assist/safety.rs:3216
// ap020_p3_standoff_does_not_require_a_finish_forecast
#[test]
fn skylyn_ap020_p3_standoff_does_not_require_a_finish_forecast() {
    // Direct native ports: counter_finish_window and standoff_post_safe
    // (safety.rs:3216): no finish forecast is required for a safe standoff.
    assert!(!counter_finish_window(1000, 1000, 30));
    let target = Envelope {
        at: (25, 20),
        reach: 5,
    };
    assert_eq!(exposure(std::slice::from_ref(&target), (19, 20)).0, 0);
    assert!(safe_leg(
        std::slice::from_ref(&target),
        (19, 20),
        (19, 20),
        false
    ));
    assert!(standoff_post_safe((19, 20), &[], target, &[], &[]));
    assert!(standoff_post_safe((19, 20), &[(19, 20)], target, &[], &[]));
    assert!(!standoff_post_safe((20, 20), &[], target, &[], &[]));
}

// Native: src/sim/strategy/assist/safety.rs:3697
// ap020_r2_control_response_priority_is_bounded_and_specific
#[test]
fn skylyn_ap020_r2_control_response_priority_is_bounded_and_specific() {
    // Direct native port: ControlResponses (safety.rs:3697) actor-specific
    // exclusive-end window: (42,999) recent; (42,1000)/(43,999) false.
    // Supplemental existing VetoLedger check uses the same 999/1000 boundary.
    let mut responses = ControlResponses::default();
    responses.mark_control_response(42, 1000);
    assert!(responses.recent_control_response(42, 999));
    assert!(!responses.recent_control_response(42, 1000));
    assert!(!responses.recent_control_response(43, 999));
    let mut vetoes = VetoLedger::default();
    vetoes.veto(820, 42, 7);
    assert!(!vetoes.permits(42, 7, 999));
    assert!(vetoes.permits(42, 7, 1000));
    assert!(vetoes.permits(43, 7, 999));
    assert_eq!(vetoes.active(999), 1);
    assert_eq!(vetoes.active(1000), 0);
}

// Native: src/sim/strategy/assist/advanced.rs:315
// ap020_r3_core_credit_is_not_an_approach_receipt
#[test]
fn skylyn_ap020_r3_core_credit_is_not_an_approach_receipt() {
    // Direct native ports: core_output_gap/core_relief_slot (advanced.rs:315).
    // Native assertions: None/0 hp no gap; 100hp needs >=100000 ready output;
    // ready always grants a slot, otherwise only pending approach zero does.
    // Supplemental counter_finish_window check shares the hp*1000 boundary.
    assert!(!core_output_gap(None, 0));
    assert!(!core_output_gap(Some(0), 0));
    assert!(core_output_gap(Some(100), 99_999));
    assert!(!core_output_gap(Some(100), 100_000));
    assert!(core_relief_slot(true, true, 3));
    assert!(core_relief_slot(true, false, 0));
    assert!(!core_relief_slot(true, false, 1));
    assert!(!core_relief_slot(false, true, 0));
    assert!(!counter_finish_window(100, 99_999, 90));
    assert!(counter_finish_window(100, 100_000, 90));
    assert!(!counter_finish_window(0, 100_000, 90));
}

// Native: src/sim/strategy/assist/naval.rs:757
// ap020_r4_shore_route_cannot_cross_a_known_controller
#[test]
fn skylyn_ap020_r4_shore_route_cannot_cross_a_known_controller() {
    // Native shore_leg_safe(guns, immune, from, to) =
    // immune || safe_leg(guns, from, to, false).
    let guns = [Envelope {
        at: (10, 10),
        reach: 3,
    }];
    let shore_leg_safe =
        |immune: bool, from: (u16, u16), to: (u16, u16)| immune || safe_leg(&guns, from, to, false);
    assert!(!shore_leg_safe(false, (1, 10), (20, 10)));
    assert!(shore_leg_safe(false, (1, 2), (20, 2)));
    assert!(shore_leg_safe(true, (1, 10), (20, 10)));
    assert!(!shore_leg_safe(false, (10, 10), (10, 10)));
}

// Native: src/sim/strategy/assist/safety.rs:2836
// ap020_r5a_strike_exit_cannot_enter_second_blast
#[test]
fn skylyn_ap020_r5a_strike_exit_cannot_enter_second_blast() {
    // Native strike_exit(guns, from, to) = !covered(guns, to)
    // && safe_leg(guns, from, to, true). Both production primitives exist.
    let a = Envelope {
        at: (20, 20),
        reach: 4,
    };
    let b = Envelope {
        at: (28, 20),
        reach: 3,
    };
    let covered = |guns: &[Envelope], at: (u16, u16)| exposure(guns, at).0 > 0;
    let strike_exit =
        |guns: &[Envelope], from: (u16, u16), to: (u16, u16)| !covered(guns, to) && safe_leg(guns, from, to, true);
    assert!(strike_exit(&[a], (20, 20), (25, 20)));
    assert!(!strike_exit(&[a, b], (20, 20), (25, 20)));
    assert!(!strike_exit(&[a], (22, 20), (14, 20)));
    assert!(strike_exit(&[a, b], (20, 20), (20, 25)));
}
