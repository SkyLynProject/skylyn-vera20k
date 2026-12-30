//! AP022 12H test batch 3 — econ owner (10 native test constraints).
//!
//! Source-only / NOT_RUN. Economy/technology/build-selection constraints are
//! asserted against current public SkyLyn L0 policy APIs. Rows whose native
//! wrapper is absent keep the native assertions in comments and are marked
//! MISSING_API in worklogs/audit/12H-TEST-BATCH3-IMPLEMENTED.csv.

use skylyn::ra2::l0::build_candidates::{
    CoreCandidateFacts, CoreGroup, CoreTypeFacts, FactoryKind, owned_core,
};
use skylyn::ra2::l0::build_policy::{
    BuildOrderFacts, BuildOrderOptions, BuildOrderStage, BuildRole, BuildQueue, BuildQueues,
    OrderedBuildOption, choose_build_order,
};
use skylyn::ra2::l0::construction_policy::{
    ConstructionAction, ConstructionDeclineReason, ConstructionRequestFacts, InvestmentBankState,
    SitePreflight, SiteRetryUpdate, SiteScanUpdate, decide_construction_request,
};
use skylyn::ra2::l0::economy::{
    RecoveryPriceFacts, RefineryRecoveryFacts, recovery_price_unfundable, refinery_recovery_hold,
};
use skylyn::ra2::l0::finance::Budget;
use skylyn::ra2::l0::plan_policy::BuildPlanItem;
use skylyn::ra2::l0::strategic_buildings::{ReplacementCapacity, can_replace_units};
use skylyn::ra2::l0::strategy_policy::{Director, Signals};
use skylyn::ra2::l0::technology::{PreferredProvider, alternate_income, refinery_tech_excluded};

// Native: src/sim/strategy/assist/build/tests.rs
// ap020_r5e_refinery_exception_requires_explicit_exclusion_and_no_product
#[test]
fn skylyn_b3_ap020_r5e_refinery_exception_requires_explicit_exclusion_and_no_product() {
    let bay = [PreferredProvider {
        is_resource_destination: true,
        house_owned: true,
        required_level: -1,
    }];
    // Explicitly capped bay and complete role-exclusion proof allow recovery.
    assert!(refinery_tech_excluded(true, 1, 0, Some(3), &bay, true));
    // Missing power prerequisite / incomplete role proof never spends the hold.
    assert!(!refinery_tech_excluded(true, 1, 0, Some(3), &bay, false));
    let plausible = [PreferredProvider {
        is_resource_destination: true,
        house_owned: true,
        required_level: 2,
    }];
    assert!(!refinery_tech_excluded(true, 1, 0, Some(3), &plausible, true));
    assert!(!refinery_tech_excluded(false, 1, 0, None, &[], true));
    assert!(!refinery_tech_excluded(true, 0, 0, None, &[], true));
    assert!(!refinery_tech_excluded(true, 1, 1, None, &[], true));
}

// Native: src/sim/strategy/assist/build/tests.rs
// ap020_r5f_excluded_bay_ignores_unrelated_paid_product
#[test]
fn skylyn_b3_ap020_r5f_excluded_bay_ignores_unrelated_paid_product() {
    // With all resource-destination providers explicitly tech-excluded and no
    // plausible preferred bay, the first-bay exception is allowed.
    assert!(refinery_tech_excluded(true, 1, 0, Some(3), &[], true));
    // A restored plausible bay provider (or any remaining non-excluded provider)
    // keeps recovery priority: the exception no longer applies.
    let restored = [PreferredProvider {
        is_resource_destination: true,
        house_owned: true,
        required_level: 2,
    }];
    assert!(!refinery_tech_excluded(true, 1, 0, Some(3), &restored, false));
    assert!(!refinery_tech_excluded(true, 1, 0, Some(3), &restored, true));
}

// Native: src/sim/strategy/assist/build/tests.rs
// ap020_r5f_alternate_income_and_single_line_require_rule_evidence
#[test]
fn skylyn_b3_ap020_r5f_alternate_income_and_single_line_require_rule_evidence() {
    // Temporarily missing refinery/factory does not invent alternate income
    // until the corresponding role is proven tech-excluded.
    assert!(!alternate_income(0, 0, Some(1200), true, false, false));
    assert!(!alternate_income(0, 0, None, true, true, true));
    assert!(!alternate_income(0, 0, Some(0), true, true, true));
    assert!(alternate_income(0, 0, Some(1200), true, true, true));
    assert!(!alternate_income(1, 1, Some(1200), true, true, true));

    let no_factory = ReplacementCapacity::default();
    assert!(!can_replace_units(no_factory));
    let replaced = ReplacementCapacity {
        ground_factory: true,
        infantry_factory: false,
        legal_ground_combat: true,
        legal_infantry_combat: false,
        ground_factory_tech_excluded: false,
        infantry_factory_tech_excluded: true,
    };
    assert!(can_replace_units(replaced));
    assert!(!can_replace_units(ReplacementCapacity {
        infantry_factory_tech_excluded: false,
        ..replaced
    }));
    let both = ReplacementCapacity {
        ground_factory: true,
        infantry_factory: true,
        ..ReplacementCapacity::default()
    };
    assert!(can_replace_units(both));
}

// Native: src/sim/strategy/assist/build/tests.rs
// ap020_r5f_recovery_wallet_requires_known_unfundability
#[test]
fn skylyn_b3_ap020_r5f_recovery_wallet_requires_known_unfundability() {
    let base = RecoveryPriceFacts {
        price: 2000,
        credits: 500,
        income_rate: Some(0),
        operating_ore_chain: false,
        ares_or_form_enabled: false,
        pending_production_commands: false,
        live_recurring_cash_source: false,
        cash_startup_under_construction: false,
        live_deployed_miner_or_bay_source: false,
        pending_recovery_product: false,
        queued_tail_nonempty: false,
        restoring_type_in_production: false,
    };
    assert!(recovery_price_unfundable(base));
    assert!(!recovery_price_unfundable(RecoveryPriceFacts {
        income_rate: None,
        ..base
    }));
    assert!(!recovery_price_unfundable(RecoveryPriceFacts {
        income_rate: Some(1),
        ..base
    }));
    assert!(!recovery_price_unfundable(RecoveryPriceFacts {
        credits: 2000,
        ..base
    }));
    assert!(!recovery_price_unfundable(RecoveryPriceFacts {
        price: 500,
        ..base
    }));
    assert!(!recovery_price_unfundable(RecoveryPriceFacts {
        pending_production_commands: true,
        ..base
    }));
    assert!(!recovery_price_unfundable(RecoveryPriceFacts {
        live_recurring_cash_source: true,
        ..base
    }));

    let mut hold = RefineryRecoveryFacts {
        free_credits: 500,
        ..RefineryRecoveryFacts::default()
    };
    assert_eq!(refinery_recovery_hold(&hold), 500);
    hold.first_bay_tech_excluded = true;
    assert_eq!(refinery_recovery_hold(&hold), 0);
    let other = RefineryRecoveryFacts {
        free_credits: 500,
        minimum_available_bay_proven_unfundable: true,
        ..RefineryRecoveryFacts::default()
    };
    assert_eq!(refinery_recovery_hold(&other), 0);
}

// Native: src/sim/strategy/assist/build/tests.rs
// ap020_r2_captured_radar_provider_counts_even_without_named_preference
#[test]
fn skylyn_b3_ap020_r2_captured_radar_provider_counts_even_without_named_preference() {
    let role = CoreTypeFacts {
        is_building: true,
        positive_power: false,
        resource_destination: false,
        factory: FactoryKind::None,
        naval: false,
        configured_shipyard: false,
    };
    let captured = CoreCandidateFacts {
        type_id: 33,
        role,
        is_preferred_type: false,
        is_group_prerequisite: true,
        native_can_build: false,
        producer_available: false,
        available: false,
        owned_count: 1,
    };
    // Captured/owned provider counts via prerequisite membership even without
    // a named preference in the AI power list.
    assert_eq!(owned_core(&[captured], CoreGroup::Radar), 1);
    let unrelated = CoreCandidateFacts {
        is_group_prerequisite: false,
        ..captured
    };
    assert_eq!(owned_core(&[unrelated], CoreGroup::Radar), 0);
    assert_eq!(owned_core(&[captured], CoreGroup::Power), 0);
}

fn build_request(site: SitePreflight) -> ConstructionRequestFacts {
    ConstructionRequestFacts {
        now: 100,
        type_id: 10,
        item: BuildPlanItem::Barracks,
        plan_step: None,
        previous_plan_hold: None,
        queue: BuildQueue::Building,
        queues: BuildQueues::default(),
        candidate_available: true,
        native_can_build: true,
        producer_available: true,
        draws_power: false,
        power_blackout: false,
        already_in_production: false,
        request_on_cooldown: false,
        superweapons_enabled: true,
        strategic_funds_available: true,
        emergency_spending: false,
        under_attack: false,
        power_short: false,
        foreign_technology: false,
        research_power_prerequisite: false,
        is_research_type: false,
        price: 300,
        free: 1000,
        income_rate: Some(0),
        quality_reserve: 0,
        harvester_reserve: 0,
        earns_its_keep: true,
        recovery_price_unfundable: false,
        refineries: 1,
        harvesters: 1,
        weapons_factories: 1,
        barracks: 1,
        focused_outpost: false,
        mobilizing: false,
        recovering_income: false,
        is_wall: false,
        site_retry_after: None,
        site,
        research_bank: InvestmentBankState::default(),
    }
}

// Native: src/sim/strategy/assist/build/tests.rs
// ap020_r5f_site_pages_do_not_mark_partial_search_exhausted
#[test]
fn skylyn_b3_ap020_r5f_site_pages_do_not_mark_partial_search_exhausted() {
    // MISSING_API: SiteJob exit_page/ready/exhausted_since/attempt are not
    // ported line-for-line; construction_policy owns the equivalent paged
    // site-preflight state transitions. Native assertions retained:
    //   continue_exit_scan(128,100): exit_page=128, exhausted_since=None,
    //     ready(249)=false, ready(250)=true;
    //   continue_exit_scan(256,250): exit_page=256, exhausted_since=None;
    //   no_space(400): exit_page=0, exhausted_since=Some(400);
    //   propose_placement does not clear exhausted_since; advance resets attempt.
    // Compile-safe assertions cover the policy branch:
    let partial = decide_construction_request(build_request(SitePreflight::Blocked {
        next_page: Some(128),
    }));
    assert_eq!(
        partial.action,
        ConstructionAction::Declined(ConstructionDeclineReason::NoLegalSite)
    );
    assert_eq!(partial.state.site_scan, SiteScanUpdate::ContinueAt(128));
    assert_eq!(partial.state.site_retry, SiteRetryUpdate::RetryAt(250));
    assert_eq!(partial.state.plan_hold, None);

    let exhausted = decide_construction_request(build_request(SitePreflight::Blocked {
        next_page: None,
    }));
    assert_eq!(exhausted.state.site_scan, SiteScanUpdate::Clear);
    assert_eq!(
        exhausted.action,
        ConstructionAction::Declined(ConstructionDeclineReason::NoLegalSite)
    );

    let legal = decide_construction_request(build_request(SitePreflight::Legal));
    assert_eq!(
        legal.action,
        ConstructionAction::Queue {
            type_id: 10,
            queue: BuildQueue::Building
        }
    );
    assert_eq!(legal.state.site_scan, SiteScanUpdate::Clear);
    assert_eq!(legal.state.site_retry, SiteRetryUpdate::Clear);
}

// Native: src/sim/strategy/assist/build/tests.rs
// ap020_r5b_restricted_optional_tree_yields_to_native_core
#[test]
fn skylyn_b3_ap020_r5b_restricted_optional_tree_yields_to_native_core() {
    let option = |type_id: i64, role: BuildRole, research_type: bool| OrderedBuildOption {
        type_id,
        role,
        plan_step: None,
        power_draw: 0,
        research_type,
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
    let chosen = choose_build_order(
        facts,
        BuildOrderOptions {
            first_refinery: Some(option(10, BuildRole::Refinery, false)),
            regular_plan: Some(option(11, BuildRole::Planned, true)),
            ..BuildOrderOptions::default()
        },
    )
    .expect("legal economy must not wait for a prohibited lab");
    assert_eq!(chosen.option.type_id, 10);
    assert_eq!(chosen.option.role, BuildRole::Refinery);
    assert_eq!(chosen.stage, BuildOrderStage::FirstRefineryRecovery);
}

// Native: src/sim/strategy/assist/composition/tests.rs
// ap020_r5e_recovery_holds_stock_but_releases_proven_restriction
#[test]
fn skylyn_b3_ap020_r5e_recovery_holds_stock_but_releases_proven_restriction() {
    // MISSING_API: fill_lines/Outbox intent observation is not ported.
    // Native assertions retained: with yards>0, refineries==0, the first-bay
    // hold preserves the full wallet and emits no intent; when all
    // resource_destination types are tech-excluded, the restriction releases
    // and a legal infantry queue may consume part (not all) of the wallet.
    // Compile-safe assertions cover the policy state and hold release:
    let mut director = Director::default();
    let _ = director.observe(
        0,
        Signals {
            yards: 1,
            refineries: 0,
            harvesters: 0,
            ..Signals::default()
        },
    );
    assert!(director.recovering_income());
    let hold = RefineryRecoveryFacts {
        free_credits: 5000,
        ..RefineryRecoveryFacts::default()
    };
    assert_eq!(refinery_recovery_hold(&hold), 5000);
    let released = RefineryRecoveryFacts {
        free_credits: 5000,
        first_bay_tech_excluded: true,
        ..RefineryRecoveryFacts::default()
    };
    assert_eq!(refinery_recovery_hold(&released), 0);
}

// Native: src/sim/strategy/assist/build.rs
// ap020_r2_funded_opening_keeps_real_economic_headroom
#[test]
fn skylyn_b3_ap020_r2_funded_opening_keeps_real_economic_headroom() {
    // MISSING_API: funded_opening(free,barracks,refinery,extra_power) is not
    // ported. Native assertions to restore:
    //   funded_opening(6000,500,2000,500)==true;
    //   funded_opening(5999,500,2000,500)==false;
    //   funded_opening(10000,500,0,0)==false;
    //   funded_opening(10000,500,2000,-1)==false.
    // Closest compile-safe assertion: finance::Budget commits the exact
    // opening requirement all-or-nothing (6000 threshold, 5999 shortfall).
    let mut enough = Budget {
        committed: 0,
        free: 6000,
    };
    assert!(enough.try_commit(6000));
    assert_eq!(enough.free, 0);
    let mut short = Budget {
        committed: 0,
        free: 5999,
    };
    assert!(!short.try_commit(6000));
    assert_eq!(short.free, 5999);
    assert!(!Budget {
        committed: 0,
        free: 10000
    }
    .try_commit(-1));
}

// Native: src/sim/strategy/assist/build.rs
// ap020_r4_capability_budget_covers_facility_and_future_unit
#[test]
fn skylyn_b3_ap020_r4_capability_budget_covers_facility_and_future_unit() {
    // MISSING_API: capability_affordable(credits,facility,unit,reserve) is not
    // ported. Native assertions to restore:
    //   capability_affordable(3200,1000,1200,1000)==true;
    //   capability_affordable(3199,1000,1200,1000)==false;
    //   capability_affordable(3200,1000,0,1000)==false;
    //   capability_affordable(3200,-1000,1200,1000)==false;
    //   capability_affordable(i32::MAX,i32::MAX,1,1)==false.
    // Closest compile-safe assertion: Budget's sequential all-or-nothing commit
    // requires the full 3200 facility+unit+reserve total and rejects negative
    // prices while preserving the prior free balance.
    let mut ok = Budget {
        committed: 0,
        free: 3200,
    };
    assert!(ok.try_commit(1000));
    assert!(ok.try_commit(1200));
    assert!(ok.try_commit(1000));
    assert_eq!(ok.free, 0);
    let mut short = Budget {
        committed: 0,
        free: 3199,
    };
    assert!(!short.try_commit(3200));
    assert_eq!(short.free, 3199);
    assert!(!Budget {
        committed: 0,
        free: 3200
    }
    .try_commit(-1000));
}
