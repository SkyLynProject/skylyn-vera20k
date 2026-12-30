//! AP022 12H test batch 3 — core owner (8 native test constraints).
//!
//! Source-only / NOT_RUN. Existing core authority/finance/perf/advance/build
//! policy APIs are asserted directly where the native helper is available;
//! tests whose native helper/wrapper is absent keep the full native assertion
//! in comments and are marked MISSING_API in the batch3 CSV. Fifth-pass update:
//! the newly ported Knowledge/ControlOutbox/TaskLedger/RegionGraph::build core
//! APIs do not cover the seven remaining helpers (QueryBudget, ControlBoard
//! pending input, PlayerAuthority grace, blackout_work_expired,
//! grid_still_settling, settling_core/grid_can_wait_for_core, note_research_wait),
//! so those rows stayed MISSING_API. Seventh-pass update: Core report §10
//! added QueryBudget, ControlBoard/PlayerAuthority pending-input/grace,
//! assist_state blackout/grid/research helpers; all seven rows now directly
//! assert the ported APIs (no MISSING_API left in this file).

use skylyn::core::*;
use skylyn::ra2::l0::build_candidates::{
    StructureAvailabilityFacts, available_structure,
};
use skylyn::ra2::l0::policy::perf_policy::{SaturatingMerge, ShotProjectionStats};
use std::collections::BTreeSet;

fn actor(n: i64) -> ActorId {
    ActorId {
        session: 1,
        native: n,
        incarnation: 1,
    }
}

fn structure(
    now: u64,
    positive_power_output: bool,
    grid_settling: bool,
) -> StructureAvailabilityFacts {
    StructureAvailabilityFacts {
        is_building: true,
        native_can_build: true,
        producer_available: true,
        in_production: false,
        queue_cooldown: false,
        draws_power: false,
        power_blackout: false,
        site_retry_after: None,
        research_retry_after: None,
        now,
        positive_power_output,
        grid_settling,
    }
}

// Native: src/sim/control/observation.rs
// ap020_perf_shots_projection_stats_saturate
#[test]
fn skylyn_b3_ap020_perf_shots_projection_stats_saturate() {
    let mut stats = ShotProjectionStats {
        projected_rows: u64::MAX,
        ..ShotProjectionStats::default()
    };
    stats.merge(ShotProjectionStats {
        projected_rows: 1,
        projection_passes: 2,
        ..ShotProjectionStats::default()
    });
    assert_eq!(stats.projected_rows, u64::MAX);
    assert_eq!(stats.projection_passes, 2);
}

// Native: src/sim/control/knowledge_query.rs
// ap021_query_budget_never_spends_partial_cost_or_underflows
#[test]
fn skylyn_b3_ap021_query_budget_never_spends_partial_cost_or_underflows() {
    // Direct core QueryBudget. Native assertions:
    //   budget=QueryBudget::new(3); !budget.take(4); remaining()==3;
    //   budget.take(3)==true; !budget.take(1); remaining()==0.
    let mut budget = QueryBudget::new(3);
    assert!(!budget.take(4));
    assert_eq!(budget.remaining(), 3);
    assert!(budget.take(3));
    assert!(!budget.take(1));
    assert_eq!(budget.remaining(), 0);
}

// Native: src/sim/control/board.rs
// ap018_pending_input_yields_before_think_even_when_paused
#[test]
fn skylyn_b3_ap018_pending_input_yields_before_think_even_when_paused() {
    // Direct core ControlBoard pending-input state machine. Native assertions:
    //   observing pending player input notifies actors_handed_to_player([a]) once;
    //   repeat respect_pending_input does not notify again;
    //   paused/domains=NONE step emits nothing; enabling ALL emits Stop for b only.
    let a = actor(7);
    let b = actor(8);
    let mut board = ControlBoard::new(AutoPlayDomains::NONE);
    let mut notified: Vec<Vec<ActorId>> = Vec::new();
    let pending = [BoardCommand::Stop { entity_id: a }];
    let handed = board.respect_pending_input(10, &pending, |_| true, |actors| {
        notified.push(actors.to_vec());
    });
    assert_eq!(handed, vec![a]);
    assert_eq!(notified, vec![vec![a]]);
    let issued = board.step(10, |_| true, |out| {
        out.command(BoardCommand::Stop { entity_id: a });
        out.command(BoardCommand::Stop { entity_id: b });
    });
    assert!(issued.is_empty());
    board.respect_pending_input(10, &pending, |_| true, |actors| {
        notified.push(actors.to_vec());
    });
    assert_eq!(notified.len(), 1);
    board.set_domains(AutoPlayDomains::ALL);
    let issued = board.step(10, |_| true, |out| {
        out.command(BoardCommand::Stop { entity_id: a });
        out.command(BoardCommand::Stop { entity_id: b });
    });
    assert_eq!(issued, vec![BoardCommand::Stop { entity_id: b }]);
}

// Native: src/sim/control/player_authority.rs
// ap018_input_grace_is_bounded_and_independent_of_requested_switches
#[test]
fn skylyn_b3_ap018_input_grace_is_bounded_and_independent_of_requested_switches() {
    // Direct core PlayerAuthority input grace. Native assertions:
    //   active set after pending Stop/QueueProduction/Select is {7};
    //   effective(ALL) disables production but keeps forces/abilities;
    //   refresh(25) restores requested ALL; refresh(99) still active;
    //   refresh(100) expires active; effective(NONE)==NONE.
    let a = actor(7);
    let mut authority = PlayerAuthority::default();
    authority.refresh(10, |_| true);
    authority.observe_pending(&BoardCommand::Stop { entity_id: a });
    authority.observe_pending(&BoardCommand::QueueProduction { type_id: 1 });
    authority.observe_pending(&BoardCommand::Select {
        entity_ids: vec![actor(8)],
        additive: false,
    });
    authority.refresh(10, |_| true);
    assert_eq!(authority.active(), &BTreeSet::from([a]));
    let requested = AutoPlayDomains::ALL;
    assert!(!authority.effective(requested).production);
    assert!(authority.effective(requested).forces && authority.effective(requested).abilities);
    authority.refresh(25, |_| true);
    assert_eq!(authority.effective(requested), requested);
    authority.refresh(99, |_| true);
    assert!(authority.active().contains(&a));
    authority.refresh(100, |_| true);
    assert!(authority.active().is_empty());
    assert_eq!(authority.effective(AutoPlayDomains::NONE), AutoPlayDomains::NONE);
}

// Native: src/sim/strategy/assist/advance.rs
// ap009_blackout_unavailable_work_has_a_finite_window
#[test]
fn skylyn_b3_ap009_blackout_unavailable_work_has_a_finite_window() {
    // Direct core assist_state::blackout_work_expired. Native assertions:
    //   since=None; (100,false)->false; (279,false)->false; (280,false)->true;
    //   (281,true)->false and since==None; (1000,false)->false.
    let mut since = None;
    assert!(!blackout_work_expired(&mut since, 100, false));
    assert!(!blackout_work_expired(&mut since, 279, false));
    assert!(blackout_work_expired(&mut since, 280, false));
    assert!(!blackout_work_expired(&mut since, 281, true));
    assert_eq!(since, None);
    assert!(!blackout_work_expired(&mut since, 1000, false));
}

// Native: src/sim/strategy/assist/build.rs
// ap020_r5b_grid_wait_is_bounded_and_receipt_scoped
#[test]
fn skylyn_b3_ap020_r5b_grid_wait_is_bounded_and_receipt_scoped() {
    // Direct core assist_state::grid_still_settling. Native assertions:
    //   grid_still_settling(515,694,true,true,0,0)==true;
    //   (516,694,true,false,0,0)==true; (517,694,false,...)==false;
    //   (600,694,true,false,0,200)==false; (694,694,true,true,0,0)==false.
    assert!(grid_still_settling(515, 694, true, true, 0, 0));
    assert!(grid_still_settling(516, 694, true, false, 0, 0));
    assert!(!grid_still_settling(517, 694, false, false, 0, 0));
    assert!(!grid_still_settling(600, 694, true, false, 0, 200));
    assert!(!grid_still_settling(694, 694, true, true, 0, 0));
}

// Native: src/sim/strategy/assist/build/tests.rs
// ap020_r5b_first_core_can_use_commissioning_window
#[test]
fn skylyn_b3_ap020_r5b_first_core_can_use_commissioning_window() {
    // Direct core assist_state::settling_core/grid_can_wait_for_core.
    // Native assertions:
    //   available_structure(GAPOWR)==false during grid_settle;
    //   settling_core chooses Item::Refinery;
    //   grid_can_wait_for_core(chosen Refinery)==true;
    //   grid_can_wait_for_core(Item::Tech)==false.
    let plant = structure(100, true, true);
    assert!(!available_structure(plant));
    let non_generator = structure(100, false, true);
    assert!(available_structure(non_generator));
    let counts = CoreCounts { refineries: 0, barracks_cores: 1, factory_cores: 1 };
    let job = GridSettle {
        standing: true,
        plant_power: 200,
        plant_strength: 750,
        entity_health: 750,
        before: 0,
        until: 280,
    };
    let facts = GridWaitFacts {
        grid: Some(job),
        power_output: 0,
        power_balance: 0,
        blackout_active: false,
        planned_drain: 0,
    };
    assert!(grid_can_wait_for_core(&facts, &counts, CoreBuildItem::Refinery, -100));
    assert!(!grid_can_wait_for_core(&facts, &counts, CoreBuildItem::Tech, -200));
    let chosen = settling_core(&facts, &counts, |item| match item {
        CoreBuildItem::Refinery => Some(-100),
        CoreBuildItem::Barracks => Some(-50),
        CoreBuildItem::Weapons => Some(-75),
        CoreBuildItem::Tech => Some(-200),
    });
    assert_eq!(chosen, Some(CoreBuildItem::Refinery));
}

// Native: src/sim/strategy/assist/build/tests.rs
// ap020_r5b_research_appointment_does_not_renew_same_type
#[test]
fn skylyn_b3_ap020_r5b_research_appointment_does_not_renew_same_type() {
    // Direct core assist_state::note_research_wait/ResearchWaitBook.
    // Native assertions:
    //   note_research_wait(a,100); note_research_wait(a,800);
    //   research_wait == Some((a,100+RESEARCH_WAIT_LIMIT));
    //   note_research_wait(b,850) == Some((b,850+RESEARCH_WAIT_LIMIT)).
    let a = 22u64;
    let b = 23u64;
    let mut wait = None;
    note_research_wait(&mut wait, a, 100);
    note_research_wait(&mut wait, a, 800);
    assert_eq!(wait, Some((a, 100 + RESEARCH_WAIT_LIMIT)));
    note_research_wait(&mut wait, b, 850);
    assert_eq!(wait, Some((b, 850 + RESEARCH_WAIT_LIMIT)));
    let mut book = ResearchWaitBook::new();
    book.note(a, 100);
    book.note(a, 800);
    assert_eq!(book.current(), Some((a, 1000)));
    assert_eq!(book.active_id(999), Some(a));
    assert!(book.expired(1000));
    book.note(b, 850);
    assert_eq!(book.active_id(1749), Some(b));
    assert!(book.expired(1750));
    book.clear();
    assert!(book.current().is_none());
}
