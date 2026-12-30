//! AP022 12H test batch 4 — front owner (5 native test constraints).
//!
//! Source-only / NOT_RUN. Fifth-pass update: manual domain yield directly calls
//! ControlOutbox/filter_manual_scope. Sixth-pass update: losing_direct_trade,
//! assault_mass_goal and core_contact_rank are directly asserted. Seventh-pass
//! update: bot_command_allowed is now ported and directly asserted; no
//! MISSING_API row remains in this file.

use skylyn::core::{
    ActorId, AutoPlayDomains, BoardCommand, BoardGoal, BoardIntent, ControlOutbox,
    bot_command_allowed, filter_bot_commands, filter_manual_scope,
};
use skylyn::ra2::composition::{MatchupKind, matchup_quality};
use skylyn::ra2::l0::combat::{DirectFire, FireEstimate, losing_direct_trade};
use skylyn::ra2::l0::policy::composition_policy::{assault_mass_goal, core_contact_rank};
use skylyn::ra2::l0::finance::Budget;
use skylyn::ra2::l0::intelligence_policy::{Assessment, FireEstimateFacts, assess};
use skylyn::ra2::l0::policy::ordinary_policy::sufficient;
use skylyn::ra2::micro::DirectShot;
use std::collections::BTreeSet;

fn actor(n: i64) -> ActorId {
    ActorId { session: 1, native: n, incarnation: 1 }
}

// Native: src/sim/behavior/engagement.rs
// ap015_shared_exchange_keeps_standoff_and_equal_trade_exceptions
#[test]
fn skylyn_b4_ap015_shared_exchange_keeps_standoff_and_equal_trade_exceptions() {
    // Ported: `skylyn::ra2::l0::combat::losing_direct_trade`.
    assert!(losing_direct_trade(12, 50, 200, 400, 5, 5));
    assert!(!losing_direct_trade(12, 50, 200, 400, 12, 5));
    assert!(!losing_direct_trade(100, 100, 200, 200, 5, 5));
    assert!(!losing_direct_trade(0, 0, 200, 400, 5, 5));
    // Shared direct-fire assessment layer (standoff/equal-trade exceptions):
    let weak = FireEstimate { volley_milli: 1_000, output90_milli: 3_000, ..Default::default() };
    let strong = FireEstimate { volley_milli: 100_000, output90_milli: 150_000, ..Default::default() };
    let facts = |f: FireEstimate| FireEstimateFacts {
        uncertain: f.uncertain,
        finish_ticks: f.finish_ticks(500),
        shots_to_finish: f.shots_to_finish(500),
        output90_milli: f.output90_milli,
    };
    assert_eq!(assess(true, facts(weak), 500), Assessment::Slow);
    assert_eq!(assess(true, facts(strong), 500), Assessment::Effective);
    assert!(DirectShot::read(strong, 500).unwrap().decisively_improves(
        DirectShot::read(weak, 500).unwrap()
    ));
}

// Native: src/sim/strategy/assist/composition.rs
// ap012_mass_goal_requires_funds_and_fielded_screen
#[test]
fn skylyn_b4_ap012_mass_goal_requires_funds_and_fielded_screen() {
    // Ported: `skylyn::ra2::l0::policy::composition_policy::assault_mass_goal`.
    assert_eq!(assault_mass_goal(3, 100000, 1000), 0);
    assert_eq!(assault_mass_goal(12, 1999, 1000), 0);
    assert_eq!(assault_mass_goal(4, 2000, 1000), 10);
    assert_eq!(assault_mass_goal(12, 6000, 1000), 20);
    assert_eq!(assault_mass_goal(50, 10000, 0), 0);
    // Shared assertions: fielded screen minimum/points gate plus the
    // funds threshold in the shared all-or-nothing budget.
    assert!(!sufficient(999, 4, 1000, 4));
    assert!(!sufficient(1000, 3, 1000, 4));
    assert!(sufficient(1000, 4, 1000, 4));
    assert!(!sufficient(0, 4, 1000, 4));
    let mut short = Budget { committed: 0, free: 1999 };
    assert!(!short.try_commit(2000));
    let mut enough = Budget { committed: 0, free: 2000 };
    assert!(enough.try_commit(2000));
}

// Native: src/sim/strategy/assist/composition.rs
// ap020_p3_core_contact_rank_precedes_class_without_changing_off_order
#[test]
fn skylyn_b4_ap020_p3_core_contact_rank_precedes_class_without_changing_off_order() {
    // Ported: `skylyn::ra2::l0::policy::composition_policy::core_contact_rank`.
    assert_eq!(core_contact_rank(false, true), core_contact_rank(false, false));
    assert!(core_contact_rank(true, true) < core_contact_rank(true, false));
    assert!((core_contact_rank(true, true), 7) < (core_contact_rank(true, false), 0));
    // Shared assertion: a compatible direct-fire slot keeps positive
    // quality in both tiers and control immunity never changes a non-controller
    // comparison in the opposite direction.
    let fire = DirectFire {
        volley_milli: 60_000,
        output90_milli: 180_000,
        range_leptons: 9 * 256,
        minimum_range_leptons: 0,
    };
    assert!(matchup_quality(fire, MatchupKind::Controller, 6, false) > 0);
    assert!(matchup_quality(fire, MatchupKind::Controller, 6, true) > 0);
    assert_eq!(
        matchup_quality(fire, MatchupKind::Standoff, 6, false),
        matchup_quality(fire, MatchupKind::Standoff, 6, true)
    );
}

// Native: src/sim/control/board.rs
// ap018_manual_domain_yield_defers_without_claiming_native_refusal
#[test]
fn skylyn_b4_ap018_manual_domain_yield_defers_without_claiming_native_refusal() {
    let a = actor(7);
    let mut out = ControlOutbox::default();
    out.order(a, BoardGoal::Guard);
    out.intent(BoardIntent::LaunchSuperWeapon {
        sw_type_id: 1,
        cell: (20, 20),
    });
    out.intent(BoardIntent::QueueProduction { type_id: 2 });
    out.resolve();
    let (suppressed, deferred, waiting) = filter_manual_scope(
        &mut out,
        &BTreeSet::new(),
        AutoPlayDomains::ALL,
        AutoPlayDomains {
            forces: false,
            abilities: false,
            ..AutoPlayDomains::ALL
        },
    );
    assert!(suppressed.is_empty());
    assert_eq!(deferred, vec![(a, BoardGoal::Guard)]);
    assert_eq!(waiting.len(), 1);
    assert_eq!(out.intents.len(), 1);
}

// Native: src/sim/control/board.rs
// ap018_bot_cannot_rewrite_selection_groups_or_exit_match
#[test]
fn skylyn_b4_ap018_bot_cannot_rewrite_selection_groups_or_exit_match() {
    let a7 = actor(7);
    assert!(!bot_command_allowed(&BoardCommand::AssignControlGroup {
        group: 0,
        entity_ids: vec![a7],
    }));
    assert!(!bot_command_allowed(&BoardCommand::Select {
        entity_ids: vec![a7],
        additive: false,
    }));
    assert!(!bot_command_allowed(&BoardCommand::ExitMatch));
    assert!(!bot_command_allowed(&BoardCommand::Destruct));
    assert!(bot_command_allowed(&BoardCommand::Stop { entity_id: a7 }));
    assert!(bot_command_allowed(&BoardCommand::QueueProduction { type_id: 1 }));
    assert!(bot_command_allowed(&BoardCommand::Cheer));
    let mut commands = vec![
        BoardCommand::Select { entity_ids: vec![a7], additive: false },
        BoardCommand::Stop { entity_id: a7 },
        BoardCommand::ExitMatch,
        BoardCommand::Destruct,
        BoardCommand::QueueProduction { type_id: 1 },
    ];
    let denied = filter_bot_commands(&mut commands);
    assert_eq!(denied.len(), 3);
    assert_eq!(
        commands,
        vec![
            BoardCommand::Stop { entity_id: a7 },
            BoardCommand::QueueProduction { type_id: 1 },
        ]
    );
}
