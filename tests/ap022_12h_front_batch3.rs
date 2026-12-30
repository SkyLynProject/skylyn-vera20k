//! AP022 12H test batch 3 — front owner (7 native test constraints).
//!
//! Source-only / NOT_RUN. Tests use current public SkyLyn L0 policy APIs.
//! Rows whose native helper is absent keep the native assertion in comments
//! and are marked MISSING_API in worklogs/audit/12H-TEST-BATCH3-IMPLEMENTED.csv.

use skylyn::core::Fact;
use skylyn::ra2::l0::build_policy::{
    BuildOrderFacts, BuildOrderOptions, BuildOrderStage, BuildRole, OrderedBuildOption,
    choose_build_order,
};
use skylyn::ra2::composition::{best_gap, cross_idle_mass, pending_role_discount};
use skylyn::ra2::l0::plan_policy::BuildPlanItem;
use skylyn::ra2::l0::safety_policy::{covered, route_prefix_safe};
use skylyn::ra2::l0::site_risk::{Envelope, safe_leg};
use skylyn::ra2::l0::strategy_policy::{Director, Objective, Signals};
use skylyn::ra2::l0::technology::{automatic_tech_allowed, explicit_tech_exclusion};

// Native: src/sim/strategy/assist/safety.rs
// ap012_native_route_turn_can_cross_a_box_when_endpoint_leg_is_clear
#[test]
fn skylyn_b3_ap012_native_route_turn_can_cross_a_box_when_endpoint_leg_is_clear() {
    let guns = [Envelope {
        at: (20, 20),
        reach: 3,
    }];
    assert!(safe_leg(&guns, (10, 10), (30, 10), false));
    assert!(!route_prefix_safe(
        &guns,
        (10, 10),
        &[(16, 16), (20, 20), (30, 10)],
        false
    ));
    assert!(route_prefix_safe(
        &guns,
        (20, 20),
        &[(21, 20), (22, 20), (24, 20)],
        true
    ));
    assert!(!route_prefix_safe(
        &guns,
        (20, 20),
        &[(24, 20), (22, 20)],
        true
    ));
}

// Native: src/sim/strategy/assist/tactics.rs
// ap020_field_controller_standoff_and_tower_escape_are_distinct
#[test]
fn skylyn_b3_ap020_field_controller_standoff_and_tower_escape_are_distinct() {
    // Native standoff_distance(at,target,reach) = reach > 0 && distance > reach,
    // expressed through public safety_policy::covered; tower escape uses safe_leg.
    let standoff_distance = |at: (u16, u16), target: (u16, u16), reach: i32| {
        reach > 0 && !covered(&[Envelope { at: target, reach }], at)
    };
    assert!(!standoff_distance((20, 20), (25, 20), 5));
    assert!(standoff_distance((19, 20), (25, 20), 5));
    assert!(!standoff_distance((19, 20), (25, 20), 0));
    let guns = [
        Envelope {
            at: (25, 20),
            reach: 7,
        },
        Envelope {
            at: (10, 20),
            reach: 4,
        },
    ];
    // Both moves increase distance to the controller, but only one avoids the
    // independent tower.
    assert!(!safe_leg(&guns, (19, 20), (10, 20), true));
    assert!(safe_leg(&guns, (19, 20), (13, 10), true));
}

fn base_signals() -> Signals {
    Signals {
        yards: 1,
        refineries: 1,
        harvesters: 2,
        fighters: 7,
        attack_members: 5,
        income_per_minute: Some(2_000),
        far_ore_stock: 0,
        fighting_points: 2_000,
        credits: 4_000,
        ..Signals::default()
    }
}

// Native: src/sim/strategy/assist/strategy.rs
// ap017_core_alert_preempts_expansion_and_releases_emergency_wallet
#[test]
fn skylyn_b3_ap017_core_alert_preempts_expansion_and_releases_emergency_wallet() {
    let mut director = Director::default();
    let mut signals = base_signals();
    signals.far_ore_stock = 40;
    let _ = director.observe(0, signals);
    signals.fighting_points = 2_000;
    let _ = director.observe(400, signals);
    assert!(director.may_expand());

    signals.core_at_risk = true;
    let _ = director.observe(401, signals);
    assert_eq!(director.objective(), Objective::HoldBase);
    assert!(director.under_attack_now() && director.recovery_spending());
    assert!(!director.may_expand());
    assert!(!director.permits_build(BuildPlanItem::Superweapon));
    assert!(director.permits_build(BuildPlanItem::Weapons));

    signals.core_at_risk = false;
    let _ = director.observe(402, signals);
    assert!(!director.core_at_risk() && !director.under_attack_now());
    assert!(!director.may_expand()); // quiet window, not a permanent emergency
    let _ = director.observe(800, signals);
    assert!(director.may_expand());
}

// Native: src/sim/strategy/assist/composition.rs
// ap020_p1_pending_supply_requires_meaningful_remaining_answer
#[test]
fn skylyn_b3_ap020_p1_pending_supply_requires_meaningful_remaining_answer() {
    // Native meaningful_gap_answer(need,weights) is best_gap(need,weights).is_some()
    // with ROLE_FLOOR=0.25 -> fixed-point weight 250.
    let need = [1i32, 0, 0, 0, 0, 0, 0];
    let weights: [u16; 7] = [1000, 0, 0, 0, 0, 0, 0];
    let adjusted = pending_role_discount(need, &weights).expect("one role credit");
    assert_eq!(adjusted, [0; 7]);
    assert_eq!(best_gap(&adjusted, &weights), None);
    assert_eq!(best_gap(&need, &[100, 0, 0, 0, 0, 0, 0]), None);
    assert_eq!(best_gap(&need, &weights), Some((0, 1000)));
}

// Native: src/sim/strategy/assist/composition.rs
// ap020_p3_cross_region_idle_mass_and_sample_expiry
#[test]
fn skylyn_b3_ap020_p3_cross_region_idle_mass_and_sample_expiry() {
    // MISSING_API: native cross_confirmed(since,sampled,now) is not ported.
    // Native assertions to restore once ported:
    //   !cross_confirmed(100,Some(459),459);
    //   cross_confirmed(100,Some(460),580);
    //   !cross_confirmed(100,Some(460),581).
    // The idle-mass half is directly asserted against production cross_idle_mass.
    assert!(!cross_idle_mass(15, 15));
    assert!(!cross_idle_mass(24, 15));
    assert!(cross_idle_mass(24, 16));
    assert!(cross_idle_mass(430, 421));
    assert!(!cross_idle_mass(513, 513));
}

// Native: src/sim/strategy/assist/build/tests.rs
// ap020_r2_blocked_refinery_yields_to_legal_barracks
#[test]
fn skylyn_b3_ap020_r2_blocked_refinery_yields_to_legal_barracks() {
    // choose_build_order owns the high-level next_building order; the host
    // removes blocked candidates from the option set.
    let option = |type_id: i64, role: BuildRole| OrderedBuildOption {
        type_id,
        role,
        plan_step: None,
        power_draw: 0,
        research_type: false,
        superweapon: false,
        support_superweapon: false,
        breaks_power_reserve: false,
        projected_power_deficit: false,
    };
    let facts = BuildOrderFacts {
        power_short: false,
        refineries: 0,
        harvesters: 0,
        owned_weapons_factories: 0,
        needs_power_reserve: false,
        defense_item_admitted: false,
        base_defended: true,
        base_cell_known: true,
        enemies_near_base: 0,
        owns_power: true,
        power_blackout: false,
    };
    let first = choose_build_order(
        facts,
        BuildOrderOptions {
            first_refinery: Some(option(10, BuildRole::Refinery)),
            regular_plan: Some(option(20, BuildRole::WeaponsFactory)),
            ..BuildOrderOptions::default()
        },
    )
    .expect("first legal answer is refinery");
    assert_eq!(first.option.type_id, 10);
    assert_eq!(first.option.role, BuildRole::Refinery);
    assert_eq!(first.stage, BuildOrderStage::FirstRefineryRecovery);

    // A blocked refinery is absent from first_refinery; the next legal plan
    // must be chosen rather than repeating the blocked refinery.
    let next = choose_build_order(
        facts,
        BuildOrderOptions {
            first_refinery: None,
            regular_plan: Some(option(20, BuildRole::WeaponsFactory)),
            ..BuildOrderOptions::default()
        },
    )
    .expect("blocked refinery must not hide a legal next step");
    assert_ne!(next.option.role, BuildRole::Refinery);
    assert_eq!(next.option.type_id, 20);
    assert_eq!(next.stage, BuildOrderStage::RegularPlan);
}

// Native: src/sim/strategy/assist/build/tests.rs
// ap020_r5e_live_tech_preserves_defaults_and_native_authority
#[test]
fn skylyn_b3_ap020_r5e_live_tech_preserves_defaults_and_native_authority() {
    // Final pure assertions from the native retail fixture test, plus the
    // paired auto/explicit tech-level boundary.
    assert!(explicit_tech_exclusion(Some(3), -1));
    assert!(!automatic_tech_allowed(Some(3), -1));
    assert!(!explicit_tech_exclusion(None, 5));
    assert!(!explicit_tech_exclusion(Some(3), -2));
    assert!(automatic_tech_allowed(Some(3), 2));
    assert!(!explicit_tech_exclusion(Some(3), 2));
}
