//! Shared-path ClientCopilot ManualMove tests: W15/L2/Gateway/ActorAuthorityBook,
//! TicketlessObserved attempt semantics, retry cadence, cancellation and recovery.
use super::*;
use crate::core::snapshot::SnapshotStamp;
use crate::core::{ActionCodec, NativeDispatchReceipt, NativeDispatchState, NativeTicket, ObligationKind};
use std::cell::RefCell;
use std::rc::Rc;

fn actor() -> ActorId { ActorId { session: 7, native: 71, incarnation: 1 } }
fn hand() -> HandId { HandId(1) }
fn delegation() -> Delegation {
    Delegation { forces: true, ..Delegation::default() }
}
fn setup(now: u64, session: u64, grant: u64) -> (Runtime, Rc<RefCell<ActorAuthorityBook>>, ActorId) {
    let a = actor();
    let mut book = ActorAuthorityBook::new(hand(), grant);
    book.observe_frame(now, &delegation(), [ActorFacts::owned(a, hand())],
        &ManualHolds::default(), true);
    let book = Rc::new(RefCell::new(book));
    let mut rt = Runtime::new(now, session, grant);
    rt.bind_actor_authority(book.clone(), now);
    (rt, book, a)
}
fn snapshot(now: u64, a: ActorId, ty: i64, cell: CellKey, epoch: u64, allowed: bool) -> HostSnapshot {
    let mut auth = Authority { epoch, ..Default::default() };
    if allowed { auth.allowed.insert((a, Domain::Forces)); }
    HostSnapshot {
        native_production: None,
        stamp: SnapshotStamp { tick: now, revision: 1, host_generation: Fact::Unknown },
        own_handles: vec![a.native],
        own_types: vec![(a, ty)],
        auxiliary: Default::default(),
        native_land: None,
        defense: Default::default(),
        aux_production: Default::default(),
        own_pages: 1,
        autonomous: false,
        power: None,
        now,
        auth,
        assets: vec![Asset { id: a, ty, role: Role::Other, cell, ready: true, radar: false }],
        offers: vec![],
        cash: 0,
        line: Line::Empty,
        site: None,
        front: None,
        district: None,
    }
}
struct ProbeSink {
    now: u64,
    accept: bool,
    calls: Vec<(u64, ActorId, Order)>,
}
impl ProbeSink {
    fn new(accept: bool) -> Self { Self { now: 0, accept, calls: vec![] } }
}
impl CommandSink<Order> for ProbeSink {
    fn execution_protocol(&self) -> ExecutionProtocol { ExecutionProtocol::TicketlessObserved }
    fn submit(&mut self, actor: ActorId, action: &Order) -> bool {
        self.calls.push((self.now, actor, *action));
        self.accept
    }
    fn submit_with_ticket(&mut self, actor: ActorId, action: &Order)
        -> (bool, Option<NativeTicket>) {
        (self.submit(actor, action), None)
    }
}

#[test]
fn manual_move_uses_ticketless_gateway_and_settles_only_on_independent_observation() {
    let start = CellKey::at(10, 10);
    let middle = CellKey::at(11, 10);
    let target = CellKey::at(15, 10);
    let (mut rt, _book, a) = setup(1, 7, 1);
    let mut sink = ProbeSink::new(true);
    let f1 = snapshot(1, a, 70, start, 1, true);
    let task = rt.manual_move_submit(&f1, a, 70, target, &mut sink)
        .expect("manual move submits");
    assert_eq!(sink.calls.len(), 1);
    assert_eq!(sink.calls[0], (0, a, Order::ManualMove { ty: 70, at: start, cell: target }));
    let attempt = rt.gateway.last(a).expect("gateway attempt");
    assert_eq!(attempt.task, task);
    assert_eq!(attempt.action, Order::ManualMove { ty: 70, at: start, cell: target });
    assert_eq!(attempt.execution_protocol, ExecutionProtocol::TicketlessObserved);
    assert!(attempt.native_ticket.is_none(), "no fabricated ticket");
    assert!(attempt.dispatch.is_none(), "no fabricated dispatch receipt");
    assert_eq!(attempt.state, AttemptState::Sent);
    assert!(rt.gateway.pending(CommandScope::ManualMove));
    // No ticket transport exists: an invented native receipt cannot settle it.
    assert!(!rt.dispatch_receipt(NativeDispatchReceipt {
        ticket: NativeTicket { owner: 1, key: 1 }, tick: 2,
        state: NativeDispatchState::ReceiverResults, requested: 1, applied: 1,
        refused: 0, product_entity: None,
    }));
    // Same-tick repeated observation is not a post-submit effect witness.
    let r = rt.advance(&f1, &mut sink);
    assert_eq!(r, Report::Waiting);
    assert_eq!(rt.gateway.last(a).unwrap().state, AttemptState::Sent);
    assert_eq!(sink.calls.len(), 1, "accepted attempt never re-sends");
    // Independent current-world movement witness after submission settles
    // the TicketlessObserved attempt without any ticket/receipt.
    sink.now = 2;
    let f2 = snapshot(2, a, 70, middle, 1, true);
    assert_eq!(rt.advance(&f2, &mut sink), Report::Waiting);
    assert_eq!(rt.gateway.last(a).unwrap().state, AttemptState::EffectObserved);
    assert_eq!(rt.l2.task(task).unwrap().state, TaskState::Running);
    assert_eq!(sink.calls.len(), 1);
    // Arrival satisfies the task from current observation only.
    sink.now = 3;
    let f3 = snapshot(3, a, 70, target, 1, true);
    assert_eq!(rt.advance(&f3, &mut sink), Report::Complete);
    assert_eq!(rt.l2.task(task).unwrap().state, TaskState::Satisfied);
    assert!(!rt.gateway.pending(CommandScope::ManualMove));
    assert_eq!(sink.calls.len(), 1);
    assert!(sink.calls.iter().all(|(_, _, o)| matches!(o, Order::ManualMove { .. })),
        "cancel/stop is never synthesized as an order");
}

#[test]
fn manual_move_sink_refusal_retries_every_30_ticks_then_stops_without_effect() {
    let start = CellKey::at(10, 10);
    let target = CellKey::at(15, 10);
    let (mut rt, _book, a) = setup(1, 7, 1);
    let mut sink = ProbeSink::new(false);
    sink.now = 1;
    let f1 = snapshot(1, a, 70, start, 1, true);
    let task = rt.manual_move_submit(&f1, a, 70, target, &mut sink)
        .expect("refusal keeps task active");
    assert_eq!(rt.gateway.last(a).unwrap().state, AttemptState::SubmitRejected);
    assert!(!rt.gateway.pending(CommandScope::ManualMove));
    assert_eq!(rt.advance(&f1, &mut sink), Report::Waiting);
    let mut final_report = Report::Waiting;
    for now in 2..=181 {
        sink.now = now;
        let f = snapshot(now, a, 70, start, 1, true);
        let report = rt.advance(&f, &mut sink);
        if !matches!(report, Report::Waiting) { final_report = report; }
    }
    let ticks: Vec<u64> = sink.calls.iter().map(|(tick, _, _)| *tick).collect();
    assert_eq!(ticks, vec![1, 31, 61, 91, 121, 151],
        "ticketless client refusal retries at the shared 30-tick cadence");
    assert_eq!(final_report, Report::Stopped("move not confirmed by deadline or progress"));
    assert_eq!(rt.gateway.last(a).unwrap().state, AttemptState::SubmitRejected);
    assert_eq!(rt.l2.task(task).unwrap().state, TaskState::Cancelled);
    assert!(rt.manual_move.is_none());
    assert!(sink.calls.iter().all(|(_, actor, order)| *actor == a
        && matches!(order, Order::ManualMove { .. })));
}

#[test]
fn manual_move_stuck_attempt_retires_unknown_and_never_claims_effect() {
    let start = CellKey::at(10, 10);
    let target = CellKey::at(15, 10);
    let (mut rt, _book, a) = setup(1, 7, 1);
    let mut sink = ProbeSink::new(true);
    sink.now = 1;
    let f1 = snapshot(1, a, 70, start, 1, true);
    let task = rt.manual_move_submit(&f1, a, 70, target, &mut sink).unwrap();
    assert_eq!(rt.advance(&f1, &mut sink), Report::Waiting);
    let mut final_report = Report::Waiting;
    for now in 2..=181 {
        sink.now = now;
        let f = snapshot(now, a, 70, start, 1, true);
        let report = rt.advance(&f, &mut sink);
        if !matches!(report, Report::Waiting) { final_report = report; }
    }
    assert_eq!(final_report, Report::Stopped("move not confirmed by deadline or progress"));
    assert_eq!(sink.calls.len(), 1, "accepted but stuck move is not retried");
    assert_eq!(rt.l2.task(task).unwrap().state, TaskState::Cancelled);
    assert!(!rt.gateway.pending(CommandScope::ManualMove));
    assert!(rt.gateway.last(a).is_none());
    assert_eq!(rt.gateway.archived_state(a), Some(AttemptState::TimedOutUnknown));
    assert!(rt.manual_move.is_none());
}

#[test]
fn manual_move_authority_revocation_cancels_and_archives_unknown() {
    let start = CellKey::at(10, 10);
    let target = CellKey::at(15, 10);
    let (mut rt, book, a) = setup(1, 7, 1);
    let mut sink = ProbeSink::new(true);
    sink.now = 1;
    let f1 = snapshot(1, a, 70, start, 1, true);
    let task = rt.manual_move_submit(&f1, a, 70, target, &mut sink).unwrap();
    // Player takeover / manual hold: the client role revocation projection
    // (Known(false) for the absent StandardPlayer team-script axis) never
    // overrides a legally observed ManualHold.
    let mut holds = ManualHolds::default();
    holds.reserve(hand(), a);
    book.borrow_mut().observe_frame(2, &delegation(),
        [ActorFacts::owned(a, hand())], &holds, true);
    rt.bind_actor_authority(book.clone(), 2);
    assert_eq!(book.borrow().denied_reason(a), Some(RevokeReason::ManualHold));
    assert!(book.borrow().admit(a, Domain::Forces, book.borrow().current_epoch(a).unwrap()).is_err());
    sink.now = 2;
    let f2 = snapshot(2, a, 70, start, 1, true);
    assert_eq!(rt.advance(&f2, &mut sink), Report::Stopped("authority lost"));
    assert_eq!(rt.l2.task(task).unwrap().state, TaskState::Cancelled);
    assert_eq!(rt.l2.task(task).unwrap().end, Some(EndReason::AuthorityLost));
    assert_eq!(rt.gateway.archived_state(a), Some(AttemptState::TimedOutUnknown));
    assert_eq!(sink.calls.len(), 1, "revoked actor is not retried or stopped");
}

#[test]
fn manual_move_unknown_refused_or_revoked_facts_never_authorize() {
    let a = actor();
    let d = delegation();
    let holds = ManualHolds::default();
    // ActorFacts revoked Unknown / Known(true) / owner foreign / group unknown
    // / group excluded / domain not delegated all deny admission. Only a
    // positive role-legal own/ungrouped/not-revoked fact authorizes Forces.
    let cases: Vec<(ActorFacts, Option<RevokeReason>)> = vec![
        (ActorFacts::new(a, Fact::Known(hand()), Some(false), Fact::Unknown),
            Some(RevokeReason::HostRevokeUnknown)),
        (ActorFacts::new(a, Fact::Known(hand()), Some(false), Fact::Known(true)),
            Some(RevokeReason::HostRevoked)),
        (ActorFacts::new(a, Fact::Known(HandId(2)), Some(false), Fact::Known(false)),
            Some(RevokeReason::OwnershipChanged)),
        (ActorFacts::new(a, Fact::Known(hand()), None, Fact::Known(false)),
            Some(RevokeReason::GroupUnknown)),
        (ActorFacts::new(a, Fact::Known(hand()), Some(true), Fact::Known(false)),
            Some(RevokeReason::GroupExcluded)),
        (ActorFacts::new(a, Fact::Known(hand()), Some(false), Fact::Known(false)), None),
    ];
    for (facts, expected) in cases {
        let mut book = ActorAuthorityBook::new(hand(), 1);
        book.observe_frame(1, &d, [facts.clone()], &holds, true);
        assert_eq!(book.denied_reason(a), expected, "facts {facts:?}");
        let epoch = book.current_epoch(a).unwrap();
        assert_eq!(book.admit(a, Domain::Forces, epoch).is_err(), expected.is_some(),
            "facts {facts:?}");
    }
}

#[test]
fn manual_move_cancel_archives_unknown_and_new_epoch_suspension_detaches_old_attempt() {
    let start = CellKey::at(10, 10);
    let target = CellKey::at(15, 10);
    // Cancel itself retires the unresolved ticketless attempt as unknown.
    let (mut rt, _book, a) = setup(1, 7, 1);
    let mut sink = ProbeSink::new(true);
    sink.now = 1;
    let f1 = snapshot(1, a, 70, start, 1, true);
    let task = rt.manual_move_submit(&f1, a, 70, target, &mut sink).unwrap();
    rt.manual_move_cancel(1);
    assert_eq!(rt.l2.task(task).unwrap().state, TaskState::Cancelled);
    assert!(!rt.gateway.pending(CommandScope::ManualMove));
    assert_eq!(rt.gateway.archived_state(a), Some(AttemptState::TimedOutUnknown));
    assert_eq!(sink.calls.len(), 1);
    // An in-flight attempt suspended across a new epoch is archived detached
    // into the new runtime and cannot block or settle the new session's task.
    let (mut old, _book, a) = setup(1, 7, 1);
    let mut sink = ProbeSink::new(true);
    sink.now = 1;
    let f1 = snapshot(1, a, 70, start, 1, true);
    old.manual_move_submit(&f1, a, 70, target, &mut sink).unwrap();
    assert!(old.gateway.pending(CommandScope::ManualMove));
    let suspended = old.suspend_production();
    let (mut fresh, _book2, a2) = setup(2, 7, 2);
    fresh.restore_production(suspended);
    assert_eq!(fresh.detached_len(), 1);
    assert!(!fresh.gateway.pending(CommandScope::ManualMove));
    assert!(!fresh.active_pending(CommandScope::ManualMove));
    let mut sink2 = ProbeSink::new(true);
    sink2.now = 3;
    let f3 = snapshot(3, a2, 70, target, 2, true);
    let new_task = fresh.manual_move_submit(&f3, a2, 70, target, &mut sink2)
        .expect("old detached attempt does not block the new epoch");
    assert_ne!(new_task, task);
    assert_eq!(fresh.gateway.last(a2).unwrap().state, AttemptState::Sent);
    assert!(fresh.gateway.last(a2).unwrap().native_ticket.is_none());
}

#[test]
fn manual_move_scope_and_order_roundtrip_through_recovery_package() {
    use crate::core::recovery::{RecoveryHeader, RecoveryObligation, RecoveryPackage};
    use crate::ra2::runtime::recovery_wire::RuntimeOrderCodec;
    let a = actor();
    let codec = RuntimeOrderCodec;
    let action = Order::ManualMove {
        ty: 70, at: CellKey::at(1, 2), cell: CellKey::at(3, 4),
    };
    let encoded = codec.encode(&action).unwrap();
    assert_eq!(encoded.tag, super::recovery_wire::ORDER_TAG_MANUAL_MOVE);
    let package = RecoveryPackage::new(RecoveryHeader {
        schema: crate::core::recovery::RECOVERY_SCHEMA_VERSION,
        session: 7, grant: 1, epoch: 1, namespace: 0, started: 1, now: 1,
    }, vec![RecoveryObligation {
        kind: ObligationKind::Active,
        task_id: TaskId(1), revision: 1, actor: a, domain: Domain::Forces,
        action: encoded, scope: Some(CommandScope::ManualMove), ticket: None,
        attempt_id: 1, epoch: 1, deadline: 100, no_progress_limit: 20,
        reserve: 0, debt: 0, facts: vec![], claims: vec![],
        origin: GatewayOrigin { session: 7, grant: 1, started: 1, namespace: 0 },
        origin_ts: 1,
    }]);
    let bytes = package.encode().unwrap();
    let decoded = RecoveryPackage::decode(&bytes).unwrap();
    assert_eq!(decoded.obligations[0].scope, Some(CommandScope::ManualMove));
    assert_eq!(codec.decode(&decoded.obligations[0].action).unwrap(), action);
}