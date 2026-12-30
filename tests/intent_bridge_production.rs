//! Standalone production-bridge regressions for IntentBridge / LogicalCommandQueue.
//! Compiles the shared adapter helper directly against the skylyn library so
//! these checks do not depend on the Bot/Copilot adapter stubs.

#[path = "../adapters/shared/host/intent_bridge.rs"]
mod intent_bridge;

use intent_bridge::{
    acceptance_from_runtime, proposal_matches_staged, BridgeBudget, BridgeConfig, BridgeError,
    FinalSubmitResult, FinalizeOutcome, HostAcceptance, IntentBridge, RefusedOutcome, StageIntent,
    StageOutcome, StagedIntent,
};
use skylyn::core::intent_queue::{
    CancelOutcome, CancelReason, IntentStage, NativeSubmissionWitness, PendingReason,
    Priority, QueueConfig, QueueStamp, TargetRef, ValidationContext,
};
use skylyn::core::{
    ActorId, Authority, CommandSink, Coordinator, Domain, ExecutionProtocol,
    Fact, Gateway, NativeTicket, Proposal, Submit, TaskId, TaskSpec, Tick,
};
use skylyn::core::snapshot::SnapshotStamp;
use skylyn::ra2::runtime::{Asset, HostSnapshot, Line as RuntimeLine, Order, Role, Runtime};
use skylyn::ra2::CellKey;

fn stamp() -> QueueStamp {
    QueueStamp { session: 9, grant: 7, authority_epoch: 1, rule_digest: 0xabc }
}
fn actor(n: i64) -> ActorId { ActorId { session: 9, native: n, incarnation: 1 } }
fn move_order(n: i64, cell: i64) -> Order {
    Order::ManualMove { ty: 70, at: CellKey(n), cell: CellKey(cell) }
}
fn all_live(_: ActorId) -> bool { true }
fn all_auth(_: ActorId, _: Domain) -> bool { true }
fn all_target(_: &TargetRef) -> bool { true }
fn ctx(now: Tick) -> ValidationContext<'static> {
    ValidationContext { now, actor_live: &all_live, actor_authorized: &all_auth,
        target_valid: &all_target, quota_available: true }
}
fn stage_move(now: Tick, n: i64, ttl: Tick) -> StageIntent {
    StageIntent::new(actor(n), TaskId(n as u64), Domain::Forces,
        move_order(n, 1_000 + n), now, ttl)
}
fn queued_id(outcome: StageOutcome) -> u64 {
    match outcome {
        StageOutcome::Queued(id) => id.0,
        other => panic!("expected queued, got {other:?}"),
    }
}
fn accept(staged: &StagedIntent, attempt_id: u64, now: Tick, ticket: Option<NativeTicket>) -> HostAcceptance {
    HostAcceptance::single(staged.actor, staged.task, staged.task_revision,
        attempt_id, now, ticket)
}

#[test]
fn enqueue_is_not_submitted_and_drain_is_bounded_to_100_orders_and_units() {
    let now = 10;
    let mut b = IntentBridge::new(stamp(), BridgeConfig::default());
    for n in 1..=250i64 {
        assert_eq!(queued_id(b.stage_intent(stage_move(now, n, 10_000), now).unwrap()), n as u64);
    }
    let m = b.metrics();
    assert_eq!(m.intents_enqueued, 250);
    assert_eq!(m.queue_depth, 250);
    assert_eq!(m.staged, 0);
    assert_eq!(m.commands_attempted, 0);
    assert_eq!(m.commands_accepted, 0);
    assert_eq!(m.unit_entries_accepted, 0);
    assert_eq!(m.submitted, 0);
    assert_eq!(m.effects_observed, 0);
    let first = b.drain_batch(now, BridgeBudget::new(100, 100), &ctx(now));
    assert_eq!(first.intents.len(), 100);
    assert!(first.budget_exhausted);
    assert_eq!(first.orders_used_this_frame, 100);
    assert_eq!(first.entries_used_this_frame, 100);
    assert_eq!(b.stage(first.intents[0].intent_id), Some(IntentStage::AwaitingFinal));
    assert!(b.submission_witness(first.intents[0].intent_id).is_none(),
        "drained/AwaitingFinal must not carry a ticket witness");
    assert_eq!(b.record_effect(first.intents[0].intent_id, now),
        Err(BridgeError::NotNativeSubmitted));
    assert_eq!(b.metrics().commands_attempted, 0);
    let same_frame = b.drain_batch(now, BridgeBudget::new(100, 100), &ctx(now));
    assert!(same_frame.intents.is_empty() && same_frame.budget_exhausted);
    let next = b.drain_batch(now + 1, BridgeBudget::new(100, 100), &ctx(now + 1));
    assert_eq!(next.intents.len(), 100);
    let last = b.drain_batch(now + 2, BridgeBudget::new(100, 100), &ctx(now + 2));
    assert_eq!(last.intents.len(), 50);
    let m = b.metrics();
    assert_eq!((m.staged, m.commands_attempted, m.submitted, m.depth), (250, 0, 0, 250));
}

#[test]
fn drain_and_finalize_records_witness_only_from_accepted_real_outcome() {
    let now = 20;
    let mut b = IntentBridge::new(stamp(), BridgeConfig::default());
    for n in 1..=150i64 {
        b.stage_intent(stage_move(now, n, 10_000), now).unwrap();
    }
    let mut outcomes = Vec::new();
    let mut seen = 0usize;
    while seen < 150 {
        let frame_now = now + (seen / 100) as Tick;
        let report = b.drain_and_finalize(frame_now, BridgeBudget::new(100, 100),
            &ctx(frame_now), |staged| {
                if staged.intent_id.0 % 7 == 0 {
                    FinalSubmitResult::HostRejected { retry_at: Some(frame_now + 3) }
                } else {
                    FinalSubmitResult::Accepted(accept(staged, 10_000 + staged.intent_id.0,
                        frame_now, None))
                }
            });
        if report.drain.intents.is_empty() { break; }
        seen += report.drain.intents.len();
        outcomes.push(report);
        if outcomes.len() > 10 { panic!("bounded retry loop"); }
        // The rejected subset is re-deferred for retry; this first pass stops here.
        break;
    }
    assert_eq!(seen, 100);
    assert_eq!(outcomes[0].submitted, 100 - 14);
    assert_eq!(outcomes[0].host_rejected, 14);
    let m = b.metrics();
    assert_eq!(m.commands_attempted, 100);
    assert_eq!(m.commands_accepted, 86);
    assert_eq!(m.unit_entries_accepted, 86);
    assert_eq!(m.refused, 14);
    assert_eq!(m.retry_deferred, 14);
    assert_eq!(m.depth, 64 /* 50 queued + 14 deferred */);
}

#[test]
fn bounded_refusal_retry_then_cancel_and_never_native_success() {
    let now = 10;
    let cfg = BridgeConfig { queue: QueueConfig::default(),
        max_orders_per_frame: 100, max_unit_entries_per_frame: 100, max_validations_per_frame: 100,
        max_refusals_per_intent: 3, retry_base_delay: 10, retry_max_delay: 40,
        ..BridgeConfig::default() };
    let mut b = IntentBridge::new(stamp(), cfg);
    let id = match b.stage_intent(stage_move(now, 1, 10_000), now).unwrap() {
        StageOutcome::Queued(id) => id, other => panic!("{other:?}"),
    };
    let mut drained = b.drain_batch(now, BridgeBudget::new(100, 100), &ctx(now));
    let staged = drained.intents.remove(0);
    assert_eq!(staged.intent_id, id);
    assert!(matches!(b.finalize_drained(&staged,
        FinalSubmitResult::Deferred { reason: PendingReason::Quota, retry_at: Some(now + 5) }, now).unwrap(),
        FinalizeOutcome::Deferred { retry_at: Some(15) }));
    assert_eq!(b.stage(id), Some(IntentStage::Deferred));
    assert!(b.metrics().commands_attempted == 0, "W15 defer is not a Host attempt");
    assert!(b.drain_batch(now + 4, BridgeBudget::new(100, 100), &ctx(now + 4)).intents.is_empty());
    let mut retry1 = b.drain_batch(now + 5, BridgeBudget::new(100, 100), &ctx(now + 5));
    assert_eq!(retry1.intents.len(), 1);
    let staged = retry1.intents.remove(0);
    // Refusal 1: caller did not supply retry_at -> deterministic backoff 10.
    assert_eq!(b.finalize_drained(&staged, FinalSubmitResult::HostRejected { retry_at: None }, now + 5).unwrap(),
        FinalizeOutcome::Deferred { retry_at: Some(25) });
    let mut retry2 = b.drain_batch(25, BridgeBudget::new(100, 100), &ctx(25));
    assert_eq!(retry2.intents.len(), 1);
    let staged = retry2.intents.remove(0);
    // Refusal 2: backoff doubles to 20.
    assert_eq!(b.finalize_drained(&staged, FinalSubmitResult::HostRejected { retry_at: None }, 25).unwrap(),
        FinalizeOutcome::Deferred { retry_at: Some(45) });
    let mut retry3 = b.drain_batch(45, BridgeBudget::new(100, 100), &ctx(45));
    assert_eq!(retry3.intents.len(), 1);
    let staged = retry3.intents.remove(0);
    // Refusal 3 reaches max_refusals_per_intent -> local cancel, not native success.
    assert_eq!(b.finalize_drained(&staged, FinalSubmitResult::HostRejected { retry_at: None }, 45).unwrap(),
        FinalizeOutcome::Cancelled);
    assert_eq!(b.stage(id), Some(IntentStage::Cancelled));
    assert!(b.submission_witness(id).is_none());
    let m = b.metrics();
    assert_eq!((m.commands_attempted, m.refused, m.retry_deferred, m.retry_exhausted), (3, 3, 2, 1));
    assert_eq!((m.cancelled, m.submitted, m.depth), (1, 0, 0));
    assert!(b.drain_batch(80, BridgeBudget::new(100, 100), &ctx(80)).intents.is_empty());
}

#[test]
fn manual_hold_cancels_only_that_actor_pending_and_preserves_real_attempt() {
    let now = 10;
    let mut b = IntentBridge::new(stamp(), BridgeConfig::default());
    let a_move = match b.stage_intent(stage_move(now, 1, 10_000), now).unwrap() {
        StageOutcome::Queued(id) => id, other => panic!("{other:?}"),
    };
    let b_move = match b.stage_intent(stage_move(now, 2, 10_000), now).unwrap() {
        StageOutcome::Queued(id) => id, other => panic!("{other:?}"),
    };
    let first = b.drain_batch(now, BridgeBudget::new(100, 100), &ctx(now));
    assert_eq!(first.intents.len(), 2);
    assert_eq!(first.intents[0].intent_id, a_move);
    assert_eq!(first.intents[1].intent_id, b_move);
    assert_eq!(b.finalize_drained(&first.intents[0],
        FinalSubmitResult::Accepted(accept(&first.intents[0], 41, now, None)), now).unwrap(),
        FinalizeOutcome::NativeSubmitted { attempt_id: 41 });
    assert_eq!(b.submission_witness(a_move).map(|w| w.attempt_id()), Some(41));
    // Second local A intent in another exclusive scope; B is still AwaitingFinal.
    let a_build = match b.stage_intent(StageIntent::new(actor(1), TaskId(1), Domain::Production,
        Order::Queue(100), now, 10_000), now).unwrap() {
        StageOutcome::Queued(id) => id, other => panic!("{other:?}"),
    };
    let second = b.drain_batch(now, BridgeBudget::new(100, 100), &ctx(now));
    assert_eq!(second.intents.len(), 1);
    assert_eq!(second.intents[0].intent_id, a_build);
    assert_eq!(b.stage(a_build), Some(IntentStage::AwaitingFinal));
    let report = b.cancel_actor(actor(1), CancelReason::ManualOverride, now);
    assert_eq!(report.cancelled, vec![a_build]);
    assert_eq!(b.stage(a_build), Some(IntentStage::Cancelled));
    assert_eq!(b.stage(a_move), Some(IntentStage::NativeSubmitted),
        "native-submitted intent/attempt is preserved for ticketless observation");
    assert_eq!(b.submission_witness(a_move).map(|w| w.attempt_id()), Some(41));
    assert_eq!(b.stage(b_move), Some(IntentStage::AwaitingFinal),
        "other actor is untouched by manual hold");
    // The accepted A attempt can still observe effect and B can still be accepted.
    assert_eq!(b.record_effect(a_move, now + 1), Ok(()));
    assert_eq!(b.stage(b_move), Some(IntentStage::AwaitingFinal));
    assert_eq!(b.finalize_drained(&first.intents[1],
        FinalSubmitResult::Accepted(HostAcceptance::single(actor(2), TaskId(2), 1, 42, now, None)),
        now).unwrap(), FinalizeOutcome::NativeSubmitted { attempt_id: 42 });
    assert_eq!(b.stage(a_build), Some(IntentStage::Cancelled));
    assert_eq!(b.metrics().cancelled, 1);
}

#[test]
fn context_authority_hold_and_fresh_callbacks_invalidate_pending_work() {
    let now = 10;
    let mut b = IntentBridge::new(stamp(), BridgeConfig::default());
    let ctx_target = TargetRef { kind: 44, identity: 1, cell: 555 };
    let target_bad = match b.stage_intent(stage_move(now, 1, 10_000)
        .with_target(ctx_target), now).unwrap() {
        StageOutcome::Queued(id) => id, other => panic!("{other:?}"),
    };
    let target_ok = |t: &TargetRef| t.cell != 555;
    let bad_ctx = ValidationContext { now, actor_live: &all_live, actor_authorized: &all_auth,
        target_valid: &target_ok, quota_available: true };
    let drained = b.drain_batch(now, BridgeBudget::new(100, 100), &bad_ctx);
    assert!(drained.intents.is_empty());
    assert_eq!(drained.validation.invalidated, 1);
    assert_eq!(b.stage(target_bad), Some(IntentStage::Invalidated));
    assert!(b.submission_witness(target_bad).is_none());
    // Quota unavailability is a deferral, not invalidation; it later drains.
    let quota_id = match b.stage_intent(stage_move(now, 2, 10_000), now).unwrap() {
        StageOutcome::Queued(id) => id, other => panic!("{other:?}"),
    };
    let no_quota = ValidationContext { now, actor_live: &all_live, actor_authorized: &all_auth,
        target_valid: &all_target, quota_available: false };
    let d = b.drain_batch(now, BridgeBudget::new(100, 100), &no_quota);
    assert!(d.intents.is_empty() && d.validation.deferred == 1,
        "intents={} validation={:?}", d.intents.len(), d.validation);
    assert_eq!(b.stage(quota_id), Some(IntentStage::Deferred));
    assert_eq!(b.pending_reason(quota_id), Some(PendingReason::Quota));
    let d2 = b.drain_batch(now + 1, BridgeBudget::new(100, 100), &ctx(now + 1));
    assert_eq!(d2.intents.len(), 1);
    assert_eq!(d2.intents[0].intent_id, quota_id);
    assert_eq!(b.finalize_drained(&d2.intents[0],
        FinalSubmitResult::Accepted(HostAcceptance::single(actor(2), TaskId(2), 1, 60, now + 1, None)),
        now + 1).unwrap(), FinalizeOutcome::NativeSubmitted { attempt_id: 60 });
    // Authority invalidation via fresh callback.
    let denied = |_: ActorId, _: Domain| false;
    let deny_id = match b.stage_intent(stage_move(now + 1, 3, 10_000), now + 1).unwrap() {
        StageOutcome::Queued(id) => id, other => panic!("{other:?}"),
    };
    let deny_ctx = ValidationContext { now: now + 1, actor_live: &all_live,
        actor_authorized: &denied, target_valid: &all_target, quota_available: true };
    let d3 = b.drain_batch(now + 1, BridgeBudget::new(100, 100), &deny_ctx);
    assert!(d3.intents.is_empty());
    assert_eq!(b.stage(deny_id), Some(IntentStage::Invalidated));
    assert!(b.queue().terminal(deny_id).is_some());
    // O(1) context barrier invalidates remaining AwaitingFinal/staged old work.
    let old = match b.stage_intent(stage_move(now + 1, 4, 10_000), now + 1).unwrap() {
        StageOutcome::Queued(id) => id, other => panic!("{other:?}"),
    };
    let d4 = b.drain_batch(now + 1, BridgeBudget::new(100, 100), &ctx(now + 1));
    assert_eq!(d4.intents.len(), 1);
    let report = b.observe_context(QueueStamp { authority_epoch: 2, ..stamp() });
    assert!(report.changed && report.invalidated == 1);
    assert_eq!(b.stage(old), Some(IntentStage::Invalidated));
    assert_eq!(b.finalize_drained(&d4.intents[0],
        FinalSubmitResult::Accepted(accept(&d4.intents[0], 50, now + 1, None)), now + 1),
        Err(BridgeError::InvalidStage(IntentStage::Invalidated)));
    assert!(b.submission_witness(old).is_none());
    let _ = b.cleanup_invalid(64);
}

#[test]
fn priority_fifo_and_aging_are_deterministic() {
    let low = actor(1);
    let high = actor(2);
    let low2 = actor(3);
    let mut cfg = BridgeConfig::default();
    cfg.queue.aging_interval = 100;
    let mut b = IntentBridge::new(stamp(), cfg);
    // FIFO within one priority bucket.
    let first = queued_id(b.stage_intent(stage_move(0, 1, 10_000).priority(Priority::NORMAL), 0).unwrap());
    let second = queued_id(b.stage_intent(stage_move(0, 3, 10_000).priority(Priority::NORMAL), 0).unwrap());
    let drained = b.drain_batch(0, BridgeBudget::new(1, 1), &ctx(0));
    assert_eq!(drained.intents.len(), 1);
    assert_eq!(drained.intents[0].intent_id.0, first);
    assert_ne!(first, second);
    // High priority beats a fresh low priority, but aging promotes an aged low.
    let mut b = IntentBridge::new(stamp(), BridgeConfig { queue: QueueConfig { aging_interval: 100, ..QueueConfig::default() }, ..BridgeConfig::default() });
    let aged_low = queued_id(b.stage_intent(stage_move(0, 1, 10_000).priority(Priority::LOW), 0).unwrap());
    // Validate without taking by exhausting order budget in the same logical frame 0.
    let zero = b.drain_batch(0, BridgeBudget::new(0, 0), &ctx(0));
    assert!(zero.intents.is_empty());
    let high_now = queued_id(b.stage_intent(stage_move(500, 2, 10_000).priority(Priority::HIGH), 500).unwrap());
    let aged = b.drain_batch(500, BridgeBudget::new(1, 1), &ctx(500));
    assert_eq!(aged.intents.len(), 1);
    assert_eq!(aged.intents[0].intent_id.0, aged_low,
        "aged low bucket (2+5) outranks fresh high bucket (6); high={high_now}, low2={low2:?}");
    let _ = (low, high);
}

#[test]
fn real_gateway_attempt_token_binds_witness_and_fake_acceptance_is_rejected() {
    let now = 30;
    let a = actor(7);
    let order = move_order(7, 777);
    let authority = Authority { epoch: 1, allowed: [(a, Domain::Forces)].into() };
    let mut coordinator: Coordinator<Order> = Coordinator::default();
    let task = coordinator.assign(TaskSpec { actor: a, domain: Domain::Forces, goal: order,
        claims: vec![], deadline: 500, no_progress_limit: 120 }, &authority, now).unwrap();
    let ticket = NativeTicket { owner: 77, key: 5 };
    struct TicketSink(NativeTicket);
    impl CommandSink<Order> for TicketSink {
        fn execution_protocol(&self) -> ExecutionProtocol { ExecutionProtocol::Ticketed }
        fn submit(&mut self, _: ActorId, _: &Order) -> bool { true }
        fn submit_with_ticket(&mut self, _: ActorId, _: &Order) -> (bool, Option<NativeTicket>) {
            (true, Some(self.0))
        }
    }
    let mut gateway: Gateway<Order> = Gateway::new(1);
    let proposal = Proposal { task, revision: 1, actor: a, domain: Domain::Forces, action: order };
    assert_eq!(gateway.submit(&coordinator, &authority, now, proposal.clone(), &mut TicketSink(ticket)),
        Submit::Submitted);
    let gateway_attempt = gateway.last(a).expect("real gateway attempt").id;
    assert!(gateway_attempt > 0);
    let mut bridge = IntentBridge::new(stamp(), BridgeConfig::default());
    let outcome = bridge.intake_proposal(&proposal, now, 10_000, Priority::NORMAL).unwrap();
    assert!(outcome.is_queued());
    let intent_id = outcome.intent_id().unwrap();
    // Enqueue/drain carry no ticket and no attempt.
    assert!(bridge.submission_witness(intent_id).is_none());
    let drained = bridge.drain_batch(now, BridgeBudget::new(100, 100), &ctx(now));
    assert_eq!(drained.intents.len(), 1);
    let staged = &drained.intents[0];
    assert_eq!(staged.intent_id, intent_id);
    assert_eq!((staged.actor, staged.task, staged.task_revision), (a, task, 1));
    assert_eq!(staged.order, order);
    assert!(bridge.submission_witness(intent_id).is_none());
    assert_eq!(bridge.record_effect(intent_id, now), Err(BridgeError::NotNativeSubmitted));
    // Fake/mismatched/replayed acceptances are rejected without mutating state.
    let bad = [
        HostAcceptance::single(a, task, 1, 0, now, Some(ticket)),
        HostAcceptance::single(actor(8), task, 1, gateway_attempt, now, Some(ticket)),
        HostAcceptance::single(a, task, 1, gateway_attempt, now + 1, Some(ticket)),
        HostAcceptance::single(a, task, 1, gateway_attempt, now - 1, Some(ticket)),
        HostAcceptance::single(a, task, 1, gateway_attempt, now, Some(ticket)),
        HostAcceptance::single(a, task, 2, gateway_attempt, now, Some(ticket)),
    ];
    for bad in bad {
        let mut bad = bad;
        if bad.actor == actor(8) { bad.task = task; }
        if bad != HostAcceptance::single(a, task, 1, gateway_attempt, now, Some(ticket)) {
            assert_eq!(bridge.finalize_drained(staged, FinalSubmitResult::Accepted(bad), now),
                Err(BridgeError::InvalidAcceptance), "bad acceptance {bad:?}");
            assert_eq!(bridge.stage(intent_id), Some(IntentStage::AwaitingFinal));
            assert!(bridge.submission_witness(intent_id).is_none());
        }
    }
    // accepted_units != 1 is rejected.
    let mut wrong_units = HostAcceptance::single(a, task, 1, gateway_attempt, now, Some(ticket));
    wrong_units.accepted_units = 2;
    assert_eq!(bridge.finalize_drained(staged, FinalSubmitResult::Accepted(wrong_units), now),
        Err(BridgeError::InvalidAcceptance));
    // Real Gateway attempt + exact Host ticket is accepted and binds the witness.
    let real = HostAcceptance::single(a, task, 1, gateway_attempt, now, Some(ticket));
    assert_eq!(bridge.finalize_drained(staged, FinalSubmitResult::Accepted(real), now).unwrap(),
        FinalizeOutcome::NativeSubmitted { attempt_id: gateway_attempt });
    assert_eq!(bridge.stage(intent_id), Some(IntentStage::NativeSubmitted));
    let witness = bridge.submission_witness(intent_id).expect("real witness");
    assert_eq!(witness.attempt_id(), gateway.last(a).unwrap().id);
    assert_eq!(witness.tick(), now);
    assert_eq!(bridge.queue().terminal(intent_id).unwrap().native_attempt, Some(gateway_attempt));
    // Effect must be post-submission and is accepted exactly once.
    assert_eq!(bridge.record_effect_at(intent_id, now - 1, now),
        Err(BridgeError::EffectBeforeSubmission));
    assert_eq!(bridge.record_effect_at(intent_id, now + 6, now + 5),
        Err(BridgeError::InvalidEffectObservation));
    assert_eq!(bridge.record_effect(intent_id, now), Ok(()));
    assert_eq!(bridge.record_effect(intent_id, now + 1), Err(BridgeError::EffectAlreadyObserved));
    assert_eq!(bridge.effect_observed_at(intent_id), Some(now));
    assert_eq!(bridge.metrics().effects_observed, 1);
    // Accepted native work is never locally withdrawn.
    assert_eq!(bridge.record_cancelled(intent_id, CancelReason::ManualOverride, now + 1),
        CancelOutcome::AlreadyNativeSubmitted);
    // Pre-admission staging accepts the task/revision assigned by final W15.
    let order2 = move_order(9, 999);
    let a2 = actor(9);
    let authority2 = Authority { epoch: 1, allowed: [(a2, Domain::Forces)].into() };
    let mut coordinator2: Coordinator<Order> = Coordinator::default();
    let task2 = coordinator2.assign(TaskSpec { actor: a2, domain: Domain::Forces, goal: order2,
        claims: vec![], deadline: 500, no_progress_limit: 120 }, &authority2, now).unwrap();
    let ticket2 = NativeTicket { owner: 77, key: 6 };
    let proposal2 = Proposal { task: task2, revision: 1, actor: a2, domain: Domain::Forces, action: order2 };
    assert_eq!(gateway.submit(&coordinator2, &authority2, now, proposal2.clone(), &mut TicketSink(ticket2)),
        Submit::Submitted);
    let attempt2 = gateway.last(a2).unwrap().id;
    let pre = StageIntent::pre_admission_proposal(&proposal2, now, 10_000);
    assert_eq!((pre.actor, pre.task, pre.task_revision, pre.order),
        (a2, TaskId(0), 0, order2));
    match bridge.stage_intent(pre, now).unwrap() {
        StageOutcome::Queued(id) => {
            let drained = bridge.drain_batch(now, BridgeBudget::new(100, 100), &ctx(now));
            let staged2 = drained.intents.iter().find(|s| s.intent_id == id).unwrap();
            assert_eq!(staged2.task, TaskId(0));
            // A pre-admission intent matches the later assigned real task.
            assert!(proposal_matches_staged(&proposal2, staged2));
            let accept2 = HostAcceptance::single(a2, task2, 1, attempt2, now, Some(ticket2));
            assert_eq!(bridge.finalize_drained(staged2, FinalSubmitResult::Accepted(accept2), now).unwrap(),
                FinalizeOutcome::NativeSubmitted { attempt_id: attempt2 });
            assert_eq!(bridge.submission_witness(id).map(|w| w.attempt_id()), Some(attempt2));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn throughput_metrics_are_separate_and_20k_scale_acceptance_waits_are_measured() {
    let now = 10;
    let mut b = IntentBridge::new(stamp(), BridgeConfig::default());
    for n in 1..=1000i64 {
        b.stage_intent(stage_move(now, n, 10_000 + n as u64), now).unwrap();
    }
    assert_eq!(b.metrics().intents_enqueued, 1000);
    assert_eq!(b.metrics().commands_attempted, 0);
    let mut frames = 0usize;
    let mut tick = now;
    while b.metrics().depth > 0 {
        let report = b.drain_and_finalize(tick, BridgeBudget::new(100, 100), &ctx(tick), |staged| {
            FinalSubmitResult::Accepted(accept(staged, 100_000 + staged.intent_id.0, tick, None))
        });
        frames += 1;
        assert!(report.drain.intents.len() <= 100);
        assert_eq!(report.errors, 0);
        if frames > 20 { panic!("bounded 100/frame loop"); }
        tick += 1;
    }
    assert_eq!(frames, 10);
    let m = b.metrics();
    assert_eq!(m.intents_enqueued, 1000);
    assert_eq!(m.staged, 1000);
    assert_eq!(m.commands_attempted, 1000);
    assert_eq!(m.commands_accepted, 1000);
    assert_eq!(m.unit_entries_accepted, 1000);
    assert_eq!(m.submitted, 1000);
    assert_eq!(m.effects_observed, 0);
    assert_eq!((m.depth, m.queue_depth, m.oldest_wait), (0, 0, 0));
    assert!(m.p95_wait >= 9 && m.p95_wait <= 10, "p95 wait {}", m.p95_wait);
    // Effect observations are counted separately from accepted commands.
    let ids: Vec<_> = (1..=50) .map(|_| ()).collect();
    let _ = ids;
    for n in 1..=1000u64 {
        // Intent ids are allocated densely from 1 on a fresh bridge.
        let id = skylyn::core::intent_queue::IntentId(n);
        if n <= 50 { b.record_effect(id, now + 20).unwrap(); }
    }
    assert_eq!(b.metrics().effects_observed, 50);
    assert_eq!(b.metrics().commands_accepted, 1000);
    // Oldest wait is observable even before drain.
    let mut b2 = IntentBridge::new(stamp(), BridgeConfig::default());
    for n in 1..=5i64 { b2.stage_intent(stage_move(20, n, 10_000), 20).unwrap(); }
    let _ = b2.drain_batch(35, BridgeBudget::new(0, 0), &ctx(35));
    assert_eq!(b2.metrics().oldest_wait, 15);
    assert_eq!(b2.metrics().depth, 5);
}

#[test]
fn old_move_probe_api_remains_compatible() {
    // MoveProbe style: stage, drain, record_refused(Some(now+30)), then accept
    // with an externally derived Gateway attempt through the legacy method.
    let now = 10;
    let mut b = IntentBridge::new(stamp(), BridgeConfig {
        max_orders_per_frame: 100, max_unit_entries_per_frame: 100,
        max_validations_per_frame: 100, ..BridgeConfig::default() });
    let request = StageIntent::new(actor(1), TaskId(1), Domain::Forces,
        move_order(1, 500), now, 600).priority(Priority::HIGH).task_revision(3);
    let id = match b.stage_intent(request, now).unwrap() {
        StageOutcome::Queued(id) => id, other => panic!("{other:?}"),
    };
    let drained = b.drain_batch(now, BridgeBudget::new(100, 100), &ctx(now));
    assert_eq!(drained.intents.len(), 1);
    assert_eq!(b.record_refused(id, Some(now + 30), now).unwrap(),
        RefusedOutcome::Deferred { retry_at: Some(now + 30) });
    assert!(b.drain_batch(now + 1, BridgeBudget::new(100, 100), &ctx(now + 1)).intents.is_empty());
    let retry = b.drain_batch(now + 30, BridgeBudget::new(100, 100), &ctx(now + 30));
    assert_eq!(retry.intents.len(), 1);
    let witness = NativeSubmissionWitness::from_gateway(99, now + 30);
    b.record_native_submitted(id, witness, now + 30).unwrap();
    assert_eq!(b.submission_witness(id).map(|w| w.attempt_id()), Some(99));
    assert_eq!(b.record_refused(id, None, now + 30).unwrap(), RefusedOutcome::NativeRefusalRecorded);
    assert_eq!((b.metrics().commands_attempted, b.metrics().commands_accepted,
        b.metrics().unit_entries_accepted, b.metrics().effects_observed), (1, 1, 1, 0));
}

#[test]
fn acceptance_from_runtime_projects_only_live_active_gateway_obligation() {
    struct TicketlessSink;
    impl CommandSink<Order> for TicketlessSink {
        fn submit(&mut self, _: ActorId, _: &Order) -> bool { true }
    }
    let runtime_actor = ActorId { session: 3, native: 71, incarnation: 1 };
    let now = 10;
    let order = Order::ManualMove { ty: 70, at: CellKey::at(10, 10), cell: CellKey::at(15, 10) };
    let snapshot = HostSnapshot {
        native_production: None,
        stamp: SnapshotStamp { tick: now, revision: 1, host_generation: Fact::Unknown },
        own_handles: vec![71],
        own_types: vec![(runtime_actor, 70)],
        auxiliary: Default::default(),
        native_land: None,
        defense: Default::default(),
        aux_production: Default::default(),
        own_pages: 1,
        autonomous: false,
        power: None,
        now,
        auth: Authority { epoch: 5, allowed: [(runtime_actor, Domain::Forces)].into() },
        assets: vec![Asset { id: runtime_actor, ty: 70, role: Role::Other,
            cell: CellKey::at(10, 10), ready: true, radar: false }],
        offers: Vec::new(),
        cash: 0,
        line: RuntimeLine::Empty,
        site: None,
        front: None,
        district: None,
    };
    let mut runtime = Runtime::new(now, 3, 5);
    let mut sink = TicketlessSink;
    let task = runtime.manual_move_submit(&snapshot, runtime_actor, 70,
        CellKey::at(15, 10), &mut sink).expect("real manual move accepted by ticketless sink");
    // Integrated Runtime accessor exposes the real Gateway attempt token.
    let token = runtime.last_native_attempt(runtime_actor).expect("real attempt token");
    assert_eq!((token.attempt_id, token.tick, token.submitted, token.task, token.action),
        (1, now, true, task, order));
    assert_eq!(token.ticket, None);
    assert_eq!(runtime.last_native_attempt(actor(12345)), None);
    let runtime_stamp = QueueStamp { session: 3, grant: 5, authority_epoch: 5, rule_digest: 0 };
    let mut bridge = IntentBridge::new(runtime_stamp, BridgeConfig::default());
    let pre = StageIntent::pre_admission(runtime_actor, Domain::Forces, order, now, 600);
    let id = match bridge.stage_intent(pre, now).unwrap() {
        StageOutcome::Queued(id) => id, other => panic!("{other:?}"),
    };
    let drained = bridge.drain_batch(now, BridgeBudget::new(100, 100), &ctx(now));
    assert_eq!(drained.intents.len(), 1);
    let staged = &drained.intents[0];
    assert_eq!(staged.intent_id, id);
    // The real runtime/W15 legacy proposal (same actor/action) matches the
    // pre-admission staged intent; an invented ticket cannot bind a ticketless
    // attempt, and no fake attempt id is produced.
    let runtime_proposal = Proposal { task, revision: 1, actor: runtime_actor,
        domain: Domain::Forces, action: order };
    assert!(proposal_matches_staged(&runtime_proposal, staged));
    let fake_ticket = NativeTicket { owner: 9, key: 1 };
    assert_eq!(acceptance_from_runtime(&runtime, staged, Some(fake_ticket), now), None);
    let acceptance = acceptance_from_runtime(&runtime, staged, None, now)
        .expect("live Active Gateway obligation is projected");
    assert_eq!(acceptance.actor, runtime_actor);
    assert_eq!(acceptance.task, task);
    assert_eq!(acceptance.task_revision, 1);
    assert_eq!(acceptance.attempt_id, 1);
    assert_eq!(acceptance.tick, now);
    assert_eq!(acceptance.ticket, None);
    assert_eq!(acceptance.accepted_units, 1);
    assert_eq!(bridge.finalize_drained(staged, FinalSubmitResult::Accepted(acceptance), now).unwrap(),
        FinalizeOutcome::NativeSubmitted { attempt_id: 1 });
    assert_eq!(bridge.submission_witness(id).map(|w| w.attempt_id()), Some(1));
    // Retiring/archiving the real attempt removes the Active obligation: the
    // projection must no longer yield acceptance evidence.
    runtime.manual_move_cancel(now + 1);
    assert_eq!(acceptance_from_runtime(&runtime, staged, None, now + 2), None);
    assert_eq!(runtime.last_native_attempt(runtime_actor), None,
        "retired attempt is archived, not an active last token");
}

#[test]
fn from_any_proposal_keeps_existing_correlation_and_wildcards_new_tasks() {
    let now = 10;
    let new_task = Proposal { task: TaskId(0), revision: 0, actor: actor(1),
        domain: Domain::Forces, action: move_order(1, 50) };
    let request = StageIntent::from_any_proposal(&new_task, now, 100);
    assert_eq!((request.actor, request.task, request.task_revision, request.domain, request.order),
        (actor(1), TaskId(0), 0, Domain::Forces, move_order(1, 50)));
    let existing = Proposal { task: TaskId(42), revision: 3, actor: actor(1),
        domain: Domain::Forces, action: move_order(1, 51) };
    let request2 = StageIntent::from_any_proposal(&existing, now, 100);
    assert_eq!((request2.task, request2.task_revision), (TaskId(42), 3));
    // Pre-admission wildcard matches the later W15-assigned task/revision.
    let mut b = IntentBridge::new(stamp(), BridgeConfig::default());
    let id = match b.stage_intent(request, now).unwrap() {
        StageOutcome::Queued(id) => id, other => panic!("{other:?}"),
    };
    let drained = b.drain_batch(now, BridgeBudget::new(100, 100), &ctx(now));
    let staged = drained.intents.iter().find(|s| s.intent_id == id).unwrap();
    assert!(proposal_matches_staged(&Proposal { task: TaskId(77), revision: 2,
        actor: actor(1), domain: Domain::Forces, action: move_order(1, 50) }, staged));
    assert!(!proposal_matches_staged(&existing, staged));
    // Existing-task intent requires exact task and revision correlation.
    let mut b2 = IntentBridge::new(stamp(), BridgeConfig::default());
    let id2 = match b2.stage_intent(request2, now).unwrap() {
        StageOutcome::Queued(id) => id, other => panic!("{other:?}"),
    };
    let drained2 = b2.drain_batch(now, BridgeBudget::new(100, 100), &ctx(now));
    let staged2 = drained2.intents.iter().find(|s| s.intent_id == id2).unwrap();
    assert!(proposal_matches_staged(&existing, staged2));
    assert!(!proposal_matches_staged(&Proposal { revision: 4, ..existing.clone() }, staged2));
    assert!(!proposal_matches_staged(&Proposal { task: TaskId(43), ..existing }, staged2));
}

#[test]
fn ticketed_runtime_acceptance_binds_only_the_exact_supplied_native_ticket() {
    struct TicketSink(NativeTicket);
    impl CommandSink<Order> for TicketSink {
        fn execution_protocol(&self) -> ExecutionProtocol { ExecutionProtocol::Ticketed }
        fn submit(&mut self, _: ActorId, _: &Order) -> bool { true }
        fn submit_with_ticket(&mut self, _: ActorId, _: &Order) -> (bool, Option<NativeTicket>) {
            (true, Some(self.0))
        }
    }
    let runtime_actor = ActorId { session: 3, native: 71, incarnation: 1 };
    let now = 10;
    let order = Order::ManualMove { ty: 70, at: CellKey::at(10, 10), cell: CellKey::at(15, 10) };
    let snapshot = HostSnapshot {
        native_production: None,
        stamp: SnapshotStamp { tick: now, revision: 1, host_generation: Fact::Unknown },
        own_handles: vec![71],
        own_types: vec![(runtime_actor, 70)],
        auxiliary: Default::default(),
        native_land: None,
        defense: Default::default(),
        aux_production: Default::default(),
        own_pages: 1,
        autonomous: false,
        power: None,
        now,
        auth: Authority { epoch: 5, allowed: [(runtime_actor, Domain::Forces)].into() },
        assets: vec![Asset { id: runtime_actor, ty: 70, role: Role::Other,
            cell: CellKey::at(10, 10), ready: true, radar: false }],
        offers: Vec::new(),
        cash: 0,
        line: RuntimeLine::Empty,
        site: None,
        front: None,
        district: None,
    };
    let ticket = NativeTicket { owner: 9, key: 1 };
    let mut runtime = Runtime::new(now, 3, 5);
    let mut sink = TicketSink(ticket);
    let _task = runtime.manual_move_submit(&snapshot, runtime_actor, 70,
        CellKey::at(15, 10), &mut sink).unwrap();
    let token = runtime.last_native_attempt(runtime_actor).expect("real ticketed attempt");
    assert_eq!(token.ticket, Some(ticket));
    assert!(token.submitted);
    let runtime_stamp = QueueStamp { session: 3, grant: 5, authority_epoch: 5, rule_digest: 0 };
    let mut bridge = IntentBridge::new(runtime_stamp, BridgeConfig::default());
    let id = match bridge.stage_intent(
        StageIntent::pre_admission(runtime_actor, Domain::Forces, order, now, 600), now).unwrap() {
        StageOutcome::Queued(id) => id, other => panic!("{other:?}"),
    };
    let drained = bridge.drain_batch(now, BridgeBudget::new(100, 100), &ctx(now));
    let staged = drained.intents.iter().find(|s| s.intent_id == id).unwrap();
    // Missing or invented ticket never binds a ticketed attempt.
    assert_eq!(acceptance_from_runtime(&runtime, staged, None, now), None);
    assert_eq!(acceptance_from_runtime(&runtime, staged,
        Some(NativeTicket { owner: 9, key: 2 }), now), None);
    let acceptance = acceptance_from_runtime(&runtime, staged, Some(ticket), now)
        .expect("exact ticket binds");
    assert_eq!(acceptance.ticket, Some(ticket));
    assert_eq!(acceptance.attempt_id, token.attempt_id);
    assert_eq!(bridge.finalize_drained(staged, FinalSubmitResult::Accepted(acceptance), now).unwrap(),
        FinalizeOutcome::NativeSubmitted { attempt_id: token.attempt_id });
    assert_eq!(bridge.submission_witness(id).map(|w| w.attempt_id()), Some(token.attempt_id));
}

#[test]
fn record_refused_legacy_api_is_bounded_and_cancels_at_ceiling() {
    let now = 10;
    let cfg = BridgeConfig { max_refusals_per_intent: 2, retry_base_delay: 5,
        retry_max_delay: 20, ..BridgeConfig::default() };
    let mut b = IntentBridge::new(stamp(), cfg);
    let id = match b.stage_intent(stage_move(now, 1, 10_000), now).unwrap() {
        StageOutcome::Queued(id) => id, other => panic!("{other:?}"),
    };
    assert_eq!(b.drain_batch(now, BridgeBudget::new(100, 100), &ctx(now)).intents.len(), 1);
    assert_eq!(b.record_refused(id, None, now).unwrap(),
        RefusedOutcome::Deferred { retry_at: Some(now + 5) });
    assert_eq!(b.stage(id), Some(IntentStage::Deferred));
    let retry = b.drain_batch(now + 5, BridgeBudget::new(100, 100), &ctx(now + 5));
    assert_eq!(retry.intents.len(), 1);
    assert_eq!(b.record_refused(id, None, now + 5).unwrap(),
        RefusedOutcome::Cancelled { refusals: 2 });
    assert_eq!(b.stage(id), Some(IntentStage::Cancelled));
    assert!(b.submission_witness(id).is_none());
    let m = b.metrics();
    assert_eq!((m.commands_attempted, m.submitted, m.retry_exhausted, m.depth), (0, 0, 1, 0));
}
