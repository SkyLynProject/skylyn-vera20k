use skylyn::core::*;

#[test]
fn uncertain_irreversible_command_survives_timeout_and_pruning() {
    let actor = ActorId {
        session: 1,
        native: 20,
        incarnation: 1,
    };
    let auth = Authority {
        epoch: 1,
        allowed: [(actor, Domain::Production)].into(),
    };
    let mut l2 = Coordinator::default();
    let id = l2
        .assign(
            TaskSpec {
                actor,
                domain: Domain::Production,
                goal: 77,
                claims: vec![],
                deadline: 10_000,
                no_progress_limit: 10_000,
            },
            &auth,
            1,
        )
        .unwrap();
    let p = Proposal {
        task: id,
        revision: 1,
        actor,
        domain: Domain::Production,
        action: 77,
    };
    let mut gateway = Gateway::new(1);
    let mut sink = Sink(0);
    let scope = CommandScope::Vehicle;
    assert_eq!(
        gateway.submit_guarded(scope, &l2, &auth, 1, p.clone(), &mut sink),
        Submit::Submitted
    );
    let receipt = NativeReceipt {
        command_id: 0,
        tick: 2,
        subject: 0,
        code: 9,
        other: 0,
        cell: 0,
        type_id: 77,
        result: Err(5),
    };
    let matches = |_: ActorId, action: &i32, r: NativeReceipt| *action == r.type_id && r.code == 9;
    assert!(!gateway.receipt(NativeReceipt { tick: 0, ..receipt }, matches));
    assert!(!gateway.receipt(
        NativeReceipt {
            type_id: 78,
            ..receipt
        },
        matches
    ));
    assert!(gateway.receipt(receipt, matches));
    assert_eq!(
        gateway.last(actor).unwrap().state,
        AttemptState::NativeRefusedHint(5)
    );
    gateway.time_out(scope);
    gateway.prune(5000);
    gateway.retain_unresolved();
    assert_eq!(
        gateway.last(actor).unwrap().state,
        AttemptState::TimedOutUnknown
    );
    assert_eq!(
        gateway.submit_guarded(scope, &l2, &auth, 5001, p, &mut sink),
        Submit::Deferred
    );
    assert_eq!(sink.0, 1);
    // Legacy effect() without independent evidence cannot settle a ticketless
    // protocol; the explicit observed witness (strictly after submit tick 1 and
    // not in the future) is required.
    assert!(!gateway.effect(scope, id, &78, 5002));
    assert!(!gateway.effect(scope, id, &77, 5002));
    assert!(!gateway.effect_checked(scope, id, 1, actor, &77, 5002));
    assert!(!gateway.effect_checked_observed(scope, id, 1, actor, &78, 5002, 5001));
    assert!(!gateway.effect_checked_observed(scope, id, 1, actor, &77, 5002, 1));
    assert!(!gateway.effect_checked_observed(scope, id, 1, actor, &77, 5002, 5003));
    assert!(gateway.effect_checked_observed(scope, id, 1, actor, &77, 5002, 5001));
    assert!(!gateway.pending(scope));
    assert_eq!(
        gateway.last(actor).unwrap().state,
        AttemptState::EffectObserved
    );
}

struct Sink(u8);
impl CommandSink<i32> for Sink {
    fn submit(&mut self, _: ActorId, _: &i32) -> bool {
        self.0 += 1;
        true
    }
}

struct TrackedSink(NativeTicket);
impl CommandSink<i32> for TrackedSink {
    fn execution_protocol(&self) -> ExecutionProtocol { ExecutionProtocol::Ticketed }
    fn submit(&mut self, _: ActorId, _: &i32) -> bool {
        panic!("tracked path must not erase the admission token")
    }
    fn submit_with_ticket(&mut self, _: ActorId, _: &i32) -> (bool, Option<NativeTicket>) {
        (true, Some(self.0))
    }
}
struct MissingTicketSink;
impl CommandSink<i32> for MissingTicketSink {
    fn execution_protocol(&self) -> ExecutionProtocol { ExecutionProtocol::Ticketed }
    fn submit(&mut self, _: ActorId, _: &i32) -> bool { true }
    fn submit_with_ticket(&mut self, _: ActorId, _: &i32) -> (bool, Option<NativeTicket>) {
        (true, None)
    }
}

#[test]
fn exact_dispatch_keeps_irreversible_scope_and_never_regresses_effect() {
    let actor = ActorId { session: 1, native: 20, incarnation: 1 };
    let auth = Authority { epoch: 1, allowed: [(actor, Domain::Production)].into() };
    let mut l2 = Coordinator::default();
    let id = l2.assign(TaskSpec {
        actor, domain: Domain::Production, goal: 77, claims: vec![],
        deadline: 10_000, no_progress_limit: 10_000,
    }, &auth, 1).unwrap();
    let p = Proposal { task: id, revision: 1, actor, domain: Domain::Production, action: 77 };
    let ticket = NativeTicket { owner: 42, key: 1u64 << 32 };
    let scope = CommandScope::Vehicle;
    for (state, applied, refused, expected) in [
        (NativeDispatchState::ReceiverResults, 2, 0, AttemptState::NativeAcceptedHint),
        (NativeDispatchState::ReceiverResults, 0, 2, AttemptState::NativeDispatchRefused),
        (NativeDispatchState::ReceiverResults, 1, 1, AttemptState::NativeDispatchIncomplete),
        (NativeDispatchState::ReceiverResults, 3, 0, AttemptState::NativeDispatchIncomplete),
        (NativeDispatchState::Cancelled, 0, 0, AttemptState::NativeDispatchIncomplete),
        (NativeDispatchState::NotDispatched, 0, 0, AttemptState::NativeDispatchIncomplete),
    ] {
        let mut gate = Gateway::new(1);
        let mut sink = TrackedSink(ticket);
        assert_eq!(gate.submit_guarded(scope, &l2, &auth, 1, p.clone(), &mut sink), Submit::Submitted);
        let attempt = gate.last(actor).unwrap().id;
        assert_eq!(gate.last(actor).unwrap().native_ticket, Some(ticket));
        let generic = NativeReceipt { command_id: 0, tick: 2, subject: 0,
            code: 9, other: 0, cell: 0, type_id: 77, result: Ok(()) };
        assert!(!gate.receipt(generic, |_, _, _| true), "no heuristic claim for ticketed attempts");
        let r = NativeDispatchReceipt { product_entity: None, ticket, tick: 3, state, requested: 2, applied, refused };
        assert!(gate.dispatch_receipt(NativeDispatchReceipt { product_entity: None,
            ticket: NativeTicket { owner: 99, ..ticket }, ..r
        }).is_none());
        assert!(gate.dispatch_receipt(NativeDispatchReceipt { product_entity: None,
            ticket: NativeTicket { key: ticket.key + 1, ..ticket }, ..r
        }).is_none());
        assert!(gate.dispatch_receipt(NativeDispatchReceipt { tick: 1, ..r }).is_none());
        gate.retain_unresolved(); // same retained Gateway used on suspend/restore
        assert_eq!(gate.dispatch_receipt(r), Some((actor, attempt, 77)));
        assert_eq!(gate.last(actor).unwrap().state, expected);
        assert_eq!(gate.last(actor).unwrap().dispatch, Some(r));
        assert!(gate.dispatch_receipt(r).is_none(), "duplicate must not credit the service twice");
        assert!(gate.pending(scope), "receiver result is not settlement");
        assert_eq!(gate.submit_guarded(scope, &l2, &auth, 4, p.clone(), &mut sink), Submit::Deferred);
        let fully_applied = state == NativeDispatchState::ReceiverResults
            && applied == 2 && refused == 0;
        // F6: an explicit non-applied dispatch result blocks effect_checked /
        // legacy effect; only fully applied receipts may mark EffectObserved.
        assert_eq!(gate.effect(scope, id, &77, 5), fully_applied);
        assert_eq!(gate.pending(scope), !fully_applied,
            "refused/incomplete dispatch must stay pending, not EffectObserved");
    }
    let mut gate = Gateway::new(1);
    let mut sink = TrackedSink(ticket);
    assert_eq!(gate.submit_guarded(scope, &l2, &auth, 1, p, &mut sink), Submit::Submitted);
    // Ticketed protocol: effect before the exact fully-applied dispatch receipt
    // is forbidden (previously legacy effect() allowed it).
    assert!(!gate.effect(scope, id, &77, 2));
    assert!(!gate.effect_checked(scope, id, 1, actor, &77, 2));
    assert!(!gate.effect_checked_observed(scope, id, 1, actor, &77, 2, 2));
    assert!(gate.pending(scope));
    assert!(gate.dispatch_receipt(NativeDispatchReceipt { product_entity: None,
        ticket, tick: 3, state: NativeDispatchState::ReceiverResults,
        requested: 1, applied: 1, refused: 0,
    }).is_some());
    assert!(gate.effect_checked(scope, id, 1, actor, &77, 3));
    assert_eq!(gate.last(actor).unwrap().state, AttemptState::EffectObserved);
}

#[test]
fn f6_protocol_and_observation_gate_distinguishes_ticketless_and_missing_ticket() {
    let actor = ActorId { session: 1, native: 20, incarnation: 1 };
    let auth = Authority { epoch: 1, allowed: [(actor, Domain::Production)].into() };
    let mut l2: Coordinator<i32> = Coordinator::default();
    let scope = CommandScope::Vehicle;
    let proposal = |task| Proposal { actor, task, revision: 1,
        domain: Domain::Production, action: 77 };
    // Ticketed protocol that accepted but returned no required ticket: no
    // effect evidence path may settle it.
    let missing = l2.assign(TaskSpec { actor, domain: Domain::Production, goal: 77,
        claims: vec![], deadline: 100, no_progress_limit: 50 }, &auth, 1).unwrap();
    let mut gate = Gateway::new(1);
    assert_eq!(gate.submit_guarded(scope, &l2, &auth, 1, proposal(missing),
        &mut MissingTicketSink), Submit::Submitted);
    assert_eq!(gate.last(actor).unwrap().execution_protocol, ExecutionProtocol::Ticketed);
    assert!(gate.last(actor).unwrap().native_ticket.is_none());
    assert!(!gate.effect_checked(scope, missing, 1, actor, &77, 3));
    assert!(!gate.effect_checked_observed(scope, missing, 1, actor, &77, 3, 3));
    assert!(!gate.effect(scope, missing, &77, 3));
    assert!(gate.pending(scope));
    // Legacy ticketless protocol: requires explicit independent observation
    // witness after submit; dispatch==None alone is never sufficient.
    l2.cancel_at(missing, 1);
    let legacy = l2.assign(TaskSpec { actor, domain: Domain::Production, goal: 77,
        claims: vec![], deadline: 100, no_progress_limit: 50 }, &auth, 2).unwrap();
    let mut gate = Gateway::new(1);
    let mut sink = Sink(0);
    assert_eq!(gate.submit_guarded(scope, &l2, &auth, 2, proposal(legacy),
        &mut sink), Submit::Submitted);
    assert_eq!(gate.last(actor).unwrap().execution_protocol,
        ExecutionProtocol::TicketlessObserved);
    assert!(gate.last(actor).unwrap().native_ticket.is_none());
    assert!(!gate.effect(scope, legacy, &77, 4));
    assert!(!gate.effect_checked(scope, legacy, 1, actor, &77, 4));
    assert!(!gate.effect_checked_observed(scope, legacy, 1, actor, &77, 4, 2));
    assert!(!gate.effect_checked_observed(scope, legacy, 1, actor, &77, 4, 5));
    assert!(gate.pending(scope));
    assert!(gate.effect_checked_observed(scope, legacy, 1, actor, &77, 4, 4));
    assert!(!gate.pending(scope));
    assert_eq!(gate.last(actor).unwrap().state, AttemptState::EffectObserved);
}

#[test]
fn superseded_native_ticket_cannot_be_credited_to_the_new_attempt() {
    let actor = ActorId { session: 1, native: 20, incarnation: 1 };
    let auth = Authority { epoch: 1, allowed: [(actor, Domain::Forces)].into() };
    let mut l2 = Coordinator::default();
    let id = l2.assign(TaskSpec {
        actor, domain: Domain::Forces, goal: 77, claims: vec![],
        deadline: 10_000, no_progress_limit: 10_000,
    }, &auth, 1).unwrap();
    let mut gate = Gateway::new(1);
    let first = NativeTicket { owner: 42, key: 1u64 << 32 };
    let second = NativeTicket { owner: 42, key: 2u64 << 32 };
    let p = Proposal { task: id, revision: 1, actor, domain: Domain::Forces, action: 77 };
    assert_eq!(gate.submit(&l2, &auth, 1, p.clone(), &mut TrackedSink(first)), Submit::Submitted);
    assert_eq!(gate.submit(&l2, &auth, 2, Proposal { action: 78, ..p },
        &mut TrackedSink(second)), Submit::Submitted);
    let r = NativeDispatchReceipt { product_entity: None, ticket: first, tick: 3,
        state: NativeDispatchState::ReceiverResults, requested: 1, applied: 1, refused: 0 };
    assert!(gate.dispatch_receipt(r).is_none());
    assert_eq!(gate.last(actor).unwrap().state, AttemptState::Sent);
    let new_id = gate.last(actor).unwrap().id;
    assert_eq!(gate.dispatch_receipt(NativeDispatchReceipt { product_entity: None, ticket: second, ..r }),
        Some((actor, new_id, 78)));
}

#[test]
fn round10_delayed_proposal_for_other_actor_cannot_cross_frame_boundary(){
    let a=ActorId{session:1,native:20,incarnation:1};
    let b=ActorId{native:21,..a};
    let auth=Authority{epoch:1,allowed:[(a,Domain::Forces),(b,Domain::Forces)].into()};
    let mut l2=Coordinator::default();
    let mut task=|actor|l2.assign(TaskSpec{actor,domain:Domain::Forces,goal:77,
        claims:vec![],deadline:100,no_progress_limit:50},&auth,1).unwrap();
    let x=task(a);let y=task(b);
    let mut gate=Gateway::new(1);let mut sink=Sink(0);
    let proposal=|actor,task|Proposal{actor,task,revision:1,domain:Domain::Forces,action:77};
    assert_eq!(gate.submit(&l2,&auth,20,proposal(a,x),&mut sink),Submit::Submitted);
    assert_eq!(gate.submit(&l2,&auth,19,proposal(b,y),&mut sink),Submit::Denied);
    assert_eq!(sink.0,1);
    assert_eq!(gate.submit(&l2,&auth,20,proposal(b,y),&mut sink),Submit::Submitted);
    assert_eq!(sink.0,2);
}

#[test]
fn round10_lifetime_reconciliation_never_settles_a_guarded_native_attempt(){
    let a=ActorId{session:1,native:20,incarnation:1};
    let b=ActorId{incarnation:2,..a};
    let auth=Authority{epoch:1,allowed:[(a,Domain::Production)].into()};
    let mut l2=Coordinator::default();
    let task=l2.assign(TaskSpec{actor:a,domain:Domain::Production,goal:77,
        claims:vec![],deadline:100,no_progress_limit:50},&auth,1).unwrap();
    let mut gate=Gateway::new(1);let mut sink=Sink(0);
    let scope=CommandScope::Vehicle;
    assert_eq!(gate.submit_guarded(scope,&l2,&auth,1,Proposal{
        actor:a,task,revision:1,domain:Domain::Production,action:77},&mut sink),Submit::Submitted);
    l2.reconcile_lifetimes(&[(b.native,b)].into(),1,2);
    assert_eq!(l2.task(task).unwrap().state,TaskState::Cancelled);
    assert!(gate.pending(scope));
    assert_eq!(gate.last(a).unwrap().state,AttemptState::Sent);
    gate.prune(5000);
    assert!(gate.pending(scope));assert!(gate.last(a).is_some());
}


#[test]
fn round20_stale_guarded_proposal_is_denied_even_when_scope_is_pending() {
    let actor=ActorId{session:1,native:20,incarnation:1};
    let auth=Authority{epoch:1,allowed:[(actor,Domain::Production)].into()};
    let mut l2=Coordinator::default();
    let task=l2.assign(TaskSpec{actor,domain:Domain::Production,goal:77,
        claims:vec![],deadline:100,no_progress_limit:50},&auth,1).unwrap();
    let p=Proposal{actor,task,revision:1,domain:Domain::Production,action:77};
    let mut gate=Gateway::new(1);
    let mut sink=Sink(0);
    assert_eq!(gate.submit_guarded(CommandScope::Vehicle,&l2,&auth,20,p.clone(),&mut sink),Submit::Submitted);
    assert_eq!(gate.submit_guarded(CommandScope::Vehicle,&l2,&auth,19,p.clone(),&mut sink),Submit::Denied);
    assert_eq!(gate.submit_guarded(CommandScope::Vehicle,&l2,&auth,20,p,&mut sink),Submit::Deferred);
    assert!(gate.pending(CommandScope::Vehicle));
    assert_eq!(sink.0,1);
}
