//! Runtime W15 integration (DR-12H-06).
//!
//! Runtime-owned main-pass work (production Queue/Place/Deploy and crate
//! assist) plus generic domain asks collected through the DomainIntent API are
//! resolved in ONE W15 frame before any host effect. Collect never creates an
//! L2 Task/lease/reservation, local pending/Job state or Host command; only
//! W15 winners reserve/replace/commit L2 tasks and submit through the real
//! Gateway/Host commit backend at the end of the frame. Safety asks collected
//! with DomainCollectOptions::safety are prepended by safety_review(SafetyPlan)
//! as exact disengaging replacements. Other runtime passes still call the
//! single Runtime::submit_order entry until their owner migrates them; that
//! entry is itself a complete W15 frame. The legacy online arbiter::Gate is no
//! longer used by production code.

use super::{
    front, maintenance, production, recovery, Asset, HostSnapshot, Job, Order, Report, Runtime,
};
use super::arbiter;
use super::w15::{
    self, Ask, CohortMember, CommitBackend, CommitOutcome, CommitOutcomeCode, EffectReceipt,
    FailureMode, PassPhase, PassSpec, PermissionFacts, PermissionSpec,
    PrecommitVerdict, ReviewPush, RollbackOutcome, SafetyClass, SafetyPlan, W15Engine,
};
use crate::core::*;
use std::collections::{BTreeMap, BTreeSet};

/// Compile-time migration switch for the domain compatibility path.
/// `true` preserves the existing single-ask complete W15 frame while domain
/// owners migrate their passes to collect. Once every production domain pass
/// uses collect, set this to `false` to close domain compat (Runtime::
/// submit_order returns Denied with no effect). The non-autonomous manual
/// Runtime path uses the explicitly named w15_submit_legacy_manual_order and
/// is not gated by this switch.
pub(super) const W15_DOMAIN_COMPAT_ENABLED: bool = false;

#[derive(Clone, Copy)]
pub(super) struct PendingJob {
    pub prior: usize,
    pub cost: i64,
    pub paid: bool,
    pub source: Asset,
    pub command: Order,
    pub sent: Tick,
}

impl PendingJob {
    fn materialize(self, id: TaskId, revision: u64) -> Job {
        Job {
            id,
            revision,
            prior: self.prior,
            cost: self.cost,
            paid: self.paid,
            source: self.source,
            command: self.command,
            sent: self.sent,
        }
    }
}

/// Opaque frame-scoped token returned by the generic domain collect API. It
/// stays stable even when a safety reviewer prepends a replacement decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct W15CollectToken(pub u64);

/// Post-commit outcome reported to a domain owner. The same outcome is also
/// queryable through Runtime::w15_domain_outcome(token).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DomainCommitOutcome {
    Submitted {
        task: TaskId,
        revision: u64,
        ticket: Option<NativeTicket>,
    },
    Deferred,
    Denied { reason: String },
    Failed { reason: String },
    Rejected,
    Dropped { reason: String },
}

/// Domain-owned callback invoked exactly once after the unified W15 commit
/// (or on frame abort). Implementations update their own deferred state here;
/// collect must not mutate pending/active/cooldown/task owners.
pub(super) trait DomainIntent {
    /// Post-commit/per-member callback (default no-op so a batch owner may
    /// implement only on_domain_batch_outcome).
    fn on_domain_outcome(
        &mut self,
        runtime: &mut Runtime,
        f: &HostSnapshot,
        outcome: &DomainCommitOutcome,
    ) {
        let _ = (runtime, f, outcome);
    }

    /// Optional batch hook: invoked once on the primary TaskSpec's intent
    /// (entry 0) with every member outcome in TaskSpec order, before the
    /// per-member callbacks. Use this when owner state needs the primary and
    /// member TaskIds together (e.g. ChronoState.member_tasks, group peer).
    fn on_domain_batch_outcome(
        &mut self,
        runtime: &mut Runtime,
        f: &HostSnapshot,
        outcomes: &[DomainCommitOutcome],
    ) {
        let _ = (runtime, f, outcomes);
    }
}

#[derive(Clone, Default)]
pub(super) struct DomainCollectOptions {
    /// Mark as native safety candidate: commit_main passes it through
    /// safety_review(SafetyPlan) as a disengaging urgent prepend.
    pub safety: bool,
    pub protected: bool,
    pub expires: Option<Tick>,
    pub dependencies: Vec<u64>,
    pub cohort: Option<CohortMember>,
    /// Additional cross-actor/shared W15 arbitration claims that are not part
    /// of the Coordinator TaskSpec (whose Actor claims may only name the task's
    /// own actor). E.g. tactical batches and board carriers that lock other
    /// actors for the frame.
    pub extra_claims: Vec<arbiter::ResourceKey>,
    /// Provisional budget to count in committed()/committed_for() while this
    /// ask is pending, so earlier/later same-frame passes cannot double-spend
    /// before the unified commit callback updates owner state. Cleared with
    /// the batch; does not mutate production/service ledgers at collect.
    pub provisional_budget: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DomainCollectResult {
    Collected(W15CollectToken),
    Deferred,
    Rejected,
}

#[derive(Clone)]
pub(super) enum MainKind {
    NewJob { template: PendingJob },
    PlaceJob { job: Job, fallback: Job },
    Crate { action: CrateAction },
    Domain,
}

#[derive(Clone)]
pub(super) struct MainPending {
    pub kind: MainKind,
    pub binding: TaskBinding,
    pub permission: PermissionSpec,
    /// Permissions for additional actors in a multi-TaskSpec batch; finalize
    /// validates each member and rejects the whole primary decision closed.
    pub member_permissions: Vec<(ActorId, PermissionSpec)>,
    pub reservation: Option<ReservationId>,
    pub pass: PassSpec,
    pub cohort: Option<CohortMember>,
    pub dependencies: Vec<u64>,
    pub safety: bool,
    pub provisional_budget: i64,
    pub extra_claims: Vec<arbiter::ResourceKey>,
    pub token: Option<W15CollectToken>,
}

#[derive(Clone)]
pub(super) struct TaskBinding {
    pub mode: BindingMode,
    pub actor: ActorId,
    pub domain: Domain,
    pub action: Order,
    /// Old tasks retired by this task's admission; restored if the Host does
    /// not accept the promoted task.
    pub replace: Vec<TaskId>,
    /// Primary new-task specification; reserve+commit happens only at commit
    /// time. For a batch this is tasks[0] and `batch` holds the remaining
    /// member specs admitted atomically with it.
    pub spec: Option<TaskSpec<Order>>,
    pub batch: Vec<TaskSpec<Order>>,
}

#[derive(Clone, Copy)]
pub(super) enum BindingMode {
    Existing { task: TaskId, revision: u64 },
    NewTask,
}

pub(super) struct MainBatch {
    pending: BTreeMap<u64, MainPending>,
    /// Per collected ask: callbacks aligned with its TaskSpecs (primary first,
    /// then batch members). Empty for Runtime-owned main wrappers.
    intents: BTreeMap<W15CollectToken, Vec<Option<Box<dyn DomainIntent>>>>,
    last_outcomes: BTreeMap<W15CollectToken, DomainCommitOutcome>,
    last_batch_outcomes: BTreeMap<W15CollectToken, Vec<DomainCommitOutcome>>,
    safety_veto: Vec<ActorId>,
}
impl MainBatch {
    /// True while this frame has collected asks awaiting the unified commit.
    pub(super) fn has_pending(&self) -> bool { !self.pending.is_empty() }
}

impl Default for MainBatch {
    fn default() -> Self {
        Self {
            pending: BTreeMap::new(),
            intents: BTreeMap::new(),
            last_outcomes: BTreeMap::new(),
            last_batch_outcomes: BTreeMap::new(),
            safety_veto: Vec::new(),
        }
    }
}

impl MainBatch {
    pub(super) fn is_empty(&self) -> bool { self.pending.is_empty() }
}

fn w15_safety_class(order: &Order) -> SafetyClass {
    match order {
        Order::EvadeGround { .. } => SafetyClass::EvadeGround,
        Order::FallBack { .. } => SafetyClass::SafetyFallback,
        Order::WithdrawalMove { .. } | Order::WithdrawalStop { .. }
        | Order::Bunker { exit: true, .. } => SafetyClass::Withdrawal,
        Order::ProtectedStrike { .. } => SafetyClass::ProtectedStrike,
        Order::Specialist { .. } => SafetyClass::Specialist,
        Order::Asset { a: maintenance::AssetOrder::RepairBuilding(q) } =>
            SafetyClass::RepairBuilding(q.building.id),
        _ => SafetyClass::Ordinary,
    }
}

fn w15_claims_from_resources(claims: &[Resource], actor: ActorId) -> Vec<arbiter::ResourceKey> {
    claims.iter().filter_map(|r| match r {
        Resource::Shared(key) => Some(arbiter::ResourceKey::Shared(key.clone())),
        Resource::Actor(other) if *other != actor =>
            Some(arbiter::ResourceKey::Actor(*other)),
        Resource::Actor(_) => None,
    }).collect()
}

fn w15_dependencies(actor: ActorId, task: Option<TaskId>, claims: &[Resource])
    -> BTreeSet<Dependency>
{
    let mut deps = BTreeSet::new();
    deps.insert(Dependency::Actor(actor));
    if let Some(task) = task { deps.insert(Dependency::Task(task)); }
    for r in claims {
        match r {
            Resource::Actor(a) => { deps.insert(Dependency::Actor(*a)); }
            Resource::Shared(key) => { deps.insert(Dependency::Shared(key.clone())); }
        }
    }
    deps
}

fn w15_permission_spec(
    actor: ActorId,
    domain: Domain,
    task: Option<TaskId>,
    task_grant_epoch: Option<u64>,
    assigned_at: Option<Tick>,
    claims: &[Resource],
    order: &Order,
) -> PermissionSpec {
    let mut dependencies = w15_dependencies(actor, task, claims);
    for claim in super::order_action_claims(order) {
        match claim {
            Resource::Actor(a) => { dependencies.insert(Dependency::Actor(a)); }
            Resource::Shared(key) => { dependencies.insert(Dependency::Shared(key)); }
        }
    }
    PermissionSpec {
        domain,
        target: w15_order_target(order),
        task,
        task_grant_epoch,
        assigned_at,
        dependencies,
        safety: w15_safety_class(order),
    }
}

fn w15_order_target(order: &Order) -> Option<i64> {
    match order {
        Order::Attack { goal, .. } => Some(goal.target),
        Order::Engage { victim, .. } | Order::CombatMove { victim, .. } =>
            Some(victim.contact.target),
        Order::NeutralControl { target, .. }
        | Order::ProtectedStrike { target, .. }
        | Order::PlantC4 { target, .. } => Some(*target),
        _ => None,
    }
}

struct GatewayBackend<'a, S: CommandSink<Order>> {
    gateway: &'a mut Gateway<Order>,
    l2: &'a mut Coordinator<Order>,
    production: &'a mut production::Book,
    recovered: &'a mut recovery::Ledger,
    sink: &'a mut S,
    f: &'a HostSnapshot,
    now: Tick,
    bindings: BTreeMap<u64, TaskBinding>,
    raw_submit: BTreeMap<u64, Submit>,
    /// Tasks that remained active after an admission rollback returned Err
    /// (never silently ignored): reported in the Failed reason and handed to
    /// Runtime's leak ledger for explicit owner/operator reclamation.
    leaked_tasks: BTreeMap<u64, Vec<TaskId>>,
    /// All tasks admitted for a decision, in TaskSpec order (primary first).
    /// A single admission has one entry; a multi-TaskSpec batch has one entry
    /// per member with the primary Host ticket on entry 0 and None for members.
    committed_tasks: BTreeMap<u64, Vec<(TaskId, u64, Option<NativeTicket>)>>,
    rejected_is_failure: bool,
}

impl<'a, S: CommandSink<Order>> CommitBackend<Order> for GatewayBackend<'a, S> {
    fn precommit(&mut self, _decision: &arbiter::Decision<Order>) -> PrecommitVerdict {
        PrecommitVerdict::Ready
    }

    fn commit(&mut self, decision: &arbiter::Decision<Order>) -> CommitOutcomeCode {
        let Some(binding) = self.bindings.get(&decision.id).cloned() else {
            return CommitOutcomeCode::Failed {
                reason: "missing W15 task binding".into(),
            };
        };
        let replace: BTreeSet<TaskId> = binding.replace.iter().copied().collect();
        let mut admitted: Vec<TaskId> = Vec::new();
        let (task, revision) = match binding.mode {
            BindingMode::Existing { task, revision } => (task, revision),
            BindingMode::NewTask => {
                let Some(spec) = binding.spec.clone() else {
                    self.raw_submit.insert(decision.id, Submit::Denied);
                    return CommitOutcomeCode::Failed {
                        reason: "missing new-task spec".into(),
                    };
                };
                if binding.batch.is_empty() {
                    let reservation = match self.l2.reserve_replacing(
                        spec, &replace, &self.f.auth, self.now,
                    ) {
                        Ok(reservation) => reservation,
                        Err(err) => {
                            self.raw_submit.insert(decision.id, Submit::Denied);
                            return CommitOutcomeCode::Denied {
                                reason: format!("L2 reserve at commit failed: {err:?}"),
                            };
                        }
                    };
                    match self.l2.commit_reservation(reservation, &self.f.auth, self.now) {
                        Ok(task) => {
                            admitted.push(task);
                            (task, 1u64)
                        }
                        Err(err) => {
                            self.raw_submit.insert(decision.id, Submit::Denied);
                            return CommitOutcomeCode::Denied {
                                reason: format!("reservation commit failed: {err:?}"),
                            };
                        }
                    }
                } else {
                    // Atomic multi-TaskSpec admission: reserve every member
                    // under one provisional claim set, then promote all only if
                    // the complete batch validates. Nothing is retired or
                    // allocated on any pre-commit error.
                    let mut specs = Vec::with_capacity(1 + binding.batch.len());
                    specs.push(spec);
                    specs.extend(binding.batch.iter().cloned());
                    let reservation = match self.l2.reserve_batch_replacing(
                        specs, &replace, &self.f.auth, self.now,
                    ) {
                        Ok(reservation) => reservation,
                        Err(err) => {
                            self.raw_submit.insert(decision.id, Submit::Denied);
                            return CommitOutcomeCode::Denied {
                                reason: format!("L2 batch reserve at commit failed: {err:?}"),
                            };
                        }
                    };
                    match self.l2.commit_batch_reservation(reservation, &self.f.auth, self.now) {
                        Ok(ids) if !ids.is_empty() => {
                            admitted = ids;
                            (admitted[0], 1u64)
                        }
                        Ok(_) => {
                            self.raw_submit.insert(decision.id, Submit::Denied);
                            return CommitOutcomeCode::Denied {
                                reason: "empty batch admission receipt".into(),
                            };
                        }
                        Err(err) => {
                            self.raw_submit.insert(decision.id, Submit::Denied);
                            return CommitOutcomeCode::Denied {
                                reason: format!("batch reservation commit failed: {err:?}"),
                            };
                        }
                    }
                }
            }
        };
        // Only the primary task/order is submitted to the Host sink. Member
        // tasks are already active L2 leases admitted atomically above; they
        // never get a second sink call.
        let proposal = Proposal {
            task,
            revision,
            actor: decision.actor,
            domain: binding.domain,
            action: binding.action,
        };
        let scope = binding.action.scope(decision.actor);
        let result = match scope {
            Some(scope) => self.gateway.submit_guarded(
                scope, &*self.l2, &self.f.auth, self.now, proposal, &mut *self.sink,
            ),
            None => self.gateway.submit(
                &*self.l2, &self.f.auth, self.now, proposal, &mut *self.sink,
            ),
        };
        self.raw_submit.insert(decision.id, result);
        if result == Submit::Submitted {
            let ticket = self.gateway.last(decision.actor).and_then(|a| a.native_ticket);
            if let Some(scope) = scope {
                self.production.submitted(scope, binding.action, ticket, self.f);
                self.recovered.placed(scope, decision.actor, task, binding.action, self.f);
            }
            if matches!(binding.mode, BindingMode::NewTask) && !admitted.is_empty() {
                // Host accepted admission: rollback bookkeeping is no longer
                // needed and must not grow forever.
                self.l2.finalize_admission(admitted[0]);
            }
            let mut committed = Vec::new();
            if admitted.is_empty() {
                committed.push((task, revision, ticket));
            } else {
                for (index, id) in admitted.iter().copied().enumerate() {
                    committed.push((id, 1u64, if index == 0 { ticket } else { None }));
                }
            }
            self.committed_tasks.insert(decision.id, committed);
            CommitOutcomeCode::Submitted { ticket: ticket.map(|t| t.key) }
        } else {
            // A task promoted from a collect-phase reservation must not stay
            // active when the host submission did not succeed. Atomic rollback
            // cancels every new task and restores any old tasks retired by the
            // admission; existing caller-owned tasks keep caller cleanup.
            if matches!(binding.mode, BindingMode::NewTask) && !admitted.is_empty() {
                let rolled = if admitted.len() > 1 {
                    self.l2.rollback_batch_admission(&admitted, &self.f.auth, self.now)
                } else {
                    self.l2.rollback_task_admission(admitted[0], &self.f.auth, self.now)
                };
                if let Err(err) = rolled {
                    let leaked: Vec<TaskId> = admitted.iter().copied()
                        .filter(|id| self.l2.task(*id).is_some_and(|t| !t.state.terminal()))
                        .collect();
                    if !leaked.is_empty() {
                        self.leaked_tasks.insert(decision.id, leaked.clone());
                    }
                    self.raw_submit.insert(decision.id, result);
                    return CommitOutcomeCode::Failed {
                        reason: format!(
                            "reservation admission rollback failed: {err:?}; leaked task ids: {leaked:?} (all affected actors fail-held; owner/operator reconciliation required)"
                        ),
                    };
                }
            }
            match result {
                Submit::Deferred => CommitOutcomeCode::Deferred,
                Submit::Denied => CommitOutcomeCode::Denied { reason: "gateway denied".into() },
                Submit::Duplicate => CommitOutcomeCode::Denied { reason: "gateway duplicate".into() },
                Submit::Rejected => {
                    if self.rejected_is_failure {
                        CommitOutcomeCode::Failed { reason: "host sink rejected".into() }
                    } else {
                        CommitOutcomeCode::Denied { reason: "host sink rejected".into() }
                    }
                }
                Submit::Submitted => unreachable!("handled above"),
            }
        }
    }

    fn rollback(&mut self, _receipt: &EffectReceipt) -> RollbackOutcome {
        // Never infer "no effect" from this backend instance's local map: a
        // committed receipt may belong to an earlier frame or another backend
        // instance. Host commands are accepted through Gateway/sink, so the
        // conservative default is always Unresolved until an explicit
        // authoritative reconciliation or a real compensating backend says
        // otherwise.
        RollbackOutcome::Unresolved {
            reason: "host command accepted/unknown to this backend; requires authoritative reconciliation or compensating backend".into(),
        }
    }
}

impl Runtime {
    pub(super) fn w15_abort_pending(&mut self, f: &HostSnapshot) {
        let pending = std::mem::take(&mut self.w15_main.pending);
        let mut intents = std::mem::take(&mut self.w15_main.intents);
        let mut outcomes: BTreeMap<W15CollectToken, DomainCommitOutcome> = BTreeMap::new();
        let mut batch_outcomes: BTreeMap<W15CollectToken, Vec<DomainCommitOutcome>> = BTreeMap::new();
        for (_id, p) in pending {
            match &p.kind {
                MainKind::Crate { action } => self.rollback_crate_action(*action, f.now),
                MainKind::PlaceJob { fallback, .. } => {
                    self.job = Some(Job { paid: true, ..*fallback });
                }
                MainKind::NewJob { .. } | MainKind::Domain => {}
            }
            if let Some(token) = p.token {
                let dropped = DomainCommitOutcome::Dropped {
                    reason: "frame aborted before commit".into(),
                };
                let member_count = 1 + p.binding.batch.len();
                outcomes.insert(token, dropped.clone());
                batch_outcomes.insert(token, vec![dropped; member_count]);
            }
        }
        self.w15_main.last_outcomes = outcomes;
        self.w15_main.last_batch_outcomes = batch_outcomes.clone();
        for (token, per_member) in std::mem::take(&mut intents) {
            let member_outcomes = batch_outcomes.get(&token).cloned().unwrap_or_default();
            for (index, intent) in per_member.into_iter().enumerate() {
                if let Some(mut intent) = intent {
                    if index == 0 && !member_outcomes.is_empty() {
                        intent.on_domain_batch_outcome(self, f, &member_outcomes);
                    }
                    let outcome = member_outcomes.get(index).cloned()
                        .unwrap_or(DomainCommitOutcome::Dropped {
                            reason: "frame aborted before commit".into(),
                        });
                    intent.on_domain_outcome(self, f, &outcome);
                }
            }
        }
    }

    pub(super) fn w15_begin_frame(&mut self, f: &HostSnapshot) -> Result<(), w15::W15Error> {
        self.w15_abort_pending(f);
        self.w15_main = MainBatch::default();
        if self.w15.has_unresolved_rollbacks() {
            return Err(w15::W15Error::WrongLifecycle {
                expected: "operator-reconciled rollback",
                actual: self.w15.lifecycle(),
            });
        }
        // A successful new frame ends any previous same-frame rollback
        // window; old main receipt->task entries are no longer reconcilable.
        self.w15_receipt_tasks.retain(|(engine, _), _| *engine != 0);
        self.w15.begin_frame(f.now);
        self.w15.declare_passes(&w15::passes::RUNTIME_PASS_PLAN)?;
        Ok(())
    }

    fn w15_permission_facts(
        &self,
        f: &HostSnapshot,
        infos: &[(ActorId, PermissionSpec)],
    ) -> PermissionFacts {
        let mut facts = PermissionFacts::default();
        facts.rule_gate_active = self.rule_version_seen;
        if self.rule_version_seen {
            let stamp = self.rule_stamp(f.now);
            facts.rules_ready = self.rule_publish_allowed()
                && stamp.is_some_and(|s| self.rule_stamp_valid(s));
            facts.rules_issued_at = Some(self.rule_gate.issued_at());
        }
        if let Some(book) = &self.authority_book {
            facts.authority_checked = true;
            let guard = book.borrow();
            for (actor, spec) in infos {
                let epoch = match spec.task {
                    Some(_) => spec.task_grant_epoch,
                    None => guard.current_epoch(*actor),
                };
                if let Some(epoch) = epoch
                    && guard.admit(*actor, spec.domain, epoch).is_ok()
                {
                    facts.valid_grants.insert((*actor, spec.domain, epoch));
                    facts.current_epochs.entry(*actor).or_insert(epoch);
                }
            }
        }
        let protected_orders = self.super_ops_protected_orders();
        for (actor, _) in infos {
            if let Some(c) = protected_orders.get(actor)
                && self.protected_commitment(f, actor.native, c.target)
            {
                facts.protected_actors.entry(*actor).or_default().insert(c.target);
            }
        }
        let blocked = self.specialist_blocked();
        for (actor, _) in infos {
            if blocked.contains(&actor.native) {
                facts.specialist_blocked.insert(*actor);
            }
        }
        if let Some(g) = f.aux_production.ground_ops.as_ref().filter(|g| g.at == f.now) {
            for s in &g.structures {
                if s.covered || s.partial || s.unknown {
                    facts.structure_risk.insert(s.id);
                }
            }
            if g.scene {
                for plan in &g.ballistic {
                    if plan.covered || plan.unknown || plan.partial {
                        facts.ballistic_blocked.insert(plan.actor);
                    }
                }
            }
        }
        if let Some(e) = f.aux_production.economy.as_ref().filter(|e| e.at == f.now) {
            let actors: BTreeSet<ActorId> = infos.iter().map(|(a, _)| *a).collect();
            for (raw, _) in &e.handoffs {
                if let Some(a) = actors.iter().find(|a| a.native == *raw) {
                    facts.factory_handoff.insert(*a);
                }
            }
        }
        // Build the exact quarantined dependency subset from active FATAL
        // diagnostics by testing each candidate dependency singleton through
        // the public blocks_work query. This preserves dependency-scoped
        // isolation (never globally stops or over-blocks unrelated lanes).
        let mut deps = BTreeSet::new();
        for (_, spec) in infos {
            for dep in &spec.dependencies {
                deps.insert(dep.clone());
            }
        }
        for dep in deps {
            if self.diagnostics.blocks_work(&BTreeSet::from([dep.clone()])).is_some() {
                facts.fatal_blocked.insert(dep);
            }
        }
        facts
    }

    fn w15_permission_spec_for_proposal(&self, p: &Proposal<Order>) -> PermissionSpec {
        let task = self.l2.task(p.task);
        PermissionSpec {
            domain: p.domain,
            target: w15_order_target(&p.action),
            task: Some(p.task),
            task_grant_epoch: task.map(|t| t.grant_epoch),
            assigned_at: task.map(|t| t.assigned_at),
            dependencies: self.order_dependencies(p),
            safety: w15_safety_class(&p.action),
        }
    }

    /// Transition guard for not-yet-migrated domain passes. While a main
    /// batch is pending, an unmigrated compat ask that conflicts with a
    /// pending main ask (same actor, same command scope or overlapping claim)
    /// and has no strictly better rank must not submit first and steal the
    /// lease/scope that the deferred main winner would have held. It returns
    /// Deferred (no Host effect); the owner's normal non-Submitted cleanup
    /// releases its temporary task. A strictly higher-ranked ask (e.g. rank-0
    /// safety evade/fallback) may proceed and the main commit's Coordinator
    /// reserve will then safely drop the conflicting main candidate.
    fn w15_compat_blocked_by_main(&self, p: &Proposal<Order>) -> bool {
        if self.w15_main.pending.is_empty() {
            return false;
        }
        let compat_rank = arbiter::rank_of_order(&p.action);
        let compat_scope = p.action.scope(p.actor);
        let compat_resources = self.l2.task(p.task)
            .map(|t| t.spec.claims.clone())
            .unwrap_or_default();
        let compat_keys: BTreeSet<arbiter::ResourceKey> =
            w15_claims_from_resources(&compat_resources, p.actor)
                .into_iter()
                .collect();
        for main in self.w15_main.pending.values() {
            let actor_conflict = main.binding.actor == p.actor
                || main.binding.batch.iter().any(|spec| spec.actor == p.actor);
            let main_scope = main.binding.action.scope(main.binding.actor);
            let scope_conflict = compat_scope.is_some() && compat_scope == main_scope;
            let mut main_keys: BTreeSet<arbiter::ResourceKey> = BTreeSet::new();
            if let Some(spec) = &main.binding.spec {
                main_keys.extend(w15_claims_from_resources(&spec.claims, main.binding.actor));
            } else if let BindingMode::Existing { task, .. } = main.binding.mode {
                let resources = self.l2.task(task)
                    .map(|t| t.spec.claims.clone())
                    .unwrap_or_default();
                main_keys.extend(w15_claims_from_resources(&resources, main.binding.actor));
            }
            for spec in &main.binding.batch {
                main_keys.extend(w15_claims_from_resources(&spec.claims, spec.actor));
                main_keys.insert(arbiter::ResourceKey::Actor(spec.actor));
            }
            for claim in super::order_action_claims(&main.binding.action) {
                if let Resource::Shared(key) = claim {
                    main_keys.insert(arbiter::ResourceKey::Shared(key));
                }
            }
            main_keys.extend(main.extra_claims.iter().cloned());
            let claim_conflict = compat_keys.iter().any(|k| main_keys.contains(k));
            if (actor_conflict || scope_conflict || claim_conflict)
                && compat_rank >= arbiter::rank_of_order(&main.binding.action)
            {
                return true;
            }
        }
        false
    }

    /// Production submission entry used by existing Runtime passes. Each call
    /// runs a complete W15 collect -> resolve -> review -> finalize -> commit
    /// frame; collect-phase conflict arbitration uses the same W15 engine and
    /// CommitBackend as the multi-candidate main batch. No legacy Gate.
    pub(super) fn w15_submit_order(
        &mut self,
        p: Proposal<Order>,
        f: &HostSnapshot,
        sink: &mut impl CommandSink<Order>,
    ) -> Submit {
        if !W15_DOMAIN_COMPAT_ENABLED {
            // Domain compatibility migration switch is closed. Remaining
            // domain submit_order callers (if any) fail closed with no task
            // mutation or Host effect; migrated passes use collect instead.
            return Submit::Denied;
        }
        self.w15_submit_order_impl(p, f, sink)
    }

    #[cfg(test)]
    pub(super) fn w15_submit_order_compat_test(
        &mut self,
        p: Proposal<Order>,
        f: &HostSnapshot,
        sink: &mut impl CommandSink<Order>,
    ) -> Submit {
        self.w15_submit_order_impl(p, f, sink)
    }

    /// Explicit legacy path for non-autonomous manual Runtime Queue/Place/
    /// Deploy (send). It intentionally remains available after domain compat
    /// is disabled and is still a complete single-ask W15 frame + real
    /// Gateway/Host backend; it is the documented legacy exception, not the
    /// autonomous pass pipeline.
    pub(super) fn w15_submit_legacy_manual_order(
        &mut self,
        p: Proposal<Order>,
        f: &HostSnapshot,
        sink: &mut impl CommandSink<Order>,
    ) -> Submit {
        self.w15_submit_order_impl(p, f, sink)
    }

    fn w15_submit_order_impl(
        &mut self,
        p: Proposal<Order>,
        f: &HostSnapshot,
        sink: &mut impl CommandSink<Order>,
    ) -> Submit {
        // Successful compat admissions need no rollback receipt forever; only
        // keep old entries while an unresolved rollback still requires explicit
        // operator/task reconciliation.
        if !self.w15_compat.has_unresolved_rollbacks() {
            self.w15_receipt_tasks.retain(|(engine, _), _| *engine != 1);
        }
        let mut sync_back = false;
        let ret = 'done: {
            // Early fuel gate before permission facts / collect / review chain:
            // fast legacy/simple reviews need far less headroom than a full
            // policy snapshot. Low fuel defers cleanly (caller rollback-safe).
            let fast_review = self.legacy_client_review_mode(f);
            let submit_reserve = if fast_review { 135_000 } else { 230_000 };
            if !self.fuel_at_least("w15_submit_early", submit_reserve) {
                break 'done Submit::Deferred;
            }
            // Preserve the historical decision ordering: rule publication and
            // provenance deny before production scope deferral.
            if self.rule_version_seen {
                let stamp = self.rule_stamp(f.now);
                if !self.rule_publish_allowed()
                    || !stamp.is_some_and(|s| self.rule_stamp_valid(s))
                {
                    break 'done Submit::Denied;
                }
                if self.l2.task(p.task)
                    .is_some_and(|t| t.assigned_at < self.rule_gate.issued_at())
                {
                    break 'done Submit::Denied;
                }
            }
            let scope = p.action.scope(p.actor);
            if let Some(scope) = scope
                && !self.production.permits(scope, p.action, f)
            {
                break 'done Submit::Deferred;
            }
            if self.w15_compat_blocked_by_main(&p) {
                break 'done Submit::Deferred;
            }
            let fairness = self.w15.fairness().clone();
            let holds = self.w15.fail_holds().clone();
            self.w15_compat.adopt_policy_state(&fairness, &holds);
            self.w15_compat.begin_frame(f.now);
            let spec = self.w15_permission_spec_for_proposal(&p);
            let facts = self.w15_permission_facts(f, &[(p.actor, spec.clone())]);
            let claims = self.order_claims(&p);
            let _ = self.fuel("w15_before_collect");
            let pass = PassSpec::new(
                Self::order_pass_label(p.actor, &p.action, f),
                PassPhase::Tactical,
                0,
            );
            let ask = Ask::new(p.actor, arbiter::rank_of_order(&p.action), p.action)
                .with_claims(claims)
                .with_permission(spec.clone());
            let id = match self.w15_compat.collect(pass, [ask]) {
                Ok(ids) => ids[0],
                Err(_) => break 'done Submit::Denied,
            };
            let _ = self.fuel("w15_after_collect");
            if self.w15_compat.resolve_with_facts(&facts).is_err() {
                break 'done Submit::Denied;
            }
            let _ = self.fuel("w15_after_resolve");
            if self.w15_compat.soft_review(|_| true).is_err()
                || self.w15_compat.safety_review(SafetyPlan::new()).is_err()
            {
                break 'done Submit::Denied;
            }
            let _ = self.fuel("w15_after_soft_safety");
            let no_veto: BTreeSet<ActorId> = BTreeSet::new();
            let no_replaced: BTreeSet<ActorId> = BTreeSet::new();
            let review_policy = self.w15_hard_review_policy(f, true, &no_veto, &no_replaced);
            let _ = self.fuel("w15_after_policy");
            let skip_hard_reviews = self.legacy_client_hard_reviews_all_pass(f, true, &review_policy);
            if !skip_hard_reviews
                && self.w15_apply_hard_reviews(f, &facts, true, &review_policy).is_err()
            {
                break 'done Submit::Denied;
            }
            let _ = self.fuel("w15_after_hard_reviews");
            if self.w15_compat.finalize(&facts).is_err() {
                break 'done Submit::Denied;
            }
            let _ = self.fuel("w15_after_finalize");
            if !self.w15_compat.decisions().iter().any(|d| d.id == id) {
                break 'done Submit::Denied;
            }
            let _ = self.fuel("w15_before_commit");
            let mut bindings = BTreeMap::new();
            bindings.insert(id, TaskBinding {
                mode: BindingMode::Existing { task: p.task, revision: p.revision },
                actor: p.actor,
                domain: p.domain,
                action: p.action,
                replace: Vec::new(),
                spec: None,
                batch: Vec::new(),
            });
            let mut backend = GatewayBackend {
                gateway: &mut self.gateway,
                l2: &mut self.l2,
                production: &mut self.production,
                recovered: &mut self.recovered,
                sink,
                f,
                now: f.now,
                bindings,
                raw_submit: BTreeMap::new(),
                leaked_tasks: BTreeMap::new(),
                committed_tasks: BTreeMap::new(),
                rejected_is_failure: false,
            };
            sync_back = true;
            let outcome = self.w15_compat.commit_with_replay(
                &mut backend, FailureMode::Continue, Some(&review_policy as &dyn w15::ReviewReplay<Order>),
            );
            let commit_submitted = matches!(
                &outcome,
                Ok(report) if matches!(report.outcomes.first(), Some(CommitOutcome::Submitted { .. }))
            );
            let raw = backend.raw_submit.get(&id).copied();
            let committed = std::mem::take(&mut backend.committed_tasks);
            let leaked = std::mem::take(&mut backend.leaked_tasks);
            drop(backend);
            let _ = self.fuel("w15_after_commit");
            for tasks in leaked.values() {
                self.w15_leaked_tasks.extend(tasks.iter().copied());
            }
            if !leaked.is_empty() {
                let _ = self.auto_fatal_inconsistencies(f.now);
            }
            let committed_ids: BTreeSet<u64> = committed.keys().copied().collect();
            for (decision_id, tasks) in committed {
                self.w15_receipt_tasks.insert(
                    (1, decision_id),
                    tasks.into_iter().map(|(task, _, _)| task).collect(),
                );
            }
            if commit_submitted && !committed_ids.is_empty() {
                self.w15_cancel_transit_tasks_after_commit(true, &review_policy, &committed_ids);
            }
            match outcome.ok().and_then(|r| r.outcomes.into_iter().next()) {
                Some(CommitOutcome::Submitted { .. }) => Submit::Submitted,
                Some(CommitOutcome::Deferred { .. }) => Submit::Deferred,
                Some(CommitOutcome::Denied { .. }) => raw.unwrap_or(Submit::Denied),
                Some(CommitOutcome::Failed { .. }) => Submit::Rejected,
                None => Submit::Denied,
            }
        };
        if sync_back {
            let fairness = self.w15_compat.fairness().clone();
            let holds = self.w15_compat.fail_holds().clone();
            self.w15.adopt_policy_state(&fairness, &holds);
        }
        ret
    }

    #[allow(clippy::too_many_arguments)]
    fn w15_collect_pending(
        &mut self,
        f: &HostSnapshot,
        pass: PassSpec,
        actor: ActorId,
        order: Order,
        claims_resources: Vec<Resource>,
        permission: PermissionSpec,
        options: DomainCollectOptions,
        binding: TaskBinding,
        kind: MainKind,
        member_permissions: Vec<(ActorId, PermissionSpec)>,
        intents: Vec<Option<Box<dyn DomainIntent>>>,
        token_requested: bool,
    ) -> DomainCollectResult {
        // P0-D admission gate: non-safety proposals may be staged in the
        // adapter IntentBridge BEFORE W15 collect/resolve. Staging has no ask,
        // L2 reservation/task, Gateway attempt, Host sink call or pending entry;
        // the owner intent receives Deferred so it retries with fresh facts.
        if !options.safety {
            let admit = match self.admission_gate.as_mut() {
                None => true,
                Some(gate) => {
                    let (task, revision) = match binding.mode {
                        BindingMode::Existing { task, revision } => (task, revision),
                        BindingMode::NewTask => (TaskId(0), 0),
                    };
                    gate(&Proposal {
                        task, revision, actor, domain: binding.domain, action: order,
                    })
                }
            };
            if !admit {
                let member_count = 1 + member_permissions.len();
                let outcomes = vec![DomainCommitOutcome::Deferred; member_count];
                for (index, intent) in intents.into_iter().enumerate() {
                    if let Some(mut intent) = intent {
                        if index == 0 {
                            intent.on_domain_batch_outcome(self, f, &outcomes);
                        }
                        intent.on_domain_outcome(self, f, &DomainCommitOutcome::Deferred);
                    }
                }
                return DomainCollectResult::Deferred;
            }
        }
        let mut claims = w15_claims_from_resources(&claims_resources, actor);
        for claim in super::order_action_claims(&order) {
            match claim {
                Resource::Shared(key) => claims.push(arbiter::ResourceKey::Shared(key)),
                Resource::Actor(other) if other != actor =>
                    claims.push(arbiter::ResourceKey::Actor(other)),
                Resource::Actor(_) => {}
            }
        }
        claims.extend(options.extra_claims.iter().cloned());
        claims.sort();
        claims.dedup();
        let members: Vec<ActorId> = member_permissions
            .iter()
            .map(|(member, _)| *member)
            .collect();
        let ask = Ask::new(actor, arbiter::rank_of_order(&order), order)
            .with_claims(claims)
            .with_protected(options.protected)
            .with_permission(permission.clone())
            .with_members(members)
            .with_member_permissions(member_permissions.clone());
        let ask = match options.expires {
            Some(at) => ask.expires(at),
            None => ask,
        };
        let ask = if options.dependencies.is_empty() {
            ask
        } else {
            ask.depends_on(options.dependencies.clone())
        };
        let ask = match &options.cohort {
            Some(c) => ask.with_cohort(c.key.clone(), c.target),
            None => ask,
        };
        match self.w15.collect(pass, [ask]) {
            Ok(ids) => {
                let id = ids[0];
                let has_intent = intents.iter().any(|intent| intent.is_some());
                let token = if token_requested || has_intent {
                    Some(W15CollectToken(id))
                } else {
                    None
                };
                self.w15_main.pending.insert(id, MainPending {
                    kind,
                    binding,
                    permission,
                    member_permissions,
                    reservation: None,
                    pass,
                    cohort: options.cohort,
                    dependencies: options.dependencies,
                    safety: options.safety,
                    provisional_budget: options.provisional_budget,
                    extra_claims: options.extra_claims.clone(),
                    token,
                });
                if let Some(t) = token
                    && !intents.is_empty()
                {
                    self.w15_main.intents.insert(t, intents);
                }
                DomainCollectResult::Collected(token.unwrap_or(W15CollectToken(id)))
            }
            Err(_) => DomainCollectResult::Rejected,
        }
    }

    /// Generic domain collect for a NEW task: no L2 reserve/assign or host
    /// effect occurs here. The W15 claims/rank/fairness arbitration runs over
    /// all collected passes first; only a winner reserves/commits its TaskSpec
    /// inside the unified commit backend (with replacement rollback on host
    /// failure). Returns a stable token or Deferred/Rejected.
    pub(super) fn w15_collect_new_task(
        &mut self,
        f: &HostSnapshot,
        pass: PassSpec,
        spec: TaskSpec<Order>,
        replace: &BTreeSet<TaskId>,
        options: DomainCollectOptions,
        intent: Box<dyn DomainIntent>,
    ) -> DomainCollectResult {
        if spec.deadline <= f.now || spec.no_progress_limit == 0 {
            return DomainCollectResult::Rejected;
        }
        let actor = spec.actor;
        let domain = spec.domain;
        let order = spec.goal;
        let mut spec = spec;
        for claim in super::order_action_claims(&order) {
            if !spec.claims.contains(&claim) { spec.claims.push(claim); }
        }
        let claims = spec.claims.clone();
        if let Some(scope) = order.scope(actor)
            && !self.production.permits(scope, order, f)
        {
            return DomainCollectResult::Deferred;
        }
        let permission = w15_permission_spec(
            actor, domain, None, None, Some(f.now), &claims, &order,
        );
        let binding = TaskBinding {
            mode: BindingMode::NewTask,
            actor,
            domain,
            action: order,
            replace: replace.iter().copied().collect(),
            spec: Some(spec),
            batch: Vec::new(),
        };
        self.w15_collect_pending(
            f, pass, actor, order, claims, permission, options, binding,
            MainKind::Domain, Vec::new(), vec![Some(intent)], true,
        )
    }

    /// Generic domain collect for an atomic multi-TaskSpec batch admission
    /// (ability Chrono provider+members, specialist group/board carrier+members).
    ///
    /// `tasks` is non-empty. Entry 0 is the primary task: its TaskSpec.actor /
    /// domain are submitted to the Host with entry 0's `Order` as the single
    /// Host/W15 action (one sink call). Every other entry is an additional
    /// member TaskSpec whose own `Order` is its L2/W15 projection order (for
    /// example Chrono member tasks may keep the first-stage order while the
    /// primary submits the warp order). All TaskSpecs are admitted atomically
    /// at commit: every actor claim, shared claim, permission spec and cohort
    /// membership participates in W15 resolve/finalize before commit, and
    /// Coordinator.reserve_batch_replacing/commit_batch_reservation create all
    /// tasks or none. If any member loses W15 arbitration, fails permission/
    /// cohort/fail-hold, or L2 admission fails, no task is created; if the
    /// primary Host submission is refused, rollback_batch_admission cancels
    /// every new task and restores replaced old tasks. `replace` applies to
    /// the complete batch.
    ///
    /// Per-member callbacks are invoked exactly once in TaskSpec order:
    /// primary Submitted carries the Host ticket, member Submitted outcomes
    /// carry ticket None with their own assigned task/revision; any failure is
    /// reported to every member. Query all member outcomes via
    /// Runtime::w15_domain_batch_outcomes(token); w15_domain_outcome(token)
    /// returns entry 0. options.extra_claims/provisional_budget/cohort/etc
    /// apply to the batch primary ask.
    pub(super) fn w15_collect_new_tasks(
        &mut self,
        f: &HostSnapshot,
        pass: PassSpec,
        tasks: Vec<(TaskSpec<Order>, Order, Option<Box<dyn DomainIntent>>)>,
        replace: &BTreeSet<TaskId>,
        options: DomainCollectOptions,
    ) -> DomainCollectResult {
        if tasks.is_empty() {
            return DomainCollectResult::Rejected;
        }
        let mut specs: Vec<TaskSpec<Order>> = Vec::with_capacity(tasks.len());
        let mut intents: Vec<Option<Box<dyn DomainIntent>>> = Vec::with_capacity(tasks.len());
        let mut member_permissions: Vec<(ActorId, PermissionSpec)> = Vec::new();
        let mut claims_resources: Vec<Resource> = Vec::new();
        let mut primary_order = tasks[0].1;
        let mut primary_actor = tasks[0].0.actor;
        let mut primary_domain = tasks[0].0.domain;
        for (index, (mut spec, order, intent)) in tasks.into_iter().enumerate() {
            if spec.deadline <= f.now || spec.no_progress_limit == 0 {
                return DomainCollectResult::Rejected;
            }
            for claim in super::order_action_claims(&order) {
                if !spec.claims.contains(&claim) { spec.claims.push(claim); }
            }
            if index == 0 {
                primary_order = order;
                primary_actor = spec.actor;
                primary_domain = spec.domain;
            } else {
                claims_resources.push(Resource::Actor(spec.actor));
                let permission = w15_permission_spec(
                    spec.actor, spec.domain, None, None, Some(f.now),
                    &spec.claims, &order,
                );
                member_permissions.push((spec.actor, permission));
            }
            claims_resources.extend(spec.claims.iter().cloned());
            specs.push(spec);
            intents.push(intent);
        }
        if let Some(scope) = primary_order.scope(primary_actor)
            && !self.production.permits(scope, primary_order, f)
        {
            return DomainCollectResult::Deferred;
        }
        let primary_spec = specs[0].clone();
        let primary_claims = primary_spec.claims.clone();
        let permission = w15_permission_spec(
            primary_actor, primary_domain, None, None, Some(f.now),
            &primary_claims, &primary_order,
        );
        // Include primary claims + member claims/actor locks in W15 claims so
        // the complete batch competes as one candidate and any conflicting
        // member actor/shared resource drops it closed.
        let binding = TaskBinding {
            mode: BindingMode::NewTask,
            actor: primary_actor,
            domain: primary_domain,
            action: primary_order,
            replace: replace.iter().copied().collect(),
            spec: Some(primary_spec),
            batch: if specs.len() > 1 { specs[1..].to_vec() } else { Vec::new() },
        };
        self.w15_collect_pending(
            f, pass, primary_actor, primary_order, claims_resources, permission, options,
            binding, MainKind::Domain, member_permissions, intents, true,
        )
    }

    /// Generic domain collect for an already-assigned task (Place/resume-like
    /// pass proposals). No TaskId/lease is created; commit submits under exact
    /// existing task/revision or reports failure to the owner intent.
    pub(super) fn w15_collect_existing_task(
        &mut self,
        f: &HostSnapshot,
        pass: PassSpec,
        p: Proposal<Order>,
        options: DomainCollectOptions,
        intent: Box<dyn DomainIntent>,
    ) -> DomainCollectResult {
        let Some(task) = self.l2.task(p.task) else {
            return DomainCollectResult::Rejected;
        };
        let domain = task.spec.domain;
        let task_grant_epoch = task.grant_epoch;
        let assigned_at = task.assigned_at;
        let mut claims = task.spec.claims.clone();
        for claim in super::order_action_claims(&p.action) {
            if !claims.contains(&claim) { claims.push(claim); }
        }
        if let Some(scope) = p.action.scope(p.actor)
            && !self.production.permits(scope, p.action, f)
        {
            return DomainCollectResult::Deferred;
        }
        let permission = w15_permission_spec(
            p.actor, p.domain, Some(p.task), Some(task_grant_epoch),
            Some(assigned_at), &claims, &p.action,
        );
        let binding = TaskBinding {
            mode: BindingMode::Existing { task: p.task, revision: p.revision },
            actor: p.actor,
            domain: p.domain,
            action: p.action,
            replace: Vec::new(),
            spec: None,
            batch: Vec::new(),
        };
        self.w15_collect_pending(
            f, pass, p.actor, p.action, claims, permission, options, binding,
            MainKind::Domain, Vec::new(), vec![Some(intent)], true,
        )
    }

    /// Safety convenience wrappers: mark the ask as a hard-safety candidate;
    /// commit_main routes it through safety_review(SafetyPlan) as a
    /// disengaging urgent prepend.
    pub(super) fn w15_collect_safety_new(
        &mut self,
        f: &HostSnapshot,
        pass: PassSpec,
        spec: TaskSpec<Order>,
        replace: &BTreeSet<TaskId>,
        mut options: DomainCollectOptions,
        intent: Box<dyn DomainIntent>,
    ) -> DomainCollectResult {
        options.safety = true;
        self.w15_collect_new_task(f, pass, spec, replace, options, intent)
    }

    pub(super) fn w15_collect_safety_existing(
        &mut self,
        f: &HostSnapshot,
        pass: PassSpec,
        p: Proposal<Order>,
        mut options: DomainCollectOptions,
        intent: Box<dyn DomainIntent>,
    ) -> DomainCollectResult {
        options.safety = true;
        self.w15_collect_existing_task(f, pass, p, options, intent)
    }

    /// Main-job wrapper for Runtime-owned production Queue/Deploy/Place/Crate.
    pub(super) fn w15_collect_new_job(
        &mut self,
        f: &HostSnapshot,
        spec: TaskSpec<Order>,
        cost: i64,
        prior: usize,
        source: Asset,
        command: Order,
    ) -> bool {
        let actor = spec.actor;
        let domain = spec.domain;
        let claims = spec.claims.clone();
        if let Some(scope) = command.scope(actor)
            && !self.production.permits(scope, command, f)
        {
            self.diag_fuel("collect_permits_false");
            return false;
        }
        let permission = w15_permission_spec(
            actor, domain, None, None, Some(f.now), &claims, &command,
        );
        let template = PendingJob {
            prior, cost, paid: false, source, command, sent: f.now,
        };
        let binding = TaskBinding {
            mode: BindingMode::NewTask,
            actor,
            domain,
            action: command,
            replace: Vec::new(),
            spec: Some(spec),
            batch: Vec::new(),
        };
        matches!(
            self.w15_collect_pending(
            f, w15::passes::RUNTIME_STEP, actor, command, claims, permission,
                DomainCollectOptions::default(), binding,
                MainKind::NewJob { template }, Vec::new(), Vec::new(), false,
            ),
            DomainCollectResult::Collected(_)
        )
    }

    pub(super) fn w15_collect_new_queue(
        &mut self,
        f: &HostSnapshot,
        spec: TaskSpec<Order>,
        cost: i64,
        prior: usize,
        source: Asset,
        command: Order,
    ) -> bool {
        self.w15_collect_new_job(f, spec, cost, prior, source, command)
    }

    pub(super) fn w15_collect_place(
        &mut self,
        f: &HostSnapshot,
        job: Job,
        fallback: Job,
    ) -> bool {
        let actor = job.source.id;
        let Some(task) = self.l2.task(job.id) else { return false; };
        let domain = task.spec.domain;
        let task_grant_epoch = task.grant_epoch;
        let assigned_at = task.assigned_at;
        let claims = task.spec.claims.clone();
        if let Some(scope) = job.command.scope(actor)
            && !self.production.permits(scope, job.command, f)
        {
            return false;
        }
        let permission = w15_permission_spec(
            actor, domain, Some(job.id), Some(task_grant_epoch), Some(assigned_at),
            &claims, &job.command,
        );
        let binding = TaskBinding {
            mode: BindingMode::Existing { task: job.id, revision: job.revision },
            actor,
            domain,
            action: job.command,
            replace: Vec::new(),
            spec: None,
            batch: Vec::new(),
        };
        matches!(
            self.w15_collect_pending(
            f, w15::passes::RUNTIME_STEP, actor, job.command, claims, permission,
                DomainCollectOptions::default(), binding,
                MainKind::PlaceJob { job, fallback }, Vec::new(), Vec::new(), false,
            ),
            DomainCollectResult::Collected(_)
        )
    }

    fn w15_collect_crate(
        &mut self,
        f: &HostSnapshot,
        action: CrateAction,
        order: Order,
        old_task: Option<TaskId>,
        spec: TaskSpec<Order>,
    ) -> bool {
        let actor = spec.actor;
        let domain = spec.domain;
        let claims = spec.claims.clone();
        if let Some(scope) = order.scope(actor)
            && !self.production.permits(scope, order, f)
        {
            return false;
        }
        let permission = w15_permission_spec(
            actor, domain, None, None, Some(f.now), &claims, &order,
        );
        let binding = TaskBinding {
            mode: BindingMode::NewTask,
            actor,
            domain,
            action: order,
            replace: old_task.into_iter().collect(),
            spec: Some(spec),
            batch: Vec::new(),
        };
        matches!(
            self.w15_collect_pending(
            f, w15::passes::CRATE_ASSIST, actor, order, claims, permission,
                DomainCollectOptions::default(), binding,
                MainKind::Crate { action }, Vec::new(), Vec::new(), false,
            ),
            DomainCollectResult::Collected(_)
        )
    }

    pub(super) fn w15_collect_crates(&mut self, f: &HostSnapshot) -> Report {
        let actions = self.plan_crates(f);
        let mut attempted = 0usize;
        let mut seen = BTreeSet::new();
        for action in actions {
            if !seen.insert(action.actor) {
                self.rollback_crate_action(action, f.now);
                continue;
            }
            let Some(theater_frame) = f.aux_production.theater.as_ref().filter(|t| t.at == f.now)
            else {
                self.rollback_crate_action(action, f.now);
                continue;
            };
            let Some(fighter) = theater_frame.fighters.iter().find(|u| u.id == action.actor)
            else {
                self.rollback_crate_action(action, f.now);
                continue;
            };
            let Some(crate_frame) = theater_frame.crates.as_ref()
                .filter(|c| c.at == f.now && c.available)
            else {
                self.rollback_crate_action(action, f.now);
                continue;
            };
            let Some(unit) = crate_frame.units.iter()
                .find(|u| u.actor == action.actor && u.cell == fighter.at.xy)
            else {
                self.rollback_crate_action(action, f.now);
                continue;
            };
            let Some(cell) = crate_frame.cell_key(action.cell) else {
                self.rollback_crate_action(action, f.now);
                continue;
            };
            if !unit.controllable || unit.in_service {
                self.rollback_crate_action(action, f.now);
                continue;
            }
            let order = match action.kind {
                CrateActionKind::PickupMove | CrateActionKind::ReturnMove =>
                    Order::CrateMove { ty: fighter.ty, at: fighter.at.cell, cell },
                CrateActionKind::Stop =>
                    Order::CrateStop { ty: fighter.ty, at: fighter.at.cell, cell },
            };
            let old_crate = self.l2.holder(&Resource::Actor(action.actor))
                .and_then(|old| self.l2.task(old).map(|task| (old, task.spec.goal)));
            if old_crate.is_some_and(|(_, goal)|
                matches!(goal, Order::CrateMove { .. } | Order::CrateStop { .. })
                    && goal == order)
            {
                continue;
            }
            if attempted >= 4 {
                self.rollback_crate_action(action, f.now);
                continue;
            }
            attempted += 1;
            let old_task = old_crate.and_then(|(old, goal)|
                if matches!(goal, Order::CrateMove { .. } | Order::CrateStop { .. }) {
                    Some(old)
                } else { None });
            let claims = if action.kind == CrateActionKind::PickupMove {
                vec![Resource::Shared(format!("crate.cell:{}:{}", action.cell.0, action.cell.1))]
            } else {
                Vec::new()
            };
            let spec = TaskSpec {
                actor: action.actor,
                domain: Domain::Forces,
                goal: order,
                claims,
                deadline: f.now.saturating_add(CRATE_MAX_TRIP_FRAMES),
                no_progress_limit: CRATE_MAX_TRIP_FRAMES,
            };
            if !self.w15_collect_crate(f, action, order, old_task, spec) {
                self.rollback_crate_action(action, f.now);
            }
        }
        Report::Waiting
    }

    fn w15_fail_all_pending(&mut self, f: &HostSnapshot, reason: &str) {
        let pending = std::mem::take(&mut self.w15_main.pending);
        let mut intents = std::mem::take(&mut self.w15_main.intents);
        let mut outcomes: BTreeMap<W15CollectToken, DomainCommitOutcome> = BTreeMap::new();
        let mut batch_outcomes: BTreeMap<W15CollectToken, Vec<DomainCommitOutcome>> = BTreeMap::new();
        for (_id, p) in pending {
            match &p.kind {
                MainKind::Crate { action } => self.rollback_crate_action(*action, f.now),
                MainKind::PlaceJob { fallback, .. } => {
                    self.job = Some(Job { paid: true, ..*fallback });
                }
                MainKind::NewJob { .. } | MainKind::Domain => {}
            }
            if let Some(token) = p.token {
                let dropped = DomainCommitOutcome::Dropped { reason: reason.to_string() };
                let member_count = 1 + p.binding.batch.len();
                outcomes.insert(token, dropped.clone());
                batch_outcomes.insert(token, vec![dropped; member_count]);
            }
        }
        self.w15_main.last_outcomes = outcomes;
        self.w15_main.last_batch_outcomes = batch_outcomes.clone();
        for (token, per_member) in std::mem::take(&mut intents) {
            let member_outcomes = batch_outcomes.get(&token).cloned().unwrap_or_default();
            for (index, intent) in per_member.into_iter().enumerate() {
                if let Some(mut intent) = intent {
                    if index == 0 && !member_outcomes.is_empty() {
                        intent.on_domain_batch_outcome(self, f, &member_outcomes);
                    }
                    let outcome = member_outcomes.get(index).cloned()
                        .unwrap_or(DomainCommitOutcome::Dropped { reason: reason.to_string() });
                    intent.on_domain_outcome(self, f, &outcome);
                }
            }
        }
    }

    pub(super) fn w15_commit_main(
        &mut self,
        f: &HostSnapshot,
        sink: &mut impl CommandSink<Order>,
    ) -> Report {
        if self.w15_main.pending.is_empty() {
            return Report::Waiting;
        }
        let fast_review = self.legacy_client_review_mode(f);
        self.diag_fuel(if fast_review { "w15_fast_review" } else { "w15_full_review" });
        let early_reserve = if fast_review {
            // Autonomous fast commits must still afford permission facts +
            // resolve + finalize (~35k measured) plus the commit gate below.
            if f.autonomous { 145_000 } else { 120_000 }
        } else {
            if f.autonomous { 230_000 } else { 220_000 }
        };
        if !self.fuel_at_least("w15_main_commit_early", early_reserve) {
            self.w15_abort_pending(f);
            return Report::Waiting;
        }
        self.diag_fuel("w15_early_pass");
        let mut infos: Vec<(ActorId, PermissionSpec)> = Vec::new();
        for p in self.w15_main.pending.values() {
            infos.push((p.binding.actor, p.permission.clone()));
            infos.extend(p.member_permissions.iter().cloned());
        }
        let facts = self.w15_permission_facts(f, &infos);
        if self.w15.resolve_with_facts(&facts).is_err() {
            self.w15_fail_all_pending(f, "resolve failed");
            return Report::Waiting;
        }
        self.diag_fuel("w15_resolved");
        // Trivial fast commit: proven simple asks with no safety veto/replacement
        // pending need no Continuity/Safety mutation (soft keep is always true;
        // empty safety plan removes nothing), so skip those no-op clones and the
        // duplicate mode/snapshot scan to fit a single opening/refinery Queue
        // inside the tight 500k callback envelope.
        let trivial_fast = fast_review
            && self.w15_main.safety_veto.is_empty()
            && !self.w15_main.pending.values().any(|p| p.safety);
        let review_policy = if trivial_fast {
            let veto: BTreeSet<ActorId> = BTreeSet::new();
            let replaced: BTreeSet<ActorId> = BTreeSet::new();
            let pol = self.w15_fast_review_policy(f, &veto, &replaced);
            if !self.legacy_client_hard_reviews_all_pass(f, false, &pol) {
                self.w15_fail_all_pending(f, "fast review predicate lost");
                return Report::Waiting;
            }
            pol
        } else {
            if self.w15.soft_review(|_| true).is_err() {
                self.w15_fail_all_pending(f, "soft review failed");
                return Report::Waiting;
            }
            // Safety reviewers: collected safety asks are prepended as exact
            // disengaging replacements; extra vetoes remove ordinary winners.
            let mut plan = SafetyPlan::new();
            let safety_veto_actors: BTreeSet<ActorId> =
                self.w15_main.safety_veto.iter().copied().collect();
            for actor in self.w15_main.safety_veto.clone() {
                plan = plan.veto(actor);
            }
            let safety_ids: Vec<u64> = self.w15_main.pending.iter()
                .filter(|(_, p)| p.safety)
                .map(|(id, _)| *id)
                .collect();
            for id in &safety_ids {
                if self.w15.was_excluded(*id) { continue; }
                let Some(cand) = self.w15.candidates().iter()
                    .find(|c| c.id == *id).cloned() else { continue; };
                let Some(p) = self.w15_main.pending.get(id) else { continue; };
                plan = plan.replace(ReviewPush {
                    actor: cand.actor,
                    rank: cand.rank,
                    pass: p.pass,
                    order: cand.order,
                    claims: cand.claims.clone(),
                    protected: cand.protected,
                    permission: p.permission.clone(),
                    cohort: p.cohort.clone(),
                    dependencies: p.dependencies.clone(),
                    members: p.member_permissions.iter().map(|(member, _)| *member).collect(),
                    member_permissions: p.member_permissions.clone(),
                    disengage: true,
                });
            }
            let safety_replaced_actors: BTreeSet<ActorId> =
                plan.replacements.iter().map(|r| r.actor).collect();
            let safety_report = match self.w15.safety_review(plan) {
                Ok(report) => report,
                Err(_) => {
                    self.w15_fail_all_pending(f, "safety review failed");
                    return Report::Waiting;
                }
            };
            // Rebind safety pending entries to the urgent replacement decision ids
            // while preserving their stable tokens and task bindings.
            let mut moved: BTreeSet<u64> = BTreeSet::new();
            for added in &safety_report.added {
                let Some(old_id) = self.w15_main.pending.iter()
                    .find(|(id, p)| {
                        p.safety && !moved.contains(id)
                            && p.binding.actor == added.actor
                            && p.binding.action == added.order
                    })
                    .map(|(id, _)| *id) else { continue; };
                if old_id == added.id { continue; }
                if let Some(p) = self.w15_main.pending.remove(&old_id) {
                    moved.insert(old_id);
                    self.w15_main.pending.insert(added.id, p);
                }
            }
            let pol = self.w15_hard_review_policy(
                f, false, &safety_veto_actors, &safety_replaced_actors,
            );
            let skip_hard_reviews = self.legacy_client_hard_reviews_all_pass(f, false, &pol);
            if !skip_hard_reviews
                && self.w15_apply_hard_reviews(f, &facts, false, &pol).is_err()
            {
                self.w15_fail_all_pending(f, "hard review failed");
                return Report::Waiting;
            }
            pol
        };
        if self.w15.finalize(&facts).is_err() {
            self.w15_fail_all_pending(f, "finalize failed");
            return Report::Waiting;
        }
        self.diag_fuel("w15_finalized");
        // The Host Port refuses to submit when remaining fuel is below its
        // MIN_BUDGET floor (90k), and the Gateway/L2 prechecks between this
        // gate and the sink cost ~4k. Reserve that floor plus precheck margin;
        // autonomous fast commits therefore gate at 100k, not the bare 90k.
        let commit_reserve = if fast_review {
            if f.autonomous { 115_000 } else { 90_000 }
        } else { 115_000 };
        if !self.fuel_at_least("w15_main_commit", commit_reserve) {
            self.w15_abort_pending(f);
            return Report::Waiting;
        }
        self.diag_fuel("w15_commit_pass");
        let bindings: BTreeMap<u64, TaskBinding> = self.w15_main.pending.iter()
            .map(|(id, p)| (*id, p.binding.clone()))
            .collect();
        let committed_tasks;
        let raw_submit;
        let leaked_tasks;
        let commit_result;
        {
            self.diag_fuel(if self.gateway.pending(CommandScope::Building) { "pre_building_pending" } else { "pre_building_free" });
            self.diag_fuel(if self.gateway.pending(CommandScope::Vehicle) { "pre_vehicle_pending" } else { "pre_vehicle_free" });
            let mut backend = GatewayBackend {
                gateway: &mut self.gateway,
                l2: &mut self.l2,
                production: &mut self.production,
                recovered: &mut self.recovered,
                sink,
                f,
                now: f.now,
                bindings,
                raw_submit: BTreeMap::new(),
                leaked_tasks: BTreeMap::new(),
                committed_tasks: BTreeMap::new(),
                rejected_is_failure: true,
            };
            commit_result = self.w15.commit_with_replay(
                &mut backend, FailureMode::Continue, Some(&review_policy as &dyn w15::ReviewReplay<Order>),
            );
            committed_tasks = std::mem::take(&mut backend.committed_tasks);
            raw_submit = std::mem::take(&mut backend.raw_submit);
            leaked_tasks = std::mem::take(&mut backend.leaked_tasks);
        }
        self.diag_fuel("w15_committed");
        for tasks in leaked_tasks.values() {
            self.w15_leaked_tasks.extend(tasks.iter().copied());
        }
        if !leaked_tasks.is_empty() {
            let _ = self.auto_fatal_inconsistencies(f.now);
        }
        for (decision_id, tasks) in &committed_tasks {
            self.w15_receipt_tasks.insert(
                (0, *decision_id),
                tasks.iter().map(|(task, _, _)| *task).collect(),
            );
        }
        let mut outcome_by_id: BTreeMap<u64, CommitOutcome<Order>> = BTreeMap::new();
        let commit_ok = commit_result.is_ok();
        self.diag_fuel(match raw_submit.values().next() {
            Some(Submit::Submitted) => "raw_submitted",
            Some(Submit::Deferred) => "raw_deferred",
            Some(Submit::Denied) => "raw_denied",
            Some(Submit::Duplicate) => "raw_duplicate",
            Some(Submit::Rejected) => "raw_rejected",
            None => "raw_none",
        });
        self.diag_fuel(match &commit_result {
            Ok(r) => match r.outcomes.first() {
                Some(CommitOutcome::Submitted { .. }) => "out_submitted",
                Some(CommitOutcome::Deferred { .. }) => "out_deferred",
                Some(CommitOutcome::Denied { .. }) => "out_denied",
                Some(CommitOutcome::Failed { .. }) => "out_failed",
                None => "out_none",
            },
            Err(_) => "out_err",
        });
        if let Ok(report) = commit_result {
            for outcome in report.outcomes {
                let id = match &outcome {
                    CommitOutcome::Submitted { decision, .. }
                    | CommitOutcome::Deferred { decision }
                    | CommitOutcome::Denied { decision, .. }
                    | CommitOutcome::Failed { decision, .. } => decision.id,
                };
                outcome_by_id.insert(id, outcome);
            }
        }
        let pending = std::mem::take(&mut self.w15_main.pending);
        let mut submitted = 0usize;
        let mut outcomes: BTreeMap<W15CollectToken, DomainCommitOutcome> = BTreeMap::new();
        let mut batch_outcomes: BTreeMap<W15CollectToken, Vec<DomainCommitOutcome>> = BTreeMap::new();
        for (id, p) in pending {
            let committed = committed_tasks.get(&id).cloned();
            let member_count = 1 + p.binding.batch.len();
            let member_outcomes: Vec<DomainCommitOutcome> = if let Some(tasks) = committed.as_ref() {
                if tasks.len() == member_count {
                    tasks.iter().enumerate().map(|(index, (task, revision, ticket))| {
                        DomainCommitOutcome::Submitted {
                            task: *task,
                            revision: *revision,
                            ticket: if index == 0 { *ticket } else { None },
                        }
                    }).collect()
                } else {
                    vec![DomainCommitOutcome::Failed {
                        reason: format!(
                            "batch admission receipt mismatch: got {}, expected {}",
                            tasks.len(), member_count
                        ),
                    }; member_count]
                }
            } else if let Some(outcome) = outcome_by_id.remove(&id) {
                let raw = raw_submit.get(&id).copied();
                let failure = match outcome {
                    CommitOutcome::Deferred { .. } => DomainCommitOutcome::Deferred,
                    CommitOutcome::Denied { reason, .. } => {
                        if raw == Some(Submit::Rejected) {
                            DomainCommitOutcome::Rejected
                        } else {
                            DomainCommitOutcome::Denied { reason }
                        }
                    }
                    CommitOutcome::Failed { reason, .. } => {
                        if raw == Some(Submit::Rejected) {
                            DomainCommitOutcome::Rejected
                        } else {
                            DomainCommitOutcome::Failed { reason }
                        }
                    }
                    CommitOutcome::Submitted { .. } => DomainCommitOutcome::Denied {
                        reason: "submitted without commit receipt".into(),
                    },
                };
                vec![failure; member_count]
            } else {
                let reason = self.w15.rejections().iter().rev()
                    .find(|r| r.id == id)
                    .map(|r| format!("{:?}", r.reason))
                    .unwrap_or_else(|| "not selected".into());
                vec![DomainCommitOutcome::Dropped { reason }; member_count]
            };
            let committed_primary = committed.as_ref()
                .filter(|tasks| tasks.len() == member_count)
                .and_then(|tasks| tasks.first().copied());
            if let Some(token) = p.token {
                outcomes.insert(token, member_outcomes[0].clone());
                batch_outcomes.insert(token, member_outcomes);
            }
            match p.kind {
                MainKind::NewJob { template } => {
                    if let Some((task, revision, _)) = committed_primary {
                        submitted += 1;
                        self.job = Some(template.materialize(task, revision));
                    }
                }
                MainKind::PlaceJob { job, fallback } => {
                    if committed_primary.is_some() {
                        submitted += 1;
                        self.job = Some(job);
                    } else {
                        self.job = Some(Job { paid: true, ..fallback });
                    }
                }
                MainKind::Crate { action } => {
                    if committed_primary.is_some() {
                        submitted += 1;
                    } else {
                        self.rollback_crate_action(action, f.now);
                    }
                }
                MainKind::Domain => {
                    if committed_primary.is_some() { submitted += 1; }
                }
            }
        }
        self.w15_main.last_outcomes = outcomes;
        self.w15_main.last_batch_outcomes = batch_outcomes.clone();
        let intents = std::mem::take(&mut self.w15_main.intents);
        for (token, per_member) in intents {
            let member_outcomes = batch_outcomes.get(&token).cloned().unwrap_or_default();
            for (index, intent) in per_member.into_iter().enumerate() {
                if let Some(mut intent) = intent {
                    if index == 0 && !member_outcomes.is_empty() {
                        intent.on_domain_batch_outcome(self, f, &member_outcomes);
                    }
                    let outcome = member_outcomes.get(index).cloned()
                        .unwrap_or(DomainCommitOutcome::Dropped { reason: "no outcome".into() });
                    intent.on_domain_outcome(self, f, &outcome);
                }
            }
        }
        if commit_ok && !committed_tasks.is_empty() {
            let committed_ids: BTreeSet<u64> = committed_tasks.keys().copied().collect();
            self.w15_cancel_transit_tasks_after_commit(false, &review_policy, &committed_ids);
        }
        if submitted > 0 { Report::Submitted } else { Report::Waiting }
    }

    /// Provisional budget commitment for uncommitted main Queue jobs so
    /// budget-sensitive passes cannot double-spend while main commit is
    /// deferred to the end of the collect phase. Cleared with the batch.
    pub(super) fn w15_provisional_cost(&self) -> i64 {
        let mut total = 0i64;
        for p in self.w15_main.pending.values() {
            total = total.saturating_add(p.provisional_budget);
            if let MainKind::NewJob { template } = &p.kind
                && !template.paid
                && matches!(template.command, Order::Queue(_))
            {
                total = total.saturating_add(template.cost);
            }
        }
        total
    }

    pub(super) fn w15_provisional_commitment(&self, f: &HostSnapshot) -> i64 {
        let mut total = 0i64;
        for p in self.w15_main.pending.values() {
            total = total.saturating_add(p.provisional_budget);
            if let MainKind::NewJob { template } = &p.kind {
                if template.paid { continue; }
                if let Order::Queue(ty) = template.command {
                    let cost = if f.native_production.is_some() {
                        self.production.reserve(
                            CommandScope::Building, ty, template.sent, template.cost, f,
                        )
                    } else {
                        template.cost
                    };
                    total = total.saturating_add(cost);
                }
            }
        }
        total
    }

    pub(super) fn w15_require_cohort(
        &mut self,
        key: impl Into<String>,
        target: ActorId,
        members: BTreeSet<ActorId>,
    ) -> bool {
        self.w15.require_cohort(key, target, members).is_ok()
    }

    pub(super) fn w15_require_cohort_with_standing(
        &mut self,
        key: impl Into<String>,
        target: ActorId,
        members: BTreeSet<ActorId>,
        standing: BTreeSet<ActorId>,
    ) -> bool {
        self.w15.require_cohort_with_standing(key, target, members, standing).is_ok()
    }

    pub(super) fn w15_safety_veto(&mut self, actor: ActorId) {
        self.w15_main.safety_veto.push(actor);
    }

    pub(super) fn w15_domain_outcomes(
        &self,
    ) -> &BTreeMap<W15CollectToken, DomainCommitOutcome> {
        &self.w15_main.last_outcomes
    }

    pub(super) fn w15_domain_outcome(
        &self,
        token: W15CollectToken,
    ) -> Option<&DomainCommitOutcome> {
        self.w15_main.last_outcomes.get(&token)
    }

    /// Outcomes for every TaskSpec of a batch collect (primary first, then
    /// members in TaskSpec order). Single-task collects produce a one-element
    /// slice. Aborted/failed frames report Dropped for every member.
    pub(super) fn w15_domain_batch_outcomes(
        &self,
        token: W15CollectToken,
    ) -> Option<&[DomainCommitOutcome]> {
        self.w15_main.last_batch_outcomes.get(&token).map(|rows| rows.as_slice())
    }

    /// Tasks left active by a failed admission rollback (never silently
    /// leaked). Owner callbacks should reclaim these after Failed outcomes.
    pub fn w15_leaked_task_ids(&self) -> Vec<TaskId> {
        self.w15_leaked_tasks.iter().copied().collect()
    }

    /// Explicit owner/operator reclamation of all leaked admission tasks:
    /// cancel each still-open L2 task, clear matching job slots and empty the
    /// leak ledger. Returns the reclaimed task ids. Does not fabricate Host
    /// compensation; fail-holds stay until release/reconcile.
    pub fn reclaim_w15_leaked_tasks(&mut self) -> Vec<TaskId> {
        let leaked: Vec<TaskId> = self.w15_leaked_tasks.iter().copied().collect();
        let mut reclaimed = Vec::new();
        for id in leaked {
            if self.l2.task(id).is_some_and(|t| !t.state.terminal()) {
                self.l2.cancel(id);
            }
            if self.job.is_some_and(|j| j.id == id) {
                self.job = None;
            }
            if self.defense_job.is_some_and(|j| j.id == id) {
                self.defense_job = None;
            }
            reclaimed.push(id);
        }
        self.w15_leaked_tasks.clear();
        reclaimed
    }

    #[cfg(test)]
    pub(super) fn w15_test_record_leaked_tasks(&mut self, tasks: &[TaskId]) {
        self.w15_leaked_tasks.extend(tasks.iter().copied());
    }

    /// Operator/authoritative reconciliation release for an unresolved
    /// rollback hold (never fabricates host compensation; records explicit
    /// operator reconciliation and releases local claims/task/hold).
    pub fn reconcile_w15_unresolved_rollback(&mut self, actor: ActorId, reason: &str) -> usize {
        let main_ids = self.w15.unresolved_rollback_ids(actor);
        let compat_ids = self.w15_compat.unresolved_rollback_ids(actor);
        let main = self.w15.reconcile_unresolved_rollback(actor, reason);
        let compat = self.w15_compat.reconcile_unresolved_rollback(actor, reason);
        let released = main.max(compat);
        if released > 0 {
            // Operator reconciliation stops every local task admitted by the
            // reconciled receipts (including all members of a batch), plus any
            // remaining open task of this actor. The Host effect remains
            // unknown/uncompensated; no fake fairness/compensation is recorded.
            let mut stale: BTreeSet<TaskId> = BTreeSet::new();
            for id in main_ids {
                if let Some(tasks) = self.w15_receipt_tasks.remove(&(0, id)) {
                    stale.extend(tasks);
                }
            }
            for id in compat_ids {
                if let Some(tasks) = self.w15_receipt_tasks.remove(&(1, id)) {
                    stale.extend(tasks);
                }
            }
            stale.extend(self.l2.open_ids().into_iter()
                .filter(|id| self.l2.task(*id).is_some_and(|t| t.spec.actor == actor)));
            for id in &stale {
                if self.l2.task(*id).is_some_and(|t| !t.state.terminal()) {
                    self.l2.cancel(*id);
                }
            }
            if self.job.is_some_and(|j| stale.contains(&j.id)) {
                self.job = None;
            }
            if self.defense_job.is_some_and(|j| stale.contains(&j.id)) {
                self.defense_job = None;
            }
        }
        let fairness = self.w15.fairness().clone();
        let holds = self.w15.fail_holds().clone();
        self.w15_compat.adopt_policy_state(&fairness, &holds);
        released
    }

    /// Explicit fail-hold inspection/recovery surface for runtime integration
    /// and tests. A held actor is denied at W15 finalize until released after
    /// authoritative recovery/revalidation.
    pub fn w15_fail_holds(&self) -> &BTreeMap<ActorId, w15::FailHold> {
        self.w15.fail_holds()
    }

    pub fn w15_fail_held(&self, actor: ActorId) -> bool {
        self.w15.is_fail_held(actor)
    }

    pub fn release_w15_fail_hold(&mut self, actor: ActorId) -> bool {
        let a = self.w15.release_fail_hold(actor);
        let b = self.w15_compat.release_fail_hold(actor);
        a || b
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{
        Authority, CommandSink, DecisionClaim, Dependency, DiagnosticRecipient, Domain, Fact,
        Proposal, Resource, Submit, TaskId, TaskSpec,
    };
    use crate::ra2::CellKey;
    use crate::ra2::runtime::{
        AuxiliaryLines, Line, Role, ability, economy_ops, front, ground_ops, mobility, specialist,
        theater, w15,
    };
    use crate::ra2::runtime::w15::{
        CommitBackend, EffectReceipt, RollbackOutcome,
    };
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default)]
    struct Sink {
        orders: Vec<(ActorId, Order)>,
        attempts: usize,
        reject: bool,
    }
    impl CommandSink<Order> for Sink {
        fn submit(&mut self, actor: ActorId, action: &Order) -> bool {
            self.attempts += 1;
            if self.reject { return false; }
            self.orders.push((actor, *action));
            true
        }
    }

    fn actor(n: i64) -> ActorId {
        ActorId { session: 1, native: n, incarnation: 1 }
    }

    fn host(now: Tick, actors: &[ActorId]) -> HostSnapshot {
        let mut auth = Authority::default();
        auth.epoch = 1;
        for a in actors {
            auth.allowed.insert((*a, Domain::Forces));
            auth.allowed.insert((*a, Domain::Production));
        }
        HostSnapshot {
            native_production: None,
            stamp: crate::core::snapshot::SnapshotStamp {
                tick: now, revision: now, host_generation: Fact::Unknown,
            },
            own_handles: vec![],
            own_types: vec![],
            auxiliary: AuxiliaryLines::default(),
            native_land: None,
            defense: Default::default(),
            aux_production: Default::default(),
            own_pages: 1,
            autonomous: true,
            power: Some(100),
            now,
            auth,
            assets: vec![],
            offers: vec![],
            cash: 1000,
            line: Line::Empty,
            site: None,
            front: None,
            district: None,
        }
    }

    fn yard(a: ActorId) -> Asset {
        Asset { id: a, ty: 77, role: Role::Yard, cell: CellKey(1), ready: true, radar: false }
    }

    fn queue_spec(a: ActorId, lane: &str) -> TaskSpec<Order> {
        TaskSpec {
            actor: a,
            domain: Domain::Production,
            goal: Order::Queue(77),
            claims: vec![Resource::Shared(lane.into())],
            deadline: 1_000,
            no_progress_limit: 300,
        }
    }

    fn crate_spec(a: ActorId) -> TaskSpec<Order> {
        TaskSpec {
            actor: a,
            domain: Domain::Forces,
            goal: Order::CrateMove { ty: 70, at: CellKey(1), cell: CellKey(2) },
            claims: vec![Resource::Shared("crate.cell:2:2".into())],
            deadline: 1_000,
            no_progress_limit: 300,
        }
    }

    #[test]
    fn runtime_main_batch_collects_two_passes_without_task_or_effect_until_commit() {
        let a = actor(1);
        let b = actor(2);
        let f = host(1, &[a, b]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        assert!(r.w15_collect_new_queue(
            &f, queue_spec(a, "house.building"), 300, 0, yard(a), Order::Queue(77)
        ));
        let order = Order::CrateMove { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let action = CrateAction { actor: b, cell: (2, 2), kind: CrateActionKind::PickupMove };
        assert!(r.w15_collect_crate(&f, action, order, None, crate_spec(b)));
        assert_eq!(r.w15_main.pending.len(), 2);
        assert_eq!(sink.attempts, 0);
        assert!(r.l2.task_ids().is_empty(), "collect must not create tasks");
        assert!(r.l2.active_ids().is_empty());
        assert_eq!(r.l2.reservation_count(), 0, "collect stages no L2 reservation before W15 resolves");
        assert!(r.l2.holder(&Resource::Actor(a)).is_none());
        assert!(r.l2.holder(&Resource::Actor(b)).is_none());
        assert!(r.w15.decisions().is_empty());

        let report = r.w15_commit_main(&f, &mut sink);
        assert_eq!(report, Report::Submitted);
        assert_eq!(sink.attempts, 2);
        assert_eq!(sink.orders.len(), 2);
        assert_eq!(r.l2.reservation_count(), 0);
        assert_eq!(r.l2.active_ids().len(), 2);
        let queue_task = r.l2.holder(&Resource::Actor(a)).expect("queue task leased only at commit");
        let crate_task = r.l2.holder(&Resource::Actor(b)).expect("crate task leased only at commit");
        assert_eq!(r.l2.task(queue_task).unwrap().spec.goal, Order::Queue(77));
        assert_eq!(r.l2.task(crate_task).unwrap().spec.goal, order);
        assert!(sink.orders.iter().any(|(who, o)| *who == a && *o == Order::Queue(77)));
        assert!(sink.orders.iter().any(|(who, o)| *who == b && *o == order));
        assert!(r.job.is_some_and(|j| j.id == queue_task && j.command == Order::Queue(77)));
        assert!(r.w15_main.is_empty());
        assert_eq!(r.w15.fairness().wins(a), 1);
        assert_eq!(r.w15.fairness().wins(b), 1);
        assert!(r.gateway.audit().is_some_and(|audit| audit.submitted == 2));
    }

    #[test]
    fn runtime_reservation_conflict_blocks_loser_before_task_or_lease() {
        let a = actor(1);
        let b = actor(2);
        let f = host(1, &[a, b]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        assert!(r.w15_collect_new_queue(
            &f, queue_spec(a, "house.building"), 300, 0, yard(a), Order::Queue(77)
        ));
        // Both competing asks are collected; first-come L2 reserve no longer
        // suppresses W15 rank/fairness/claim arbitration.
        assert!(r.w15_collect_new_queue(
            &f, queue_spec(b, "house.building"), 300, 0, yard(b), Order::Queue(77)
        ));
        assert_eq!(r.w15_main.pending.len(), 2);
        assert_eq!(r.l2.reservation_count(), 0);
        assert!(r.l2.task_ids().is_empty());
        assert_eq!(sink.attempts, 0);
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.orders.len(), 1);
        assert_eq!(sink.orders[0].0, a);
        let winner = r.l2.holder(&Resource::Shared("house.building".into())).unwrap();
        assert_eq!(r.l2.holder(&Resource::Actor(a)), Some(winner));
        assert!(r.l2.holder(&Resource::Actor(b)).is_none());
        assert_eq!(r.l2.reservation_count(), 0);
    }

    #[test]
    fn runtime_commit_failure_fail_holds_actor_and_release_recovers() {
        let a = actor(1);
        let f = host(1, &[a]);
        let mut r = Runtime::new(1, 1, 1);
        let mut reject = Sink { reject: true, ..Default::default() };
        r.w15_begin_frame(&f).unwrap();
        assert!(r.w15_collect_new_queue(
            &f, queue_spec(a, "house.building"), 300, 0, yard(a), Order::Queue(77)
        ));
        assert_eq!(r.w15_commit_main(&f, &mut reject), Report::Waiting);
        assert_eq!(reject.attempts, 1);
        assert!(reject.orders.is_empty());
        assert!(r.w15_fail_held(a));
        assert!(matches!(
            r.w15_fail_holds().get(&a).map(|h| &h.reason),
            Some(w15::FailHoldReason::CommitFailed(_))
        ));
        assert!(r.l2.active_ids().is_empty(), "failed commit cancels promoted task");
        assert!(r.l2.holder(&Resource::Actor(a)).is_none());
        assert!(r.l2.holder(&Resource::Shared("house.building".into())).is_none());
        assert_eq!(r.l2.reservation_count(), 0);
        assert!(r.job.is_none());

        let f2 = host(2, &[a]);
        r.w15_begin_frame(&f2).unwrap();
        assert!(r.w15_collect_new_queue(
            &f2, queue_spec(a, "house.building"), 300, 0, yard(a), Order::Queue(77)
        ));
        let mut accept = Sink::default();
        assert_eq!(r.w15_commit_main(&f2, &mut accept), Report::Waiting);
        assert_eq!(accept.attempts, 0, "fail-held actor is dropped at W15 finalize");
        assert!(r.l2.active_ids().is_empty());
        assert_eq!(r.l2.reservation_count(), 0);
        assert!(r.w15_fail_held(a));

        // Automatic recovery: the finite hold horizon expires on a later
        // frame without any production caller manually releasing it.
        let f3 = host(100, &[a]);
        r.w15_begin_frame(&f3).unwrap();
        assert!(!r.w15_fail_held(a), "fail-hold auto-expires after its horizon");
        assert!(!r.release_w15_fail_hold(a));
        assert!(r.w15_collect_new_queue(
            &f3, queue_spec(a, "house.building"), 300, 0, yard(a), Order::Queue(77)
        ));
        assert_eq!(r.w15_commit_main(&f3, &mut accept), Report::Submitted);
        assert_eq!(accept.orders.len(), 1);
        assert_eq!(r.l2.active_ids().len(), 1);
        assert!(r.w15_fail_holds().is_empty());
    }

    #[test]
    fn runtime_w15_early_exit_does_not_overwrite_main_policy_state() {
        let a = actor(1);
        let f = host(1, &[a]);
        let mut r = Runtime::new(1, 1, 1);
        let mut accept = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        assert!(r.w15_collect_new_queue(
            &f, queue_spec(a, "house.building"), 300, 0, yard(a), Order::Queue(77)
        ));
        assert_eq!(r.w15_commit_main(&f, &mut accept), Report::Submitted);
        assert_eq!(r.w15.fairness().wins(a), 1);
        let _ = r.observe_rule_version(1, Some(0xAAAA), true);
        let _ = r.observe_rule_version(2, None, false);
        let f2 = host(2, &[a]);
        let mut sink = Sink::default();
        let res = r.w15_submit_order_compat_test(
            Proposal {
                task: TaskId(0), revision: 0, actor: a, domain: Domain::Production,
                action: Order::Queue(77),
            },
            &f2, &mut sink,
        );
        assert_eq!(res, Submit::Denied);
        assert_eq!(sink.attempts, 0);
        assert_eq!(r.w15.fairness().wins(a), 1, "early exit must keep main fairness");

        // A main fail-hold must also survive an early-exit compat call.
        let mut r = Runtime::new(1, 1, 1);
        let mut reject = Sink { reject: true, ..Default::default() };
        r.w15_begin_frame(&f).unwrap();
        assert!(r.w15_collect_new_queue(
            &f, queue_spec(a, "house.building"), 300, 0, yard(a), Order::Queue(77)
        ));
        assert_eq!(r.w15_commit_main(&f, &mut reject), Report::Waiting);
        assert!(r.w15_fail_held(a));
        let _ = r.observe_rule_version(1, Some(0xAAAA), true);
        let _ = r.observe_rule_version(2, None, false);
        let mut sink = Sink::default();
        let res = r.w15_submit_order_compat_test(
            Proposal {
                task: TaskId(0), revision: 0, actor: a, domain: Domain::Production,
                action: Order::Queue(77),
            },
            &f2, &mut sink,
        );
        assert_eq!(res, Submit::Denied);
        assert!(r.w15_fail_held(a), "early exit must keep main fail-hold");
        assert_eq!(sink.attempts, 0);
    }

    fn task_for(r: &mut Runtime, f: &HostSnapshot, a: ActorId, action: Order,
        claims: Vec<Resource>) -> TaskId {
        r.l2.assign(TaskSpec {
            actor: a, domain: Domain::Forces, goal: action, claims,
            deadline: f.now.saturating_add(100), no_progress_limit: 100,
        }, &f.auth, f.now).unwrap()
    }

    #[test]
    fn runtime_w15_final_filters_runtime_rule_fatal_ballistic_handoff() {
        let a = actor(1);
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };

        // Rule gate: Unknown/Updating after a digest denies before any effect.
        let f = host(1, &[a]);
        let mut r = Runtime::new(1, 1, 1);
        let _ = r.observe_rule_version(1, Some(0xAAAA), true);
        let _ = r.observe_rule_version(2, None, false);
        let mut sink = Sink::default();
        let res = r.w15_submit_order_compat_test(
            Proposal { task: TaskId(0), revision: 0, actor: a, domain: Domain::Forces, action: stop },
            &f, &mut sink,
        );
        assert_eq!(res, Submit::Denied);
        assert_eq!(sink.attempts, 0);

        // FATAL dependency quarantine (actor/shared) denies only affected work.
        let f = host(1, &[a]);
        let mut r = Runtime::new(1, 1, 1);
        r.record_fatal_conflict(
            1,
            DecisionClaim::l1("left", [Dependency::Actor(a), Dependency::Shared("lane".into())], "ev"),
            DecisionClaim::l1("right", [Dependency::Actor(a)], "ev"),
            [DiagnosticRecipient::Safety],
            None,
        ).unwrap();
        let task = task_for(&mut r, &f, a, stop, vec![Resource::Shared("lane".into())]);
        let mut sink = Sink::default();
        let res = r.w15_submit_order_compat_test(
            Proposal { task, revision: 1, actor: a, domain: Domain::Forces, action: stop },
            &f, &mut sink,
        );
        assert_eq!(res, Submit::Denied);
        assert_eq!(sink.attempts, 0);

        // Ballistic safety facts deny ordinary orders but allow EvadeGround.
        let mut ballistic_host = host(1, &[a]);
        ballistic_host.aux_production.ground_ops = Some(ground_ops::Frame {
            at: 1, scene: true, strikes_checked: true, strikes_complete: true,
            ballistic: vec![ground_ops::BallisticPlan {
                actor: a, ty: 70,
                at: front::rotation::Post { cell: CellKey(1), xy: (1, 1) },
                covered: true, unknown: false, partial: false,
                guided: false, timing_unknown: false, timely: None, deadline: None,
                deployed: false, move_to: None,
            }],
            ..Default::default()
        });
        let mut r = Runtime::new(1, 1, 1);
        let task = task_for(&mut r, &ballistic_host, a, stop, vec![]);
        let mut sink = Sink::default();
        let res = r.w15_submit_order_compat_test(
            Proposal { task, revision: 1, actor: a, domain: Domain::Forces, action: stop },
            &ballistic_host, &mut sink,
        );
        assert_eq!(res, Submit::Denied);
        assert_eq!(sink.attempts, 0);

        let mut r = Runtime::new(1, 1, 1);
        let evade = Order::EvadeGround {
            ty: 70, at: CellKey(1),
            source: ground_ops::projectile_source(),
            post: front::rotation::Post { cell: CellKey(3), xy: (3, 1) },
        };
        let task = task_for(&mut r, &ballistic_host, a, evade, vec![]);
        let mut sink = Sink::default();
        let res = r.w15_submit_order_compat_test(
            Proposal { task, revision: 1, actor: a, domain: Domain::Forces, action: evade },
            &ballistic_host, &mut sink,
        );
        assert_eq!(res, Submit::Submitted);
        assert_eq!(sink.attempts, 1);

        // Factory handoff final filter denies the held actor.
        let mut handoff_host = host(1, &[a]);
        handoff_host.aux_production.economy = Some(economy_ops::Frame {
            at: 1,
            handoffs: vec![(a.native, 0)],
            ..Default::default()
        });
        let mut r = Runtime::new(1, 1, 1);
        let task = task_for(&mut r, &handoff_host, a, stop, vec![]);
        let mut sink = Sink::default();
        let res = r.w15_submit_order_compat_test(
            Proposal { task, revision: 1, actor: a, domain: Domain::Forces, action: stop },
            &handoff_host, &mut sink,
        );
        assert_eq!(res, Submit::Denied);
        assert_eq!(sink.attempts, 0);
    }

    #[test]
    fn runtime_main_batch_permission_drop_releases_reservation_and_rolls_back_crate() {
        let a = actor(1);
        let b = actor(2);
        let mut f = host(1, &[a, b]);
        f.aux_production.economy = Some(economy_ops::Frame {
            at: 1,
            handoffs: vec![(a.native, 0), (b.native, 0)],
            ..Default::default()
        });
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        assert!(r.w15_collect_new_queue(
            &f, queue_spec(a, "house.building"), 300, 0, yard(a), Order::Queue(77)
        ));
        let action = CrateAction { actor: b, cell: (2, 2), kind: CrateActionKind::PickupMove };
        let order = Order::CrateMove { ty: 70, at: CellKey(1), cell: CellKey(2) };
        assert!(r.w15_collect_crate(&f, action, order, None, crate_spec(b)));
        assert_eq!(r.l2.reservation_count(), 0);
        assert!(r.l2.task_ids().is_empty());
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Waiting);
        assert_eq!(sink.attempts, 0);
        assert!(r.l2.task_ids().is_empty());
        assert!(r.l2.active_ids().is_empty());
        assert_eq!(r.l2.reservation_count(), 0);
        assert!(r.job.is_none());
    }

    type OutcomeLog = Rc<RefCell<Vec<(&'static str, DomainCommitOutcome)>>>;

    struct Recorder {
        label: &'static str,
        log: OutcomeLog,
    }

    impl Recorder {
        fn new(label: &'static str, log: OutcomeLog) -> Self {
            Self { label, log }
        }
    }

    impl DomainIntent for Recorder {
        fn on_domain_outcome(
            &mut self,
            _runtime: &mut Runtime,
            _f: &HostSnapshot,
            outcome: &DomainCommitOutcome,
        ) {
            self.log.borrow_mut().push((self.label, outcome.clone()));
        }
    }

    struct BatchRecorder {
        label: &'static str,
        log: OutcomeLog,
        batches: Rc<RefCell<Vec<Vec<DomainCommitOutcome>>>>,
    }

    impl DomainIntent for BatchRecorder {
        fn on_domain_outcome(
            &mut self,
            _runtime: &mut Runtime,
            _f: &HostSnapshot,
            outcome: &DomainCommitOutcome,
        ) {
            self.log.borrow_mut().push((self.label, outcome.clone()));
        }
        fn on_domain_batch_outcome(
            &mut self,
            _runtime: &mut Runtime,
            _f: &HostSnapshot,
            outcomes: &[DomainCommitOutcome],
        ) {
            self.batches.borrow_mut().push(outcomes.to_vec());
        }
    }

    fn options() -> DomainCollectOptions {
        DomainCollectOptions::default()
    }

    fn new_task(a: ActorId, goal: Order, claims: Vec<Resource>, lane: &str) -> TaskSpec<Order> {
        let mut claims = claims;
        if !lane.is_empty() {
            claims.push(Resource::Shared(lane.into()));
        }
        TaskSpec {
            actor: a,
            domain: Domain::Forces,
            goal,
            claims,
            deadline: 1_000,
            no_progress_limit: 100,
        }
    }

    #[test]
    fn runtime_domain_batch_collects_two_passes_across_actors_before_any_effect() {
        let a = actor(1);
        let b = actor(2);
        let f = host(1, &[a, b]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        let log: OutcomeLog = Default::default();
        r.w15_begin_frame(&f).unwrap();
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let mov = Order::CrateMove { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let ta = match r.w15_collect_new_task(
            &f,
            w15::passes::RUNTIME_STEP,
            new_task(a, stop, vec![], "lane"),
            &BTreeSet::new(),
            options(),
            Box::new(Recorder::new("a", log.clone())),
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected collected a: {other:?}"),
        };
        let tb = match r.w15_collect_new_task(
            &f,
            w15::passes::CRATE_ASSIST,
            new_task(b, mov, vec![], "lane"),
            &BTreeSet::new(),
            options(),
            Box::new(Recorder::new("b", log.clone())),
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected collected b: {other:?}"),
        };
        assert_eq!(r.w15_main.pending.len(), 2);
        assert!(r.l2.task_ids().is_empty(), "collect creates no permanent task");
        assert!(r.l2.active_ids().is_empty());
        assert_eq!(r.l2.reservation_count(), 0, "no first-come L2 reserve at collect");
        assert_eq!(sink.attempts, 0, "collect must emit no host command");
        assert!(log.borrow().is_empty(), "intents run only at outcome");
        assert!(r.w15.decisions().is_empty());

        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.attempts, 1);
        assert_eq!(sink.orders, vec![(a, stop)]);
        let task_a = r.l2.holder(&Resource::Actor(a)).expect("winner leased at commit");
        assert_eq!(r.l2.holder(&Resource::Shared("lane".into())), Some(task_a));
        assert!(r.l2.holder(&Resource::Actor(b)).is_none());
        assert_eq!(r.l2.active_ids(), vec![task_a]);
        assert_eq!(r.l2.reservation_count(), 0);
        assert!(r.w15_domain_outcome(ta).is_some_and(|o| matches!(
            o, DomainCommitOutcome::Submitted { task, revision, .. }
            if *task == task_a && *revision == 1
        )));
        assert!(matches!(
            r.w15_domain_outcome(tb),
            Some(DomainCommitOutcome::Dropped { .. })
        ));
        let recorded = log.borrow();
        assert_eq!(recorded.len(), 2);
        assert!(recorded.iter().any(|(label, o)| *label == "a"
            && matches!(o, DomainCommitOutcome::Submitted { task, .. } if *task == task_a)));
        assert!(recorded.iter().any(|(label, o)| *label == "b"
            && matches!(o, DomainCommitOutcome::Dropped { .. })));
    }

    #[test]
    fn runtime_domain_existing_task_binding_commits_exact_task_revision() {
        let c = actor(3);
        let f = host(1, &[c]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        let log: OutcomeLog = Default::default();
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let old = task_for(&mut r, &f, c, stop, vec![Resource::Shared("lane".into())]);
        assert_eq!(r.l2.task(old).unwrap().revision, 1);
        r.w15_begin_frame(&f).unwrap();
        let token = match r.w15_collect_existing_task(
            &f,
            w15::passes::RUNTIME_STEP,
            Proposal { task: old, revision: 1, actor: c, domain: Domain::Forces, action: stop },
            options(),
            Box::new(Recorder::new("existing", log.clone())),
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected collected existing: {other:?}"),
        };
        assert_eq!(r.l2.task_ids(), vec![old]);
        assert_eq!(r.l2.active_ids(), vec![old]);
        assert_eq!(sink.attempts, 0);
        assert!(log.borrow().is_empty());
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.attempts, 1);
        assert_eq!(sink.orders, vec![(c, stop)]);
        assert_eq!(r.l2.task_ids(), vec![old], "existing binding creates no new task");
        assert_eq!(r.l2.holder(&Resource::Actor(c)), Some(old));
        assert!(r.w15_domain_outcome(token).is_some_and(|o| matches!(
            o, DomainCommitOutcome::Submitted { task, revision, .. }
            if *task == old && *revision == 1
        )));
        let recorded = log.borrow();
        assert_eq!(recorded.len(), 1);
        assert!(matches!(recorded[0].1, DomainCommitOutcome::Submitted { task, .. } if task == old));
    }

    #[test]
    fn runtime_safety_plan_prepends_and_replaces_ordinary_winners() {
        // (A) Cross-actor: safety prepend preempts an earlier ordinary winner
        // and hard-removes its conflicting shared-claim command.
        let a = actor(1);
        let b = actor(2);
        let f = host(1, &[a, b]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        let log: OutcomeLog = Default::default();
        r.w15_begin_frame(&f).unwrap();
        let fallback = Order::FallBack {
            ty: 70,
            post: front::rotation::Post { cell: CellKey(2), xy: (2, 1) },
        };
        let evade = Order::EvadeGround {
            ty: 70,
            at: CellKey(1),
            source: ground_ops::projectile_source(),
            post: front::rotation::Post { cell: CellKey(3), xy: (3, 1) },
        };
        let mut ordinary_opts = options();
        ordinary_opts.protected = true;
        let tb = match r.w15_collect_new_task(
            &f,
            w15::passes::RUNTIME_STEP,
            new_task(b, fallback, vec![], "safety.lane"),
            &BTreeSet::new(),
            ordinary_opts,
            Box::new(Recorder::new("ordinary-b", log.clone())),
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected collected ordinary b: {other:?}"),
        };
        let ta = match r.w15_collect_safety_new(
            &f,
            w15::passes::SAFETY_EVADE,
            new_task(a, evade, vec![], "safety.lane"),
            &BTreeSet::new(),
            options(),
            Box::new(Recorder::new("safety-a", log.clone())),
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected collected safety a: {other:?}"),
        };
        assert_eq!(sink.attempts, 0);
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.attempts, 1);
        assert_eq!(sink.orders, vec![(a, evade)], "safety urgent goes first; b preempted");
        assert_eq!(r.l2.active_ids().len(), 1);
        assert!(r.l2.holder(&Resource::Actor(a)).is_some());
        assert!(r.l2.holder(&Resource::Actor(b)).is_none());
        assert!(r.w15.disengagement_allowed(a, &evade));
        assert!(!r.w15.disengagement_allowed(a, &fallback),
            "disengagement is exact actor+order scoped");
        assert!(r.w15.decisions().iter().any(|d| d.actor == a
            && d.order == evade
            && d.origin == crate::ra2::runtime::arbiter::DecisionOrigin::Review));
        assert!(r.w15_domain_outcome(ta).is_some_and(|o| matches!(
            o, DomainCommitOutcome::Submitted { .. })));
        assert!(matches!(
            r.w15_domain_outcome(tb),
            Some(DomainCommitOutcome::Dropped { .. })
        ));

        // (B) Same-actor ordinary winner replacement: ordinary ask collected
        // first at equal rank/claims, safety replacement still replaces it.
        let c = actor(3);
        let f = host(1, &[c]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        let ordinary = match r.w15_collect_new_task(
            &f,
            w15::passes::RUNTIME_STEP,
            new_task(c, fallback, vec![], "safety.lane2"),
            &BTreeSet::new(),
            options(),
            Box::new(Recorder::new("ordinary-c", log.clone())),
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected ordinary c: {other:?}"),
        };
        let safety = match r.w15_collect_safety_new(
            &f,
            w15::passes::SAFETY_EVADE,
            new_task(c, evade, vec![], "safety.lane2"),
            &BTreeSet::new(),
            options(),
            Box::new(Recorder::new("safety-c", log.clone())),
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected safety c: {other:?}"),
        };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.orders, vec![(c, evade)]);
        assert_eq!(r.l2.active_ids().len(), 1);
        assert!(r.w15.disengagement_allowed(c, &evade));
        assert!(matches!(
            r.w15_domain_outcome(ordinary),
            Some(DomainCommitOutcome::Dropped { .. })
        ));
        assert!(r.w15_domain_outcome(safety).is_some_and(|o| matches!(
            o, DomainCommitOutcome::Submitted { .. })));

        // (C) Explicit safety veto drops the ordinary winner with no replacement.
        let d = actor(4);
        let f = host(1, &[d]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        let td = match r.w15_collect_new_task(
            &f,
            w15::passes::RUNTIME_STEP,
            new_task(d, fallback, vec![], "safety.lane3"),
            &BTreeSet::new(),
            options(),
            Box::new(Recorder::new("vetoed-d", log.clone())),
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected collected d: {other:?}"),
        };
        r.w15_safety_veto(d);
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Waiting);
        assert_eq!(sink.attempts, 0);
        assert!(r.l2.task_ids().is_empty());
        assert!(r.l2.active_ids().is_empty());
        assert!(matches!(
            r.w15_domain_outcome(td),
            Some(DomainCommitOutcome::Dropped { .. })
        ));
    }

    #[test]
    fn runtime_commit_failure_restores_replaced_old_task_and_notifies_intent() {
        let a = actor(1);
        let f1 = host(1, &[a]);
        let mut r = Runtime::new(1, 1, 1);
        let old_order = Order::CrateMove { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let old = task_for(&mut r, &f1, a, old_order, vec![Resource::Shared("lane".into())]);
        assert_eq!(r.l2.task(old).unwrap().revision, 1);
        let f2 = host(2, &[a]);
        let mut sink = Sink { reject: true, ..Default::default() };
        let log: OutcomeLog = Default::default();
        r.w15_begin_frame(&f2).unwrap();
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let token = match r.w15_collect_new_task(
            &f2,
            w15::passes::RUNTIME_STEP,
            new_task(a, stop, vec![], "lane"),
            &BTreeSet::from([old]),
            options(),
            Box::new(Recorder::new("replacement", log.clone())),
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected collected replacement: {other:?}"),
        };
        assert_eq!(r.l2.task_ids(), vec![old], "old task stays untouched until commit");
        assert_eq!(r.w15_commit_main(&f2, &mut sink), Report::Waiting);
        assert_eq!(sink.attempts, 1);
        let restored = r.l2.task(old).expect("old task restored");
        assert_eq!(restored.state, TaskState::Assigned);
        assert_eq!(restored.revision, 1, "admission rollback preserves revision");
        assert_eq!(restored.end, None);
        assert_eq!(restored.spec.goal, old_order);
        assert_eq!(r.l2.holder(&Resource::Actor(a)), Some(old));
        assert_eq!(r.l2.holder(&Resource::Shared("lane".into())), Some(old));
        assert_eq!(r.l2.active_ids(), vec![old]);
        let stubs: Vec<TaskId> = r.l2.task_ids().into_iter().filter(|id| *id != old).collect();
        assert_eq!(stubs.len(), 1, "failed replacement leaves a cancelled stub");
        let stub = r.l2.task(stubs[0]).unwrap();
        assert_eq!(stub.state, TaskState::Cancelled);
        assert_eq!(stub.end, Some(crate::core::EndReason::Cancelled));
        assert!(!stub.state.active());
        assert_eq!(stub.spec.goal, stop);
        assert_eq!(r.l2.reservation_count(), 0);
        assert!(r.w15_fail_held(a));
        assert!(matches!(
            r.w15_domain_outcome(token),
            Some(DomainCommitOutcome::Rejected)
        ));
        let recorded = log.borrow();
        assert_eq!(recorded.len(), 1);
        assert!(matches!(recorded[0].1, DomainCommitOutcome::Rejected));
        assert!(r.job.is_none());
    }

    #[test]
    fn runtime_gateway_backend_rollback_is_unresolved_for_old_or_unknown_receipt() {
        let a = actor(1);
        let f = host(1, &[a]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        let mut backend = GatewayBackend {
            gateway: &mut r.gateway,
            l2: &mut r.l2,
            production: &mut r.production,
            recovered: &mut r.recovered,
            sink: &mut sink,
            f: &f,
            now: 1,
            bindings: BTreeMap::new(),
            raw_submit: BTreeMap::new(),
            leaked_tasks: BTreeMap::new(),
            committed_tasks: BTreeMap::new(),
            rejected_is_failure: true,
        };
        // A receipt committed by an earlier frame/backend instance (or an
        // unknown one) must never be assumed compensated by an empty local map.
        let receipt = EffectReceipt {
            decision_id: 999,
            actor: a,
            ticket: Some(1),
            effect_seq: 1,
        };
        let outcome = <GatewayBackend<'_, Sink> as CommitBackend<Order>>::rollback(
            &mut backend,
            &receipt,
        );
        assert!(matches!(outcome, RollbackOutcome::Unresolved { .. }));
    }

    #[test]
    fn runtime_domain_batch_cohort_fails_closed_and_notifies_intent() {
        let a = actor(1);
        let b = actor(2);
        let f = host(1, &[a, b]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        let log: OutcomeLog = Default::default();
        r.w15_begin_frame(&f).unwrap();
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let mut opt = options();
        opt.cohort = Some(w15::CohortMember { key: "strike".into(), target: a });
        let token = match r.w15_collect_new_task(
            &f,
            w15::passes::RUNTIME_STEP,
            new_task(a, stop, vec![], "cohort.lane"),
            &BTreeSet::new(),
            opt,
            Box::new(Recorder::new("cohort-a", log.clone())),
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected collected cohort a: {other:?}"),
        };
        assert!(r.w15_require_cohort("strike", a, BTreeSet::from([a, b])));
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Waiting);
        assert_eq!(sink.attempts, 0);
        assert!(r.l2.task_ids().is_empty());
        assert!(r.l2.active_ids().is_empty());
        assert_eq!(r.l2.reservation_count(), 0);
        assert!(matches!(
            r.w15_domain_outcome(token),
            Some(DomainCommitOutcome::Dropped { reason }) if reason.contains("Cohort")
        ));
        let recorded = log.borrow();
        assert_eq!(recorded.len(), 1);
        assert!(matches!(recorded[0].1, DomainCommitOutcome::Dropped { .. }));
    }

    #[test]
    fn runtime_operator_reconcile_releases_rollback_held_local_task_and_frame() {
        let a = actor(1);
        let f = host(1, &[a]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        assert!(r.w15_collect_new_queue(
            &f, queue_spec(a, "house.building"), 300, 0, yard(a), Order::Queue(77)
        ));
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        let task = r.l2.holder(&Resource::Actor(a)).unwrap();
        assert!(r.l2.task(task).unwrap().state.active());
        {
            let mut backend = GatewayBackend {
                gateway: &mut r.gateway,
                l2: &mut r.l2,
                production: &mut r.production,
                recovered: &mut r.recovered,
                sink: &mut sink,
                f: &f,
                now: 1,
                bindings: BTreeMap::new(),
                raw_submit: BTreeMap::new(),
                leaked_tasks: BTreeMap::new(),
                committed_tasks: BTreeMap::new(),
                rejected_is_failure: true,
            };
            let rb = r.w15.rollback(&mut backend, "operator cancel").unwrap();
            assert_eq!(rb.unresolved.len(), 1);
            assert!(rb.rolled_back.is_empty());
        }
        assert!(r.w15.has_unresolved_rollbacks());
        assert_eq!(r.w15.lifecycle(), w15::Lifecycle::RollbackHeld);
        assert!(r.l2.task(task).unwrap().state.active());
        let f_pre = host(2, &[a]);
        assert!(r.w15_begin_frame(&f_pre).is_err(), "fail closed while host effect is unresolved");

        let released = r.reconcile_w15_unresolved_rollback(a, "operator reconciled");
        assert_eq!(released, 1);
        assert!(!r.w15.has_unresolved_rollbacks());
        assert!(!r.w15_fail_held(a));
        assert_eq!(r.l2.task(task).unwrap().state, TaskState::Cancelled);
        assert_eq!(r.l2.holder(&Resource::Actor(a)), None);
        assert_eq!(r.l2.holder(&Resource::Shared("house.building".into())), None);
        assert!(r.job.is_none());
        assert_eq!(r.w15.fairness().wins(a), 1, "reconciliation does not fabricate compensation");
        r.w15_begin_frame(&f_pre).unwrap();
        assert_eq!(r.w15.lifecycle(), w15::Lifecycle::Collecting);
    }

    fn batch_spec(
        a: ActorId,
        goal: Order,
        claims: Vec<Resource>,
        deadline: Tick,
    ) -> TaskSpec<Order> {
        TaskSpec {
            actor: a,
            domain: Domain::Forces,
            goal,
            claims,
            deadline,
            no_progress_limit: 100,
        }
    }

    #[test]
    fn runtime_multi_task_batch_admits_all_members_with_one_sink_and_per_member_callbacks() {
        let a = actor(1);
        let b = actor(2);
        let c = actor(3);
        let f = host(1, &[a, b, c]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        let log: OutcomeLog = Default::default();
        let batches: Rc<RefCell<Vec<Vec<DomainCommitOutcome>>>> = Default::default();
        r.w15_begin_frame(&f).unwrap();
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let mov = Order::CrateMove { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let tasks = vec![
            (
                batch_spec(a, stop, vec![Resource::Shared("batch.lane".into())], 1_000),
                stop,
                Some(Box::new(BatchRecorder {
                    label: "a", log: log.clone(), batches: batches.clone(),
                }) as Box<dyn DomainIntent>),
            ),
            (
                batch_spec(b, mov, vec![], 1_000),
                mov,
                Some(Box::new(Recorder::new("b", log.clone())) as Box<dyn DomainIntent>),
            ),
            (
                batch_spec(c, mov, vec![], 1_000),
                mov,
                Some(Box::new(Recorder::new("c", log.clone())) as Box<dyn DomainIntent>),
            ),
        ];
        let token = match r.w15_collect_new_tasks(
            &f, w15::passes::RUNTIME_STEP, tasks, &BTreeSet::new(), options(),
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected collected batch: {other:?}"),
        };
        assert_eq!(r.w15_main.pending.len(), 1, "one W15 candidate for the whole batch");
        assert!(r.l2.task_ids().is_empty(), "collect creates no tasks");
        assert!(r.l2.active_ids().is_empty());
        assert_eq!(r.l2.reservation_count(), 0);
        assert_eq!(sink.attempts, 0);
        assert!(log.borrow().is_empty());
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.attempts, 1, "only the primary order is submitted to Host");
        assert_eq!(sink.orders, vec![(a, stop)]);
        let task_a = r.l2.holder(&Resource::Actor(a)).expect("primary admitted");
        let task_b = r.l2.holder(&Resource::Actor(b)).expect("member b admitted");
        let task_c = r.l2.holder(&Resource::Actor(c)).expect("member c admitted");
        assert_eq!(r.l2.task_ids().len(), 3);
        assert_eq!(r.l2.active_ids().len(), 3);
        assert_eq!(r.l2.task(task_a).unwrap().spec.goal, stop);
        assert_eq!(r.l2.task(task_b).unwrap().spec.goal, mov);
        assert_eq!(r.l2.task(task_c).unwrap().spec.goal, mov);
        assert_eq!(r.l2.holder(&Resource::Shared("batch.lane".into())), Some(task_a));
        assert_eq!(r.l2.reservation_count(), 0);
        let outs = r.w15_domain_batch_outcomes(token).expect("batch outcomes").to_vec();
        assert_eq!(outs.len(), 3);
        assert!(matches!(
            outs[0],
            DomainCommitOutcome::Submitted { task, revision: 1, .. } if task == task_a
        ));
        assert!(matches!(
            outs[1],
            DomainCommitOutcome::Submitted { task, revision: 1, ticket: None }
                if task == task_b
        ));
        assert!(matches!(
            outs[2],
            DomainCommitOutcome::Submitted { task, revision: 1, ticket: None }
                if task == task_c
        ));
        assert_eq!(r.w15_domain_outcome(token), Some(&outs[0]));
        let logged_batches = batches.borrow();
        assert_eq!(logged_batches.len(), 1, "batch hook fires once on primary intent");
        assert_eq!(logged_batches[0], outs);
        let recorded = log.borrow();
        assert_eq!(recorded.len(), 3);
        assert_eq!(recorded.iter().map(|(label, _)| *label).collect::<Vec<_>>(), vec!["a", "b", "c"]);
        assert!(matches!(recorded[0].1, DomainCommitOutcome::Submitted { task, .. } if task == task_a));
        assert!(matches!(recorded[1].1, DomainCommitOutcome::Submitted { task, .. } if task == task_b));
        assert!(matches!(recorded[2].1, DomainCommitOutcome::Submitted { task, .. } if task == task_c));
    }

    #[test]
    fn runtime_multi_task_batch_member_conflict_and_l2_conflict_fail_closed() {
        let a = actor(1);
        let b = actor(2);
        let c = actor(3);
        let f = host(1, &[a, b, c]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        let log: OutcomeLog = Default::default();
        r.w15_begin_frame(&f).unwrap();
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let mov = Order::CrateMove { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let fallback = Order::FallBack {
            ty: 70,
            post: front::rotation::Post { cell: CellKey(4), xy: (4, 1) },
        };
        // Higher-ranked ordinary c holds the shared member claim in W15: the
        // complete batch (primary a too) must lose closed, no partial a task.
        let single = match r.w15_collect_new_task(
            &f,
            w15::passes::RUNTIME_STEP,
            batch_spec(c, fallback, vec![Resource::Shared("member.lane".into())], 1_000),
            &BTreeSet::new(),
            options(),
            Box::new(Recorder::new("c", log.clone())),
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected collected c: {other:?}"),
        };
        let batch = vec![
            (
                batch_spec(a, stop, vec![], 1_000),
                stop,
                Some(Box::new(Recorder::new("a", log.clone())) as Box<dyn DomainIntent>),
            ),
            (
                batch_spec(b, mov, vec![Resource::Shared("member.lane".into())], 1_000),
                mov,
                Some(Box::new(Recorder::new("b", log.clone())) as Box<dyn DomainIntent>),
            ),
        ];
        let rejected_batch = match r.w15_collect_new_tasks(
            &f, w15::passes::RUNTIME_STEP, batch, &BTreeSet::new(), options(),
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected collected batch: {other:?}"),
        };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.orders, vec![(c, fallback)]);
        assert_eq!(r.l2.active_ids().len(), 1);
        assert!(r.l2.holder(&Resource::Actor(c)).is_some());
        assert!(r.l2.holder(&Resource::Actor(a)).is_none());
        assert!(r.l2.holder(&Resource::Actor(b)).is_none());
        assert!(matches!(
            r.w15_domain_outcome(single),
            Some(DomainCommitOutcome::Submitted { .. })
        ));
        let outs = r.w15_domain_batch_outcomes(rejected_batch).unwrap();
        assert_eq!(outs.len(), 2);
        assert!(outs.iter().all(|o| matches!(o, DomainCommitOutcome::Dropped { .. })));

        // Explicit L2 holder on a member actor arrives after W15 collect: the
        // atomic batch reserve fails before allocating any task or Host call.
        let mut r2 = Runtime::new(1, 1, 1);
        let mut sink2 = Sink::default();
        let f_b = host(1, &[a, b]);
        let held_order = Order::CrateMove { ty: 70, at: CellKey(3), cell: CellKey(4) };
        let held = task_for(&mut r2, &f_b, b, held_order, vec![]);
        r2.w15_begin_frame(&f_b).unwrap();
        let log2: OutcomeLog = Default::default();
        let batch2 = vec![
            (
                batch_spec(a, stop, vec![], 1_000),
                stop,
                Some(Box::new(Recorder::new("a", log2.clone())) as Box<dyn DomainIntent>),
            ),
            (
                batch_spec(b, mov, vec![], 1_000),
                mov,
                Some(Box::new(Recorder::new("b", log2.clone())) as Box<dyn DomainIntent>),
            ),
        ];
        let token2 = match r2.w15_collect_new_tasks(
            &f_b, w15::passes::RUNTIME_STEP, batch2, &BTreeSet::new(), options(),
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected collected batch2: {other:?}"),
        };
        assert_eq!(r2.w15_commit_main(&f_b, &mut sink2), Report::Waiting);
        assert_eq!(sink2.attempts, 0);
        assert_eq!(r2.l2.task_ids(), vec![held], "no partial task stub created");
        assert!(r2.l2.holder(&Resource::Actor(a)).is_none());
        assert_eq!(r2.l2.holder(&Resource::Actor(b)), Some(held));
        let outs2 = r2.w15_domain_batch_outcomes(token2).unwrap();
        assert_eq!(outs2.len(), 2);
        assert!(outs2.iter().all(|o| matches!(o, DomainCommitOutcome::Denied { .. })));
        assert_eq!(log2.borrow().len(), 2);
    }

    #[test]
    fn runtime_multi_task_batch_host_failure_rolls_back_all_and_restores_replaced_old() {
        let a = actor(1);
        let b = actor(2);
        let f1 = host(1, &[a, b]);
        let mut r = Runtime::new(1, 1, 1);
        let old_order = Order::CrateMove { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let old = task_for(&mut r, &f1, a, old_order, vec![Resource::Shared("batch.lane".into())]);
        let old_deadline = r.l2.task(old).unwrap().spec.deadline;
        let f2 = host(2, &[a, b]);
        let mut sink = Sink { reject: true, ..Default::default() };
        let log: OutcomeLog = Default::default();
        r.w15_begin_frame(&f2).unwrap();
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let mov = Order::CrateMove { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let tasks = vec![
            (
                batch_spec(a, stop, vec![Resource::Shared("batch.lane".into())], 1_000),
                stop,
                Some(Box::new(Recorder::new("a", log.clone())) as Box<dyn DomainIntent>),
            ),
            (
                batch_spec(b, mov, vec![], 1_000),
                mov,
                Some(Box::new(Recorder::new("b", log.clone())) as Box<dyn DomainIntent>),
            ),
        ];
        let token = match r.w15_collect_new_tasks(
            &f2,
            w15::passes::RUNTIME_STEP,
            tasks,
            &BTreeSet::from([old]),
            options(),
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected collected replacement batch: {other:?}"),
        };
        assert_eq!(r.l2.task_ids(), vec![old], "old task untouched before commit");
        assert_eq!(r.w15_commit_main(&f2, &mut sink), Report::Waiting);
        assert_eq!(sink.attempts, 1);
        let restored = r.l2.task(old).expect("replaced old task restored");
        assert_eq!(restored.state, TaskState::Assigned);
        assert_eq!(restored.end, None);
        assert_eq!(restored.revision, 1);
        assert_eq!(restored.grant_epoch, 1);
        assert_eq!(restored.spec.goal, old_order);
        assert_eq!(restored.spec.deadline, old_deadline);
        assert_eq!(restored.assigned_at, 1);
        assert_eq!(restored.resumed_at, 1);
        assert_eq!(r.l2.holder(&Resource::Actor(a)), Some(old));
        assert_eq!(r.l2.holder(&Resource::Shared("batch.lane".into())), Some(old));
        assert_eq!(r.l2.holder(&Resource::Actor(b)), None);
        assert_eq!(r.l2.active_ids(), vec![old]);
        let stubs: Vec<TaskId> = r.l2.task_ids().into_iter().filter(|id| *id != old).collect();
        assert_eq!(stubs.len(), 2, "both admitted tasks rolled back to cancelled stubs");
        for stub in &stubs {
            let t = r.l2.task(*stub).unwrap();
            assert_eq!(t.state, TaskState::Cancelled);
            assert_eq!(t.end, Some(crate::core::EndReason::Cancelled));
        }
        let outs = r.w15_domain_batch_outcomes(token).unwrap();
        assert_eq!(outs.len(), 2);
        assert!(outs.iter().all(|o| matches!(o, DomainCommitOutcome::Rejected)));
        let recorded = log.borrow();
        assert_eq!(recorded.len(), 2);
        assert!(recorded.iter().all(|(_, o)| matches!(o, DomainCommitOutcome::Rejected)));
        assert!(r.w15_fail_held(a));
        assert!(r.w15_fail_held(b), "failed batch must fail-hold all member actors");
        assert!(r.job.is_none());
    }

    #[test]
    fn runtime_multi_task_batch_cohort_members_and_missing_member_fail_closed() {
        let a = actor(1);
        let b = actor(2);
        let c = actor(3);
        let f = host(1, &[a, b, c]);
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let mov = Order::CrateMove { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let batch = || vec![
            (
                batch_spec(a, stop, vec![], 1_000),
                stop,
                Some(Box::new(Recorder::new("a", Default::default())) as Box<dyn DomainIntent>),
            ),
            (
                batch_spec(b, mov, vec![], 1_000),
                mov,
                Some(Box::new(Recorder::new("b", Default::default())) as Box<dyn DomainIntent>),
            ),
        ];
        // All required members a+b are covered by the primary decision's batch
        // membership: cohort succeeds and both tasks are admitted.
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        let mut opt = options();
        opt.cohort = Some(w15::CohortMember { key: "strike".into(), target: a });
        match r.w15_collect_new_tasks(
            &f, w15::passes::RUNTIME_STEP, batch(), &BTreeSet::new(), opt,
        ) {
            DomainCollectResult::Collected(_) => {}
            other => panic!("expected collected cohort batch: {other:?}"),
        }
        assert!(r.w15_require_cohort("strike", a, BTreeSet::from([a, b])));
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.attempts, 1);
        assert_eq!(r.l2.active_ids().len(), 2);
        assert!(r.l2.holder(&Resource::Actor(a)).is_some());
        assert!(r.l2.holder(&Resource::Actor(b)).is_some());

        // One required cohort member (c) is absent: the whole batch fails
        // closed, creating neither primary nor member task and no Host call.
        let mut r2 = Runtime::new(1, 1, 1);
        let mut sink2 = Sink::default();
        r2.w15_begin_frame(&f).unwrap();
        let mut opt2 = options();
        opt2.cohort = Some(w15::CohortMember { key: "strike".into(), target: a });
        let token = match r2.w15_collect_new_tasks(
            &f, w15::passes::RUNTIME_STEP, batch(), &BTreeSet::new(), opt2,
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected collected cohort batch2: {other:?}"),
        };
        assert!(r2.w15_require_cohort("strike", a, BTreeSet::from([a, b, c])));
        assert_eq!(r2.w15_commit_main(&f, &mut sink2), Report::Waiting);
        assert_eq!(sink2.attempts, 0);
        assert!(r2.l2.task_ids().is_empty());
        let outs = r2.w15_domain_batch_outcomes(token).unwrap();
        assert_eq!(outs.len(), 2);
        assert!(outs.iter().all(|o| matches!(
            o, DomainCommitOutcome::Dropped { reason } if reason.contains("Cohort")
        )));
    }

    #[test]
    fn runtime_multi_task_batch_unresolved_rollback_reconcile_cancels_every_member() {
        let a = actor(1);
        let b = actor(2);
        let f = host(1, &[a, b]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let mov = Order::CrateMove { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let tasks = vec![
            (
                batch_spec(a, stop, vec![], 1_000),
                stop,
                Some(Box::new(Recorder::new("a", Default::default())) as Box<dyn DomainIntent>),
            ),
            (
                batch_spec(b, mov, vec![], 1_000),
                mov,
                Some(Box::new(Recorder::new("b", Default::default())) as Box<dyn DomainIntent>),
            ),
        ];
        match r.w15_collect_new_tasks(
            &f, w15::passes::RUNTIME_STEP, tasks, &BTreeSet::new(), options(),
        ) {
            DomainCollectResult::Collected(_) => {}
            other => panic!("expected collected batch: {other:?}"),
        }
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        let task_a = r.l2.holder(&Resource::Actor(a)).unwrap();
        let task_b = r.l2.holder(&Resource::Actor(b)).unwrap();
        {
            let mut backend = GatewayBackend {
                gateway: &mut r.gateway,
                l2: &mut r.l2,
                production: &mut r.production,
                recovered: &mut r.recovered,
                sink: &mut sink,
                f: &f,
                now: 1,
                bindings: BTreeMap::new(),
                raw_submit: BTreeMap::new(),
                leaked_tasks: BTreeMap::new(),
                committed_tasks: BTreeMap::new(),
                rejected_is_failure: true,
            };
            let rb = r.w15.rollback(&mut backend, "operator cancel").unwrap();
            assert_eq!(rb.unresolved.len(), 1);
            assert!(rb.rolled_back.is_empty());
        }
        assert!(r.w15.has_unresolved_rollbacks());
        assert!(r.l2.task(task_a).unwrap().state.active());
        assert!(r.l2.task(task_b).unwrap().state.active());
        assert_eq!(r.reconcile_w15_unresolved_rollback(a, "operator reconciled"), 1);
        assert!(!r.w15.has_unresolved_rollbacks());
        assert_eq!(r.l2.task(task_a).unwrap().state, TaskState::Cancelled);
        assert_eq!(r.l2.task(task_b).unwrap().state, TaskState::Cancelled);
        assert!(r.l2.holder(&Resource::Actor(a)).is_none());
        assert!(r.l2.holder(&Resource::Actor(b)).is_none());
    }

    #[test]
    fn runtime_main_batch_and_multi_task_batch_share_one_frame_commit() {
        let d = actor(4);
        let a = actor(1);
        let b = actor(2);
        let f = host(1, &[d, a, b]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        assert!(r.w15_collect_new_queue(
            &f, queue_spec(d, "house.building"), 300, 0, yard(d), Order::Queue(77)
        ));
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let mov = Order::CrateMove { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let tasks = vec![
            (
                batch_spec(a, stop, vec![], 1_000),
                stop,
                Some(Box::new(Recorder::new("a", Default::default())) as Box<dyn DomainIntent>),
            ),
            (
                batch_spec(b, mov, vec![], 1_000),
                mov,
                Some(Box::new(Recorder::new("b", Default::default())) as Box<dyn DomainIntent>),
            ),
        ];
        match r.w15_collect_new_tasks(
            &f, w15::passes::RUNTIME_STEP, tasks, &BTreeSet::new(), options(),
        ) {
            DomainCollectResult::Collected(_) => {}
            other => panic!("expected collected batch: {other:?}"),
        };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.attempts, 2, "one Queue sink call + one batch primary sink call");
        assert!(r.job.is_some_and(|j| j.command == Order::Queue(77)));
        assert_eq!(r.l2.active_ids().len(), 3);
        assert!(r.l2.holder(&Resource::Actor(d)).is_some());
        assert!(r.l2.holder(&Resource::Actor(a)).is_some());
        assert!(r.l2.holder(&Resource::Actor(b)).is_some());
        assert_eq!(r.w15.fairness().wins(d), 1);
        assert_eq!(r.w15.fairness().wins(a), 1);
    }

    #[test]
    fn runtime_multi_task_batch_safety_prepend_carries_members_and_replaces_ordinary() {
        let a = actor(1);
        let b = actor(2);
        let c = actor(3);
        let f = host(1, &[a, b, c]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        let log: OutcomeLog = Default::default();
        r.w15_begin_frame(&f).unwrap();
        let fallback = Order::FallBack {
            ty: 70,
            post: front::rotation::Post { cell: CellKey(2), xy: (2, 1) },
        };
        let ordinary = match r.w15_collect_new_task(
            &f,
            w15::passes::RUNTIME_STEP,
            batch_spec(c, fallback, vec![Resource::Shared("safety.lane".into())], 1_000),
            &BTreeSet::new(),
            options(),
            Box::new(Recorder::new("ordinary-c", log.clone())),
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected ordinary c: {other:?}"),
        };
        let mut opt = options();
        opt.safety = true;
        let tasks = vec![
            (
                batch_spec(a, fallback, vec![Resource::Shared("safety.lane".into())], 1_000),
                fallback,
                Some(Box::new(Recorder::new("safety-a", log.clone())) as Box<dyn DomainIntent>),
            ),
            (
                batch_spec(b, fallback, vec![], 1_000),
                fallback,
                Some(Box::new(Recorder::new("safety-b", log.clone())) as Box<dyn DomainIntent>),
            ),
        ];
        let safety = match r.w15_collect_new_tasks(
            &f, w15::passes::SAFETY_FALLBACK, tasks, &BTreeSet::new(), opt,
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected safety batch: {other:?}"),
        };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.attempts, 1);
        assert_eq!(sink.orders, vec![(a, fallback)]);
        assert_eq!(r.l2.active_ids().len(), 2);
        let task_a = r.l2.holder(&Resource::Actor(a)).expect("safety primary admitted");
        let task_b = r.l2.holder(&Resource::Actor(b)).expect("safety member admitted");
        assert!(r.l2.holder(&Resource::Actor(c)).is_none());
        assert_eq!(r.l2.holder(&Resource::Shared("safety.lane".into())), Some(task_a));
        assert!(r.w15.disengagement_allowed(a, &fallback));
        assert!(matches!(
            r.w15_domain_outcome(ordinary),
            Some(DomainCommitOutcome::Dropped { .. })
        ));
        let outs = r.w15_domain_batch_outcomes(safety).unwrap();
        assert_eq!(outs.len(), 2);
        assert!(matches!(outs[0], DomainCommitOutcome::Submitted { task, .. } if task == task_a));
        assert!(matches!(outs[1], DomainCommitOutcome::Submitted { task, ticket: None, .. } if task == task_b));
        let recorded = log.borrow();
        assert_eq!(recorded.len(), 3);
        assert!(recorded.iter().any(|(label, o)| *label == "ordinary-c"
            && matches!(o, DomainCommitOutcome::Dropped { .. })));
        assert!(recorded.iter().any(|(label, o)| *label == "safety-a"
            && matches!(o, DomainCommitOutcome::Submitted { task, .. } if *task == task_a)));
        assert!(recorded.iter().any(|(label, o)| *label == "safety-b"
            && matches!(o, DomainCommitOutcome::Submitted { task, .. } if *task == task_b)));
    }

    #[test]
    fn runtime_multi_task_batch_fail_held_member_drops_whole_batch() {
        let a = actor(1);
        let b = actor(2);
        let f = host(1, &[a, b]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        let log: OutcomeLog = Default::default();
        r.w15_begin_frame(&f).unwrap();
        r.w15.hold_actor(
            b,
            w15::FailHoldReason::Operator("member blocked".into()),
            Some(f.now.saturating_add(90)),
        );
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let mov = Order::CrateMove { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let tasks = vec![
            (
                batch_spec(a, stop, vec![], 1_000),
                stop,
                Some(Box::new(Recorder::new("a", log.clone())) as Box<dyn DomainIntent>),
            ),
            (
                batch_spec(b, mov, vec![], 1_000),
                mov,
                Some(Box::new(Recorder::new("b", log.clone())) as Box<dyn DomainIntent>),
            ),
        ];
        let token = match r.w15_collect_new_tasks(
            &f, w15::passes::RUNTIME_STEP, tasks, &BTreeSet::new(), options(),
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("expected collected batch: {other:?}"),
        };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Waiting);
        assert_eq!(sink.attempts, 0);
        assert!(r.l2.task_ids().is_empty());
        assert!(r.l2.holder(&Resource::Actor(a)).is_none());
        assert!(r.l2.holder(&Resource::Actor(b)).is_none());
        let outs = r.w15_domain_batch_outcomes(token).unwrap();
        assert_eq!(outs.len(), 2);
        assert!(outs.iter().all(|o| matches!(
            o, DomainCommitOutcome::Dropped { reason } if reason.contains("FailHeld")
        )));
        let recorded = log.borrow();
        assert_eq!(recorded.len(), 2);
        assert!(recorded.iter().all(|(_, o)| matches!(o, DomainCommitOutcome::Dropped { .. })));
    }

    #[test]
    fn runtime_legacy_manual_order_is_explicit_complete_w15_frame() {
        let a = actor(1);
        let f = host(1, &[a]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let task = task_for(&mut r, &f, a, stop, vec![Resource::Shared("manual.lane".into())]);
        let result = r.w15_submit_legacy_manual_order(
            Proposal { task, revision: 1, actor: a, domain: Domain::Forces, action: stop },
            &f,
            &mut sink,
        );
        assert_eq!(result, Submit::Submitted);
        assert_eq!(sink.attempts, 1);
        assert_eq!(sink.orders, vec![(a, stop)]);
        assert_eq!(r.l2.holder(&Resource::Actor(a)), Some(task));
        // Runtime still keeps the explicit manual path separate from main batch.
        assert!(r.w15_main.is_empty());
    }

    fn test_post(x: u16, y: u16) -> front::rotation::Post {
        front::rotation::Post { cell: CellKey(1 + i64::from(x) + 512 * i64::from(y)), xy: (x, y) }
    }

    fn front_unit(id: ActorId, ty: i64, xy: (u16, u16)) -> front::Unit {
        let cell = test_post(xy.0, xy.1).cell;
        front::Unit {
            id, ty, xy, idle: true, firing: false, target: None, hp: 800,
            interruptible: true, posts: vec![], cell, native: None, tactical: None,
        }
    }

    fn lib_slice(now: Tick, origin: CellKey, pairs: Vec<front::tactical::Pair>) -> front::tactical::Slice {
        front::tactical::Slice {
            observed_at: now, origin, single_weapon: false, hazards_complete: true,
            pairs, extra_threats: vec![], posts: vec![],
        }
    }

    fn lib_marker_pair(immune: Option<bool>) -> front::tactical::Pair {
        let hp = match immune { Some(true) => 1, Some(false) => 0, None => -1 };
        front::tactical::Pair {
            engaged_by_target: false,
            victim: front::tactical::Victim {
                contact: front::Contact {
                    target: 0, ty: i64::MIN, hp, cell: CellKey(0), xy: (0, 0), building: false,
                },
                ty: i64::MIN,
            },
            hp: 0, answer: None, incoming: front::tactical::Incoming::None, shooting_me: false,
        }
    }

    fn lib_pair(victim: i64, controller: i64, reach: Option<i32>) -> front::tactical::Pair {
        let hp = reach.map(i64::from).unwrap_or(-1);
        front::tactical::Pair {
            engaged_by_target: false,
            victim: front::tactical::Victim {
                contact: front::Contact {
                    target: victim, ty: i64::MIN, hp, cell: CellKey(controller), xy: (0, 0),
                    building: false,
                },
                ty: i64::MIN,
            },
            hp: 0, answer: None, incoming: front::tactical::Incoming::None, shooting_me: false,
        }
    }

    fn ability_unit(raw: i64, ty: i64, cell: (u16, u16), warping: bool) -> ability::SuperOpsUnit {
        ability::SuperOpsUnit {
            raw, ty, cell, speed: 10, vehicle: true, controllable: true, in_service: false,
            combat: true, harvester: false, yard_maker: false, carries: false, suicide: false,
            points: 10, health_permille: 800, ordered: false, held: false, tracked_task: false,
            attack_target: None, destination: None, factory_handoff: false,
            invulnerable_left: 0, warping, organic: false, naval: false, jumpjet: false,
            balloon_hover: false, passengers: 0, inside_transport: false, chrono_eligible: false,
            safe_here: false, withdrawal_dest_safe: false, reset_post: None, safety_reserved: false,
        }
    }

    fn ability_enemy(raw: i64, cell: (u16, u16)) -> ability::SuperOpsEnemy {
        ability::SuperOpsEnemy {
            raw, ty: 191, cell, building: true, base_defense: true, factory: false,
            build_const_eligible: false, resource_destination: false, hp: 500,
            invulnerable: false, visible: true, cost: 800,
            power: 0, target: None, operational: true, infantry: false, vehicle: false,
        }
    }

    fn ability_source(raw: i64, ty: i64, type_id: i32, kind: ability::Kind, eta: Tick) -> ability::SuperOpsSource {
        let offsets = (-1..=1).flat_map(|dy| (-1..=1).map(move |dx| (dx, dy))).collect();
        ability::SuperOpsSource {
            raw, ty, type_id, kind, ready: eta == 0, eta, percent: if eta == 0 { 100 } else { 10 },
            offsets, iron_curtain_duration: 300, money_ok: true, source_cell: None,
        }
    }

    fn ability_walkable(cx: u16, cy: u16) -> Vec<(u16, u16)> {
        (cy.saturating_sub(4)..=cy + 4)
            .flat_map(|y| (cx.saturating_sub(4)..=cx + 4).map(move |x| (x, y)))
            .collect()
    }

    #[test]
    fn runtime_fortification_review_filters_installed_orders_keeps_safety_and_noninstalled() {
        let a = actor(1);
        let b = actor(2);
        let c = actor(3);
        let mut f = {
            let mut f = host(1, &[a, b, c]);
            let post = test_post(10, 10);
            let bunker = |id: ActorId| ground_ops::BunkerActor {
                id, ty: 70, at: post, hp: 800, controllable: true, moving: false,
                target: 0, destination: 0,
                installed: Some(ground_ops::BunkerSite { id: actor(50), ty: 100, at: post, hp: 800 }),
                enter_site: None, entry_available: false, useful: true, live_front: true,
            };
            f.aux_production.ground_ops = Some(ground_ops::Frame {
                at: 1, scene: true, strikes_checked: true, strikes_complete: true,
                bunkers: vec![bunker(a), bunker(b)],
                ..Default::default()
            });
            f
        };
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let evade = Order::EvadeGround {
            ty: 70, at: CellKey(1), source: ground_ops::projectile_source(), post: test_post(5, 5),
        };
        let ta = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(a, stop, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("a", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("a: {other:?}") };
        let tc = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(c, stop, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("c", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("c: {other:?}") };
        let tb = match r.w15_collect_safety_new(
            &f, w15::passes::SAFETY_EVADE, batch_spec(b, evade, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("b", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("b: {other:?}") };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.attempts, 2);
        assert!(sink.orders.iter().any(|(who, o)| *who == b && *o == evade));
        assert!(sink.orders.iter().any(|(who, o)| *who == c && *o == stop));
        assert!(!sink.orders.iter().any(|(who, _)| *who == a), "installed bunker competing order filtered");
        assert!(r.l2.holder(&Resource::Actor(a)).is_none());
        assert!(r.l2.holder(&Resource::Actor(b)).is_some());
        assert!(r.l2.holder(&Resource::Actor(c)).is_some());
        assert!(matches!(r.w15_domain_outcome(ta), Some(DomainCommitOutcome::Dropped { reason }) if reason.contains("Fortification")));
        assert!(matches!(r.w15_domain_outcome(tb), Some(DomainCommitOutcome::Submitted { .. })));
        assert!(matches!(r.w15_domain_outcome(tc), Some(DomainCommitOutcome::Submitted { .. })));
    }

    #[test]
    fn runtime_native_transit_review_filters_ordinary_but_keeps_safety_urgent() {
        let a = actor(1);
        let b = actor(2);
        let c = actor(3);
        let f = {
            let mut f = host(1, &[a, b, c]);
            let frame = ability::Frame {
                at: 1,
                super_ops: Some(ability::SuperOpsFrame {
                    at: 1, complete: true,
                    units: vec![
                        ability_unit(1, 70, (10, 10), true),
                        ability_unit(2, 70, (11, 10), true),
                        ability_unit(3, 70, (12, 10), false),
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            };
            f.aux_production.ability = Some(frame);
            f
        };
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        let old_order = Order::CrateMove { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let old_b = task_for(&mut r, &f, b, old_order, vec![]);
        r.w15_begin_frame(&f).unwrap();
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let evade = Order::EvadeGround {
            ty: 70, at: CellKey(1), source: ground_ops::projectile_source(), post: test_post(5, 5),
        };
        let tb = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(b, stop, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("b", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("b: {other:?}") };
        let tc = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(c, stop, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("c", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("c: {other:?}") };
        let ta = match r.w15_collect_safety_new(
            &f, w15::passes::SAFETY_EVADE, batch_spec(a, evade, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("a", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("a: {other:?}") };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.attempts, 2);
        assert!(sink.orders.iter().any(|(who, o)| *who == a && *o == evade), "safety urgent survives transit");
        assert!(sink.orders.iter().any(|(who, o)| *who == c && *o == stop));
        assert!(!sink.orders.iter().any(|(who, _)| *who == b), "warping ordinary order filtered");
        assert!(r.l2.holder(&Resource::Actor(a)).is_some());
        assert!(r.l2.holder(&Resource::Actor(b)).is_none());
        assert!(r.l2.holder(&Resource::Actor(c)).is_some());
        assert_eq!(r.l2.task(old_b).unwrap().state, TaskState::Cancelled);
        assert!(matches!(r.w15_domain_outcome(tb), Some(DomainCommitOutcome::Dropped { reason }) if reason.contains("NativeTransit")));
        assert!(matches!(r.w15_domain_outcome(ta), Some(DomainCommitOutcome::Submitted { .. })));
        assert!(matches!(r.w15_domain_outcome(tc), Some(DomainCommitOutcome::Submitted { .. })));
    }

    #[test]
    fn runtime_superweapon_review_keeps_protected_strike_and_rejects_unmet_commitment() {
        let a = actor(2);
        let b = actor(3);
        let c = actor(4);
        let mut f = {
            let mut f = host(1, &[a, b, c]);
            f.own_handles = vec![2, 3];
            f.own_types = vec![(a, 102), (b, 103)];
            let mut ua = ability_unit(2, 102, (40, 40), false);
            ua.invulnerable_left = 300;
            let mut ub = ability_unit(3, 103, (41, 40), false);
            ub.invulnerable_left = 90;
            let frame = ability::Frame {
                at: 1,
                super_ops: Some(ability::SuperOpsFrame {
                    at: 1, complete: true, units: vec![ua, ub],
                    enemies: vec![ability_enemy(91, (45, 40)), ability_enemy(92, (46, 40))],
                    ..Default::default()
                }),
                ..Default::default()
            };
            f.aux_production.ability = Some(frame);
            f
        };
        let mut r = Runtime::new(1, 1, 1);
        r.set_ability_events(true);
        let provider = ActorId { session: 1, native: 99_999, incarnation: 1 };
        f.auth.allowed.insert((provider, Domain::Abilities));
        let commitment_task = r.l2.assign(TaskSpec { actor: provider, domain: Domain::Abilities,
            goal: Order::Scout { ty: 0, cell: CellKey(1) }, claims: vec![],
            deadline: 1_000, no_progress_limit: 100 }, &f.auth, 1).unwrap();
        let grant_epoch = r.l2.task(commitment_task).unwrap().grant_epoch;
        r.record_protected_strike(&[a], 91, 500, commitment_task, grant_epoch);
        r.record_protected_strike(&[b], 92, 500, commitment_task, grant_epoch);
        r.test_push_protection_window(ability::ProtectionWindow {
            center: test_post(40, 40), radius: 5, actors: vec![2], launched: 0, until: 500,
        });
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        let attack = |ty: i64, target: i64, xy: (u16, u16)| Order::Attack {
            ty,
            goal: front::Contact {
                target, ty: 191, hp: 500, cell: test_post(xy.0, xy.1).cell, xy, building: true,
            },
        };
        let oa = attack(102, 91, (45, 40));
        let ob = attack(103, 92, (46, 40));
        let oc = attack(104, 50, (47, 40));
        let ta = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(a, oa, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("a", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("a: {other:?}") };
        let tb = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(b, ob, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("b", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("b: {other:?}") };
        let tc = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(c, oc, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("c", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("c: {other:?}") };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.attempts, 2);
        assert!(sink.orders.iter().any(|(who, o)| *who == a && *o == oa), "protected committed strike kept");
        assert!(!sink.orders.iter().any(|(who, _)| *who == b), "unmet protection commitment rejected");
        assert!(sink.orders.iter().any(|(who, o)| *who == c && *o == oc), "ordinary non-protected attack untouched");
        assert!(r.l2.holder(&Resource::Actor(a)).is_some());
        assert!(r.l2.holder(&Resource::Actor(b)).is_none());
        assert!(r.l2.holder(&Resource::Actor(c)).is_some());
        assert!(matches!(r.w15_domain_outcome(ta), Some(DomainCommitOutcome::Submitted { .. })));
        assert!(matches!(r.w15_domain_outcome(tb), Some(DomainCommitOutcome::Dropped { reason }) if reason.contains("Superweapon")));
        assert!(matches!(r.w15_domain_outcome(tc), Some(DomainCommitOutcome::Submitted { .. })));
    }

    #[test]
    fn runtime_superweapon_review_rejects_mismatched_muster_quote_and_keeps_matching() {
        let a = actor(2);
        let b = actor(3);
        let p5 = actor(5);
        let p6 = actor(6);
        let f = {
            let mut f = host(90, &[a, b, p5, p6]);
            f.auth.allowed.insert((p5, Domain::Abilities));
            f.auth.allowed.insert((p6, Domain::Abilities));
            f.own_handles = vec![2, 3, 5, 6];
            f.own_types = vec![(a, 102), (b, 103), (p5, 105), (p6, 105)];
            let mut u2 = ability_unit(2, 102, (40, 40), false);
            u2.points = 20;
            let u3 = ability_unit(3, 103, (41, 40), false);
            let frame = ability::Frame {
                at: 90,
                super_ops: Some(ability::SuperOpsFrame {
                    at: 90, complete: true, units: vec![u2, u3],
                    sources: vec![ability_source(999, 300, 4, ability::Kind::Curtain, 0)],
                    enemies: vec![ability_enemy(91, (48, 50))],
                    walkable: ability_walkable(40, 40),
                    ..Default::default()
                }),
                ..Default::default()
            };
            f.aux_production.ability = Some(frame.clone());
            f
        };
        let frame = f.aux_production.ability.clone().unwrap();
        let mut r = Runtime::new(90, 1, 1);
        r.set_ability_events(true);
        r.prepare_muster(&f, &frame);
        assert!(r.super_ops_muster().is_some(), "muster fixture prepared");
        let quote = |provider: ActorId, target: i64| ability::Quote {
            kind: ability::Kind::Curtain, at: 90, provider, provider_ty: 105,
            raw: 999, ty: 300, type_id: 4,
            core: theater::Core { id: actor(1), ty: 101, at: test_post(10, 10), role: Role::Yard },
            threat: mobility::Contact {
                id: target, ty: 191, at: test_post(48, 50), hp: 500,
                domain: mobility::TargetDomain::Land, building: true,
            },
            target: test_post(48, 50),
        };
        let o5 = Order::Ability { q: quote(p5, 91) };
        let o6 = Order::Ability { q: quote(p6, 92) };
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        let t5 = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP,
            TaskSpec { actor: p5, domain: Domain::Abilities, goal: o5, claims: vec![],
                deadline: 1_000, no_progress_limit: 100 },
            &BTreeSet::new(), options(), Box::new(Recorder::new("p5", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("p5: {other:?}") };
        let t6 = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP,
            TaskSpec { actor: p6, domain: Domain::Abilities, goal: o6, claims: vec![],
                deadline: 1_000, no_progress_limit: 100 },
            &BTreeSet::new(), options(), Box::new(Recorder::new("p6", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("p6: {other:?}") };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.attempts, 1);
        assert_eq!(sink.orders, vec![(p5, o5)]);
        assert!(r.l2.holder(&Resource::Actor(p5)).is_some());
        assert!(r.l2.holder(&Resource::Actor(p6)).is_none());
        assert!(matches!(r.w15_domain_outcome(t5), Some(DomainCommitOutcome::Submitted { .. })));
        assert!(matches!(r.w15_domain_outcome(t6), Some(DomainCommitOutcome::Dropped { reason }) if reason.contains("Superweapon")));
    }

    #[test]
    fn runtime_liberation_review_blocks_controlled_friend_attack_but_keeps_controller_attack_and_safety() {
        let a = actor(2);
        let b = actor(3);
        let c = actor(4);
        let f = {
            let mut f = host(15, &[a, b, c]);
            let mut front = front::Front {
                points: vec![], units: vec![], bases: vec![],
                contacts: vec![front::Contact {
                    target: 40, ty: 191, hp: 500, cell: test_post(40, 40).cell, xy: (40, 40),
                    building: false,
                }],
                complete: true, scout_seen: vec![],
            };
            let mut observer = front_unit(actor(9), 100, (10, 10));
            observer.tactical = Some(lib_slice(
                15, observer.cell,
                vec![lib_marker_pair(Some(true)), lib_pair(30, 40, Some(5))],
            ));
            front.units.push(observer);
            front.units.push(front_unit(actor(30), 103, (40, 40)));
            f.front = Some(front);
            f.aux_production.ground_ops = Some(ground_ops::Frame {
                at: 15, scene: true, strikes_checked: true, strikes_complete: true,
                ..Default::default()
            });
            f
        };
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        // Pair presence alone is not a Liberation window. A real collect/prepare
        // frame at an interval tick opens the exact State window for victim 30
        // under controller 40; no combat order is affordable for the unowned
        // observer, so the preparation sink stays empty.
        let mut prep = Sink::default();
        assert_eq!(r.advance(&f, &mut prep), Report::Waiting);
        assert_eq!(prep.attempts, 0);
        let facts = r.director.liberation_review_facts(f.front.as_ref().unwrap(), 15);
        assert!(facts.in_window(30, 40, 15));
        assert!(facts.retry.is_empty());
        let attack_friend = Order::Attack {
            ty: 102,
            goal: front::Contact {
                target: 30, ty: 103, hp: 800, cell: test_post(40, 40).cell, xy: (40, 40),
                building: false,
            },
        };
        let attack_controller = Order::Attack {
            ty: 103,
            goal: front::Contact {
                target: 40, ty: 191, hp: 500, cell: test_post(40, 40).cell, xy: (40, 40),
                building: false,
            },
        };
        let evade = Order::EvadeGround {
            ty: 70, at: CellKey(1), source: ground_ops::projectile_source(), post: test_post(5, 5),
        };
        let ta = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(a, attack_friend, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("a", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("a: {other:?}") };
        let tb = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(b, attack_controller, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("b", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("b: {other:?}") };
        let tc = match r.w15_collect_safety_new(
            &f, w15::passes::SAFETY_EVADE, batch_spec(c, evade, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("c", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("c: {other:?}") };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.attempts, 2);
        assert!(!sink.orders.iter().any(|(who, _)| *who == a), "attack on controlled friend blocked");
        assert!(sink.orders.iter().any(|(who, o)| *who == b && *o == attack_controller), "controller rescue attack kept");
        assert!(sink.orders.iter().any(|(who, o)| *who == c && *o == evade), "safety urgent kept");
        assert!(r.l2.holder(&Resource::Actor(a)).is_none());
        assert!(r.l2.holder(&Resource::Actor(b)).is_some());
        assert!(r.l2.holder(&Resource::Actor(c)).is_some());
        assert!(matches!(r.w15_domain_outcome(ta), Some(DomainCommitOutcome::Dropped { reason }) if reason.contains("Liberation")));
        assert!(matches!(r.w15_domain_outcome(tb), Some(DomainCommitOutcome::Submitted { .. })));
        assert!(matches!(r.w15_domain_outcome(tc), Some(DomainCommitOutcome::Submitted { .. })));
    }

    #[test]
    fn runtime_liberation_review_pair_without_window_does_not_block() {
        let a = actor(2);
        let f = {
            let mut f = host(15, &[a]);
            let mut front = front::Front {
                points: vec![], units: vec![], bases: vec![],
                contacts: vec![front::Contact {
                    target: 40, ty: 191, hp: 500, cell: test_post(40, 40).cell, xy: (40, 40),
                    building: false,
                }],
                complete: true, scout_seen: vec![],
            };
            let mut observer = front_unit(actor(9), 100, (10, 10));
            observer.tactical = Some(lib_slice(
                15, observer.cell,
                vec![lib_marker_pair(Some(true)), lib_pair(30, 40, Some(5))],
            ));
            front.units.push(observer);
            front.units.push(front_unit(actor(30), 103, (40, 40)));
            f.front = Some(front);
            f.aux_production.ground_ops = Some(ground_ops::Frame {
                at: 15, scene: true, strikes_checked: true, strikes_complete: true,
                ..Default::default()
            });
            f
        };
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        let facts = r.director.liberation_review_facts(f.front.as_ref().unwrap(), 15);
        assert!(facts.present && facts.pairs == vec![(30, 40, Some(5))]);
        assert!(facts.window.is_empty(), "no prepare frame ran yet");
        let attack_friend = Order::Attack {
            ty: 102,
            goal: front::Contact {
                target: 30, ty: 103, hp: 800, cell: test_post(40, 40).cell, xy: (40, 40),
                building: false,
            },
        };
        let ta = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(a, attack_friend, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("a", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("a: {other:?}") };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.orders, vec![(a, attack_friend)], "raw pair without window/ready controller is not a rescue window");
        assert!(matches!(r.w15_domain_outcome(ta), Some(DomainCommitOutcome::Submitted { .. })));
    }

    #[test]
    fn runtime_liberation_review_preserves_immediate_self_defence_attack() {
        let a = actor(2);
        let f = {
            let mut f = host(1, &[a]);
            let mut front = front::Front {
                points: vec![], units: vec![], bases: vec![], contacts: vec![],
                complete: true, scout_seen: vec![],
            };
            let mut observer = front_unit(actor(9), 100, (10, 10));
            observer.tactical = Some(lib_slice(
                1, observer.cell,
                vec![lib_marker_pair(Some(true)), lib_pair(30, 40, Some(5))],
            ));
            front.units.push(observer);
            let mut victim = front_unit(actor(30), 103, (40, 40));
            victim.native = Some(front::tactical::NativeIntent {
                mission: front::tactical::Mission::Attack, target: 2, destination: 0,
                weapon_ready: Some(true), target_in_range: Some(true), can_fire: Some(true),
            });
            victim.tactical = Some(lib_slice(
                1, victim.cell,
                vec![front::tactical::Pair {
                    engaged_by_target: false,
                    victim: front::tactical::Victim {
                        contact: front::Contact {
                            target: 2, ty: 102, hp: 800, cell: test_post(10, 10).cell,
                            xy: (10, 10), building: false,
                        },
                        ty: 102,
                    },
                    hp: 800,
                    answer: Some(front::tactical::Ring {
                        minimum: 0, maximum: 2_000, volley: 10, rate90: 10,
                    }),
                    incoming: front::tactical::Incoming::None, shooting_me: true,
                }],
            ));
            front.units.push(victim);
            f.front = Some(front);
            f.aux_production.ground_ops = Some(ground_ops::Frame {
                at: 1, scene: true, strikes_checked: true, strikes_complete: true,
                ..Default::default()
            });
            f
        };
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        let attack_friend = Order::Attack {
            ty: 102,
            goal: front::Contact {
                target: 30, ty: 103, hp: 800, cell: test_post(40, 40).cell, xy: (40, 40),
                building: false,
            },
        };
        let ta = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(a, attack_friend, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("a", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("a: {other:?}") };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.attempts, 1);
        assert_eq!(sink.orders, vec![(a, attack_friend)]);
        assert!(r.l2.holder(&Resource::Actor(a)).is_some());
        assert!(matches!(r.w15_domain_outcome(ta), Some(DomainCommitOutcome::Submitted { .. })));
    }

    #[test]
    fn runtime_domain_compat_disabled_denies_without_side_effect_but_legacy_manual_works() {
        let a = actor(1);
        let f = host(1, &[a]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let task = task_for(&mut r, &f, a, stop, vec![Resource::Shared("disabled.lane".into())]);
        let before = r.l2.task_ids();
        let res = r.w15_submit_order(
            Proposal { task, revision: 1, actor: a, domain: Domain::Forces, action: stop },
            &f,
            &mut sink,
        );
        assert_eq!(res, Submit::Denied, "closed domain compat refuses with no frame");
        assert_eq!(sink.attempts, 0, "closed compat emits no Host effect");
        assert_eq!(r.l2.task_ids(), before, "closed compat creates/no task");
        assert!(r.l2.task(task).unwrap().state.active(), "existing task untouched");
        assert!(r.w15_main.is_empty());

        // Explicit non-autonomous manual legacy path still runs a complete W15 frame.
        let legacy = r.w15_submit_legacy_manual_order(
            Proposal { task, revision: 1, actor: a, domain: Domain::Forces, action: stop },
            &f,
            &mut sink,
        );
        assert_eq!(legacy, Submit::Submitted);
        assert_eq!(sink.attempts, 1);
        assert_eq!(sink.orders, vec![(a, stop)]);
    }

    #[test]
    fn runtime_site_risk_review_uses_l0_safe_leg_for_observed_fire_routes() {
        let a = actor(2);
        let b = actor(3);
        let f = {
            let mut f = host(1, &[a, b]);
            let mut front = front::Front {
                points: vec![], units: vec![], bases: vec![], contacts: vec![],
                complete: true, scout_seen: vec![],
            };
            let mut ua = front_unit(a, 70, (10, 10));
            let pair = front::tactical::Pair {
                engaged_by_target: false,
                victim: front::tactical::Victim {
                    contact: front::Contact {
                        target: 70, ty: 70, hp: 100, cell: test_post(20, 20).cell,
                        xy: (20, 20), building: false,
                    },
                    ty: 70,
                },
                hp: 100, answer: None,
                incoming: front::tactical::Incoming::Direct(front::tactical::Ring {
                    minimum: 0, maximum: 8 * 256, volley: 10, rate90: 10,
                }),
                shooting_me: false,
            };
            ua.tactical = Some(lib_slice(1, ua.cell, vec![pair]));
            front.units.push(ua);
            let mut ub = front_unit(b, 70, (5, 5));
            ub.tactical = Some(lib_slice(1, ub.cell, vec![]));
            front.units.push(ub);
            f.front = Some(front);
            f.own_handles = vec![a.native, b.native];
            f.own_types = vec![(a, 70), (b, 70)];
            f.aux_production.ground_ops = Some(ground_ops::Frame {
                at: 1, scene: true, strikes_checked: true, strikes_complete: true,
                projectile_catalog_complete: Some(true),
                incoming_coverage: Some(BTreeMap::from([
                    (a, ground_ops::IncomingTargetCoverage { ty: 70,
                        state: ground_ops::IncomingCoverage::PrimaryComplete }),
                    (b, ground_ops::IncomingTargetCoverage { ty: 70,
                        state: ground_ops::IncomingCoverage::PrimaryComplete }),
                ])),
                ..Default::default()
            });
            f
        };
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        let exposed = Order::ReconMove {
            ty: 70, at: CellKey(1), goal: test_post(20, 20), post: test_post(20, 20),
        };
        let safe = Order::ReconMove {
            ty: 70, at: CellKey(1), goal: test_post(5, 6), post: test_post(5, 6),
        };
        let ta = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(a, exposed, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("a", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("a: {other:?}") };
        let tb = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(b, safe, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("b", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("b: {other:?}") };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.attempts, 1);
        assert_eq!(sink.orders, vec![(b, safe)]);
        assert!(r.l2.holder(&Resource::Actor(a)).is_none());
        assert!(r.l2.holder(&Resource::Actor(b)).is_some());
        assert!(matches!(r.w15_domain_outcome(ta), Some(DomainCommitOutcome::Dropped { reason }) if reason.contains("SiteRisk")));
        assert!(matches!(r.w15_domain_outcome(tb), Some(DomainCommitOutcome::Submitted { .. })));
    }

    #[test]
    fn runtime_capture_prize_review_protects_capture_targets_and_keeps_safety() {
        let a = actor(2);
        let b = actor(3);
        let c = actor(4);
        let f = {
            let mut f = host(1, &[a, b, c]);
            f.aux_production.specialists = Some(specialist::Frame {
                at: 1, complete: true,
                targets: vec![specialist::Target {
                    raw: 90, ty: 130, owner: 0, at: test_post(40, 40), hp: 500, strength: 500,
                    kind: specialist::TargetKind::Capture, own: None,
                }],
                ..Default::default()
            });
            f
        };
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        let attack_prize = Order::Attack {
            ty: 100,
            goal: front::Contact {
                target: 90, ty: 130, hp: 500, cell: test_post(40, 40).cell, xy: (40, 40),
                building: true,
            },
        };
        let attack_other = Order::Attack {
            ty: 100,
            goal: front::Contact {
                target: 50, ty: 191, hp: 500, cell: test_post(50, 40).cell, xy: (50, 40),
                building: true,
            },
        };
        let evade = Order::EvadeGround {
            ty: 70, at: CellKey(1), source: ground_ops::projectile_source(), post: test_post(5, 5),
        };
        let ta = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(a, attack_prize, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("a", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("a: {other:?}") };
        let tb = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(b, attack_other, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("b", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("b: {other:?}") };
        let tc = match r.w15_collect_safety_new(
            &f, w15::passes::SAFETY_EVADE, batch_spec(c, evade, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("c", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("c: {other:?}") };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.attempts, 2);
        assert!(sink.orders.iter().any(|(who, o)| *who == b && *o == attack_other));
        assert!(!sink.orders.iter().any(|(who, _)| *who == a));
        assert!(sink.orders.iter().any(|(who, o)| *who == c && *o == evade));
        assert!(matches!(r.w15_domain_outcome(ta), Some(DomainCommitOutcome::Dropped { reason }) if reason.contains("CapturePrize")));
        assert!(matches!(r.w15_domain_outcome(tb), Some(DomainCommitOutcome::Submitted { .. })));
        assert!(matches!(r.w15_domain_outcome(tc), Some(DomainCommitOutcome::Submitted { .. })));
    }

    #[test]
    fn runtime_factory_handoff_review_vetoes_all_orders_while_tether_holds() {
        let a = actor(2);
        let b = actor(3);
        let f = {
            let mut f = host(1, &[a, b]);
            f.aux_production.economy = Some(economy_ops::Frame {
                at: 1, handoffs: vec![(a.native, 0)], ..Default::default()
            });
            f
        };
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let ta = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(a, stop, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("a", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("a: {other:?}") };
        let tb = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(b, stop, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("b", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("b: {other:?}") };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.attempts, 1);
        assert_eq!(sink.orders, vec![(b, stop)]);
        assert!(r.l2.holder(&Resource::Actor(a)).is_none());
        assert!(matches!(r.w15_domain_outcome(ta), Some(DomainCommitOutcome::Dropped { reason }) if reason.contains("FactoryHandoff")));
        assert!(matches!(r.w15_domain_outcome(tb), Some(DomainCommitOutcome::Submitted { .. })));
    }

    #[test]
    fn runtime_strike_escape_after_restore_keeps_safe_exit_and_safety() {
        let a = actor(2);
        let b = actor(3);
        let c = actor(4);
        let f = {
            let mut f = host(1, &[a, b, c]);
            let mut front = front::Front {
                points: vec![], units: vec![], bases: vec![], contacts: vec![],
                complete: true, scout_seen: vec![],
            };
            let mut ua = front_unit(a, 70, (20, 20));
            ua.tactical = Some(lib_slice(1, ua.cell, vec![]));
            front.units.push(ua);
            let mut ub = front_unit(b, 70, (20, 20));
            ub.tactical = Some(lib_slice(1, ub.cell, vec![]));
            front.units.push(ub);
            f.front = Some(front);
            f.own_handles = vec![a.native, b.native, c.native];
            f.own_types = vec![(a, 70), (b, 70), (c, 70)];
            f.aux_production.ground_ops = Some(ground_ops::Frame {
                at: 1, scene: true, strikes_checked: true, strikes_complete: true,
                strikes: vec![ground_ops::StrikeZone {
                    center: test_post(20, 20), kinds: 1, radius: 4,
                }],
                projectile_catalog_complete: Some(true),
                incoming_coverage: Some(BTreeMap::from([
                    (a, ground_ops::IncomingTargetCoverage { ty: 70,
                        state: ground_ops::IncomingCoverage::PrimaryComplete }),
                    (b, ground_ops::IncomingTargetCoverage { ty: 70,
                        state: ground_ops::IncomingCoverage::PrimaryComplete }),
                    (c, ground_ops::IncomingTargetCoverage { ty: 70,
                        state: ground_ops::IncomingCoverage::PrimaryComplete }),
                ])),
                ..Default::default()
            });
            f
        };
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        let exposed = Order::ReconMove {
            ty: 70, at: CellKey(1), goal: test_post(20, 21), post: test_post(20, 21),
        };
        let exit = Order::ReconMove {
            ty: 70, at: CellKey(1), goal: test_post(30, 30), post: test_post(30, 30),
        };
        let evade = Order::EvadeGround {
            ty: 70, at: CellKey(1), source: ground_ops::projectile_source(), post: test_post(5, 5),
        };
        let ta = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(a, exposed, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("a", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("a: {other:?}") };
        let tb = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(b, exit, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("b", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("b: {other:?}") };
        let tc = match r.w15_collect_safety_new(
            &f, w15::passes::SAFETY_EVADE, batch_spec(c, evade, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("c", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("c: {other:?}") };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.attempts, 2);
        assert!(sink.orders.iter().any(|(who, o)| *who == b && *o == exit));
        assert!(sink.orders.iter().any(|(who, o)| *who == c && *o == evade));
        assert!(!sink.orders.iter().any(|(who, _)| *who == a));
        assert!(matches!(r.w15_domain_outcome(ta), Some(DomainCommitOutcome::Dropped { reason }) if reason.contains("StrikeEscape")));
        assert!(matches!(r.w15_domain_outcome(tb), Some(DomainCommitOutcome::Submitted { .. })));
        assert!(matches!(r.w15_domain_outcome(tc), Some(DomainCommitOutcome::Submitted { .. })));
    }

    #[test]
    fn runtime_native_transit_review_is_pure_until_commit_success() {
        let a = actor(1);
        let f = {
            let mut f = host(1, &[a]);
            let frame = ability::Frame {
                at: 1,
                super_ops: Some(ability::SuperOpsFrame {
                    at: 1, complete: true,
                    units: vec![ability_unit(1, 70, (10, 10), true)],
                    ..Default::default()
                }),
                ..Default::default()
            };
            f.aux_production.ability = Some(frame);
            f
        };
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        let old_order = Order::CrateMove { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let old = task_for(&mut r, &f, a, old_order, vec![]);
        r.w15_begin_frame(&f).unwrap();
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let ta = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(a, stop, vec![], 1_000),
            &BTreeSet::new(), options(), Box::new(Recorder::new("a", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("a: {other:?}") };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Waiting);
        assert_eq!(sink.attempts, 0);
        assert!(matches!(r.w15_domain_outcome(ta), Some(DomainCommitOutcome::Dropped { reason }) if reason.contains("NativeTransit")));
        // Review was pure: the old task is still active because the commit
        // produced no accepted command (failed/no-winner frame).
        assert!(r.l2.task(old).unwrap().state.active());
        assert_eq!(r.l2.task(old).unwrap().revision, 1);
        assert_eq!(r.l2.holder(&Resource::Actor(a)), Some(old));
        assert_eq!(r.l2.task_ids(), vec![old]);
    }

    #[test]
    fn runtime_batch_single_entry_triggers_batch_hook_and_deadline_is_rejected() {
        let a = actor(1);
        let f = host(1, &[a]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        let log: OutcomeLog = Default::default();
        let batches: Rc<RefCell<Vec<Vec<DomainCommitOutcome>>>> = Default::default();
        r.w15_begin_frame(&f).unwrap();
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let expired = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP, batch_spec(a, stop, vec![], 1),
            &BTreeSet::new(), options(), Box::new(Recorder::new("expired", log.clone())),
        ) {
            DomainCollectResult::Rejected => true,
            _ => false,
        };
        assert!(expired, "new task deadline <= now must be rejected at collect");
        let token = match r.w15_collect_new_tasks(
            &f, w15::passes::RUNTIME_STEP,
            vec![(
                batch_spec(a, stop, vec![], 1_000),
                stop,
                Some(Box::new(BatchRecorder {
                    label: "single", log: log.clone(), batches: batches.clone(),
                }) as Box<dyn DomainIntent>),
            )],
            &BTreeSet::new(), options(),
        ) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("single-entry batch: {other:?}"),
        };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert_eq!(sink.orders, vec![(a, stop)]);
        assert_eq!(batches.borrow().len(), 1, "single-entry batch still invokes batch hook");
        assert_eq!(batches.borrow()[0].len(), 1);
        assert!(matches!(r.w15_domain_outcome(token), Some(DomainCommitOutcome::Submitted { .. })));
    }

    #[test]
    fn runtime_leaked_admission_tasks_are_reported_and_reclaimable() {
        let a = actor(1);
        let f = host(1, &[a]);
        let mut r = Runtime::new(1, 1, 1);
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let task = task_for(&mut r, &f, a, stop, vec![Resource::Shared("leak.lane".into())]);
        r.w15_test_record_leaked_tasks(&[task]);
        assert_eq!(r.w15_leaked_task_ids(), vec![task]);
        assert!(r.l2.task(task).unwrap().state.active());
        let reclaimed = r.reclaim_w15_leaked_tasks();
        assert_eq!(reclaimed, vec![task]);
        assert_eq!(r.l2.task(task).unwrap().state, TaskState::Cancelled);
        assert_eq!(r.l2.holder(&Resource::Actor(a)), None);
        assert_eq!(r.l2.holder(&Resource::Shared("leak.lane".into())), None);
        assert!(r.w15_leaked_task_ids().is_empty());
    }

    fn assert_round18_pair_conflict(oa: Order, ob: Order, shared: &str) {
        let a = actor(1);
        let b = actor(2);
        let f = host(1, &[a, b]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        if shared == "combat.post:79" {
            // MusterMove is legal only for a current muster slot at its exact
            // target cell (CellKey(79) -> xy (78,0)). Seed a's slot so the
            // higher-priority contender is review-valid; the competing
            // WithdrawalMove b then loses the shared combat.post:79 claim.
            r.test_set_muster_slots(BTreeMap::from([(a.native, (78, 0))]));
        }
        r.w15_begin_frame(&f).unwrap();
        let ta = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP,
            batch_spec(a, oa, vec![], 1_000),
            &BTreeSet::new(), options(),
            Box::new(Recorder::new("a", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("a: {other:?}") };
        let tb = match r.w15_collect_new_task(
            &f, w15::passes::RUNTIME_STEP,
            batch_spec(b, ob, vec![], 1_000),
            &BTreeSet::new(), options(),
            Box::new(Recorder::new("b", Default::default())),
        ) { DomainCollectResult::Collected(t) => t, other => panic!("b: {other:?}") };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted,
            "one shared-claim winner for {shared}");
        assert_eq!(sink.orders.len(), 1, "only one shared-claim winner for {shared}");
        let win = [(a, oa, ta), (b, ob, tb)].into_iter().find_map(|(who, order, token)| {
            match r.w15_domain_outcome(token) {
                Some(DomainCommitOutcome::Submitted { task, .. }) => Some((who, order, *task)),
                _ => None,
            }
        }).unwrap_or_else(|| panic!("no winner for {shared}"));
        let (winner_actor, winner_order, winner_task) = win;
        let loser = if winner_actor == a { tb } else { ta };
        assert!(matches!(r.w15_domain_outcome(loser), Some(DomainCommitOutcome::Dropped { .. })),
            "loser dropped for {shared}");
        let row = r.l2.task(winner_task).expect("winner task");
        assert_eq!(row.spec.goal, winner_order);
        assert!(row.spec.claims.contains(&Resource::Actor(winner_actor)),
            "actor claim persisted for {shared}");
        assert!(row.spec.claims.contains(&Resource::Shared(shared.to_string())),
            "derived shared claim {shared} persisted into L2 task");
        assert_eq!(r.l2.holder(&Resource::Shared(shared.to_string())), Some(winner_task));
    }

    #[test]
    fn runtime_round18_shared_claims_conflict_across_actors() {
        let at = CellKey(1);
        assert_round18_pair_conflict(
            Order::Bunker { ty: 70, at, site: 92, exit: false },
            Order::Bunker { ty: 70, at, site: 92, exit: true },
            "bunker:92",
        );
        assert_round18_pair_conflict(
            Order::MusterMove { ty: 70, at, cell: CellKey(79) },
            Order::WithdrawalMove { ty: 70, at, cell: CellKey(79) },
            "combat.post:79",
        );
        assert_round18_pair_conflict(
            Order::PackYard { ty: 73, at },
            Order::TogglePrimaryFactory { ty: 73, at },
            "production.primary",
        );
    }

    #[test]
    fn round18_order_contract_scope_claims_rank_pass_label_permission_receipt_and_codec() {
        use crate::core::{ActionCodec, NativeReceipt};
        let a = actor(1);
        let f = host(1, &[a]);
        let at = CellKey(1);
        let cases: Vec<(Order, Vec<&str>, u8, &str, i64, i64, i64)> = vec![
            (Order::Grind { ty: 70, at, target: 91 }, vec!["grinder:91"],
                arbiter::RANK_ORDINARY, "runtime.grind", 25, 91, 0),
            (Order::NeutralControl { ty: 70, at, target: 91 }, vec!["neutral_control:91"],
                arbiter::RANK_SPECIAL, "runtime.neutral_control", 3, 91, 0),
            (Order::Bunker { ty: 70, at, site: 92, exit: false }, vec!["bunker:92"],
                arbiter::RANK_SPECIAL, "runtime.bunker", 25, 92, 0),
            (Order::Bunker { ty: 70, at, site: 92, exit: true }, vec!["bunker:92"],
                arbiter::RANK_SPECIAL, "runtime.bunker", 6, 0, 0),
            (Order::ForceAttackCell { ty: 70, at, cell: CellKey(77) }, vec!["combat.post:77"],
                arbiter::RANK_BREACH, "runtime.force_attack_cell", 21, 0, 77),
            (Order::FortificationMove { ty: 70, at, cell: CellKey(78) }, vec!["combat.post:78"],
                arbiter::RANK_AVOID, "runtime.fortification_move", 0, 0, 78),
            (Order::MusterMove { ty: 70, at, cell: CellKey(79) }, vec!["combat.post:79"],
                arbiter::RANK_SPECIAL, "runtime.muster_move", 0, 0, 79),
            (Order::WithdrawalMove { ty: 70, at, cell: CellKey(80) }, vec!["combat.post:80"],
                arbiter::RANK_SPECIAL, "runtime.withdrawal_move", 0, 0, 80),
            (Order::WithdrawalStop { ty: 70, at }, vec![],
                arbiter::RANK_SPECIAL, "runtime.withdrawal_stop", 2, 0, 0),
            (Order::ProtectedStrike { ty: 70, at, target: 93 }, vec!["protected_strike:93"],
                arbiter::RANK_ENGAGE, "runtime.protected_strike", 3, 93, 0),
            (Order::PackYard { ty: 73, at }, vec!["production.primary"],
                arbiter::RANK_SPECIAL, "runtime.pack_yard", 7, 0, 0),
            (Order::TogglePrimaryFactory { ty: 73, at }, vec!["production.primary"],
                arbiter::RANK_ORDINARY, "runtime.toggle_primary_factory", 24, 0, 0),
            (Order::PlantC4 { ty: 70, at, target: 94 }, vec!["plant_c4:94"],
                arbiter::RANK_SPECIAL, "runtime.plant_c4", 18, 94, 0),
        ];
        let codec = crate::ra2::runtime::recovery_wire::RuntimeOrderCodec;
        for (order, shared, rank, label, code, other, cell) in cases {
            assert_eq!(order.scope(a), None, "new local order has no scope: {order:?}");
            let got: Vec<String> = crate::ra2::runtime::order_action_claims(&order).into_iter()
                .filter_map(|r| match r { Resource::Shared(k) => Some(k), _ => None }).collect();
            assert_eq!(got, shared.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                "claims for {order:?}");
            assert_eq!(arbiter::rank_of_order(&order), rank, "rank for {order:?}");
            assert_eq!(Runtime::order_pass_label(a, &order, &f), label, "pass label for {order:?}");
            let spec = w15_permission_spec(a, Domain::Forces, None, None, Some(1), &[], &order);
            assert!(spec.dependencies.contains(&Dependency::Actor(a)),
                "permission actor dependency for {order:?}");
            for key in &shared {
                assert!(spec.dependencies.contains(&Dependency::Shared((*key).to_string())),
                    "permission shared dependency {key} for {order:?}");
            }
            let event = NativeReceipt {
                command_id: 0, tick: 1, subject: a.native, code, other, cell,
                type_id: 0, result: Ok(()),
            };
            assert_eq!(Runtime::receipt_matches(a, &order, event), Some(true),
                "receipt match for {order:?}");
            let wrong = NativeReceipt { code: code + 100, ..event };
            assert_eq!(Runtime::receipt_matches(a, &order, wrong), Some(false),
                "wrong-code receipt for {order:?}");
            let encoded = ActionCodec::encode(&codec, &order)
                .unwrap_or_else(|error| panic!("Round18 order must encode in recovery_wire: {order:?}: {error:?}"));
            assert!(encoded.payload.len() <= crate::core::MAX_ENCODED_ACTION_BYTES);
            assert_eq!(ActionCodec::decode(&codec, &encoded).unwrap(), order,
                "Round18 order recovery_wire roundtrip: {order:?}");
        }
    }

    #[test]
    fn runtime_auto_fatal_from_leaked_admission_isolates_reports_and_recovers() {
        use crate::core::{DiagnosticRecipient, FatalError};
        let a = actor(1);
        let b = actor(2);
        let f = host(1, &[a, b]);
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let mut r = Runtime::new(1, 1, 1);
        let leaked = task_for(&mut r, &f, a, stop, vec![Resource::Shared("auto.fatal".into())]);
        r.w15_test_record_leaked_tasks(&[leaked]);
        let ids = r.auto_fatal_inconsistencies(1);
        assert_eq!(ids.len(), 1, "real leaked admission produces one FATAL");
        let id = ids[0];
        assert_eq!(r.fatal_diagnostics().active_len(), 1);
        assert!(r.auto_fatal_inconsistencies(1).is_empty(), "no duplicate FATAL producer");
        assert_eq!(r.report_fatal(id, DiagnosticRecipient::L2), Err(FatalError::UnauthorizedRecipient));
        let report = r.report_fatal(id, DiagnosticRecipient::Safety).expect("authorized report");
        assert!(report.affected.contains(&Dependency::Actor(a)));
        assert!(report.affected.contains(&Dependency::Task(leaked)));
        let mut sink = Sink::default();
        let res_a = r.w15_submit_order_compat_test(
            Proposal { task: leaked, revision: 1, actor: a, domain: Domain::Forces, action: stop },
            &f, &mut sink,
        );
        assert_eq!(res_a, Submit::Denied, "affected actor isolated by FATAL");
        assert_eq!(sink.attempts, 0);
        let b_task = task_for(&mut r, &f, b, stop, vec![]);
        let res_b = r.w15_submit_order_compat_test(
            Proposal { task: b_task, revision: 1, actor: b, domain: Domain::Forces, action: stop },
            &f, &mut sink,
        );
        assert_eq!(res_b, Submit::Submitted, "unrelated actor continues");
        assert_eq!(sink.attempts, 1);
        assert_eq!(sink.orders, vec![(b, stop)]);
        assert!(r.auto_fatal_inconsistencies(1).is_empty());
        r.reconcile_fatal(id, DiagnosticRecipient::Safety, 2).expect("explicit recovery");
        assert_eq!(r.fatal_diagnostics().active_len(), 0);
        let res_recovered = r.w15_submit_order_compat_test(
            Proposal { task: leaked, revision: 1, actor: a, domain: Domain::Forces, action: stop },
            &f, &mut sink,
        );
        assert_eq!(res_recovered, Submit::Submitted, "work resumes after authorized reconcile");
        assert_eq!(sink.attempts, 2);
    }

    #[test]
    fn runtime_auto_fatal_can_retrigger_same_class_after_reconcile() {
        use crate::core::{DiagnosticRecipient, FatalError};
        let a = actor(1);
        let f = host(1, &[a]);
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let mut r = Runtime::new(1, 1, 1);
        let first = task_for(&mut r, &f, a, stop,
            vec![Resource::Shared("auto.fatal.retrigger".into())]);
        r.w15_test_record_leaked_tasks(&[first]);
        let ids = r.auto_fatal_inconsistencies(1);
        assert_eq!(ids.len(), 1, "first real leaked admission produces one FATAL");
        let id = ids[0];
        assert!(r.auto_fatal_inconsistencies(1).is_empty());
        assert_eq!(r.reconcile_fatal(id, DiagnosticRecipient::L2, 2),
            Err(FatalError::UnauthorizedResolver),
            "failed recovery must not release the fingerprint");
        assert!(r.auto_fatal_inconsistencies(2).is_empty(),
            "unresolved fingerprint remains deduplicated after rejected resolve");
        r.reconcile_fatal(id, DiagnosticRecipient::Safety, 2).expect("authorized recovery");
        assert_eq!(r.fatal_diagnostics().active_len(), 0);
        let reclaimed = r.reclaim_w15_leaked_tasks();
        assert_eq!(reclaimed, vec![first], "real recovery clears the old leaked admission");
        assert_eq!(r.l2.task(first).unwrap().state, TaskState::Cancelled);
        assert!(r.l2.holder(&Resource::Shared("auto.fatal.retrigger".into())).is_none());
        // A new same-class contradiction on a new task must be reported again;
        // the old fingerprint binding must not suppress it forever.
        let second = task_for(&mut r, &f, a, stop,
            vec![Resource::Shared("auto.fatal.retrigger.2".into())]);
        r.w15_test_record_leaked_tasks(&[second]);
        let ids = r.auto_fatal_inconsistencies(3);
        assert_eq!(ids.len(), 1, "resolved fingerprint must not suppress a new same-class FATAL");
        let id2 = ids[0];
        assert_ne!(id2, id, "new contradiction receives a fresh diagnostic id");
        assert_eq!(r.fatal_diagnostics().active_len(), 1);
        assert!(r.auto_fatal_inconsistencies(3).is_empty(),
            "new unresolved contradiction is still deduplicated");
    }

    #[test]
    fn runtime_rule_update_freezes_clears_caches_and_rechecks_old_results() {
        use crate::core::RuleRecheck;
        let a = actor(1);
        let b = actor(2);
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let f = host(1, &[a, b]);
        // Unsupported/missing Host digest freezes publication (supported=true).
        let mut r = Runtime::new(1, 1, 1);
        let u = r.observe_rule_status(1, None, false, true);
        assert!(!u.published && r.rule_version_seen() && !r.rule_publish_allowed());
        let task = task_for(&mut r, &f, a, stop, vec![]);
        let mut sink = Sink::default();
        assert_eq!(r.w15_submit_order_compat_test(
            Proposal { task, revision: 1, actor: a, domain: Domain::Forces, action: stop },
            &f, &mut sink), Submit::Denied);
        assert_eq!(sink.attempts, 0, "missing/unknown rules freeze new decisions");
        // Legacy Host without rules properties keeps legacy flag, gate unknown.
        let mut legacy = Runtime::new(1, 1, 1);
        let u = legacy.observe_rule_status(1, None, false, false);
        assert!(!u.published && !legacy.rule_version_seen());
        // Complete digest publishes version 1; stable observation is a no-op.
        let mut r = Runtime::new(1, 1, 1);
        let u1 = r.observe_rule_status(1, Some(0xAAAA), true, true);
        let v1 = u1.version.expect("v1");
        let s1 = r.rule_stamp(1).expect("stamp");
        assert!(u1.published && !u1.invalidated);
        assert_eq!(r.rule_version(), Some(v1));
        assert_eq!(r.rule_recheck_stamp(s1), RuleRecheck::Valid);
        let cache_gen = r.rule_cache_generation();
        let u_stable = r.observe_rule_status(2, Some(0xAAAA), true, true);
        assert!(u_stable.published && !u_stable.invalidated);
        assert_eq!(r.rule_cache_generation(), cache_gen, "stable rules do not disturb caches");
        assert_eq!(r.rule_recheck_stamp(s1), RuleRecheck::Valid);
        // Old decisions: one submitted at tick 1, one unsubmitted active at tick 1.
        let old_submitted = task_for(&mut r, &f, a, stop, vec![]);
        assert_eq!(r.w15_submit_order_compat_test(
            Proposal { task: old_submitted, revision: 1, actor: a, domain: Domain::Forces, action: stop },
            &f, &mut sink), Submit::Submitted);
        let old_uncommitted = task_for(&mut r, &f, b, stop, vec![]);
        // Complete new digest at tick 3 retires v1 and clears rule-derived caches.
        let u2 = r.observe_rule_status(3, Some(0xBBBB), true, true);
        let v2 = u2.version.expect("v2");
        assert!(u2.published && u2.invalidated && v2 != v1);
        assert!(r.rule_cache_generation() > cache_gen);
        assert_eq!(r.rule_recheck_stamp(s1), RuleRecheck::Recompute { required: v2 });
        assert!(!r.rule_stamp_valid(s1));
        assert!(matches!(r.l2.task(old_uncommitted).map(|t| t.state),
            Some(TaskState::Cancelled)), "stale uncommitted plan released");
        let s2 = r.rule_stamp(3).expect("new stamp");
        assert_eq!(r.rule_recheck_stamp(s2), RuleRecheck::Valid);
        let report = r.recheck_rule_results(3);
        assert!(!report.blocked);
        assert_eq!(report.state, RuleRecheck::Recompute { required: v2 });
        assert_eq!(report.cache_generation, r.rule_cache_generation());
        assert!(report.stale_submitted.contains(&old_submitted), "old submitted result flagged stale");
        assert!(report.stale_uncommitted.is_empty());
        assert!(r.l2.task(old_submitted).is_some(), "old obligation retained for settlement");
        // Incomplete/unknown update blocks recheck and new publication.
        let u3 = r.observe_rule_status(4, None, false, true);
        assert!(!u3.published && u3.invalidated && !r.rule_publish_allowed());
        let frozen_gen = r.rule_cache_generation();
        let again = r.observe_rule_status(4, None, false, true);
        assert!(!again.published && !again.invalidated);
        assert_eq!(r.rule_cache_generation(), frozen_gen,
            "repeated incomplete observation does not clear caches every frame");
        assert_eq!(r.rule_recheck_stamp(s2), RuleRecheck::Blocked);
        let blocked = r.recheck_rule_results(4);
        assert!(blocked.blocked);
        assert_eq!(blocked.state, RuleRecheck::Blocked);
        // Completing the update retires s2 again; old results must recompute.
        let u4 = r.observe_rule_status(5, Some(0xBBBB), true, true);
        let v3 = u4.version.expect("v3");
        assert_eq!(v3.generation, v2.generation + 1);
        assert_eq!(r.rule_recheck_stamp(s2), RuleRecheck::Recompute { required: v3 });
        // Unified Core cache invalidation helper increments generation too.
        let before_helper = r.rule_cache_generation();
        let mut seen_generation = before_helper;
        assert!(r.rule_cache_generation_matches(seen_generation));
        assert!(!r.rule_cache_generation_refresh(&mut seen_generation));
        let after_helper = r.invalidate_rule_derived_caches();
        assert_eq!(after_helper, before_helper.saturating_add(1));
        assert_eq!(r.rule_cache_generation(), after_helper);
        assert!(!r.rule_cache_generation_matches(seen_generation));
        assert!(r.rule_cache_generation_refresh(&mut seen_generation));
        assert_eq!(seen_generation, after_helper);
    }

    #[test]
    fn runtime_advance_automatically_rechecks_retired_rule_results() {
        let a = actor(1);
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let mut r = Runtime::new(1, 1, 1);
        let update = r.observe_rule_status(2, Some(0xAAAA), true, true);
        assert!(update.published && r.rule_version_seen());
        // Pre-rule-version uncommitted task: assigned_at (1) < issued_at (2).
        // Observation happened before this task was recorded, so only the
        // next advance's automatic recheck can retire it.
        let old = task_for(&mut r, &host(1, &[a]), a, stop, vec![]);
        assert!(r.l2.task(old).unwrap().state.active());
        assert_eq!(r.l2.task(old).unwrap().assigned_at, 1);
        let mut sink = Sink::default();
        let _ = r.advance(&host(2, &[a]), &mut sink);
        assert_eq!(r.l2.task(old).unwrap().state, TaskState::Cancelled,
            "advance consumes recheck_rule_results and cancels retired uncommitted work");
        assert!(r.l2.task(old).is_some(), "retired task remains as a cancelled stub");
        assert_eq!(sink.attempts, 0);
        // The automatic report is consumed into queryable state, never discarded.
        let report = r.last_rule_recheck_report().expect("auto recheck report persisted");
        assert!(!report.blocked);
        assert_eq!(report.state, crate::core::RuleRecheck::Recompute {
            required: update.version.expect("v1") });
        assert_eq!(report.stale_uncommitted, vec![old]);
        assert!(report.stale_submitted.is_empty());
        assert!(r.stale_rule_results().is_empty(),
            "cancelled uncommitted task is in the last report, not the submitted map");
    }

    #[test]
    fn runtime_auto_recheck_records_stale_submitted_and_is_idempotent() {
        use crate::core::RuleRecheck;
        let a = actor(1);
        let b = actor(2);
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let f = host(1, &[a]);
        let mut r = Runtime::new(1, 1, 1);
        let u1 = r.observe_rule_status(1, Some(0xAAAA), true, true);
        let v1 = u1.version.expect("v1");
        let old_submitted = task_for(&mut r, &f, a, stop, vec![]);
        let mut sink = Sink::default();
        assert_eq!(r.w15_submit_order_compat_test(
            Proposal { task: old_submitted, revision: 1, actor: a, domain: Domain::Forces, action: stop },
            &f, &mut sink), Submit::Submitted);
        // Retire v1 at tick 3; submitted task is retained by observe_rule_status.
        let u2 = r.observe_rule_status(3, Some(0xBBBB), true, true);
        let v2 = u2.version.expect("v2");
        assert_ne!(v1, v2);
        assert!(r.l2.task(old_submitted).is_some(), "submitted obligation retained");
        // Pre-version uncommitted task (assigned_at=2 < issued_at=3): only the
        // next advance's automatic recheck can cancel it.
        let old_uncommitted = task_for(&mut r, &host(2, &[a, b]), b, stop, vec![]);
        let _ = r.advance(&host(3, &[a, b]), &mut sink);
        let report = r.last_rule_recheck_report().expect("auto recheck report");
        assert_eq!(report.state, RuleRecheck::Recompute { required: v2 });
        assert!(report.stale_submitted.contains(&old_submitted));
        assert_eq!(report.stale_uncommitted, vec![old_uncommitted]);
        assert_eq!(r.l2.task(old_uncommitted).unwrap().state, TaskState::Cancelled);
        assert!(r.l2.task(old_submitted).is_some(),
            "submitted stale task remains for exact settlement");
        assert!(r.stale_rule_result(old_uncommitted).is_none(),
            "uncommitted cancellation is reported, not stored as submitted stale");
        let record = r.stale_rule_result(old_submitted).expect("stale submitted recorded");
        assert_eq!(record.task, old_submitted);
        assert_eq!(record.state, RuleRecheck::Recompute { required: v2 });
        assert_eq!(record.version, Some(v2));
        assert_eq!(record.first_seen, 3);
        assert_eq!(record.last_seen, 3);
        assert_eq!(record.cache_generation, report.cache_generation);
        // Idempotent repeat keeps one bounded record, updates last_seen only.
        r.auto_recheck_rule_results(4);
        let record = r.stale_rule_result(old_submitted).expect("retained after repeat");
        assert_eq!(record.first_seen, 3);
        assert_eq!(record.last_seen, 4);
        let repeat = r.last_rule_recheck_report().expect("repeat report");
        assert!(repeat.stale_submitted.contains(&old_submitted));
        assert!(repeat.stale_uncommitted.is_empty(),
            "already-cancelled stub is not re-reported as newly stale");
        assert_eq!(r.stale_rule_results().len(), 1);
        r.clear_stale_rule_results();
        assert!(r.stale_rule_results().is_empty());
        assert!(r.stale_rule_result(old_submitted).is_none());
    }

    #[test]
    fn runtime_same_tick_duplicate_frame_still_consumes_rule_observation() {
        let a = actor(1);
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let mut r = Runtime::new(1, 1, 1);
        let update = r.observe_rule_status(2, Some(0xAAAA), true, true);
        assert!(update.published);
        // Pre-version uncommitted task assigned at tick 1 (< issued_at 2).
        let old = task_for(&mut r, &host(1, &[a]), a, stop, vec![]);
        assert!(r.l2.task(old).unwrap().state.active());
        // Simulate the valid same-tick duplicate-frame early return path.
        r.last = Some(2);
        let mut sink = Sink::default();
        assert_eq!(r.advance(&host(2, &[a]), &mut sink), Report::Waiting);
        assert_eq!(r.l2.task(old).unwrap().state, TaskState::Cancelled,
            "same-tick repeated frame still consumes pending rule recheck");
        let report = r.last_rule_recheck_report().expect("duplicate-frame report recorded");
        assert_eq!(report.stale_uncommitted, vec![old]);
        assert_eq!(sink.attempts, 0);
    }

    #[test]
    fn runtime_stale_rule_results_are_bounded_and_clearable() {
        use crate::core::{RuleRecheck, RuleRecheckReport, RuleVersion};
        let a = actor(1);
        let f = host(1, &[a]);
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let mut r = Runtime::new(1, 1, 1);
        let version = RuleVersion { generation: 2, digest: 0xBBBB };
        let cap = crate::core::MAX_STALE_RULE_RESULTS;
        // Coordinator admits one active task per actor; use one actor per
        // stale record so the fixture exercises the rule-result cache itself.
        let actors: Vec<ActorId> = (0..(cap + 5)).map(|i| actor(i as i64 + 1)).collect();
        let f = host(1, &actors);
        let tasks: Vec<TaskId> = actors.iter()
            .map(|who| task_for(&mut r, &f, *who, stop, vec![])).collect();
        r.record_rule_recheck(1, RuleRecheckReport {
            state: RuleRecheck::Recompute { required: version },
            version: Some(version),
            stale_uncommitted: Vec::new(),
            stale_submitted: tasks.clone(),
            cache_generation: 1,
            blocked: false,
        });
        let records = r.stale_rule_results();
        assert_eq!(records.len(), cap);
        assert!(tasks[..5].iter().all(|task| records.iter().all(|record| record.task != *task)),
            "oldest five active records evicted deterministically by (last_seen, task)");
        assert!(records.iter().all(|record| record.first_seen == 1 && record.last_seen == 1));
        assert_eq!(r.last_rule_recheck_report().unwrap().stale_submitted.len(), cap + 5);
        // Updating existing still-stale records keeps count/first_seen, updates last_seen.
        let remaining: Vec<TaskId> = records.iter().map(|record| record.task).collect();
        r.record_rule_recheck(100, RuleRecheckReport {
            state: RuleRecheck::Recompute { required: version },
            version: Some(version),
            stale_uncommitted: Vec::new(),
            stale_submitted: remaining.clone(),
            cache_generation: 1,
            blocked: false,
        });
        let records = r.stale_rule_results();
        assert_eq!(records.len(), cap);
        assert!(records.iter().all(|record| record.first_seen == 1 && record.last_seen == 100));
        assert_eq!(r.last_rule_recheck_report().unwrap().stale_submitted.as_slice(),
            remaining.as_slice());
        // Only still-stale active records remain after a normal reconcile.
        r.record_rule_recheck(101, RuleRecheckReport {
            state: RuleRecheck::Recompute { required: version },
            version: Some(version),
            stale_uncommitted: Vec::new(),
            stale_submitted: vec![remaining[0]],
            cache_generation: 1,
            blocked: false,
        });
        assert_eq!(r.stale_rule_results().len(), 1);
        assert!(r.stale_rule_result(remaining[0]).is_some());
        assert!(r.stale_rule_result(remaining[1]).is_none());
        r.clear_stale_rule_results();
        assert!(r.stale_rule_results().is_empty());
    }

    #[test]
    fn runtime_stale_rule_results_prune_when_no_longer_stale_or_terminal() {
        use crate::core::{RuleRecheck, RuleRecheckReport, RuleVersion};
        let a = actor(1);
        let b = actor(2);
        let c = actor(3);
        let f = host(1, &[a, b, c]);
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let mut r = Runtime::new(1, 1, 1);
        let t1 = task_for(&mut r, &f, a, stop, vec![]);
        let t2 = task_for(&mut r, &f, b, stop, vec![]);
        let t3 = task_for(&mut r, &f, c, stop, vec![]);
        let version = RuleVersion { generation: 2, digest: 0xCCCC };
        let report = |stale: Vec<TaskId>, blocked: bool| RuleRecheckReport {
            state: if blocked { RuleRecheck::Blocked }
                else { RuleRecheck::Recompute { required: version } },
            version: Some(version),
            stale_uncommitted: Vec::new(),
            stale_submitted: stale,
            cache_generation: 1,
            blocked,
        };
        r.record_rule_recheck(10, report(vec![t1, t2, t3], false));
        assert_eq!(r.stale_rule_results().len(), 3);
        assert!(r.stale_rule_result(t1).is_some());
        assert!(r.stale_rule_result(t2).is_some());
        assert!(r.stale_rule_result(t3).is_some());
        // t1 is active but no longer stale -> deterministically pruned; t2/t3 stay.
        r.record_rule_recheck(11, report(vec![t2, t3], false));
        assert!(r.stale_rule_result(t1).is_none());
        assert_eq!(r.stale_rule_result(t2).unwrap().first_seen, 10);
        assert_eq!(r.stale_rule_result(t2).unwrap().last_seen, 11);
        assert_eq!(r.stale_rule_result(t3).unwrap().last_seen, 11);
        // Terminal task is pruned even if a report still names it; still-stale active retained.
        r.l2.cancel(t2);
        assert_eq!(r.l2.task(t2).unwrap().state, TaskState::Cancelled);
        r.record_rule_recheck(12, report(vec![t2, t3], true));
        assert!(r.stale_rule_result(t2).is_none());
        assert_eq!(r.stale_rule_result(t3).unwrap().first_seen, 10);
        assert_eq!(r.stale_rule_result(t3).unwrap().last_seen, 12);
        // Once no longer stale in a later blocked/reconcile report, t3 is pruned.
        r.record_rule_recheck(13, report(vec![], true));
        assert!(r.stale_rule_result(t3).is_none());
        assert!(r.stale_rule_results().is_empty());
        // Missing/unknown TaskIds are never inserted into the queryable map.
        r.record_rule_recheck(14, report(vec![TaskId(999_999)], false));
        assert!(r.stale_rule_results().is_empty());
    }

    #[test]
    fn runtime_stale_rule_results_prune_same_tick() {
        use crate::core::{RuleRecheck, RuleRecheckReport, RuleVersion};
        let a = actor(1);
        let b = actor(2);
        let f = host(1, &[a, b]);
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let mut r = Runtime::new(1, 1, 1);
        let t1 = task_for(&mut r, &f, a, stop, vec![]);
        let t2 = task_for(&mut r, &f, b, stop, vec![]);
        let version = RuleVersion { generation: 3, digest: 0xDDDD };
        let report = |stale: Vec<TaskId>| RuleRecheckReport {
            state: RuleRecheck::Recompute { required: version },
            version: Some(version), stale_uncommitted: Vec::new(),
            stale_submitted: stale, cache_generation: 1, blocked: false,
        };
        r.record_rule_recheck(20, report(vec![t1, t2]));
        assert_eq!(r.stale_rule_results().len(), 2);
        // Same-tick reconcile excludes active t1 -> pruned without waiting tick+1.
        r.record_rule_recheck(20, report(vec![t2]));
        assert!(r.stale_rule_result(t1).is_none(), "same-tick no-longer-stale pruned");
        assert_eq!(r.stale_rule_result(t2).unwrap().last_seen, 20);
        // Same-tick terminal t2 is pruned even if the report still names it.
        r.l2.cancel(t2);
        r.record_rule_recheck(20, report(vec![t2]));
        assert!(r.stale_rule_result(t2).is_none(), "same-tick terminal pruned");
        assert!(r.stale_rule_results().is_empty());
    }    #[test]
    fn runtime_auto_fatal_dedup_partial_resolve_reconcile_and_retrigger_boundaries() {
        use crate::core::{DiagnosticRecipient, FatalError};
        let a = actor(1);
        let b = actor(2);
        let f = host(1, &[a, b]);
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let mut r = Runtime::new(1, 1, 1);
        let t1 = task_for(&mut r, &f, a, stop, vec![Resource::Shared("fatal.boundary.1".into())]);
        let t2 = task_for(&mut r, &f, b, stop, vec![Resource::Shared("fatal.boundary.2".into())]);
        r.w15_test_record_leaked_tasks(&[t1, t2]);
        let ids = r.auto_fatal_inconsistencies(1);
        assert_eq!(ids.len(), 2, "two distinct leaked tasks each produce one FATAL");
        assert_ne!(ids[0], ids[1]);
        assert!(r.auto_fatal_inconsistencies(1).is_empty(),
            "both unresolved fingerprints stay deduplicated");
        // Resolve only the first diagnostic via direct resolve_fatal; second
        // remains active and its fingerprint kept until source cleanup.
        r.resolve_fatal(ids[0], DiagnosticRecipient::Safety, 2).expect("direct resolve");
        assert_eq!(r.fatal_diagnostics().active_len(), 1);
        let reclaimed = r.reclaim_w15_leaked_tasks();
        assert_eq!(reclaimed.len(), 2);
        assert!(r.auto_fatal_inconsistencies(2).is_empty(),
            "second still-active diagnostic fingerprint remains deduplicated");
        // Reconcile alias resolves the second; unknown-id reconcile is a typed
        // error and does not disturb existing fingerprints/state.
        r.reconcile_fatal(ids[1], DiagnosticRecipient::L1, 3).expect("reconcile second");
        assert_eq!(r.fatal_diagnostics().active_len(), 0);
        assert_eq!(r.reconcile_fatal(ids[0], DiagnosticRecipient::Safety, 3),
            Err(FatalError::UnknownDiagnostic));
        // New same-class contradiction after resolve+cleanup gets a fresh id.
        let t3 = task_for(&mut r, &f, a, stop, vec![Resource::Shared("fatal.boundary.3".into())]);
        r.w15_test_record_leaked_tasks(&[t3]);
        let ids3 = r.auto_fatal_inconsistencies(4);
        assert_eq!(ids3.len(), 1);
        assert_ne!(ids3[0], ids[0]);
        assert_ne!(ids3[0], ids[1]);
        assert_eq!(r.fatal_diagnostics().active_len(), 1);
        assert!(r.auto_fatal_inconsistencies(4).is_empty());
    }

    #[test]
    fn runtime_host_accepted_rollback_and_reconcile_cover_round18_orders_and_batches() {
        let a = actor(1);
        let at = CellKey(1);
        let orders = vec![
            Order::Grind { ty: 70, at, target: 90 },
            Order::NeutralControl { ty: 70, at, target: 91 },
            Order::Bunker { ty: 70, at, site: 92, exit: false },
            Order::ForceAttackCell { ty: 70, at, cell: CellKey(77) },
            Order::FortificationMove { ty: 70, at, cell: CellKey(78) },
            Order::MusterMove { ty: 70, at, cell: CellKey(79) },
            Order::WithdrawalMove { ty: 70, at, cell: CellKey(80) },
            Order::WithdrawalStop { ty: 70, at },
            Order::ProtectedStrike { ty: 70, at, target: 93 },
            Order::PackYard { ty: 73, at },
            Order::TogglePrimaryFactory { ty: 73, at },
            Order::PlantC4 { ty: 70, at, target: 94 },
        ];
        for order in orders {
            let mut f = host(1, &[a]);
            let mut r = Runtime::new(1, 1, 1);
            let mut sink = Sink::default();
            // Superweapon-family orders require their exact current ability
            // review facts. Supply only the minimum state each order needs so
            // this rollback/reconcile coverage reaches the commit path.
            match order {
                Order::MusterMove { cell, .. } => {
                    let raw = cell.0 - 1;
                    r.test_set_muster_slots(BTreeMap::from([
                        (a.native, ((raw % 512) as u16, (raw / 512) as u16))]));
                }
                Order::WithdrawalStop { at, .. } => {
                    let raw = at.0 - 1;
                    r.test_set_muster_slots(BTreeMap::from([
                        (a.native, ((raw % 512) as u16, (raw / 512) as u16))]));
                }
                Order::WithdrawalMove { .. } => { r.begin_withdrawal(1, a.native); }
                Order::ProtectedStrike { ty, target, .. } => {
                    let helper = actor(9);
                    f = host(1, &[a, helper]);
                    f.own_handles = vec![a.native];
                    f.own_types = vec![(a, ty)];
                    let task = r.l2.assign(TaskSpec { actor: helper, domain: Domain::Forces,
                        goal: Order::Scout { ty: 0, cell: CellKey(1) }, claims: vec![],
                        deadline: 1_000, no_progress_limit: 100 }, &f.auth, 1).unwrap();
                    let grant = r.l2.task(task).unwrap().grant_epoch;
                    r.record_protected_strike(&[a], target, 100, task, grant);
                    r.test_push_protection_window(ability::ProtectionWindow {
                        center: test_post(1, 1), radius: 1, actors: vec![a.native],
                        launched: 1, until: 100 });
                    f.aux_production.ability = Some(ability::Frame { at: 1,
                        super_ops: Some(ability::SuperOpsFrame { at: 1, complete: true,
                            units: vec![ability::SuperOpsUnit { raw: a.native, ty, cell: (1, 1),
                                speed: 0, vehicle: true, controllable: true, in_service: false,
                                combat: true, harvester: false, yard_maker: false, carries: false,
                                suicide: false, points: 100, health_permille: 1000, ordered: false,
                                held: false, tracked_task: false, attack_target: None,
                                destination: None, factory_handoff: false, invulnerable_left: 200,
                                warping: false, organic: false, naval: false, jumpjet: false,
                                balloon_hover: false, passengers: 0, inside_transport: false,
                                chrono_eligible: false, safe_here: false,
                                withdrawal_dest_safe: false, reset_post: None,
                                safety_reserved: false }],
                            enemies: vec![ability::SuperOpsEnemy { raw: target, ty: 190,
                                cell: (5, 5), building: true, base_defense: false, factory: false,
                                build_const_eligible: false, resource_destination: false,
                                hp: 100, invulnerable: false, visible: true, cost: 1000,
                                power: 0, target: None, operational: true, infantry: false,
                                vehicle: false }], ..Default::default() }),
                        ..Default::default() });
                }
                _ => {}
            }
            r.w15_begin_frame(&f).unwrap();
            let log: OutcomeLog = Default::default();
            let token = match r.w15_collect_new_task(&f, w15::passes::RUNTIME_STEP,
                new_task(a, order, vec![], ""), &BTreeSet::new(), options(),
                Box::new(Recorder::new("round18", log.clone()))) {
                DomainCollectResult::Collected(t) => t,
                other => panic!("collect {order:?}: {other:?}"),
            };
            assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted,
                "commit {order:?}");
            assert_eq!(sink.orders, vec![(a, order)]);
            let task = match r.w15_domain_outcome(token) {
                Some(DomainCommitOutcome::Submitted { task, .. }) => *task,
                other => panic!("outcome {order:?}: {other:?}"),
            };
            assert!(r.l2.task(task).unwrap().state.active());
            {
                let mut backend = GatewayBackend {
                    gateway: &mut r.gateway, l2: &mut r.l2,
                    production: &mut r.production, recovered: &mut r.recovered,
                    sink: &mut sink, f: &f, now: 1,
                    bindings: BTreeMap::new(), raw_submit: BTreeMap::new(),
                    leaked_tasks: BTreeMap::new(), committed_tasks: BTreeMap::new(),
                    rejected_is_failure: true,
                };
                let rb = r.w15.rollback(&mut backend, "operator cancel").unwrap();
                assert_eq!(rb.unresolved.len(), 1, "accepted Host command rollback {order:?}");
                assert!(rb.rolled_back.is_empty());
            }
            assert_eq!(r.w15.lifecycle(), w15::Lifecycle::RollbackHeld);
            assert!(r.w15_begin_frame(&host(2, &[a])).is_err(),
                "unresolved accepted command holds frame {order:?}");
            assert_eq!(r.reconcile_w15_unresolved_rollback(a, "operator reconciled"), 1);
            assert!(!r.w15.has_unresolved_rollbacks());
            assert_eq!(r.l2.task(task).unwrap().state, TaskState::Cancelled,
                "operator reconcile releases exact task {order:?}");
            r.w15_begin_frame(&host(2, &[a])).unwrap();
        }
        // Batch compensation is all-or-nothing at commit, and operator
        // reconciliation after accepted-host Unresolved releases every member
        // (including peer actors created by Specialist batch admission).
        let b = actor(2);
        let f = host(1, &[a, b]);
        let mut r = Runtime::new(1, 1, 1);
        let mut sink = Sink::default();
        r.w15_begin_frame(&f).unwrap();
        let oa = Order::CrateMove { ty: 70, at: CellKey(1), cell: CellKey(3) };
        let ob = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(4) };
        let token = match r.w15_collect_new_tasks(&f, w15::passes::RUNTIME_STEP, vec![
            (new_task(a, oa, vec![], ""), oa, None),
            (new_task(b, ob, vec![], ""), ob, None),
        ], &BTreeSet::new(), options()) {
            DomainCollectResult::Collected(t) => t,
            other => panic!("batch collect: {other:?}"),
        };
        assert_eq!(r.w15_commit_main(&f, &mut sink), Report::Submitted);
        let tasks: Vec<TaskId> = match r.w15_domain_batch_outcomes(token) {
            Some(outcomes) => outcomes.iter().map(|o| match o {
                DomainCommitOutcome::Submitted { task, .. } => *task,
                other => panic!("batch outcome: {other:?}"),
            }).collect(),
            None => panic!("missing batch outcomes"),
        };
        assert_eq!(tasks.len(), 2);
        {
            let mut backend = GatewayBackend {
                gateway: &mut r.gateway, l2: &mut r.l2,
                production: &mut r.production, recovered: &mut r.recovered,
                sink: &mut sink, f: &f, now: 1,
                bindings: BTreeMap::new(), raw_submit: BTreeMap::new(),
                leaked_tasks: BTreeMap::new(), committed_tasks: BTreeMap::new(),
                rejected_is_failure: true,
            };
            let rb = r.w15.rollback(&mut backend, "batch cancel").unwrap();
            assert_eq!(rb.unresolved.len(), 1);
        }
        assert_eq!(r.reconcile_w15_unresolved_rollback(a, "operator reconciled batch"), 1);
        for task in tasks {
            assert_eq!(r.l2.task(task).unwrap().state, TaskState::Cancelled,
                "batch member released by operator reconcile");
        }
    }

    #[test]
    fn runtime_w15_authority_manual_hold_denies_only_held_actor_and_preserves_authorized_peer() {
        use crate::core::{
            ActorAuthorityBook, ActorFacts, Delegation, GroupScope, HandId, ManualHolds,
        };
        use std::cell::RefCell;
        use std::rc::Rc;
        let a = actor(1);
        let b = actor(2);
        let mut f = host(1, &[a, b]);
        f.auth.epoch = 5;
        let hand = HandId(1);
        let delegation = Delegation {
            production: true, forces: true, abilities: true,
            super_weapons: false, group_scope: GroupScope::Outside,
        };
        let no_holds = ManualHolds::default();
        let mut book = ActorAuthorityBook::new(hand, 5);
        book.observe_frame(1, &delegation, [
            ActorFacts::owned(a, hand), ActorFacts::owned(b, hand),
        ], &no_holds, true);
        let book = Rc::new(RefCell::new(book));
        let mut r = Runtime::new(1, 1, 5);
        r.bind_actor_authority(book.clone(), 1);
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        let task_a = task_for(&mut r, &f, a, stop, vec![]);
        let task_b = task_for(&mut r, &f, b, stop, vec![]);
        // AUTH holds only a; b remains authorized and keeps its epoch.
        let mut held = ManualHolds::default();
        assert!(held.reserve(hand, a));
        {
            let mut guard = book.borrow_mut();
            guard.observe_actor(2, &delegation, ActorFacts::owned(a, hand), &held);
            guard.observe_actor(2, &delegation, ActorFacts::owned(b, hand), &held);
        }
        let mut sink = Sink::default();
        let a_result = r.w15_submit_legacy_manual_order(
            Proposal { task: task_a, revision: 1, actor: a, domain: Domain::Forces, action: stop },
            &f, &mut sink,
        );
        assert_eq!(a_result, Submit::Denied,
            "W15 rechecks the Host authority book and refuses the manually held actor");
        assert_eq!(sink.attempts, 0, "refused authority has no Host effect");
        assert!(r.l2.task(task_a).is_some_and(|t| t.state.active()),
            "existing historical L2 task is not erased by authorization revocation");
        let b_result = r.w15_submit_legacy_manual_order(
            Proposal { task: task_b, revision: 1, actor: b, domain: Domain::Forces, action: stop },
            &f, &mut sink,
        );
        assert_eq!(b_result, Submit::Submitted,
            "unrelated authorized actor is unaffected by another actor's hold");
        assert_eq!(sink.attempts, 1);
        assert_eq!(sink.orders, vec![(b, stop)]);
        assert_eq!(r.l2.holder(&Resource::Actor(b)), Some(task_b));
        // Releasing the hold re-authorizes only a with a fresh epoch; the old
        // task grant epoch is stale and cannot silently reuse authority.
        {
            let mut guard = book.borrow_mut();
            let released = ManualHolds::default();
            guard.observe_actor(3, &delegation, ActorFacts::owned(a, hand), &released);
        }
        let stale = r.w15_submit_legacy_manual_order(
            Proposal { task: task_a, revision: 1, actor: a, domain: Domain::Forces, action: stop },
            &f, &mut sink,
        );
        assert_eq!(stale, Submit::Denied,
            "old task epoch cannot authorize new commands after re-authorization");
        assert_eq!(sink.attempts, 1, "stale epoch produces no Host effect");
    }

    #[test]
    fn runtime_w15_skipped_strike_scan_blocks_ordinary_but_legacy_pose_frame_works() {
        let a = actor(1);
        let stop = Order::CrateStop { ty: 70, at: CellKey(1), cell: CellKey(2) };
        // Current StandardPlayer scene whose bounded strike scan was skipped
        // (strikes_checked=false, no warning info) must not look clean.
        let mut skipped = host(1, &[a]);
        skipped.aux_production.ground_ops = Some(ground_ops::Frame {
            at: 1, scene: true, strikes_checked: false, strikes_complete: false,
            ..Default::default()
        });
        let mut r = Runtime::new(1, 1, 1);
        let task = task_for(&mut r, &skipped, a, stop, vec![]);
        let mut sink = Sink::default();
        let res = r.w15_submit_legacy_manual_order(
            Proposal { task, revision: 1, actor: a, domain: Domain::Forces, action: stop },
            &skipped, &mut sink,
        );
        assert_eq!(res, Submit::Denied);
        assert_eq!(sink.attempts, 0);
        // A live front with no current ground_ops frame is also Unknown:
        // missing scan/projection must not let ordinary StrikeEscape through.
        let mut bare = host(1, &[a]);
        bare.front = Some(front::Front {
            points: vec![], units: vec![front_unit(a, 70, (10, 10))],
            bases: vec![], contacts: vec![], complete: true, scout_seen: vec![],
        });
        let mut r = Runtime::new(1, 1, 1);
        let task = task_for(&mut r, &bare, a, stop, vec![]);
        let mut sink = Sink::default();
        let res = r.w15_submit_legacy_manual_order(
            Proposal { task, revision: 1, actor: a, domain: Domain::Forces, action: stop },
            &bare, &mut sink,
        );
        assert_eq!(res, Submit::Denied);
        assert_eq!(sink.attempts, 0);
        // Legacy/pose-only frame (no scene/front, no checked scan) keeps the
        // historical compatibility path.
        let mut legacy = host(1, &[a]);
        legacy.aux_production.ground_ops = Some(ground_ops::Frame {
            at: 1, scene: false, strikes_checked: false, strikes_complete: false,
            ..Default::default()
        });
        let mut r = Runtime::new(1, 1, 1);
        let task = task_for(&mut r, &legacy, a, stop, vec![Resource::Shared("lane".into())]);
        let mut sink = Sink::default();
        let res = r.w15_submit_legacy_manual_order(
            Proposal { task, revision: 1, actor: a, domain: Domain::Forces, action: stop },
            &legacy, &mut sink,
        );
        assert_eq!(res, Submit::Submitted);
        assert_eq!(sink.attempts, 1);
        assert_eq!(sink.orders, vec![(a, stop)]);
    }
}
