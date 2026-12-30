//! AP022 12H test batch 1 — core owner (8 native test constraints).
//!
//! Source-only / NOT_RUN. Fifth-pass update: hints (Knowledge), manual filter
//! (ControlOutbox), issued actor/order history (ControlBoard) and task ledger /
//! yard witness (TaskLedger) now directly call the ported core APIs with the
//! native assertions. All rows are IMPLEMENTED_SOURCE_NOT_RUN in
//! worklogs/audit/12H-TEST-BATCH1-IMPLEMENTED.csv.

use skylyn::core::*;
use std::collections::{BTreeMap, BTreeSet};

fn actor(n: i64) -> ActorId {
    ActorId {
        session: 1,
        native: n,
        incarnation: 1,
    }
}

fn spec(actor: ActorId, goal: &'static str) -> TaskSpec<&'static str> {
    TaskSpec {
        actor,
        domain: Domain::Forces,
        goal,
        claims: vec![],
        deadline: 1000,
        no_progress_limit: 100,
    }
}

#[derive(Default)]
struct Sink(Vec<i32>);

impl CommandSink<i32> for Sink {
    fn submit(&mut self, _: ActorId, action: &i32) -> bool {
        self.0.push(*action);
        true
    }
}

// Native: src/rules/ai_knowledge.rs:213
// ap013_hints_are_identity_scoped_atomic_and_cannot_grant_seats
#[test]
fn skylyn_ap013_hints_are_identity_scoped_atomic_and_cannot_grant_seats() {
    let mut knowledge = Knowledge::compile(0x1234, [UnitSpec::new("gun", 300)]);
    assert_eq!(knowledge.profile("GUN").unwrap().strength, 300);
    assert_eq!(knowledge.profile("GUN").unwrap().service.seats, 0);
    let valid = format!(
        "{{\"schema_version\":1,\"mod_id\":\"fixture\",\"rule_identity\":\"{:016x}\",\"hints\":[{{\"type_key\":\"gun\",\"kind\":\"stand_off_support\",\"condition\":\"any\",\"evidence\":\"fixture\"}}]}}",
        knowledge.rule_identity
    );
    assert_eq!(knowledge.load_hints(valid.as_bytes()).unwrap(), 1);
    assert_eq!(
        knowledge.hint("GUN").unwrap().kind,
        HintKind::StandOffSupport
    );
    let invalid_condition = valid.replace(
        "\"condition\":\"any\"",
        "\"condition\":\"loaded\"",
    );
    assert!(knowledge.load_hints(invalid_condition.as_bytes()).is_err());
    let identity = format!("{:016x}", knowledge.rule_identity);
    let foreign_identity = valid.replace(identity.as_str(), "foreign");
    assert!(knowledge.load_hints(foreign_identity.as_bytes()).is_err());
    assert_eq!(knowledge.hint_count(), 1);
    assert_eq!(knowledge.profile("GUN").unwrap().service.seats, 0);
    assert!(!HintCondition::LoadedAndDeployed.applies(true, false));
    assert!(HintCondition::LoadedAndDeployed.applies(true, true));
}

// Native: src/sim/control/board.rs:2189
// ap018_manual_filter_reaches_orders_intents_attachments_and_multi_actor_commands
#[test]
fn skylyn_ap018_manual_filter_reaches_orders_intents_attachments_and_multi_actor_commands() {
    let a7 = actor(7);
    let a8 = actor(8);
    let a20 = actor(20);
    let mut out = ControlOutbox::default();
    out.order(a7, BoardGoal::Attack { target: a20 });
    out.order(a8, BoardGoal::Attack { target: a20 });
    out.require_attack_cohort(a20, BTreeSet::from([a7, a8]));
    out.attach(a7, "retreat");
    out.intent(BoardIntent::SellBuilding { entity_id: a7 });
    out.command(BoardCommand::SetRally {
        rx: 20,
        ry: 20,
        producer_ids: vec![a7, a8],
    });
    out.resolve();
    let (suppressed, deferred, waiting) = filter_manual_scope(
        &mut out,
        &BTreeSet::from([a7]),
        AutoPlayDomains::ALL,
        AutoPlayDomains::ALL,
    );
    assert_eq!(suppressed, vec![(a7, BoardGoal::Attack { target: a20 })]);
    assert!(deferred.is_empty());
    assert_eq!(
        waiting,
        vec![BoardIntent::SellBuilding { entity_id: a7 }]
    );
    assert!(out.attachments.is_empty());
    assert_eq!(out.orders.len(), 1);
    assert_eq!(out.orders[0].actor, a8);
    assert_eq!(out.attack_cohorts[&a20], BTreeSet::from([a7, a8]));
    assert!(matches!(
        &out.commands[0],
        BoardCommand::SetRally { producer_ids, .. } if producer_ids == &vec![a8]
    ));
}

// Native: src/sim/control/player_authority.rs:159
// ap018_manual_release_does_not_wait_for_an_expired_lease
#[test]
fn skylyn_ap018_manual_release_does_not_wait_for_an_expired_lease() {
    // ManualHolds::toggle explicitly reserves/releases immediately; there is
    // no lease expiry timer that can delay the release.
    let hand = HandId(1);
    let a = actor(7);
    let delegation = Delegation {
        forces: true,
        ..Delegation::default()
    };
    let mut holds = ManualHolds::default();
    let mut book = ActorAuthorityBook::new(hand, 1);
    assert_eq!(holds.toggle(hand, &[a]), Some(true));
    let held = book.observe_actor(10, &delegation, ActorFacts::owned(a, hand), &holds);
    let held_epoch = match held {
        AuthorityDelta::Revoked { epoch, reason, .. } => {
            assert_eq!(reason, RevokeReason::ManualHold);
            epoch
        }
        _ => panic!("manual hold must revoke actor authority"),
    };
    assert_eq!(
        book.admit(a, Domain::Forces, held_epoch),
        Err(AuthorityDenial::ManualHold)
    );
    assert_eq!(holds.toggle(hand, &[a]), Some(false));
    assert!(holds.for_hand(hand).is_empty());
    assert!(!holds.contains(hand, a));
    let released = book.observe_actor(10, &delegation, ActorFacts::owned(a, hand), &holds);
    let released_epoch = match released {
        AuthorityDelta::Authorized { epoch, .. } => {
            assert!(epoch > held_epoch);
            epoch
        }
        _ => panic!("immediate release must reauthorize"),
    };
    assert!(book.admit(a, Domain::Forces, released_epoch).is_ok());
}

// Native: src/sim/control/board.rs:2247
// ap018_native_gate_and_observation_share_explicit_reservation
#[test]
fn skylyn_ap018_native_gate_and_observation_share_explicit_reservation() {
    // The explicit ManualHolds reservation is observed by ActorAuthorityBook:
    // held actor a is denied while unheld actor b keeps its current epoch and
    // admission; release restores a without bumping or disturbing b.
    let hand = HandId(1);
    let a = actor(7);
    let b = actor(8);
    let delegation = Delegation {
        forces: true,
        ..Delegation::default()
    };
    let mut holds = ManualHolds::default();
    let mut book = ActorAuthorityBook::new(hand, 1);
    assert!(matches!(
        book.observe_actor(1, &delegation, ActorFacts::owned(a, hand), &holds),
        AuthorityDelta::Authorized { .. }
    ));
    assert!(matches!(
        book.observe_actor(1, &delegation, ActorFacts::owned(b, hand), &holds),
        AuthorityDelta::Authorized { .. }
    ));
    let b_epoch = book.current_epoch(b).unwrap();
    assert_eq!(holds.toggle(hand, &[a]), Some(true));
    assert!(holds.contains(hand, a));
    assert!(!holds.contains(hand, b));
    let held = book.observe_actor(2, &delegation, ActorFacts::owned(a, hand), &holds);
    assert!(matches!(
        held,
        AuthorityDelta::Revoked {
            reason: RevokeReason::ManualHold,
            ..
        }
    ));
    assert!(book.is_manual_hold(a));
    assert_eq!(
        book.admit(a, Domain::Forces, book.current_epoch(a).unwrap()),
        Err(AuthorityDenial::ManualHold)
    );
    assert!(book.owned_by_hand(b));
    assert_eq!(book.current_epoch(b), Some(b_epoch));
    assert!(book.admit(b, Domain::Forces, b_epoch).is_ok());
    assert_eq!(holds.toggle(hand, &[a]), Some(false));
    let released = book.observe_actor(3, &delegation, ActorFacts::owned(a, hand), &holds);
    let released_epoch = match released {
        AuthorityDelta::Authorized { epoch, .. } => epoch,
        _ => panic!("released actor must reauthorize"),
    };
    assert!(book.admit(a, Domain::Forces, released_epoch).is_ok());
    assert!(book.admit(b, Domain::Forces, b_epoch).is_ok());
}

// Native: src/sim/control/board.rs:2123
// ap020_p1_order_index_preserves_exact_issued_actor_scope
#[test]
fn skylyn_ap020_p1_order_index_preserves_exact_issued_actor_scope() {
    let a7 = actor(7);
    let a8 = actor(8);
    let a9 = actor(9);
    let a12 = actor(12);
    let a13 = actor(13);
    let mut issued = vec![
        BoardCommand::Stop { entity_id: a7 },
        BoardCommand::QueueProduction { type_id: 8 },
        BoardCommand::Attack {
            attacker_id: a9,
            target_id: a12,
        },
        BoardCommand::Stop { entity_id: a7 },
    ];
    let index = issued_actor_index(&issued);
    for candidate in [a7, a8, a9, a12, a13] {
        assert_eq!(
            issued_actor_lookup(&issued, Some(&index), candidate),
            issued_actor_lookup(&issued, None, candidate)
        );
    }
    assert_eq!(index, BTreeSet::from([a7, a9]));
    issued.push(BoardCommand::Stop { entity_id: a13 });
    let next = issued_actor_index(&issued);
    assert!(issued_actor_lookup(&issued, Some(&next), a13));
    assert!(!next.contains(&a12));
}

// Native: src/sim/control/board.rs:2091
// ap020_p1_order_index_preserves_latest_attempt_and_expiry
#[test]
fn skylyn_ap020_p1_order_index_preserves_latest_attempt_and_expiry() {
    let a7 = actor(7);
    let a8 = actor(8);
    let a9 = actor(9);
    let a = BoardGoal::Guard;
    let b = BoardGoal::Move { cell: (5, 6) };
    let mut recent = vec![(a7, a, 100), (a7, b, 80), (a8, b, 99)];
    let tick = 105;
    let mut index = order_history_index(&recent, tick);
    let assert_equal = |recent: &[(ActorId, BoardGoal, Tick)],
                        index: &BTreeMap<ActorId, BoardGoal>| {
        for candidate in [a7, a8, a9] {
            for goal in [a, b] {
                assert_eq!(
                    order_history_lookup(recent, tick, Some(index), candidate, &goal),
                    order_history_lookup(recent, tick, None, candidate, &goal)
                );
            }
        }
    };
    assert_equal(&recent, &index);
    assert!(!order_history_lookup(&recent, tick, Some(&index), a7, &a));
    for (who, goal) in [(a7, a), (a8, a), (a7, b), (a9, b), (a7, a)] {
        remember_order(&mut recent, Some(&mut index), who, goal, tick);
        assert_equal(&recent, &index);
    }
    assert!(order_history_lookup(&recent, tick, Some(&index), a7, &a));
    assert!(!order_history_lookup(&recent, tick, Some(&index), a7, &b));
    let expiry = order_history_index(&recent, tick + ORDER_ISSUE_COOLDOWN);
    assert!(expiry.is_empty());
}

// Native: src/sim/strategy/assist/tasks.rs:810
// ap020_p2_task_target_index_follows_proposal_rollback_and_terminal_release
#[test]
fn skylyn_ap020_p2_task_target_index_follows_proposal_rollback_and_terminal_release() {
    fn assert_target_projection(l: &TaskLedger) {
        let mut expected = BTreeMap::<(JobKind, u64), usize>::new();
        for (_, job) in l.entries() {
            if let Some(target) = job.target {
                *expected.entry((job.kind, target)).or_default() += 1;
            }
        }
        assert_eq!(l.target_index_counts(), Some(&expected));
    }
    let a1 = actor(1);
    let a100 = actor(100);
    let mut l = TaskLedger::with_target_index(Some(true));
    for n in 1..=40i64 {
        l.claim(1, actor(n), JobKind::Crate, None, Some((1, 1)), (0, 0));
    }
    l.claim(2, a1, JobKind::Engineer, Some(80), None, (0, 0));
    let g = TaskGoal::Capture { target: 81 };
    l.claim_requested(3, a1, JobKind::Engineer, Some(81), None, (0, 0), g);
    assert_eq!(l.pending_at(JobKind::Engineer, 80), 0);
    assert_eq!(l.pending_at(JobKind::Engineer, 81), 1);
    assert!(!l.settle_request(4, a1, g, false));
    assert!(l.settle_request(3, a1, g, false));
    assert_eq!(l.pending_at(JobKind::Engineer, 80), 1);
    assert_eq!(l.pending_at(JobKind::Engineer, 81), 0);
    assert_target_projection(&l);
    l.claim_requested(4, a1, JobKind::Engineer, Some(81), None, (0, 0), g);
    assert!(l.settle_request(4, a1, g, true));
    assert!(l.refused(a1, g).is_none());
    assert!(l.refused(a1, g).is_none());
    assert!(l.refused(a1, g).is_some());
    assert_eq!(l.pending_at(JobKind::Engineer, 81), 0);
    assert_target_projection(&l);
    l.claim_requested(5, a100, JobKind::Engineer, Some(81), None, (0, 0), g);
    assert!(l.settle_request(5, a100, g, false));
    assert!(l.get(a100).is_none());
    l.claim_requested(6, a100, JobKind::Engineer, Some(81), None, (0, 0), g);
    l.release(a100);
    assert!(!l.settle_request(6, a100, g, false));
    assert_target_projection(&l);
}

// Native: src/sim/strategy/assist/tasks.rs:1048
// ap020_p3_asset_witness_matches_exact_request_and_expires
#[test]
fn skylyn_ap020_p3_asset_witness_matches_exact_request_and_expires() {
    let mut l = TaskLedger::new();
    let ty = 1u64;
    let a = actor(17);
    let matches = |l: &TaskLedger, now: Tick| l.witness_matches(a, now);
    l.yard_site(10, a, (30, 30), (30, 30));
    l.yard_type(a, ty);
    // Public L3 Deploy proposal snapshot: records the unqueued witness.
    l.yard_requested_observed(20, a);
    assert!(!matches(&l, 20));
    assert!(!matches(&l, 21));
    l.yard_queue_admitted(20, a);
    assert!(matches(&l, 21));
    assert!(matches(&l, 169));
    assert!(!matches(&l, 170));
    assert!(l.settle_request(20, a, TaskGoal::Deploy, false));
    assert!(l.yard_witness(a).is_none());
    l.yard_requested_observed(25, a);
    l.yard_queue_admitted(25, a);
    assert!(l.settle_request(25, a, TaskGoal::Deploy, true));
    assert!(matches(&l, 26));
    l.yard_site(30, a, (40, 40), (31, 31));
    assert!(l.yard_witness(a).is_none());
    assert!(!matches(&l, 26));
}
