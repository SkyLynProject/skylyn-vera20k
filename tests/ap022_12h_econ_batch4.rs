//! AP022 12H test batch 4 — econ owner (9 native test constraints).
//!
//! Source-only / NOT_RUN. Remaining UNMAPPED constraints; sixth-pass added
//! expansion_retry_due; seventh-pass update: all eight previously MISSING
//! helpers (Prerequisite/single_missing_direct, site_receipt_policy placement
//! receipts, DeliveryProgress, production_commitment, squads_policy selection/
//! regroup) are ported and directly asserted below.

use skylyn::core::expansion_retry_due;
use skylyn::ra2::l0::build_candidates::{
    Prerequisite, PrerequisiteGroup, single_missing_direct,
};
use skylyn::ra2::l0::finance::{ProductionLineCommit, production_commitment};
use skylyn::ra2::l0::policy::delivery_policy::DeliveryProgress;
use skylyn::ra2::l0::policy::doctrine_policy::TheaterProfile;
use skylyn::ra2::l0::policy::site_receipt_policy::{
    AdmissionDelay, AdmissionStatus, Intent, IntentReceipt, SiteJob, SiteJobs, SitePhase,
};
use skylyn::ra2::l0::policy::squads_policy::{
    Census, EnemyEntity, Role, Slot, Squads, Unit, defend_members, harass_members, partial_rank,
    within_home_ring,
};
use std::collections::BTreeSet;

// Native: src/sim/strategy/assist/expand.rs
// ap020_p3_recovery_expansion_retry_is_short_and_actor_local
#[test]
fn skylyn_b4_ap020_p3_recovery_expansion_retry_is_short_and_actor_local() {
    // Direct core expansion_retry_due (15-frame actor-local cadence):
    //   due(100,Some(100))==false; due(114,Some(100))==false;
    //   due(115,Some(100))==true; due(100,None)==true (actor 18).
    assert!(!expansion_retry_due(100, Some(100)));
    assert!(!expansion_retry_due(114, Some(100)));
    assert!(expansion_retry_due(115, Some(100)));
    assert!(expansion_retry_due(100, None));
}

// Native: src/sim/strategy/assist/build.rs
// ap020_r4_direct_requirement_is_specific_and_bounded
#[test]
fn skylyn_b4_ap020_r4_direct_requirement_is_specific_and_bounded() {
    let req = [
        Prerequisite::Building(1),
        Prerequisite::Building(2),
        Prerequisite::Building(2),
    ];
    assert_eq!(single_missing_direct(&req, |id| Some(id == 1)), Some(2));
    assert_eq!(single_missing_direct(&req, |_| Some(false)), None);
    assert_eq!(single_missing_direct(&req, |_| Some(true)), None);
    assert_eq!(single_missing_direct(&req, |_| None), None);
    assert_eq!(single_missing_direct(&[], |_| Some(false)), None);
    let repeated = [Prerequisite::Building(2), Prerequisite::Building(2)];
    assert_eq!(single_missing_direct(&repeated, |_| Some(false)), Some(2));
    let group = [
        Prerequisite::Group(PrerequisiteGroup::Power),
        Prerequisite::Building(2),
    ];
    assert_eq!(single_missing_direct(&group, |_| Some(false)), None);
    let generic = [Prerequisite::GenericGroup(6)];
    assert_eq!(single_missing_direct(&generic, |_| Some(false)), None);
}

// Native: src/sim/strategy/assist/build/tests.rs
// ap021_typed_placement_receipts_preserve_candidate_on_wait_and_reject_stale_evidence
#[test]
fn skylyn_b4_ap021_typed_placement_receipts_preserve_candidate_on_wait_and_reject_stale_evidence() {
    let ty = 22i64;
    let cell = (18u16, 22u16);
    let mut jobs = SiteJobs::new();
    let mut job = SiteJob::default();
    job.propose_placement(cell, 100);
    jobs.insert(ty, job);
    let receipt = |tick, status| IntentReceipt {
        tick,
        intent: Intent::PlaceBuilding { type_id: ty, cell },
        status,
    };
    // Stale tick 99 is ignored even with a matching cell.
    assert_eq!(
        jobs.intent_receipts(&[receipt(99, AdmissionStatus::Queued)]),
        0
    );
    assert!(matches!(
        jobs.get(ty).unwrap().phase,
        SitePhase::PlacementProposed { cell: (18, 22), tick: 100 }
    ));
    assert_eq!(
        jobs.intent_receipts(&[receipt(
            100,
            AdmissionStatus::Deferred(AdmissionDelay::BoardBudget)
        )]),
        1
    );
    let job = jobs.get_mut(ty).unwrap();
    assert_eq!(job.phase, SitePhase::Search);
    assert_eq!(job.attempt, 0);
    assert!(!job.ready(115));
    assert!(job.ready(116));
    job.propose_placement(cell, 116);
    assert_eq!(
        *job,
        SiteJob {
            phase: SitePhase::PlacementProposed { cell, tick: 116 },
            retry_at: 132,
            ..SiteJob::default()
        }
    );
    // A queued receipt enters AwaitingPlacement; late Cooldown cannot erase it.
    assert_eq!(
        jobs.intent_receipts(&[receipt(116, AdmissionStatus::Queued)]),
        1
    );
    assert_eq!(
        jobs.get(ty).unwrap().phase,
        SitePhase::AwaitingPlacement { cell }
    );
    assert_eq!(
        jobs.intent_receipts(&[receipt(
            116,
            AdmissionStatus::Deferred(AdmissionDelay::Cooldown)
        )]),
        0
    );
    assert_eq!(
        jobs.get(ty).unwrap().phase,
        SitePhase::AwaitingPlacement { cell }
    );
    // Non-place intent is never applied.
    let mut solo = SiteJob::default();
    solo.propose_placement(cell, 116);
    assert!(!solo.apply_receipt(&IntentReceipt {
        tick: 116,
        intent: Intent::CancelProduction {
            type_id: 22,
            all: false,
        },
        status: AdmissionStatus::Queued,
    }));
}

// Native: src/sim/strategy/assist/squads.rs
// ap020_p2_squad_selection_bounds_and_local_aa_distance
#[test]
fn skylyn_b4_ap020_p2_squad_selection_bounds_and_local_aa_distance() {
    assert!(!partial_rank(None, 200, 4));
    assert!(!partial_rank(Some(false), 200, 4));
    assert!(!partial_rank(Some(true), 127, 4));
    assert!(partial_rank(Some(true), 128, 32));
    assert!(!partial_rank(Some(true), 128, 33));
    assert!(!partial_rank(Some(true), 65537, 4));
    assert!(!partial_rank(Some(true), 128, 0));
    assert!(within_home_ring((24, 0), (0, 0)));
    assert!(within_home_ring((0, 0), (0, 0)));
    assert!(!within_home_ring((24, 1), (0, 0)));
    assert!(!within_home_ring((65535, 65535), (0, 0)));
    let units: Vec<_> = (0..128)
        .map(|id| Unit::new(id, (id as u16, 0)))
        .collect();
    let rank = |u: &Unit| (u.cell.0, u.entity_id);
    let (a, _) = harass_members(units.iter().collect(), 64, rank, Some(false));
    let (b, w) = harass_members(units.iter().collect(), 64, rank, Some(true));
    assert_eq!(a, b);
    assert!(!w.partial);
    assert_eq!(w.prefix_sorted, 128);
}

// Native: src/sim/strategy/assist/operations.rs
// ap022_batch_distinct_delivery_and_lost_holder_conserve_quantity
#[test]
fn skylyn_b4_ap022_batch_distinct_delivery_and_lost_holder_conserve_quantity() {
    let mut batch = DeliveryProgress::new(10);
    for id in 1..=6 {
        assert!(batch.observe_holder(id));
        assert!(batch.observe_delivery(id));
        assert!(!batch.observe_delivery(id));
    }
    assert_eq!(batch.remaining(), 4);
    assert!(batch.observe_holder(7));
    batch.lose_holder(7);
    assert_eq!(batch.remaining(), 4);
    assert_eq!(batch.delivered(), 6);
}

// Native: src/sim/control/observation.rs
// ap020_budget_cleared_product_does_not_reserve_stale_balance
#[test]
fn skylyn_b4_ap020_budget_cleared_product_does_not_reserve_stale_balance() {
    let line = |object_present: bool, balance: i32, queued: Vec<Option<i32>>| {
        ProductionLineCommit {
            object_present,
            balance,
            queued,
        }
    };
    // Pending object with no constructed entity still owns its balance.
    assert_eq!(
        production_commitment(&[line(true, 321, vec![Some(1200)])]),
        1521
    );
    // Cleared held-object pointer leaves 321 stale bytes but queues 1200.
    assert_eq!(
        production_commitment(&[line(false, 321, vec![Some(1200)])]),
        1200
    );
    // Paid completed product owes zero; its queued copy still costs 1200.
    assert_eq!(
        production_commitment(&[line(true, 0, vec![Some(1200)])]),
        1200
    );
    assert_eq!(production_commitment(&[]), 0);
}

// Native: src/sim/control/observation.rs
// ap020_budget_unknown_queued_type_keeps_conservative_commitment
#[test]
fn skylyn_b4_ap020_budget_unknown_queued_type_keeps_conservative_commitment() {
    let line = |object_present: bool, balance: i32, queued: Vec<Option<i32>>| {
        ProductionLineCommit {
            object_present,
            balance,
            queued,
        }
    };
    assert_eq!(
        production_commitment(&[line(false, 0, vec![None])]),
        i32::MAX
    );
    assert_eq!(
        production_commitment(&[line(true, 321, vec![Some(1200), None])]),
        i32::MAX
    );
    let all = [
        line(true, -50, vec![Some(800)]),
        line(false, 999, vec![Some(-3), Some(500)]),
    ];
    assert_eq!(production_commitment(&all), 1300);
    let nearly = [line(true, i32::MAX - 10, vec![Some(100)])];
    assert_eq!(production_commitment(&nearly), i32::MAX);
}

// Native: src/sim/strategy/assist/squads.rs
// ap020_p2_squad_selection_duplicate_rows_preserve_stable_take_and_fill
#[test]
fn skylyn_b4_ap020_p2_squad_selection_duplicate_rows_preserve_stable_take_and_fill() {
    let mut units: Vec<_> = (0..12).map(|_| Unit::new(1, (0, 0))).collect();
    units.extend((2..=150).map(|id| Unit::new(id, (id as u16, 1))));
    let rank = |u: &Unit| (u.cell.0, u.entity_id);
    let aa = |u: &Unit| u.cell.1 == 1 && u.entity_id >= 140;
    let (full, _) = defend_members(units.iter().collect(), 5, 2, rank, aa, Some(false));
    let (part, w) = defend_members(units.iter().collect(), 5, 2, rank, aa, Some(true));
    assert_eq!(part, full);
    assert_eq!(part, BTreeSet::from([1, 2, 3, 140, 141]));
    assert!(w.partial && w.tail_fallback);
    assert_eq!(w.prefix_sorted, 5);
    assert_eq!(w.tail_sorted, (units.len() - 5) as u64);
    assert_eq!(w.rank_evals, units.len() as u64);
    let (full, _) = harass_members(units.iter().collect(), 4, rank, Some(false));
    let (part, w) = harass_members(units.iter().collect(), 4, rank, Some(true));
    assert_eq!(part, full);
    assert_eq!(part, BTreeSet::from([1]));
    assert!(w.partial && !w.tail_fallback);
}

// Native: src/sim/strategy/assist/squads.rs
// ap020_p2_squad_selection_matches_full_regroup_and_aa_reserve
#[test]
fn skylyn_b4_ap020_p2_squad_selection_matches_full_regroup_and_aa_reserve() {
    let mut census = Census::default();
    census.base_cell = Some((100, 100));
    census.yards = 1;
    census.refineries = 1;
    for actor in 1..=512u64 {
        let mut u = Unit::new(
            actor,
            (
                100 + (actor % 17) as u16,
                100 + (actor % 13) as u16,
            ),
        );
        if actor % 7 == 0 {
            u.slot = Slot::Vehicle;
        }
        if actor % 43 == 0 {
            u.traits.scout = true;
        }
        census.units.push(u);
    }
    census.mobile_aa.extend([511, 512]);
    census.elites.extend([11, 12, 13]);
    census.detached.insert(500);
    census.unavailable.extend([1, 2]);
    census.enemies.push(EnemyEntity::new(9999, (200, 200)));
    let mut off = Squads::new();
    let mut on = Squads::new();
    let equal = |off: &Squads, on: &Squads| {
        assert_eq!(off.all().len(), on.all().len());
        for (a, b) in off.all().iter().zip(on.all()) {
            assert_eq!(
                (a.role, &a.members, a.target, a.lock_until, a.want, a.state),
                (b.role, &b.members, b.target, b.lock_until, b.want, b.state)
            );
        }
        assert_eq!(
            off.selection_audit.membership_digest,
            on.selection_audit.membership_digest
        );
    };
    off.regroup_profile_with_mode(0, &census, false, TheaterProfile::Duel, Some(false));
    on.regroup_profile_with_mode(0, &census, false, TheaterProfile::Duel, Some(true));
    equal(&off, &on);
    assert!(on.squad(Role::Defend).unwrap().members.contains(&511));
    assert!(on.squad(Role::Defend).unwrap().members.contains(&512));
    assert_eq!(on.selection_audit.partial_lists, 2);
    let borrowed = *off.squad(Role::Defend).unwrap().members.iter().next().unwrap();
    census.borrowed_defenders.insert(borrowed);
    census.unavailable.insert(borrowed);
    off.regroup_profile_with_mode(300, &census, false, TheaterProfile::Duel, Some(false));
    on.regroup_profile_with_mode(300, &census, false, TheaterProfile::Duel, Some(true));
    equal(&off, &on);
    // Borrowed defenders retain membership but are excluded from Attack.
    assert!(on.squad(Role::Defend).unwrap().members.contains(&borrowed));
    assert!(!on.squad(Role::Attack).unwrap().members.contains(&borrowed));
    census.enemies.push(EnemyEntity::new(10000, (101, 101)));
    off.regroup_profile_with_mode(301, &census, true, TheaterProfile::Duel, Some(false));
    on.regroup_profile_with_mode(301, &census, true, TheaterProfile::Duel, Some(true));
    equal(&off, &on);
    assert_eq!(on.selection_audit.regroups, 3);
    assert_eq!(off.selection_audit.partial_lists, 0);
    assert_eq!(on.selection_audit.member_rows, off.selection_audit.member_rows);
}
