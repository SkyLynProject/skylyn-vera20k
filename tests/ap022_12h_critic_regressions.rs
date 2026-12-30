//! 12H critic regressions (source-only / NOT_RUN).
//! Covers critic F5 arbiter Gate commit/withdraw and critic F7 RuleGate
//! issued_at/generation plus Runtime observe_rule_status supported/incomplete
//! fail-closed behavior. Does not duplicate Lead's runtime_12h_w15 tests.
//!
//! F9 note: SuspendedProduction::detached_obligation_loss is a private field
//! and no public constructor/setter/accessor exists on SuspendedProduction to
//! drive a deterministic open-obligation bounded eviction from an integration
//! test. Runtime::detached_obligation_loss() is public, but the eviction input
//! cannot be arranged through the public API without a production accessor,
//! so F9 is intentionally skipped and recorded in the batch4 report.

use skylyn::core::{ActorId, RuleGate, RuleGatePhase, RuleVersion};
use skylyn::ra2::runtime::Runtime;
use skylyn::ra2::runtime::arbiter::{
    self, DropReason, FairnessBook, Gate, GateResult, ResourceKey,
};

fn actor(n: i64) -> ActorId {
    ActorId { session: 1, native: n, incarnation: 1 }
}

// Critic F5: a committed Gate decision must not be superseded later in the
// same frame (same-actor stronger or cross-actor Shared/Actor claim); a
// failed Host submit withdraws it and frees the resource for retry.
#[test]
fn critic_f5_arbiter_gate_commit_blocks_same_frame_supersede_and_withdraw_releases() {
    let fairness = FairnessBook::default();

    // Same actor: a committed ordinary ask cannot be superseded by a stronger
    // special ask later in the same frame.
    let mut gate: Gate<&'static str> = Gate::new(10);
    let GateResult::Accepted { id: first, .. } = gate.admit(
        actor(1),
        arbiter::RANK_ORDINARY,
        "march",
        "march",
        vec![],
        &fairness,
    ) else {
        panic!("first ask accepted");
    };
    assert!(gate.commit(first));
    assert!(gate.is_committed(first));
    assert!(!gate.commit(999));
    let GateResult::Denied { winner, existing_rank, .. } = gate.admit(
        actor(1),
        arbiter::RANK_SPECIAL,
        "mobility",
        "mobility",
        vec![],
        &fairness,
    ) else {
        panic!("committed same-actor stronger ask must be denied");
    };
    assert_eq!(winner, first);
    assert_eq!(existing_rank, arbiter::RANK_ORDINARY);
    assert_eq!(gate.decisions().len(), 1);
    assert_eq!(gate.decisions()[0].order, "march");

    // Cross-actor shared claim: committed holder is protected against a
    // stronger later ask; the drop reason remains ResourceHeld(shared key).
    let shared = ResourceKey::Shared("combat.post:1".into());
    let mut shared_gate: Gate<&'static str> = Gate::new(11);
    let GateResult::Accepted { id: holder, .. } = shared_gate.admit(
        actor(1),
        arbiter::RANK_ORDINARY,
        "a",
        "a",
        vec![shared.clone()],
        &fairness,
    ) else {
        panic!("shared holder accepted");
    };
    assert!(shared_gate.commit(holder));
    let GateResult::Denied { winner, .. } = shared_gate.admit(
        actor(2),
        arbiter::RANK_SPECIAL,
        "b",
        "b",
        vec![shared.clone()],
        &fairness,
    ) else {
        panic!("committed shared claim must deny stronger cross-actor ask");
    };
    assert_eq!(winner, holder);
    assert_eq!(shared_gate.decisions().len(), 1);
    assert!(matches!(
        shared_gate.dropped().last().map(|d| &d.reason),
        Some(DropReason::ResourceHeld { key: ResourceKey::Shared(k), .. })
            if k.as_str() == "combat.post:1"
    ));

    // Cross-actor Actor claim: committed claimer blocks the claimed actor's
    // stronger ask later in the same frame.
    let target = actor(3);
    let mut actor_gate: Gate<&'static str> = Gate::new(12);
    let GateResult::Accepted { id: claimer, .. } = actor_gate.admit(
        actor(1),
        arbiter::RANK_ORDINARY,
        "claim",
        "claim",
        vec![ResourceKey::Actor(target)],
        &fairness,
    ) else {
        panic!("actor claim accepted");
    };
    assert!(actor_gate.commit(claimer));
    let GateResult::Denied { winner, .. } = actor_gate.admit(
        target,
        arbiter::RANK_SPECIAL,
        "target",
        "target",
        vec![],
        &fairness,
    ) else {
        panic!("committed Actor claim must deny claimed target");
    };
    assert_eq!(winner, claimer);
    assert_eq!(actor_gate.decisions().len(), 1);

    // Withdraw releases the committed decision and the Actor claim so the
    // target can retry in the same frame.
    assert!(actor_gate.withdraw(claimer));
    assert!(!actor_gate.withdraw(claimer));
    assert!(!actor_gate.is_committed(claimer));
    assert!(actor_gate.decisions().is_empty());
    let GateResult::Accepted { .. } = actor_gate.admit(
        target,
        arbiter::RANK_SPECIAL,
        "retry",
        "retry",
        vec![],
        &fairness,
    ) else {
        panic!("withdraw must free the Actor claim");
    };
    assert_eq!(actor_gate.decisions().len(), 1);
}

// Critic F7 (pure RuleGate): issued_at is stable while the same complete
// generation remains current; an incomplete update blocks publication without
// moving issued_at, and a new complete generation advances issued_at and
// invalidates old stamps.
#[test]
fn critic_f7_rule_gate_issued_at_stable_across_generation_and_new_generation_invalidates() {
    let mut gate = RuleGate::new();
    assert_eq!(gate.phase(), RuleGatePhase::Unknown);
    assert!(!gate.publish_allowed());
    assert_eq!(gate.issued_at(), 0);

    let first = gate.observe(10, Some(0xaaaa), true);
    assert!(first.published && !first.invalidated);
    let v1 = RuleVersion { generation: 1, digest: 0xaaaa };
    assert_eq!(first.version, Some(v1));
    assert_eq!(gate.issued_at(), 10);
    assert!(gate.publish_allowed());
    let stamp1 = gate.stamp(10).expect("ready stamp");
    assert!(gate.validate(stamp1));

    // Same complete identity keeps the same generation, issued_at and stamp.
    let stable = gate.observe(20, Some(0xaaaa), true);
    assert!(stable.published && !stable.invalidated);
    assert_eq!(stable.version, Some(v1));
    assert_eq!(gate.issued_at(), 10);
    assert!(gate.validate(stamp1));

    // Incomplete observation invalidates publication immediately but does not
    // change the current generation/issued_at until a complete read arrives.
    let updating = gate.observe(30, Some(0xbbbb), false);
    assert!(!updating.published && updating.invalidated);
    assert_eq!(updating.state, RuleGatePhase::Updating);
    assert_eq!(gate.phase(), RuleGatePhase::Updating);
    assert_eq!(gate.current(), Some(v1));
    assert_eq!(gate.issued_at(), 10);
    assert!(!gate.validate(stamp1));
    assert!(gate.stamp(30).is_none());

    // New complete generation advances issued_at to the publication tick and
    // permanently rejects the prior stamp.
    let next = gate.observe(40, Some(0xbbbb), true);
    assert!(next.published && next.invalidated);
    let v2 = RuleVersion { generation: 2, digest: 0xbbbb };
    assert_eq!(next.version, Some(v2));
    assert_eq!(gate.issued_at(), 40);
    assert!(!gate.validate(stamp1));
    let stamp2 = gate.stamp(40).expect("new generation stamp");
    assert!(gate.validate(stamp2));
}

// Critic F7 (Runtime): observe_rule_status(supported=true) on an initial
// incomplete/unreadable rule read must mark rules seen and fail closed; a
// legacy host (supported=false, no digest) keeps legacy unseen behavior.
#[test]
fn critic_f7_observe_rule_status_initial_incomplete_supported_fails_closed() {
    let mut supported = Runtime::new(1, 1, 1);
    let update = supported.observe_rule_status(1, None, false, true);
    assert!(supported.rule_version_seen());
    assert!(!update.published);
    assert!(!supported.rule_publish_allowed());
    assert!(supported.rule_stamp(1).is_none());

    let mut legacy = Runtime::new(1, 1, 1);
    let update = legacy.observe_rule_status(1, None, false, false);
    assert!(!legacy.rule_version_seen());
    assert!(!update.published);
    assert!(!legacy.rule_publish_allowed());

    // A later complete supported read becomes Ready and issues a valid stamp.
    let ready = supported.observe_rule_status(2, Some(0xcccc), true, true);
    assert!(ready.published);
    assert!(supported.rule_publish_allowed());
    let stamp = supported.rule_stamp(2).expect("ready stamp");
    assert!(supported.rule_stamp_valid(stamp));
}
