//! W15 collect-then-resolve engine (DR-12H-06).
//!
//! Native AP022 Order Outbox contract (sim/strategy/assist/mod.rs + brain.rs):
//! every pass first *offers* asks; the strongest rank for one actor wins
//! regardless of which pass asked first, equal rank keeps the first ask, and no
//! order reaches the host until every pass has finished. Final reviewers then
//! run in a fixed sequence: continuity soft-fire protection, hard safety
//! replacement/prepend, site/prize/liberation/superweapon reviews, factory
//! handoff / fortification / native transit filters, controller/shield
//! reconciliation, evaluated-backup restore, then strike-escape re-filtering.
//! Safety vetoes are hard (they remove even protected winners); only the soft
//! continuity review honours the protected flag. Backups are never losers of
//! the rank arbiter: only an evaluated alternative registered for an actor
//! whose winner a reviewer removed may be restored, and every restored ask is
//! revalidated (including permissions/claims) before it can be committed.
//!
//! This module keeps that multi-pass intelligence intact. It is not a global
//! sort: ranking/resource arbitration uses arbiter::Frame, then explicit review
//! stages, causal dependencies, cohorts, permission facts, and an effect
//! backend with real receipts/rollback/held effects are applied in native
//! pipeline order. A candidate is never submitted during collection.

use super::arbiter::{
    self, Backup, Decision, FairnessBook, Frame, ResourceKey, Urgent,
};
use crate::core::{ActorId, Dependency, Domain, TaskId, Tick};
use std::collections::{BTreeMap, BTreeSet};

pub const W15_ENGINE_VERSION: &str = "w15-collect-resolve-v1";
/// Automatic fail-hold release horizon (ticks). Holds are also explicitly
/// releasable; a failed actor is never frozen forever across frames.
pub const W15_FAIL_HOLD_FRAMES: Tick = 90;

/// Native assist pass phases. Pass order is not a global priority override:
/// rank owns the actor (native strongest ask), while phase/order + offer order
/// preserve pass causality for equal-rank asks and for unified commit order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PassPhase {
    Economy = 0,
    Early = 1,
    Tactical = 2,
    Assault = 3,
    Production = 4,
    Late = 5,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PassSpec {
    pub phase: PassPhase,
    pub order: u16,
    pub id: &'static str,
}

impl PassSpec {
    pub const fn new(id: &'static str, phase: PassPhase, order: u16) -> Self {
        Self { id, phase, order }
    }
    pub fn causal_key(&self) -> (PassPhase, u16) {
        (self.phase, self.order)
    }
}

/// Fixed reviewer order from native assist/mod.rs (before L2 admission) plus
/// the skylyn Runtime final permission stage represented by finalize().
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReviewStage {
    Continuity = 0,
    Safety = 1,
    SiteRisk = 2,
    CapturePrize = 3,
    Liberation = 4,
    Superweapon = 5,
    FactoryHandoff = 6,
    Fortification = 7,
    NativeTransit = 8,
    ControllerReconcile = 9,
    StrikeEscape = 10,
}

impl ReviewStage {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Continuity => "mission::review_soft_fire",
            Self::Safety => "safety::review",
            Self::SiteRisk => "site_risk::review_makers",
            Self::CapturePrize => "orders::review_capture_prizes",
            Self::Liberation => "advanced::review_liberation",
            Self::Superweapon => "dodge::review_superweapon_moves",
            Self::FactoryHandoff => "factory_handoff::filter",
            Self::Fortification => "fortifications::filter",
            Self::NativeTransit => "super_ops::filter_native_transit",
            Self::ControllerReconcile => "advance::reconcile_controller_output",
            Self::StrikeEscape => "safety::review_strike_escape",
        }
    }
    pub const fn is_hard_review_stage(self) -> bool {
        !matches!(self, Self::Continuity | Self::Safety)
    }
}

pub const NATIVE_REVIEW_ORDER: &[ReviewStage] = &[
    ReviewStage::Continuity,
    ReviewStage::Safety,
    ReviewStage::SiteRisk,
    ReviewStage::CapturePrize,
    ReviewStage::Liberation,
    ReviewStage::Superweapon,
    ReviewStage::FactoryHandoff,
    ReviewStage::Fortification,
    ReviewStage::NativeTransit,
    ReviewStage::ControllerReconcile,
    ReviewStage::StrikeEscape,
];

/// Concrete pass plans for the native assist frame (representative passes
/// whose relative order is mirrored in assist/mod.rs) and the current skylyn
/// Runtime advance_inner sequence. Consumers may declare their own PassSpec
/// list; declaration enforces non-decreasing causal order.
pub mod passes {
    use super::{PassPhase, PassSpec};

    pub const NATIVE_ECONOMY: PassSpec = PassSpec::new("native.economy", PassPhase::Economy, 0);
    pub const NATIVE_EARLY_SPECIALIST: PassSpec =
        PassSpec::new("native.early.specialist", PassPhase::Early, 0);
    pub const NATIVE_DODGE: PassSpec = PassSpec::new("native.dodge", PassPhase::Tactical, 0);
    pub const NATIVE_KITE: PassSpec = PassSpec::new("native.kite", PassPhase::Tactical, 1);
    pub const NATIVE_CRATES: PassSpec = PassSpec::new("native.crates", PassPhase::Tactical, 2);
    pub const NATIVE_ADVANCE: PassSpec = PassSpec::new("native.advance", PassPhase::Assault, 0);
    pub const NATIVE_ORDINARY: PassSpec = PassSpec::new("native.ordinary", PassPhase::Assault, 1);
    pub const NATIVE_FORCES: PassSpec = PassSpec::new("native.forces", PassPhase::Assault, 2);
    pub const NATIVE_PRODUCTION: PassSpec = PassSpec::new("native.production", PassPhase::Production, 0);
    pub const NATIVE_TRANSPORTS: PassSpec = PassSpec::new("native.transports", PassPhase::Late, 0);
    pub const NATIVE_DEPLOY: PassSpec = PassSpec::new("native.deploy", PassPhase::Late, 1);

    pub const RUNTIME_STEP: PassSpec = PassSpec::new("runtime.step", PassPhase::Economy, 0);
    pub const SAFETY_EVADE: PassSpec =
        PassSpec::new("ground_ops.start_safety_evade", PassPhase::Early, 0);
    pub const SAFETY_FALLBACK: PassSpec =
        PassSpec::new("front.rotation.start_safety_fallback", PassPhase::Early, 1);
    pub const CRATE_ASSIST: PassSpec = PassSpec::new("runtime.plan_crates", PassPhase::Early, 2);
    pub const DEFENSE: PassSpec = PassSpec::new("defense.defense_step", PassPhase::Early, 3);
    pub const SERVICE: PassSpec = PassSpec::new("service.service", PassPhase::Early, 4);
    pub const REPAIR: PassSpec = PassSpec::new("maintenance.start_repair", PassPhase::Early, 5);
    pub const ABILITY: PassSpec = PassSpec::new("ability.ability_step", PassPhase::Tactical, 0);
    pub const HOSPITAL: PassSpec = PassSpec::new("hospital.hospital_step", PassPhase::Tactical, 1);
    pub const SPECIALIST: PassSpec =
        PassSpec::new("specialist.specialist_step", PassPhase::Tactical, 2);
    pub const THEATER: PassSpec = PassSpec::new("theater.theater_step", PassPhase::Tactical, 3);
    pub const EXPANSION: PassSpec =
        PassSpec::new("expansion.expansion_step", PassPhase::Tactical, 4);
    pub const REGROUP: PassSpec =
        PassSpec::new("long_game.long_game_step", PassPhase::Tactical, 5);
    pub const MOBILITY: PassSpec = PassSpec::new("mobility.mobility_step", PassPhase::Tactical, 6);
    pub const FRONT_POSE: PassSpec = PassSpec::new("ground_ops.start_pose", PassPhase::Assault, 0);
    pub const FRONT_RESPOND: PassSpec = PassSpec::new("front.respond", PassPhase::Assault, 1);

    pub const RUNTIME_PASS_PLAN: &[PassSpec] = &[
        RUNTIME_STEP,
        SAFETY_EVADE,
        SAFETY_FALLBACK,
        CRATE_ASSIST,
        DEFENSE,
        SERVICE,
        REPAIR,
        ABILITY,
        HOSPITAL,
        SPECIALIST,
        THEATER,
        EXPANSION,
        REGROUP,
        MOBILITY,
        FRONT_POSE,
        FRONT_RESPOND,
    ];
    pub const NATIVE_PASS_PLAN: &[PassSpec] = &[
        NATIVE_ECONOMY,
        NATIVE_EARLY_SPECIALIST,
        NATIVE_DODGE,
        NATIVE_KITE,
        NATIVE_CRATES,
        NATIVE_ADVANCE,
        NATIVE_ORDINARY,
        NATIVE_FORCES,
        NATIVE_PRODUCTION,
        NATIVE_TRANSPORTS,
        NATIVE_DEPLOY,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifecycle {
    Collecting,
    Resolved,
    Committed,
    RolledBack,
    RollbackHeld,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum W15Error {
    WrongLifecycle { expected: &'static str, actual: Lifecycle },
    PassOrder { pass: &'static str, previous: &'static str },
    UndeclaredPass(&'static str),
    DuplicatePassDeclaration(&'static str),
    PassPlanNotMonotonic(&'static str),
    UnknownDependency { dependency: u64 },
    ReviewOrder { stage: ReviewStage, last: Option<ReviewStage> },
    WrongReviewApi(ReviewStage),
    ReviewAfterRestore(ReviewStage),
    AlreadyRestored,
    MissingMetadata(u64),
    CohortKeyConflict(String),
    FinalizationDidNotConverge,
}

/// Native Runtime admission facts (mirrors submit_order's final filters).
/// Adapters fill these from the current host snapshot / authority book /
/// diagnostics; the engine never reads SDK or hidden state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PermissionFacts {
    pub rule_gate_active: bool,
    pub rules_ready: bool,
    pub rules_issued_at: Option<Tick>,
    pub fatal_blocked: BTreeSet<Dependency>,
    pub authority_checked: bool,
    pub valid_grants: BTreeSet<(ActorId, Domain, u64)>,
    pub current_epochs: BTreeMap<ActorId, u64>,
    pub specialist_blocked: BTreeSet<ActorId>,
    pub ballistic_blocked: BTreeSet<ActorId>,
    /// Exact active protected-strike targets per actor generation. Only a
    /// matching actor+target commitment may use the ProtectedStrike ballistic
    /// exemption; ordinary orders or another target never inherit it.
    pub protected_actors: BTreeMap<ActorId, BTreeSet<i64>>,
    pub factory_handoff: BTreeSet<ActorId>,
    pub structure_risk: BTreeSet<ActorId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SafetyClass {
    Ordinary,
    /// Order::EvadeGround is a safety action allowed through a covered /
    /// partial / unknown ballistic plan; Host admit_evade revalidates it.
    EvadeGround,
    /// Order::FallBack is the other explicit safety-urgent action; the safety
    /// review owns its validity and it is not an ordinary plan.
    SafetyFallback,
    /// WithdrawalMove/WithdrawalStop/Bunker{exit:true}: explicit release
    /// orders already gated by the Superweapon/muster review. Other plans
    /// cannot use this exemption.
    Withdrawal,
    /// Order::ProtectedStrike: allowed through the ballistic block only when
    /// facts.protected_actors holds the actor's current authenticated
    /// commitment (see permission_deny); never a blanket exemption.
    ProtectedStrike,
    /// Order::Specialist is exempt from the native-transit force quarantine.
    Specialist,
    /// Order::Asset(RepairBuilding(q)) is gated by structure_risk(q.id).
    RepairBuilding(ActorId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionSpec {
    pub domain: Domain,
    /// Exact protected-strike target (None for orders without one); the
    /// ProtectedStrike exemption requires this exact target binding.
    pub target: Option<i64>,
    pub task: Option<TaskId>,
    pub task_grant_epoch: Option<u64>,
    pub assigned_at: Option<Tick>,
    pub dependencies: BTreeSet<Dependency>,
    pub safety: SafetyClass,
}

impl Default for PermissionSpec {
    fn default() -> Self {
        Self {
            domain: Domain::Forces,
            target: None,
            task: None,
            task_grant_epoch: None,
            assigned_at: None,
            dependencies: BTreeSet::new(),
            safety: SafetyClass::Ordinary,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DenyReason {
    RuleGate,
    RuleProvenance,
    DependencyFatal(Dependency),
    Authority,
    StructureRisk(ActorId),
    NativeTransit,
    BallisticSafety,
    FactoryHandoff,
    FailHeld { actor: ActorId },
    CohortUnsatisfied { key: String, missing: Vec<ActorId> },
    CausalDependency { required: u64 },
    MissingMetadata,
}

/// Evaluate the exact Runtime submit_order final filters against facts.
/// Returns None for admitted; Some(reason) denies before any commit.
pub fn permission_deny(
    actor: ActorId,
    spec: &PermissionSpec,
    facts: &PermissionFacts,
) -> Option<DenyReason> {
    if facts.rule_gate_active {
        if !facts.rules_ready {
            return Some(DenyReason::RuleGate);
        }
        if let (Some(issued), Some(assigned)) = (facts.rules_issued_at, spec.assigned_at)
            && assigned < issued
        {
            return Some(DenyReason::RuleProvenance);
        }
    }
    if let Some(dep) = spec
        .dependencies
        .iter()
        .find(|dep| facts.fatal_blocked.contains(*dep))
    {
        return Some(DenyReason::DependencyFatal(dep.clone()));
    }
    if facts.authority_checked {
        let ok = match (spec.task, spec.task_grant_epoch) {
            (Some(_), Some(epoch)) => facts.valid_grants.contains(&(actor, spec.domain, epoch)),
            _ => facts
                .current_epochs
                .get(&actor)
                .copied()
                .is_some_and(|epoch| facts.valid_grants.contains(&(actor, spec.domain, epoch))),
        };
        if !ok {
            return Some(DenyReason::Authority);
        }
    }
    if let SafetyClass::RepairBuilding(building) = spec.safety
        && facts.structure_risk.contains(&building)
    {
        return Some(DenyReason::StructureRisk(building));
    }
    if spec.domain == Domain::Forces
        && !matches!(spec.safety, SafetyClass::Specialist)
        && facts.specialist_blocked.contains(&actor)
    {
        return Some(DenyReason::NativeTransit);
    }
    let ballistic_exempt = match spec.safety {
        SafetyClass::EvadeGround
        | SafetyClass::SafetyFallback
        | SafetyClass::Withdrawal => true,
        SafetyClass::ProtectedStrike => spec.target.is_some_and(|target|
            facts.protected_actors.get(&actor).is_some_and(|targets| targets.contains(&target))),
        SafetyClass::Ordinary | SafetyClass::Specialist | SafetyClass::RepairBuilding(_) => false,
    };
    if !ballistic_exempt && facts.ballistic_blocked.contains(&actor) {
        return Some(DenyReason::BallisticSafety);
    }
    if facts.factory_handoff.contains(&actor) {
        return Some(DenyReason::FactoryHandoff);
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CohortMember {
    pub key: String,
    pub target: ActorId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CohortRequirement {
    pub target: ActorId,
    pub members: BTreeSet<ActorId>,
    /// Members already standing on the native target attack. They need no new
    /// order this frame but still count toward cohort completeness.
    pub standing: BTreeSet<ActorId>,
}

/// One collected pass ask. Offers are pure data: no Gateway / lease / state
/// effect happens until commit().
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask<A> {
    pub actor: ActorId,
    pub rank: u8,
    pub order: A,
    pub claims: Vec<ResourceKey>,
    pub protected: bool,
    pub expires: Option<Tick>,
    /// Causal dependencies on earlier collected asks (their ids). Any absent,
    /// rejected or reviewed-out dependency fails this ask closed.
    pub dependencies: Vec<u64>,
    pub cohort: Option<CohortMember>,
    pub permission: PermissionSpec,
    /// Additional actors whose L2 tasks are admitted atomically with this
    /// primary ask (multi-TaskSpec provider/member batches). They occupy
    /// actor claims, count toward cohort completeness, and their permissions
    /// must pass finalize for the whole batch to survive.
    pub members: Vec<ActorId>,
    pub member_permissions: Vec<(ActorId, PermissionSpec)>,
}

impl<A> Ask<A> {
    pub fn new(actor: ActorId, rank: u8, order: A) -> Self {
        Self {
            actor,
            rank,
            order,
            claims: Vec::new(),
            protected: false,
            expires: None,
            dependencies: Vec::new(),
            cohort: None,
            permission: PermissionSpec::default(),
            members: Vec::new(),
            member_permissions: Vec::new(),
        }
    }
    pub fn with_members(mut self, members: Vec<ActorId>) -> Self {
        self.members = members;
        self
    }
    pub fn with_member_permissions(
        mut self,
        permissions: Vec<(ActorId, PermissionSpec)>,
    ) -> Self {
        self.member_permissions = permissions;
        self
    }
    pub fn with_claims(mut self, claims: Vec<ResourceKey>) -> Self {
        self.claims = claims;
        self
    }
    pub fn with_protected(mut self, protected: bool) -> Self {
        self.protected = protected;
        self
    }
    pub fn expires(mut self, until: Tick) -> Self {
        self.expires = Some(until);
        self
    }
    pub fn depends_on(mut self, dependencies: Vec<u64>) -> Self {
        self.dependencies = dependencies;
        self
    }
    pub fn with_cohort(mut self, key: impl Into<String>, target: ActorId) -> Self {
        self.cohort = Some(CohortMember { key: key.into(), target });
        self
    }
    pub fn with_permission(mut self, permission: PermissionSpec) -> Self {
        self.permission = permission;
        self
    }
}

/// Replacement/prepend ask used by safety and late reviewers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewPush<A> {
    pub actor: ActorId,
    pub rank: u8,
    pub pass: PassSpec,
    pub order: A,
    pub claims: Vec<ResourceKey>,
    pub protected: bool,
    pub permission: PermissionSpec,
    pub cohort: Option<CohortMember>,
    pub dependencies: Vec<u64>,
    /// Additional batch member actors/permissions carried by a safety-reviewed
    /// multi-TaskSpec admission.
    pub members: Vec<ActorId>,
    pub member_permissions: Vec<(ActorId, PermissionSpec)>,
    /// Exact native safety disengagement permission for this order only.
    pub disengage: bool,
}

impl<A> ReviewPush<A> {
    pub fn new(actor: ActorId, rank: u8, pass: PassSpec, order: A) -> Self {
        Self {
            actor,
            rank,
            pass,
            order,
            claims: Vec::new(),
            protected: false,
            permission: PermissionSpec::default(),
            cohort: None,
            dependencies: Vec::new(),
            members: Vec::new(),
            member_permissions: Vec::new(),
            disengage: false,
        }
    }
    pub fn with_members(
        mut self,
        members: Vec<ActorId>,
        member_permissions: Vec<(ActorId, PermissionSpec)>,
    ) -> Self {
        self.members = members;
        self.member_permissions = member_permissions;
        self
    }
    pub fn with_claims(mut self, claims: Vec<ResourceKey>) -> Self {
        self.claims = claims;
        self
    }
    pub fn with_protected(mut self, protected: bool) -> Self {
        self.protected = protected;
        self
    }
    pub fn with_permission(mut self, permission: PermissionSpec) -> Self {
        self.permission = permission;
        self
    }
    pub fn with_cohort(mut self, key: impl Into<String>, target: ActorId) -> Self {
        self.cohort = Some(CohortMember { key: key.into(), target });
        self
    }
    pub fn depends_on(mut self, dependencies: Vec<u64>) -> Self {
        self.dependencies = dependencies;
        self
    }
    pub fn disengage(mut self) -> Self {
        self.disengage = true;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SafetyPlan<A> {
    /// Actors whose winning decision is hard-vetoed with no replacement.
    pub veto: Vec<ActorId>,
    /// Replacements are hard-removed then prepended in stable vector order.
    pub replacements: Vec<ReviewPush<A>>,
}

impl<A> Default for SafetyPlan<A> {
    fn default() -> Self {
        Self { veto: Vec::new(), replacements: Vec::new() }
    }
}

impl<A> SafetyPlan<A> {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn veto(mut self, actor: ActorId) -> Self {
        self.veto.push(actor);
        self
    }
    pub fn replace(mut self, replacement: ReviewPush<A>) -> Self {
        self.replacements.push(replacement);
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewCause {
    Removed,
    ReplacedByPush,
    SafetyVetoed,
    ReplacedBySafety,
    UrgentPreempted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RejectReason {
    Review { stage: ReviewStage, cause: ReviewCause },
    Final(DenyReason),
    CommitDeferred,
    CommitDenied(String),
    CommitFailed(String),
    RolledBack(String),
    UncommittedForRollback,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rejection<A> {
    pub id: u64,
    pub actor: ActorId,
    pub pass: &'static str,
    pub order: A,
    pub reason: RejectReason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewReport<A> {
    pub stage: ReviewStage,
    pub removed: Vec<Decision<A>>,
    pub added: Vec<Decision<A>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SafetyReport<A> {
    pub removed: Vec<Decision<A>>,
    pub added: Vec<Decision<A>>,
    pub refused: Vec<ActorId>,
    pub disengaged: Vec<ActorId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinalReport<A> {
    pub kept: Vec<Decision<A>>,
    pub removed: Vec<Rejection<A>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetaOrigin {
    Ranked,
    SafetyPrepend,
    ReviewPush,
    Fallback,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CandidateMeta {
    actor: ActorId,
    pass: PassSpec,
    /// (tier, sequence): 0 urgent, 1 ranked ask order, 2 review push, 3 fallback.
    order_key: (u8, u64),
    claims: Vec<ResourceKey>,
    permission: PermissionSpec,
    dependencies: Vec<u64>,
    cohort: Option<CohortMember>,
    members: Vec<ActorId>,
    member_permissions: Vec<(ActorId, PermissionSpec)>,
    origin: MetaOrigin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BackupExtra<A> {
    actor: ActorId,
    order: A,
    pass: PassSpec,
    permission: PermissionSpec,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PassRecord {
    pub pass: PassSpec,
    pub ids: Vec<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectReceipt {
    pub decision_id: u64,
    pub actor: ActorId,
    pub ticket: Option<u64>,
    pub effect_seq: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommittedRecord<A> {
    pub decision: Decision<A>,
    pub receipt: EffectReceipt,
    pub rolled_back: bool,
    /// Per-actor fairness values immediately before this decision was served
    /// (last_served, wins). Rollback restores only this actor's serve, so an
    /// unresolved later commit's fairness is never erased by an earlier undo.
    pub fairness_prev: Option<(Tick, u64)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnresolvedEffect {
    pub receipt: EffectReceipt,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitOutcome<A> {
    Submitted { decision: Decision<A>, receipt: EffectReceipt },
    Deferred { decision: Decision<A> },
    Denied { decision: Decision<A>, reason: String },
    Failed { decision: Decision<A>, reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitReport<A> {
    pub outcomes: Vec<CommitOutcome<A>>,
    pub committed: Vec<EffectReceipt>,
    pub failed: Vec<Rejection<A>>,
    pub rolled_back: Vec<EffectReceipt>,
    pub unresolved: Vec<UnresolvedEffect>,
    pub uncommitted: Vec<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureMode {
    /// Each independent resolved decision is attempted; a failed actor is
    /// fail-held and its claims are released without disturbing winners that
    /// already reached the host.
    Continue,
    /// On the first non-Submitted outcome, withdraw remaining asks and
    /// compensate every effect already committed this frame in reverse order.
    RollbackFrame,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrecommitVerdict {
    Ready,
    Denied(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitOutcomeCode {
    Submitted { ticket: Option<u64> },
    Deferred,
    Denied { reason: String },
    Failed { reason: String },
}

/// Actual effect boundary (Gateway/Coordinator/Host). commit() is the only
/// place effects may be created. rollback() must only return RolledBack after
/// a real compensating effect / confirmed no-effect; otherwise Unresolved
/// keeps the receipt and actor fail-held (never silently releases claims).
pub trait CommitBackend<A> {
    fn precommit(&mut self, _decision: &Decision<A>) -> PrecommitVerdict {
        PrecommitVerdict::Ready
    }
    fn commit(&mut self, decision: &Decision<A>) -> CommitOutcomeCode;
    fn rollback(&mut self, _receipt: &EffectReceipt) -> RollbackOutcome {
        RollbackOutcome::Unresolved { reason: "backend has no rollback support".into() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RollbackOutcome {
    RolledBack,
    Unresolved { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RollbackReport {
    pub rolled_back: Vec<EffectReceipt>,
    pub unresolved: Vec<UnresolvedEffect>,
    pub resources_released: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FailHoldReason {
    CommitFailed(String),
    RollbackUnresolved(String),
    Operator(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailHold {
    pub actor: ActorId,
    pub reason: FailHoldReason,
    pub since: Tick,
    pub until: Option<Tick>,
}

/// Reusable W15 frame engine. Fairness and fail-holds survive begin_frame();
/// all other frame state resets. One commit attempt per frame.
/// Replayable review predicate snapshot. Runtime supplies a policy covering
/// Continuity/Safety and every hard reviewer (SiteRisk..ControllerReconcile
/// and StrikeEscape). commit_with_replay re-applies it to decisions revived by
/// commit-time re-arbitration/restore before they may reach the Host backend.
pub trait ReviewReplay<A> {
    fn keep(
        &self,
        stage: ReviewStage,
        decision: &Decision<A>,
        decisions: &[Decision<A>],
    ) -> bool;
}

pub struct W15Engine<A: Clone + PartialEq> {
    now: Tick,
    fairness: FairnessBook,
    frame: Frame<A>,
    stage: Lifecycle,
    finalized: bool,
    restored: bool,
    last_review_stage: Option<ReviewStage>,
    next_ask_seq: u64,
    late_seq: u64,
    fallback_seq: u64,
    next_effect_seq: u64,
    declared_passes: Option<Vec<PassSpec>>,
    last_pass: Option<PassSpec>,
    pass_log: Vec<PassRecord>,
    meta: BTreeMap<u64, CandidateMeta>,
    backup_extra: Vec<BackupExtra<A>>,
    rejections: Vec<Rejection<A>>,
    cohorts: BTreeMap<String, CohortRequirement>,
    committed: Vec<CommittedRecord<A>>,
    unresolved_rollbacks: Vec<UnresolvedEffect>,
    fail_holds: BTreeMap<ActorId, FailHold>,
    /// Candidate ids already rejected/review-removed/withdrawn this frame;
    /// they are never eligible for post-finalize revival.
    excluded: BTreeSet<u64>,
    /// Permission facts captured by finalize; reused for dependency/cohort
    /// revalidation after a commit-time withdrawal.
    last_facts: Option<PermissionFacts>,
    /// Review stages already executed this frame (native order uniqueness).
    seen_review_stages: BTreeSet<ReviewStage>,
    /// Actors whose winner was removed/replaced by a native reviewer; their
    /// rank losers are never auto-revived by finalize (only explicit backups).
    review_blocked_actors: BTreeSet<ActorId>,
    /// Decisions already committed to the host during this commit pass; a
    /// later dependency/cohort withdrawal cannot delete their live effects.
    commit_protected: BTreeSet<u64>,
    /// A winner was removed/failed; rerun rank/fairness/claim resolution over
    /// all uncommitted ranked candidates before committing the rest.
    needs_rearbitration: bool,
}

impl<A: Clone + PartialEq> W15Engine<A> {
    pub fn new(tick: Tick) -> Self {
        Self {
            now: tick,
            fairness: FairnessBook::default(),
            frame: Frame::new(tick),
            stage: Lifecycle::Collecting,
            finalized: false,
            restored: false,
            last_review_stage: None,
            next_ask_seq: 1,
            late_seq: 1,
            fallback_seq: 1,
            next_effect_seq: 1,
            declared_passes: None,
            last_pass: None,
            pass_log: Vec::new(),
            meta: BTreeMap::new(),
            backup_extra: Vec::new(),
            rejections: Vec::new(),
            cohorts: BTreeMap::new(),
            committed: Vec::new(),
            unresolved_rollbacks: Vec::new(),
            fail_holds: BTreeMap::new(),
            excluded: BTreeSet::new(),
            last_facts: None,
            seen_review_stages: BTreeSet::new(),
            review_blocked_actors: BTreeSet::new(),
            commit_protected: BTreeSet::new(),
            needs_rearbitration: false,
        }
    }

    pub fn begin_frame(&mut self, tick: Tick) {
        // Never discard an unresolved rollback: its receipt, retained claims
        // and held actor must stay visible until rollback retry resolves or a
        // controlled release is performed. Fail closed rather than starting a
        // fresh frame over an unresolved host effect.
        if !self.unresolved_rollbacks.is_empty() || self.stage == Lifecycle::RollbackHeld {
            return;
        }
        self.now = tick;
        self.frame = Frame::new(tick);
        self.stage = Lifecycle::Collecting;
        self.finalized = false;
        self.restored = false;
        self.last_review_stage = None;
        self.next_ask_seq = 1;
        self.late_seq = 1;
        self.fallback_seq = 1;
        self.next_effect_seq = 1;
        self.declared_passes = None;
        self.last_pass = None;
        self.pass_log.clear();
        self.meta.clear();
        self.backup_extra.clear();
        self.rejections.clear();
        self.cohorts.clear();
        self.committed.clear();
        self.unresolved_rollbacks.clear();
        self.excluded.clear();
        self.last_facts = None;
        self.seen_review_stages.clear();
        self.review_blocked_actors.clear();
        self.commit_protected.clear();
        self.needs_rearbitration = false;
        self.release_expired_fail_holds(tick);
    }

    pub fn now(&self) -> Tick {
        self.now
    }
    pub fn lifecycle(&self) -> Lifecycle {
        self.stage
    }
    pub fn is_finalized(&self) -> bool {
        self.finalized
    }
    pub fn last_review_stage(&self) -> Option<ReviewStage> {
        self.last_review_stage
    }
    pub fn restored(&self) -> bool {
        self.restored
    }
    pub fn fairness(&self) -> &FairnessBook {
        &self.fairness
    }
    pub fn fairness_mut(&mut self) -> &mut FairnessBook {
        &mut self.fairness
    }
    /// Share persistent fairness and fail-hold policy between cooperating
    /// engines (e.g. Runtime main collect batch and immediate compatibility
    /// submit frame) without sharing frame-local candidates/decisions.
    pub fn adopt_policy_state(
        &mut self,
        fairness: &FairnessBook,
        fail_holds: &BTreeMap<ActorId, FailHold>,
    ) {
        self.fairness = fairness.clone();
        self.fail_holds = fail_holds.clone();
    }
    pub fn decisions(&self) -> &[Decision<A>] {
        self.frame.decisions()
    }
    pub fn dropped(&self) -> &[arbiter::Dropped<A>] {
        self.frame.dropped()
    }
    pub fn candidates(&self) -> &[arbiter::Candidate<A>] {
        self.frame.candidates()
    }
    pub fn rejections(&self) -> &[Rejection<A>] {
        &self.rejections
    }
    pub fn passes(&self) -> &[PassRecord] {
        &self.pass_log
    }
    pub fn committed_records(&self) -> &[CommittedRecord<A>] {
        &self.committed
    }
    pub fn unresolved_rollbacks(&self) -> &[UnresolvedEffect] {
        &self.unresolved_rollbacks
    }
    pub fn fail_holds(&self) -> &BTreeMap<ActorId, FailHold> {
        &self.fail_holds
    }
    pub fn fail_hold(&self, actor: ActorId) -> Option<&FailHold> {
        self.fail_holds.get(&actor)
    }
    pub fn is_fail_held(&self, actor: ActorId) -> bool {
        self.fail_holds
            .get(&actor)
            .is_some_and(|h| h.until.is_none_or(|until| self.now < until))
    }
    pub fn hold_actor(
        &mut self,
        actor: ActorId,
        reason: FailHoldReason,
        until: Option<Tick>,
    ) {
        self.fail_holds.insert(
            actor,
            FailHold { actor, reason, since: self.now, until },
        );
    }
    pub fn release_fail_hold(&mut self, actor: ActorId) -> bool {
        self.fail_holds.remove(&actor).is_some()
    }
    pub fn release_expired_fail_holds(&mut self, now: Tick) -> usize {
        let before = self.fail_holds.len();
        self.fail_holds
            .retain(|_, h| h.until.is_none_or(|until| now < until));
        before - self.fail_holds.len()
    }

    /// Optional pre-declaration of every pass in causal order. Once declared,
    /// collect() must use a declared PassSpec and may not go backwards.
    pub fn declare_passes(&mut self, passes: &[PassSpec]) -> Result<(), W15Error> {
        self.require_collecting()?;
        let mut seen = BTreeSet::new();
        let mut last: Option<PassSpec> = None;
        for pass in passes {
            if !seen.insert(pass.id) {
                return Err(W15Error::DuplicatePassDeclaration(pass.id));
            }
            if let Some(previous) = last {
                if pass.causal_key() < previous.causal_key() {
                    return Err(W15Error::PassPlanNotMonotonic(pass.id));
                }
            }
            last = Some(*pass);
        }
        self.declared_passes = Some(passes.to_vec());
        Ok(())
    }

    fn require_collecting(&self) -> Result<(), W15Error> {
        if self.stage != Lifecycle::Collecting {
            return Err(W15Error::WrongLifecycle {
                expected: "collecting",
                actual: self.stage,
            });
        }
        Ok(())
    }

    /// Collect one pass's asks without touching the host. Returns the stable
    /// candidate ids in ask order (dependencies may reference these later).
    pub fn collect(
        &mut self,
        pass: PassSpec,
        asks: impl IntoIterator<Item = Ask<A>>,
    ) -> Result<Vec<u64>, W15Error> {
        self.require_collecting()?;
        let declared = self.declared_passes.clone();
        if let Some(declared) = declared {
            let Some(index) = declared.iter().position(|p| p.id == pass.id) else {
                return Err(W15Error::UndeclaredPass(pass.id));
            };
            if let Some(previous) = self.last_pass
                && declared
                    .iter()
                    .position(|p| p.id == previous.id)
                    .is_some_and(|prev| index < prev)
            {
                return Err(W15Error::PassOrder { pass: pass.id, previous: previous.id });
            }
            // Exact phase/order from the declaration wins for provenance.
            let spec = declared[index];
            return self.collect_offers(spec, asks);
        }
        if let Some(previous) = self.last_pass
            && pass.causal_key() < previous.causal_key()
        {
            return Err(W15Error::PassOrder { pass: pass.id, previous: previous.id });
        }
        self.collect_offers(pass, asks)
    }

    fn collect_offers(
        &mut self,
        pass: PassSpec,
        asks: impl IntoIterator<Item = Ask<A>>,
    ) -> Result<Vec<u64>, W15Error> {
        let asks: Vec<Ask<A>> = asks.into_iter().collect();
        for ask in &asks {
            for dep in &ask.dependencies {
                if !self.meta.contains_key(dep) {
                    return Err(W15Error::UnknownDependency { dependency: *dep });
                }
            }
        }
        let mut ids = Vec::with_capacity(asks.len());
        for ask in asks {
            let Ask {
                actor,
                rank,
                order,
                claims,
                protected,
                expires,
                dependencies,
                cohort,
                permission,
                members,
                member_permissions,
            } = ask;
            let seq = self.next_ask_seq;
            self.next_ask_seq += 1;
            let meta = CandidateMeta {
                actor,
                pass,
                order_key: (1, seq),
                claims: claims.clone(),
                permission,
                dependencies,
                cohort,
                members,
                member_permissions,
                origin: MetaOrigin::Ranked,
            };
            let id = self.frame.offer_guarded(
                actor,
                rank,
                pass.id,
                order,
                claims,
                protected,
                expires,
            );
            self.meta.insert(id, meta);
            ids.push(id);
        }
        self.last_pass = Some(pass);
        self.pass_log.push(PassRecord { pass, ids: ids.clone() });
        Ok(ids)
    }

    /// Register an evaluated tactical backup (native bounded at two per actor,
    /// distinct order). Never a rank loser: restore_backups only considers an
    /// actor whose winner a reviewer removed.
    pub fn register_backup(
        &mut self,
        actor: ActorId,
        rank: u8,
        pass: PassSpec,
        order: A,
        claims: Vec<ResourceKey>,
        source: &'static str,
        permission: PermissionSpec,
    ) -> Result<bool, W15Error> {
        self.require_collecting()?;
        let accepted = self.frame.offer_backup(
            actor,
            rank,
            pass.id,
            order.clone(),
            claims,
            source,
        );
        if accepted {
            self.backup_extra.push(BackupExtra {
                actor,
                order,
                pass,
                permission,
            });
        }
        Ok(accepted)
    }

    /// Native require_attack_cohort: all members must be present in the final
    /// accepted set (new cohort-tagged orders or already-standing members).
    pub fn require_cohort(
        &mut self,
        key: impl Into<String>,
        target: ActorId,
        members: BTreeSet<ActorId>,
    ) -> Result<(), W15Error> {
        self.require_cohort_with_standing(key, target, members, BTreeSet::new())
    }

    pub fn require_cohort_with_standing(
        &mut self,
        key: impl Into<String>,
        target: ActorId,
        members: BTreeSet<ActorId>,
        standing: BTreeSet<ActorId>,
    ) -> Result<(), W15Error> {
        if !matches!(self.stage, Lifecycle::Collecting | Lifecycle::Resolved) {
            return Err(W15Error::WrongLifecycle {
                expected: "collecting or resolved",
                actual: self.stage,
            });
        }
        let key = key.into();
        match self.cohorts.get_mut(&key) {
            Some(existing) if existing.target != target => {
                return Err(W15Error::CohortKeyConflict(key));
            }
            Some(existing) => {
                existing.members.extend(members);
                existing.standing.extend(standing);
            }
            None => {
                self.cohorts.insert(
                    key,
                    CohortRequirement { target, members, standing },
                );
            }
        }
        if self.stage == Lifecycle::Resolved {
            self.finalized = false;
        }
        Ok(())
    }

    /// Rank/resource resolution only. All passes must already be collected.
    pub fn resolve(&mut self) -> Result<Vec<Decision<A>>, W15Error> {
        self.resolve_with_facts(&PermissionFacts::default())
    }

    /// Pre-filter ineligible candidates (fail-held, final permission/rule/
    /// authority/safety facts, missing/cascaded causal dependency) BEFORE rank
    /// and resource arbitration. An ineligible stronger ask can therefore
    /// never occupy an actor/resource or suppress a legal contender.
    pub fn resolve_with_facts(
        &mut self,
        facts: &PermissionFacts,
    ) -> Result<Vec<Decision<A>>, W15Error> {
        if self.stage != Lifecycle::Collecting {
            return Err(W15Error::WrongLifecycle {
                expected: "collecting",
                actual: self.stage,
            });
        }
        self.release_expired_fail_holds(self.now);
        let candidates = self.frame.candidates().to_vec();
        let mut invalid: BTreeMap<u64, DenyReason> = BTreeMap::new();
        for c in &candidates {
            let Some(meta) = self.meta.get(&c.id) else {
                invalid.insert(c.id, DenyReason::MissingMetadata);
                continue;
            };
            if self.is_fail_held(c.actor) {
                invalid.insert(c.id, DenyReason::FailHeld { actor: c.actor });
                continue;
            }
            if let Some(reason) = permission_deny(c.actor, &meta.permission, facts) {
                invalid.insert(c.id, reason);
                continue;
            }
            if let Some(required) = meta
                .dependencies
                .iter()
                .find(|dep| !candidates.iter().any(|x| x.id == **dep))
            {
                invalid.insert(c.id, DenyReason::CausalDependency { required: *required });
            }
        }
        loop {
            let mut changed = false;
            for c in &candidates {
                if invalid.contains_key(&c.id) {
                    continue;
                }
                let Some(meta) = self.meta.get(&c.id) else { continue; };
                if let Some(required) = meta.dependencies.iter().find(|dep| invalid.contains_key(dep)) {
                    invalid.insert(c.id, DenyReason::CausalDependency { required: *required });
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        for c in &candidates {
            if let Some(reason) = invalid.get(&c.id) {
                self.excluded.insert(c.id);
                self.rejections.push(Rejection {
                    id: c.id,
                    actor: c.actor,
                    pass: c.pass,
                    order: c.order.clone(),
                    reason: RejectReason::Final(reason.clone()),
                });
            }
        }
        let eligible: BTreeSet<u64> = candidates
            .iter()
            .filter(|c| !invalid.contains_key(&c.id))
            .map(|c| c.id)
            .collect();
        let winners = self.frame.resolve_filtered(&self.fairness, |c| eligible.contains(&c.id));
        self.stage = Lifecycle::Resolved;
        self.finalized = false;
        self.restored = false;
        self.last_review_stage = None;
        self.seen_review_stages.clear();
        self.needs_rearbitration = false;
        self.last_facts = Some(facts.clone());
        Ok(winners)
    }

    fn require_resolved(&self) -> Result<(), W15Error> {
        if self.stage != Lifecycle::Resolved {
            return Err(W15Error::WrongLifecycle {
                expected: "resolved",
                actual: self.stage,
            });
        }
        Ok(())
    }

    /// Native mission::review_soft_fire: remove unprotected ordinary winners
    /// matching keep()==false. protected winners can never be removed here.
    pub fn soft_review(
        &mut self,
        mut keep: impl FnMut(&Decision<A>) -> bool,
    ) -> Result<ReviewReport<A>, W15Error> {
        self.require_resolved()?;
        if self.restored {
            return Err(W15Error::ReviewAfterRestore(ReviewStage::Continuity));
        }
        if self.last_review_stage.is_some()
            || self.seen_review_stages.contains(&ReviewStage::Continuity)
        {
            return Err(W15Error::ReviewOrder {
                stage: ReviewStage::Continuity,
                last: self.last_review_stage,
            });
        }
        let before = self.frame.decisions().to_vec();
        self.frame.retain_soft(|d| keep(d));
        self.last_review_stage = Some(ReviewStage::Continuity);
        self.seen_review_stages.insert(ReviewStage::Continuity);
        self.finalized = false;
        Ok(self.record_removed(ReviewStage::Continuity, before, ReviewCause::Removed))
    }

    /// Native safety::review hard stage. Every replacement/veto removes prior
    /// winners regardless of protected; replacements are prepended in stable
    /// order, conflicting choices refused, exact disengagement recorded.
    pub fn safety_review(
        &mut self,
        plan: SafetyPlan<A>,
    ) -> Result<SafetyReport<A>, W15Error> {
        self.require_resolved()?;
        if self.restored {
            return Err(W15Error::ReviewAfterRestore(ReviewStage::Safety));
        }
        if self.seen_review_stages.contains(&ReviewStage::Safety) {
            return Err(W15Error::ReviewOrder {
                stage: ReviewStage::Safety,
                last: self.last_review_stage,
            });
        }
        if let Some(last) = self.last_review_stage
            && last != ReviewStage::Continuity
        {
            return Err(W15Error::ReviewOrder {
                stage: ReviewStage::Safety,
                last: Some(last),
            });
        }
        let veto: BTreeSet<ActorId> = plan.veto.iter().copied().collect();
        let replace: BTreeSet<ActorId> = plan.replacements.iter().map(|r| r.actor).collect();
        let before = self.frame.decisions().to_vec();
        self.frame
            .retain(|d| !veto.contains(&d.actor) && !replace.contains(&d.actor));
        let after_retain = self.frame.decisions().to_vec();
        let mut removed = Vec::new();
        for d in &before {
            if !after_retain.iter().any(|kept| kept.id == d.id) {
                removed.push(d.clone());
                let cause = if replace.contains(&d.actor) {
                    ReviewCause::ReplacedBySafety
                } else {
                    ReviewCause::SafetyVetoed
                };
                self.excluded.insert(d.id);
                self.review_blocked_actors.insert(d.actor);
                self.rejections.push(Rejection {
                    id: d.id,
                    actor: d.actor,
                    pass: d.pass,
                    order: d.order.clone(),
                    reason: RejectReason::Review { stage: ReviewStage::Safety, cause },
                });
            }
        }
        let urgent: Vec<Urgent<A>> = plan
            .replacements
            .iter()
            .map(|r| Urgent {
                actor: r.actor,
                rank: r.rank,
                pass: r.pass.id,
                order: r.order.clone(),
                claims: r.claims.clone(),
                protected: r.protected,
            })
            .collect();
        self.frame.prepend_review(urgent);
        let after_prepend = self.frame.decisions().to_vec();
        for d in &after_retain {
            if !after_prepend.iter().any(|kept| kept.id == d.id) {
                removed.push(d.clone());
                self.excluded.insert(d.id);
                self.review_blocked_actors.insert(d.actor);
                self.rejections.push(Rejection {
                    id: d.id,
                    actor: d.actor,
                    pass: d.pass,
                    order: d.order.clone(),
                    reason: RejectReason::Review {
                        stage: ReviewStage::Safety,
                        cause: ReviewCause::UrgentPreempted,
                    },
                });
            }
        }
        let before_ids: BTreeSet<u64> = after_retain.iter().map(|d| d.id).collect();
        let added: Vec<Decision<A>> = after_prepend
            .iter()
            .filter(|d| !before_ids.contains(&d.id))
            .cloned()
            .collect();
        let mut disengaged = Vec::new();
        for (index, d) in added.iter().enumerate() {
            let matched = plan
                .replacements
                .iter()
                .find(|r| r.actor == d.actor && r.order == d.order);
            let pass = matched.map(|r| r.pass).unwrap_or(PassSpec::new(
                d.pass,
                PassPhase::Late,
                0,
            ));
            let meta = CandidateMeta {
                actor: d.actor,
                pass,
                order_key: (0, index as u64),
                claims: d.claims.clone(),
                permission: matched
                    .map(|r| r.permission.clone())
                    .unwrap_or_default(),
                dependencies: matched.map(|r| r.dependencies.clone()).unwrap_or_default(),
                cohort: matched.and_then(|r| r.cohort.clone()),
                members: matched.map(|r| r.members.clone()).unwrap_or_default(),
                member_permissions: matched
                    .map(|r| r.member_permissions.clone())
                    .unwrap_or_default(),
                origin: MetaOrigin::SafetyPrepend,
            };
            self.meta.insert(d.id, meta);
            if matched.is_some_and(|r| r.disengage)
                && self.frame.allow_disengagement(d.actor, &d.order)
            {
                disengaged.push(d.actor);
            }
        }
        let added_actors: BTreeSet<ActorId> = added.iter().map(|d| d.actor).collect();
        let refused = plan
            .replacements
            .iter()
            .map(|r| r.actor)
            .filter(|actor| !added_actors.contains(actor))
            .collect();
        self.last_review_stage = Some(ReviewStage::Safety);
        self.seen_review_stages.insert(ReviewStage::Safety);
        self.finalized = false;
        Ok(SafetyReport { removed, added, refused, disengaged })
    }

    fn validate_hard_stage(&self, stage: ReviewStage) -> Result<(), W15Error> {
        self.require_resolved()?;
        if !stage.is_hard_review_stage() {
            return Err(W15Error::WrongReviewApi(stage));
        }
        if self.seen_review_stages.contains(&stage) {
            return Err(W15Error::ReviewOrder { stage, last: self.last_review_stage });
        }
        if self.restored && stage != ReviewStage::StrikeEscape {
            return Err(W15Error::ReviewAfterRestore(stage));
        }
        if !self.restored && stage == ReviewStage::StrikeEscape {
            // Native late strike escape runs only after the fallback restore
            // point, never before main reviewers or before restore.
            return Err(W15Error::ReviewOrder { stage, last: self.last_review_stage });
        }
        if let Some(last) = self.last_review_stage
            && stage < last
        {
            return Err(W15Error::ReviewOrder { stage, last: Some(last) });
        }
        Ok(())
    }

    /// Hard final reviewer removal (site risk, prize, liberation, superweapon,
    /// factory handoff, fortification, native transit, controller reconcile,
    /// strike escape). Protected does not survive a hard reviewer.
    pub fn review_retain(
        &mut self,
        stage: ReviewStage,
        mut keep: impl FnMut(&Decision<A>) -> bool,
    ) -> Result<ReviewReport<A>, W15Error> {
        self.validate_hard_stage(stage)?;
        let before = self.frame.decisions().to_vec();
        self.frame.retain(|d| keep(d));
        self.last_review_stage = Some(stage);
        self.seen_review_stages.insert(stage);
        self.finalized = false;
        Ok(self.record_removed(stage, before, ReviewCause::Removed))
    }

    /// Late reviewer replacement appended after surviving ranked asks (native
    /// Outbox::review_push_order). Refuses if another actor's surviving claim
    /// conflicts. The exact disengagement permission is scoped to this order.
    pub fn review_push(
        &mut self,
        stage: ReviewStage,
        push: ReviewPush<A>,
    ) -> Result<bool, W15Error> {
        self.validate_hard_stage(stage)?;
        let ReviewPush {
            actor,
            rank,
            pass,
            order,
            claims,
            protected,
            permission,
            cohort,
            dependencies,
            members,
            member_permissions,
            disengage,
        } = push;
        let before = self.frame.decisions().to_vec();
        let accepted = self.frame.review_push(
            actor,
            rank,
            pass.id,
            order.clone(),
            claims.clone(),
            protected,
        );
        if accepted {
            let after = self.frame.decisions().to_vec();
            let new = after
                .iter()
                .find(|d| !before.iter().any(|old| old.id == d.id))
                .cloned();
            for old in &before {
                if !after.iter().any(|kept| kept.id == old.id) {
                    self.excluded.insert(old.id);
                    self.review_blocked_actors.insert(old.actor);
                    self.rejections.push(Rejection {
                        id: old.id,
                        actor: old.actor,
                        pass: old.pass,
                        order: old.order.clone(),
                        reason: RejectReason::Review {
                            stage,
                            cause: ReviewCause::ReplacedByPush,
                        },
                    });
                }
            }
            if let Some(d) = new {
                let meta = CandidateMeta {
                    actor: d.actor,
                    pass,
                    order_key: (2, self.late_seq),
                    claims: d.claims.clone(),
                    permission,
                    dependencies,
                    cohort,
                    members,
                    member_permissions,
                    origin: MetaOrigin::ReviewPush,
                };
                self.late_seq += 1;
                self.meta.insert(d.id, meta);
                if disengage {
                    self.frame.allow_disengagement(d.actor, &d.order);
                }
            }
        }
        self.last_review_stage = Some(stage);
        self.seen_review_stages.insert(stage);
        self.finalized = false;
        Ok(accepted)
    }

    fn record_removed(
        &mut self,
        stage: ReviewStage,
        before: Vec<Decision<A>>,
        cause: ReviewCause,
    ) -> ReviewReport<A> {
        let current: BTreeSet<u64> = self.frame.decisions().iter().map(|d| d.id).collect();
        let mut removed = Vec::new();
        for d in before {
            if !current.contains(&d.id) {
                self.excluded.insert(d.id);
                self.review_blocked_actors.insert(d.actor);
                self.rejections.push(Rejection {
                    id: d.id,
                    actor: d.actor,
                    pass: d.pass,
                    order: d.order.clone(),
                    reason: RejectReason::Review { stage, cause },
                });
                removed.push(d);
            }
        }
        ReviewReport { stage, removed, added: Vec::new() }
    }

    /// Native fallback::restore: only actors whose evaluated winner a reviewer
    /// removed are considered; each backup is independently revalidated
    /// (including built-in permission facts), conflicts are skipped, and at
    /// most one alternative is restored per actor. After this call only the
    /// late StrikeEscape filter may run before finalize() again.
    pub fn restore_backups(
        &mut self,
        facts: &PermissionFacts,
        mut revalidate: impl FnMut(&Backup<A>) -> bool,
    ) -> Result<Vec<Decision<A>>, W15Error> {
        self.require_resolved()?;
        if self.restored {
            return Err(W15Error::AlreadyRestored);
        }
        // Fallback restore is the native last-chance point: every main
        // reviewer through ControllerReconcile must have run exactly once in
        // order before any evaluated backup may be restored.
        for stage in NATIVE_REVIEW_ORDER
            .iter()
            .copied()
            .filter(|s| *s != ReviewStage::StrikeEscape)
        {
            if !self.seen_review_stages.contains(&stage) {
                return Err(W15Error::ReviewOrder {
                    stage,
                    last: self.last_review_stage,
                });
            }
        }
        if self.last_review_stage != Some(ReviewStage::ControllerReconcile) {
            return Err(W15Error::ReviewOrder {
                stage: ReviewStage::ControllerReconcile,
                last: self.last_review_stage,
            });
        }
        let extras = self.backup_extra.clone();
        let restored = self.frame.restore_backups(|backup| {
            if let Some(extra) = extras
                .iter()
                .find(|e| e.actor == backup.actor && e.order == backup.order)
                && permission_deny(backup.actor, &extra.permission, facts).is_some()
            {
                return false;
            }
            revalidate(backup)
        });
        for d in &restored {
            let extra = self
                .backup_extra
                .iter()
                .find(|e| e.actor == d.actor && e.order == d.order);
            let meta = CandidateMeta {
                actor: d.actor,
                pass: extra.map(|e| e.pass).unwrap_or(PassSpec::new(
                    d.pass,
                    PassPhase::Late,
                    0,
                )),
                order_key: (3, self.fallback_seq),
                claims: d.claims.clone(),
                permission: extra.map(|e| e.permission.clone()).unwrap_or_default(),
                dependencies: Vec::new(),
                cohort: None,
                members: Vec::new(),
                member_permissions: Vec::new(),
                origin: MetaOrigin::Fallback,
            };
            self.fallback_seq += 1;
            self.meta.insert(d.id, meta);
        }
        self.restored = true;
        self.finalized = false;
        Ok(restored)
    }

    /// Final admission filters: rule gate/provenance, FATAL dependency
    /// quarantine, authority, structure risk, native transit, ballistic safety,
    /// factory handoff, plus causal dependencies, cohorts and fail-holds.
    /// Iterates to a fixed point so removing a dependency / cohort member
    /// fails its dependants closed. Idempotent until a review/restore changes
    /// decisions; commit requires a finalize with no later change.
    pub fn finalize(
        &mut self,
        facts: &PermissionFacts,
    ) -> Result<FinalReport<A>, W15Error> {
        self.require_resolved()?;
        if self.restored && !self.seen_review_stages.contains(&ReviewStage::StrikeEscape) {
            return Err(W15Error::ReviewOrder {
                stage: ReviewStage::StrikeEscape,
                last: self.last_review_stage,
            });
        }
        self.release_expired_fail_holds(self.now);
        self.last_facts = Some(facts.clone());
        let mut all_removed = Vec::new();
        let max_rounds = self.frame.candidates().len() + self.cohorts.len() + 4;
        for _ in 0..max_rounds {
            let decisions = self.frame.decisions().to_vec();
            let ids: BTreeSet<u64> = decisions.iter().map(|d| d.id).collect();
            let mut invalid: BTreeMap<u64, DenyReason> = BTreeMap::new();
            for d in &decisions {
                if self.commit_protected.contains(&d.id) {
                    continue;
                }
                let Some(meta) = self.meta.get(&d.id) else {
                    invalid.insert(d.id, DenyReason::MissingMetadata);
                    continue;
                };
                if self.is_fail_held(d.actor) {
                    invalid.insert(d.id, DenyReason::FailHeld { actor: d.actor });
                    continue;
                }
                if let Some(member) = meta.members.iter().find(|m| self.is_fail_held(**m)) {
                    invalid.insert(d.id, DenyReason::FailHeld { actor: *member });
                    continue;
                }
                if let Some(required) = meta
                    .dependencies
                    .iter()
                    .find(|dep| !ids.contains(*dep))
                {
                    invalid.insert(d.id, DenyReason::CausalDependency { required: *required });
                    continue;
                }
                if let Some(reason) = permission_deny(d.actor, &meta.permission, facts) {
                    invalid.insert(d.id, reason);
                    continue;
                }
                if let Some(reason) = meta.member_permissions.iter().find_map(|(member, perm)| {
                    permission_deny(*member, perm, facts)
                }) {
                    invalid.insert(d.id, reason);
                    continue;
                }
            }
            // Cohort completeness: evaluate against survivors of permission /
            // dependency / fail-hold filtering. Any missing required member
            // fails every new cohort-tagged member closed (no downgrade).
            for d in &decisions {
                if invalid.contains_key(&d.id) || self.commit_protected.contains(&d.id) {
                    continue;
                }
                let Some(meta) = self.meta.get(&d.id) else {
                    continue;
                };
                let Some(tag) = &meta.cohort else {
                    continue;
                };
                let Some(req) = self.cohorts.get(&tag.key) else {
                    invalid.insert(
                        d.id,
                        DenyReason::CohortUnsatisfied {
                            key: tag.key.clone(),
                            missing: Vec::new(),
                        },
                    );
                    continue;
                };
                if tag.target != req.target {
                    invalid.insert(
                        d.id,
                        DenyReason::CohortUnsatisfied {
                            key: tag.key.clone(),
                            missing: req.members.iter().copied().collect(),
                        },
                    );
                }
            }
            for (key, req) in &self.cohorts {
                let missing: Vec<ActorId> = req
                    .members
                    .iter()
                    .copied()
                    .filter(|member| {
                        !req.standing.contains(member)
                            && !decisions.iter().any(|d| {
                                if invalid.contains_key(&d.id) {
                                    return false;
                                }
                                let Some(meta) = self.meta.get(&d.id) else {
                                    return false;
                                };
                                let has_tag = meta.cohort.as_ref().is_some_and(|tag| {
                                    tag.key == *key && tag.target == req.target
                                });
                                has_tag && (d.actor == *member || meta.members.contains(member))
                            })
                    })
                    .collect();
                if missing.is_empty() {
                    continue;
                }
                for d in &decisions {
                    if invalid.contains_key(&d.id) {
                        continue;
                    }
                    if !self.commit_protected.contains(&d.id)
                        && self
                            .meta
                            .get(&d.id)
                            .and_then(|m| m.cohort.as_ref())
                            .is_some_and(|tag| tag.key == *key && tag.target == req.target)
                    {
                        invalid.insert(
                            d.id,
                            DenyReason::CohortUnsatisfied {
                                key: key.clone(),
                                missing: missing.clone(),
                            },
                        );
                    }
                }
            }
            if invalid.is_empty() {
                // A removed/failed winner must not permanently suppress a
                // legal dropped contender for the same actor/resource. Re-run
                // full rank/fairness/claim arbitration over uncommitted ranked
                // candidates when something was removed or failed.
                if self.needs_rearbitration {
                    self.needs_rearbitration = false;
                    if self.rearbitrate_uncommitted() {
                        self.finalized = false;
                        continue;
                    }
                }
                self.finalized = true;
                return Ok(FinalReport {
                    kept: self.frame.decisions().to_vec(),
                    removed: all_removed,
                });
            }
            self.needs_rearbitration = true;
            for d in &decisions {
                if let Some(reason) = invalid.get(&d.id) {
                    self.excluded.insert(d.id);
                    let rejection = Rejection {
                        id: d.id,
                        actor: d.actor,
                        pass: d.pass,
                        order: d.order.clone(),
                        reason: RejectReason::Final(reason.clone()),
                    };
                    self.rejections.push(rejection.clone());
                    all_removed.push(rejection);
                }
            }
            self.frame.retain(|d| !invalid.contains_key(&d.id));
            self.finalized = false;
        }
        Err(W15Error::FinalizationDidNotConverge)
    }

    /// Full re-arbitration of uncommitted ranked work: detach every
    /// uncommitted Ranked decision (keeping committed/reviewer/fallback
    /// decisions fixed), then re-offer all eligible candidates in native
    /// rank/fairness/sequence order. This can evict an uncommitted lower-ranked
    /// survivor when a higher-ranked candidate's blocker was removed (the old
    /// free-claim-only revival could not). Stable candidate ids are preserved.
    fn rearbitrate_uncommitted(&mut self) -> bool {
        let decisions = self.frame.decisions().to_vec();
        let before: BTreeSet<u64> = decisions.iter().map(|d| d.id).collect();
        let disengagements: Vec<(ActorId, A)> = decisions.iter()
            .filter(|d| self.frame.disengagement_allowed(d.actor, &d.order))
            .map(|d| (d.actor, d.order.clone()))
            .collect();
        let protected = self.commit_protected.clone();
        let ranked: BTreeSet<u64> = self.meta.iter()
            .filter(|(_, m)| matches!(m.origin, MetaOrigin::Ranked))
            .map(|(id, _)| *id)
            .collect();
        let _removed = self.frame.detach_for_rearbitration(|d| {
            protected.contains(&d.id) || !ranked.contains(&d.id)
        });
        let mut rows: Vec<(u8, Tick, u64, u64)> = self.frame.candidates().iter()
            .filter(|c| {
                !self.excluded.contains(&c.id)
                    && !self.review_blocked_actors.contains(&c.actor)
                    && self.meta.contains_key(&c.id)
            })
            .map(|c| (c.rank, self.fairness.last_served(c.actor), c.seq, c.id))
            .collect();
        rows.sort_by_key(|(rank, served, seq, id)| (*rank, *served, *seq, *id));
        for (_, _, _, id) in rows {
            let _ = self.frame.revive_candidate(id, &self.fairness);
        }
        for (actor, order) in disengagements {
            let still = self.frame.decisions().iter()
                .any(|d| d.actor == actor && d.order == order);
            if still {
                self.frame.allow_disengagement(actor, &order);
            }
        }
        let after: BTreeSet<u64> = self.frame.decisions().iter().map(|d| d.id).collect();
        before != after
    }

    /// Replay the caller's review predicate snapshot over every uncommitted
    /// decision after commit-time re-arbitration/restore. Each failing
    /// decision is withdrawn with Review cause Removed, added to excluded and
    /// review_blocked_actors (so same-actor alternatives do not revive), and
    /// returned as a fresh rejection for the commit report. Committed
    /// protected decisions are never removed.
    fn replay_reviews(&mut self, replay: &dyn ReviewReplay<A>) -> Vec<Rejection<A>> {
        let stages: Vec<ReviewStage> = NATIVE_REVIEW_ORDER.iter().copied()
            .filter(|s| self.seen_review_stages.contains(s))
            .collect();
        let mut removed = Vec::new();
        for stage in stages {
            let ids: Vec<u64> = self.frame.decisions().iter()
                .filter(|d| !self.commit_protected.contains(&d.id))
                .map(|d| d.id)
                .collect();
            if ids.is_empty() { continue; }
            let snapshot = self.frame.decisions().to_vec();
            for id in ids {
                let Some(d) = self.frame.decisions().iter().find(|d| d.id == id).cloned()
                else { continue; };
                if replay.keep(stage, &d, &snapshot) { continue; }
                if self.withdraw_decision(
                    id,
                    RejectReason::Review { stage, cause: ReviewCause::Removed },
                ).is_some() {
                    self.review_blocked_actors.insert(d.actor);
                    if let Some(rejection) = self.rejections.last() {
                        removed.push(rejection.clone());
                    }
                }
            }
        }
        removed
    }

    /// Re-arbitrate previously dropped (never-decided, not excluded)
    /// candidates in native rank/fairness/sequence order. Fram::revive_candidate
    /// preserves each candidate's original stable id, so pending commit
    /// bindings and causal dependency ids stay exact.
    fn try_revive(&mut self) -> bool {
        let decisions = self.frame.decisions().to_vec();
        let mut rows: Vec<(u8, Tick, u64, u64)> = self.frame.candidates().iter()
            .filter(|c| {
                !self.excluded.contains(&c.id)
                    && !self.review_blocked_actors.contains(&c.actor)
                    && self.meta.contains_key(&c.id)
                    && !decisions.iter().any(|d| d.id == c.id || d.actor == c.actor)
            })
            .map(|c| (c.rank, self.fairness.last_served(c.actor), c.seq, c.id))
            .collect();
        rows.sort_by_key(|(rank, served, seq, id)| (*rank, *served, *seq, *id));
        let mut revived = false;
        for (_, _, _, id) in rows {
            if self.frame.revive_candidate(id, &self.fairness).is_some() {
                revived = true;
            }
        }
        revived
    }

    fn commit_order(&self) -> Result<Vec<u64>, W15Error> {
        let mut rows = Vec::new();
        for d in self.frame.decisions() {
            let meta = self
                .meta
                .get(&d.id)
                .ok_or(W15Error::MissingMetadata(d.id))?;
            rows.push((d.id, meta.order_key));
        }
        rows.sort_by_key(|(id, key)| (*key, *id));
        Ok(rows.into_iter().map(|(id, _)| id).collect())
    }

    fn withdraw_decision(&mut self, id: u64, reason: RejectReason) -> Option<Decision<A>> {
        let removed = self
            .frame
            .decisions()
            .iter()
            .find(|d| d.id == id)
            .cloned()?;
        self.frame.retain(|d| d.id != id);
        self.excluded.insert(id);
        self.rejections.push(Rejection {
            id: removed.id,
            actor: removed.actor,
            pass: removed.pass,
            order: removed.order.clone(),
            reason,
        });
        Some(removed)
    }

    /// Unified commit. Only finalize()-approved winners reach backend.commit,
    /// in native ask order (urgent safety replacements first, then pass/ask
    /// order, then review pushes, then evaluated fallbacks). Fairness is
    /// served only after an actual Submitted outcome. Failed winners are
    /// removed, claims released and their actor fail-held; rollback mode
    /// compensates committed effects in reverse order.
    pub fn commit(
        &mut self,
        backend: &mut impl CommitBackend<A>,
        mode: FailureMode,
    ) -> Result<CommitReport<A>, W15Error> {
        self.commit_with_replay(backend, mode, None)
    }

    /// Commit with a replayable review-policy snapshot. After any Continue-mode
    /// withdrawal/re-arbitration the policy is replayed over all revived
    /// uncommitted decisions; failing ones are rejected/blocked and finalize
    /// re-runs until no unreviewed/invalid survivor remains. Existing commit
    /// keeps the legacy behavior for explicit tests without a policy.
    pub fn commit_with_replay(
        &mut self,
        backend: &mut impl CommitBackend<A>,
        mode: FailureMode,
        replay: Option<&dyn ReviewReplay<A>>,
    ) -> Result<CommitReport<A>, W15Error> {
        self.require_resolved()?;
        if !self.finalized {
            return Err(W15Error::WrongLifecycle {
                expected: "finalized",
                actual: self.stage,
            });
        }
        let mut report = CommitReport {
            outcomes: Vec::new(),
            committed: Vec::new(),
            failed: Vec::new(),
            rolled_back: Vec::new(),
            unresolved: Vec::new(),
            uncommitted: Vec::new(),
        };
        let mut handled: BTreeSet<u64> = BTreeSet::new();
        let mut committed_ids: BTreeSet<u64> = BTreeSet::new();
        loop {
            let order = self.commit_order()?;
            let Some(id) = order.iter().copied().find(|id| !handled.contains(id)) else {
                break;
            };
            handled.insert(id);
            let Some(decision) = self
                .frame
                .decisions()
                .iter()
                .find(|d| d.id == id)
                .cloned()
            else {
                continue;
            };
            let mut submitted = false;
            match backend.precommit(&decision) {
                PrecommitVerdict::Denied(reason) => {
                    self.withdraw_decision(id, RejectReason::CommitDenied(reason.clone()));
                    if let Some(r) = self.rejections.last() {
                        report.failed.push(r.clone());
                    }
                    report.outcomes.push(CommitOutcome::Denied {
                        decision,
                        reason,
                    });
                }
                PrecommitVerdict::Ready => match backend.commit(&decision) {
                    CommitOutcomeCode::Submitted { ticket } => {
                        let receipt = EffectReceipt {
                            decision_id: id,
                            actor: decision.actor,
                            ticket,
                            effect_seq: self.next_effect_seq,
                        };
                        self.next_effect_seq += 1;
                        let prev_fairness = (
                            self.fairness.last_served(decision.actor),
                            self.fairness.wins(decision.actor),
                        );
                        self.fairness.served(decision.actor, self.now);
                        self.committed.push(CommittedRecord {
                            decision: decision.clone(),
                            receipt: receipt.clone(),
                            rolled_back: false,
                            fairness_prev: Some(prev_fairness),
                        });
                        committed_ids.insert(id);
                        report.committed.push(receipt.clone());
                        report.outcomes.push(CommitOutcome::Submitted {
                            decision,
                            receipt,
                        });
                        submitted = true;
                    }
                    CommitOutcomeCode::Deferred => {
                        self.withdraw_decision(id, RejectReason::CommitDeferred);
                        if let Some(r) = self.rejections.last() {
                            report.failed.push(r.clone());
                        }
                        report.outcomes.push(CommitOutcome::Deferred { decision });
                    }
                    CommitOutcomeCode::Denied { reason } => {
                        self.withdraw_decision(id, RejectReason::CommitDenied(reason.clone()));
                        if let Some(r) = self.rejections.last() {
                            report.failed.push(r.clone());
                        }
                        report.outcomes.push(CommitOutcome::Denied {
                            decision,
                            reason,
                        });
                    }
                    CommitOutcomeCode::Failed { reason } => {
                        let member_actors: Vec<ActorId> = self.meta.get(&id)
                            .map(|m| m.members.clone())
                            .unwrap_or_default();
                        self.withdraw_decision(id, RejectReason::CommitFailed(reason.clone()));
                        if let Some(r) = self.rejections.last() {
                            report.failed.push(r.clone());
                        }
                        self.hold_actor(
                            decision.actor,
                            FailHoldReason::CommitFailed(reason.clone()),
                            Some(self.now.saturating_add(W15_FAIL_HOLD_FRAMES)),
                        );
                        // A failed multi-TaskSpec admission must fail-hold every
                        // member actor too, otherwise a member could be issued a
                        // conflicting order while an unreconciled task may remain.
                        for member in member_actors {
                            self.hold_actor(
                                member,
                                FailHoldReason::CommitFailed(reason.clone()),
                                Some(self.now.saturating_add(W15_FAIL_HOLD_FRAMES)),
                            );
                        }
                        report.outcomes.push(CommitOutcome::Failed {
                            decision,
                            reason,
                        });
                    }
                },
            }
            if !submitted {
                if mode == FailureMode::RollbackFrame {
                    let remaining: Vec<u64> = self.frame.decisions().iter()
                        .map(|d| d.id)
                        .filter(|id| !handled.contains(id))
                        .collect();
                    for remaining in remaining {
                        if self.withdraw_decision(
                            remaining,
                            RejectReason::UncommittedForRollback,
                        ).is_some()
                        {
                            report.uncommitted.push(remaining);
                        }
                    }
                    self.stage = Lifecycle::Committed;
                    let rb = self.do_rollback(backend, "commit frame rollback");
                    report.committed.retain(|receipt| {
                        !rb.rolled_back
                            .iter()
                            .any(|rolled| rolled.decision_id == receipt.decision_id)
                    });
                    report.rolled_back = rb.rolled_back;
                    report.unresolved = rb.unresolved;
                    return Ok(report);
                }
                // Continue mode: a withdrawn winner must not leave dependants
                // or a partial cohort committed. Re-run finalize/cohort/
                // dependency checks and revive legal uncommitted alternatives.
                if let Some(facts) = self.last_facts.clone() {
                    self.commit_protected = committed_ids.clone();
                    self.needs_rearbitration = true;
                    let before = self.rejections.len();
                    self.finalized = false;
                    let outcome = self.finalize(&facts);
                    let end = self.rejections.len();
                    if end > before {
                        let removed: Vec<Rejection<A>> =
                            self.rejections[before..end].to_vec();
                        report.failed.extend(removed);
                    }
                    if outcome.is_err() {
                        break;
                    }
                    if let Some(replay) = replay {
                        let max_rounds = self.frame.candidates().len()
                            + self.cohorts.len() + 4;
                        for _ in 0..max_rounds {
                            let removed = self.replay_reviews(replay);
                            if removed.is_empty() {
                                break;
                            }
                            report.failed.extend(removed);
                            self.needs_rearbitration = true;
                            self.finalized = false;
                            let before = self.rejections.len();
                            let outcome = self.finalize(&facts);
                            let end = self.rejections.len();
                            if end > before {
                                report.failed.extend(self.rejections[before..end].to_vec());
                            }
                            if outcome.is_err() {
                                break;
                            }
                        }
                    }
                }
            }
        }
        self.commit_protected.clear();
        self.stage = Lifecycle::Committed;
        Ok(report)
    }

    pub fn rollback(
        &mut self,
        backend: &mut impl CommitBackend<A>,
        reason: &str,
    ) -> Result<RollbackReport, W15Error> {
        if !matches!(self.stage, Lifecycle::Committed | Lifecycle::RollbackHeld) {
            return Err(W15Error::WrongLifecycle {
                expected: "committed or rollback-held",
                actual: self.stage,
            });
        }
        Ok(self.do_rollback(backend, reason))
    }

    pub fn has_unresolved_rollbacks(&self) -> bool {
        !self.unresolved_rollbacks.is_empty() || self.stage == Lifecycle::RollbackHeld
    }

    /// Decision ids of unresolved rollback receipts for one actor, used by the
    /// Runtime to cancel every local task admitted by a reconciled batch.
    pub fn unresolved_rollback_ids(&self, actor: ActorId) -> Vec<u64> {
        self.unresolved_rollbacks.iter()
            .filter(|u| u.receipt.actor == actor)
            .map(|u| u.receipt.decision_id)
            .collect()
    }

    pub fn was_excluded(&self, id: u64) -> bool {
        self.excluded.contains(&id)
    }

    /// Explicit operator/authoritative reconciliation release for unresolved
    /// rollback effects of one actor. This does NOT claim host compensation:
    /// it records the operator-confirmed reconciliation, cancels the local
    /// task/claims and releases the actor hold so the frame can advance.
    /// Fairness is not silently un-served because the host effect may remain.
    /// Returns the number of reconciled receipts.
    pub fn reconcile_unresolved_rollback(&mut self, actor: ActorId, reason: &str) -> usize {
        let ids: BTreeSet<u64> = self.unresolved_rollbacks.iter()
            .filter(|u| u.receipt.actor == actor)
            .map(|u| u.receipt.decision_id)
            .collect();
        if ids.is_empty() { return 0; }
        self.unresolved_rollbacks.retain(|u| !ids.contains(&u.receipt.decision_id));
        let mut released = 0usize;
        for id in ids {
            if let Some(record) = self.committed.iter_mut().find(|r| r.decision.id == id) {
                record.rolled_back = true;
                record.fairness_prev = None;
            }
            if self.withdraw_decision(
                id,
                RejectReason::RolledBack(format!("operator reconciled unresolved effect: {reason}")),
            ).is_some() {
                released += 1;
            }
        }
        self.fail_holds.remove(&actor);
        self.stage = if self.unresolved_rollbacks.is_empty() {
            Lifecycle::RolledBack
        } else {
            Lifecycle::RollbackHeld
        };
        released
    }

    fn do_rollback(
        &mut self,
        backend: &mut impl CommitBackend<A>,
        reason: &str,
    ) -> RollbackReport {
        let pending: Vec<(u64, EffectReceipt)> = self
            .committed
            .iter()
            .rev()
            .filter(|r| !r.rolled_back)
            .map(|r| (r.decision.id, r.receipt.clone()))
            .collect();
        let mut report = RollbackReport {
            rolled_back: Vec::new(),
            unresolved: Vec::new(),
            resources_released: 0,
        };
        for (decision_id, receipt) in pending {
            match backend.rollback(&receipt) {
                RollbackOutcome::RolledBack => {
                    let prev_fairness = self
                        .committed
                        .iter_mut()
                        .find(|r| r.decision.id == decision_id)
                        .and_then(|record| {
                            record.rolled_back = true;
                            record.fairness_prev.take()
                        });
                    if let Some((last_served, wins)) = prev_fairness {
                        self.fairness.restore_actor(receipt.actor, last_served, wins);
                    }
                    self.unresolved_rollbacks
                        .retain(|u| u.receipt.decision_id != decision_id);
                    let claims = self
                        .meta
                        .get(&decision_id)
                        .map_or(0, |m| m.claims.len());
                    if self
                        .withdraw_decision(
                            decision_id,
                            RejectReason::RolledBack(reason.to_string()),
                        )
                        .is_some()
                    {
                        report.resources_released += claims;
                    }
                    report.rolled_back.push(receipt);
                }
                RollbackOutcome::Unresolved { reason: why } => {
                    self.unresolved_rollbacks
                        .retain(|u| u.receipt.decision_id != decision_id);
                    self.unresolved_rollbacks.push(UnresolvedEffect {
                        receipt: receipt.clone(),
                        reason: why.clone(),
                    });
                    self.hold_actor(
                        receipt.actor,
                        FailHoldReason::RollbackUnresolved(why.clone()),
                        Some(self.now.saturating_add(W15_FAIL_HOLD_FRAMES)),
                    );
                    report.unresolved.push(UnresolvedEffect {
                        receipt,
                        reason: why,
                    });
                }
            }
        }
        self.stage = if self.unresolved_rollbacks.is_empty() {
            Lifecycle::RolledBack
        } else {
            Lifecycle::RollbackHeld
        };
        report
    }

    /// Claims currently held by surviving decisions (frame-scoped). A claim
    /// denied, withdrawn, rolled back or failed is no longer returned here;
    /// committed claims stay held until the frame ends.
    pub fn held_claims(&self) -> BTreeMap<u64, Vec<ResourceKey>> {
        self.frame
            .decisions()
            .iter()
            .filter_map(|d| {
                self.meta
                    .get(&d.id)
                    .map(|m| (d.id, m.claims.clone()))
            })
            .collect()
    }

    pub fn resource_owner(&self, key: &ResourceKey) -> Option<u64> {
        self.frame
            .decisions()
            .iter()
            .find(|d| {
                self.meta
                    .get(&d.id)
                    .is_some_and(|m| m.claims.contains(key))
            })
            .map(|d| d.id)
    }

    /// True only if the exact order currently holds a decision and safety
    /// recorded an order-scoped disengagement permission for it.
    pub fn disengagement_allowed(&self, actor: ActorId, order: &A) -> bool {
        self.frame.disengagement_allowed(actor, order)
    }
}

#[cfg(test)]
mod tests {
    use super::super::arbiter::{self, DecisionOrigin, DropReason, ResourceKey};
    use super::*;
    use crate::core::{Dependency, Domain};
    use std::collections::{BTreeMap, BTreeSet};

    fn actor(n: i64) -> ActorId {
        ActorId { session: 1, native: n, incarnation: 1 }
    }

    fn p(name: &'static str, phase: PassPhase, order: u16) -> PassSpec {
        PassSpec::new(name, phase, order)
    }

    fn ask(actor_n: i64, rank: u8, order: &'static str) -> Ask<&'static str> {
        Ask::new(actor(actor_n), rank, order)
    }

    fn all_main_reviews(
        e: &mut W15Engine<&'static str>,
        safety: SafetyPlan<&'static str>,
    ) {
        e.soft_review(|_| true).unwrap();
        e.safety_review(safety).unwrap();
        for stage in [
            ReviewStage::SiteRisk,
            ReviewStage::CapturePrize,
            ReviewStage::Liberation,
            ReviewStage::Superweapon,
            ReviewStage::FactoryHandoff,
            ReviewStage::Fortification,
            ReviewStage::NativeTransit,
            ReviewStage::ControllerReconcile,
        ] {
            e.review_retain(stage, |_| true).unwrap();
        }
    }

    #[derive(Default)]
    struct MockBackend {
        precommits: Vec<u64>,
        commits: Vec<(ActorId, &'static str)>,
        rollbacks: Vec<u64>,
        precommit_denied: BTreeSet<ActorId>,
        deferred: BTreeSet<ActorId>,
        denied: BTreeMap<ActorId, String>,
        failed: BTreeMap<ActorId, String>,
        unresolved_rollback: BTreeSet<ActorId>,
        rollback_fail_once: BTreeSet<ActorId>,
        denied_orders: BTreeSet<&'static str>,
        failed_orders: BTreeSet<&'static str>,
        deferred_orders: BTreeSet<&'static str>,
        next_ticket: u64,
    }

    impl CommitBackend<&'static str> for MockBackend {
        fn precommit(&mut self, decision: &Decision<&'static str>) -> PrecommitVerdict {
            self.precommits.push(decision.id);
            if self.precommit_denied.contains(&decision.actor) {
                PrecommitVerdict::Denied("precommit authority recheck failed".into())
            } else {
                PrecommitVerdict::Ready
            }
        }

        fn commit(&mut self, decision: &Decision<&'static str>) -> CommitOutcomeCode {
            self.commits.push((decision.actor, decision.order));
            if self.failed_orders.remove(&decision.order) {
                return CommitOutcomeCode::Failed { reason: "order-specific failure".into() };
            }
            if self.denied_orders.remove(&decision.order) {
                return CommitOutcomeCode::Denied { reason: "order-specific denial".into() };
            }
            if self.deferred_orders.remove(&decision.order) {
                return CommitOutcomeCode::Deferred;
            }
            if let Some(reason) = self.failed.get(&decision.actor) {
                return CommitOutcomeCode::Failed { reason: reason.clone() };
            }
            if let Some(reason) = self.denied.get(&decision.actor) {
                return CommitOutcomeCode::Denied { reason: reason.clone() };
            }
            if self.deferred.contains(&decision.actor) {
                return CommitOutcomeCode::Deferred;
            }
            let ticket = self.next_ticket;
            self.next_ticket += 1;
            CommitOutcomeCode::Submitted { ticket: Some(ticket) }
        }

        fn rollback(&mut self, receipt: &EffectReceipt) -> RollbackOutcome {
            self.rollbacks.push(receipt.decision_id);
            if self.unresolved_rollback.contains(&receipt.actor) {
                return RollbackOutcome::Unresolved {
                    reason: "host effect still live".into(),
                };
            }
            if self.rollback_fail_once.remove(&receipt.actor) {
                return RollbackOutcome::Unresolved {
                    reason: "transient compensation failure".into(),
                };
            }
            RollbackOutcome::RolledBack
        }
    }

    #[test]
    fn w15_collect_then_resolve_ranking_fairness_and_no_early_effect() {
        let mut e = W15Engine::new(10);
        let early = p("early", PassPhase::Economy, 0);
        let tactical = p("tactical", PassPhase::Tactical, 0);
        let a = actor(1);
        let shared = ResourceKey::Shared("lane".into());

        e.collect(early, [ask(1, arbiter::RANK_ORDINARY, "march")]).unwrap();
        e.collect(tactical, [ask(1, arbiter::RANK_SPECIAL, "deploy")]).unwrap();
        assert_eq!(e.lifecycle(), Lifecycle::Collecting);
        let winners = e.resolve().unwrap();
        assert_eq!(winners.len(), 1);
        assert_eq!(winners[0].order, "deploy");
        assert!(e.dropped().iter().any(|d| {
            d.order == "march" && matches!(d.reason, DropReason::Dominated { .. })
        }));

        let mut e2 = W15Engine::new(10);
        e2.collect(early, [ask(2, arbiter::RANK_ORDINARY, "first")]).unwrap();
        e2.collect(tactical, [ask(2, arbiter::RANK_ORDINARY, "second")]).unwrap();
        let w2 = e2.resolve().unwrap();
        assert_eq!(w2.len(), 1);
        assert_eq!(w2[0].order, "first");

        let mut e3 = W15Engine::new(20);
        let x = actor(3);
        let y = actor(4);
        let shared_pass = p("shared", PassPhase::Tactical, 0);
        e3.fairness_mut().served(x, 15);
        e3.collect(shared_pass, [
            Ask::new(x, arbiter::RANK_ORDINARY, "x-cap")
                .with_claims(vec![shared.clone()]),
        ]).unwrap();
        e3.collect(shared_pass, [
            Ask::new(y, arbiter::RANK_ORDINARY, "y-cap")
                .with_claims(vec![shared.clone()]),
        ]).unwrap();
        let w3 = e3.resolve().unwrap();
        assert_eq!(w3.len(), 1);
        assert_eq!(w3[0].actor, y);
        assert!(e3.dropped().iter().any(|d| {
            d.actor == x && matches!(d.reason, DropReason::ResourceHeld { .. })
        }));
        let mut backend = MockBackend::default();
        e3.finalize(&PermissionFacts::default()).unwrap();
        let report = e3.commit(&mut backend, FailureMode::Continue).unwrap();
        assert_eq!(report.committed.len(), 1);
        assert_eq!(e3.fairness().wins(y), 1);
        assert_eq!(e3.fairness().last_served(y), 20);

        e3.begin_frame(30);
        e3.collect(shared_pass, [
            Ask::new(x, arbiter::RANK_ORDINARY, "x-cap2")
                .with_claims(vec![shared.clone()]),
        ]).unwrap();
        e3.collect(shared_pass, [
            Ask::new(y, arbiter::RANK_ORDINARY, "y-cap2")
                .with_claims(vec![shared.clone()]),
        ]).unwrap();
        let w4 = e3.resolve().unwrap();
        assert_eq!(w4.len(), 1);
        assert_eq!(w4[0].actor, x);
    }

    #[test]
    fn w15_declared_pass_plan_rejects_undeclared_and_out_of_order_collection() {
        let early = p("early", PassPhase::Economy, 0);
        let late = p("late", PassPhase::Tactical, 0);
        let mut e = W15Engine::<&'static str>::new(10);
        e.declare_passes(&[early, late]).unwrap();
        assert!(matches!(
            e.declare_passes(&[early, early]),
            Err(W15Error::DuplicatePassDeclaration("early"))
        ));
        let mut bad = W15Engine::<&'static str>::new(10);
        assert!(matches!(
            bad.declare_passes(&[late, early]),
            Err(W15Error::PassPlanNotMonotonic("early"))
        ));
        assert!(matches!(
            e.collect(
                p("other", PassPhase::Assault, 0),
                std::iter::empty::<Ask<&'static str>>()
            ),
            Err(W15Error::UndeclaredPass("other"))
        ));
        e.collect(late, [ask(1, arbiter::RANK_ORDINARY, "late")]).unwrap();
        let err = e
            .collect(early, [ask(1, arbiter::RANK_ORDINARY, "early")])
            .unwrap_err();
        assert!(matches!(
            err,
            W15Error::PassOrder { pass: "early", previous: "late" }
        ));
    }

    #[test]
    fn w15_soft_protects_but_hard_safety_vetoes_protected_and_scopes_disengagement() {
        let mut e = W15Engine::new(10);
        let pass = p("tactical", PassPhase::Tactical, 0);
        let a = actor(1);
        let b = actor(2);
        let c = actor(3);
        e.collect(pass, [
            Ask::new(a, arbiter::RANK_ORDINARY, "guard").with_protected(true),
            Ask::new(b, arbiter::RANK_ORDINARY, "attack"),
        ]).unwrap();
        e.resolve().unwrap();
        let soft = e.soft_review(|_| false).unwrap();
        assert_eq!(soft.removed.len(), 1);
        assert_eq!(soft.removed[0].actor, b);
        assert!(e.decisions().iter().any(|d| d.actor == a && d.protected));
        assert!(matches!(
            &e.rejections()[0].reason,
            RejectReason::Review {
                stage: ReviewStage::Continuity,
                cause: ReviewCause::Removed
            }
        ));

        let plan = SafetyPlan::new()
            .veto(a)
            .replace(
                ReviewPush::new(
                    c,
                    arbiter::RANK_DODGE,
                    p("safety", PassPhase::Late, 0),
                    "evade",
                )
                .disengage(),
            );
        let safety = e.safety_review(plan).unwrap();
        assert!(safety.removed.iter().any(|d| d.actor == a && d.protected));
        assert_eq!(safety.added.len(), 1);
        assert_eq!(safety.added[0].actor, c);
        assert_eq!(safety.disengaged, vec![c]);
        assert!(e.disengagement_allowed(c, &"evade"));
        assert!(!e.disengagement_allowed(a, &"guard"));

        e.review_retain(ReviewStage::SiteRisk, |_| false).unwrap();
        assert!(!e.disengagement_allowed(c, &"evade"));
        assert!(e.decisions().is_empty());
    }

    #[test]
    fn w15_safety_urgent_preempts_conflicting_claim_and_commits_first() {
        let mut e = W15Engine::new(10);
        let pass = p("tactical", PassPhase::Tactical, 0);
        let a = actor(1);
        let b = actor(2);
        let c = actor(3);
        let shared = ResourceKey::Shared("lane".into());
        e.collect(pass, [
            Ask::new(a, arbiter::RANK_ORDINARY, "a-work").with_claims(vec![shared.clone()]),
            Ask::new(b, arbiter::RANK_ORDINARY, "b-march"),
            Ask::new(c, arbiter::RANK_ORDINARY, "c-march"),
        ]).unwrap();
        e.resolve().unwrap();
        let safety = e
            .safety_review(
                SafetyPlan::new().replace(
                    ReviewPush::new(
                        b,
                        arbiter::RANK_DODGE,
                        p("safety", PassPhase::Late, 0),
                        "b-evade",
                    )
                    .with_claims(vec![shared.clone()])
                    .disengage(),
                ),
            )
            .unwrap();
        assert!(safety.removed.iter().any(|d| d.actor == a));
        assert!(safety.added.iter().any(|d| d.actor == b && d.order == "b-evade"));
        assert!(safety.disengaged.contains(&b));
        e.finalize(&PermissionFacts::default()).unwrap();
        let mut backend = MockBackend::default();
        let report = e.commit(&mut backend, FailureMode::Continue).unwrap();
        assert_eq!(backend.commits, vec![(b, "b-evade"), (c, "c-march")]);
        assert_eq!(report.committed.len(), 2);
        assert_eq!(e.fairness().wins(b), 1);
    }

    #[test]
    fn w15_only_review_removed_evaluated_backup_restores_after_revalidation() {
        let mut e = W15Engine::new(10);
        let pass = p("tactical", PassPhase::Tactical, 0);
        let backup_pass = p("fallback", PassPhase::Late, 0);
        let a = actor(1);
        let b = actor(2);
        let c = actor(3);
        // b has an evaluated backup but no collected winner; it must never be
        // resurrected because no reviewer removed a winner for it.
        e.collect(pass, [
            ask(1, arbiter::RANK_ENGAGE, "attack:9"),
            ask(3, arbiter::RANK_ENGAGE, "attack:7"),
        ]).unwrap();
        assert!(e.register_backup(
            a,
            arbiter::RANK_ENGAGE,
            backup_pass,
            "backup:8",
            vec![],
            "front",
            PermissionSpec::default(),
        ).unwrap());
        assert!(e.register_backup(
            b,
            arbiter::RANK_ENGAGE,
            backup_pass,
            "b-backup",
            vec![],
            "front",
            PermissionSpec::default(),
        ).unwrap());
        assert!(e.register_backup(
            c,
            arbiter::RANK_ENGAGE,
            backup_pass,
            "backup:6",
            vec![],
            "front",
            PermissionSpec::default(),
        ).unwrap());
        assert!(!e.register_backup(
            a,
            arbiter::RANK_ENGAGE,
            backup_pass,
            "backup:8",
            vec![],
            "dup",
            PermissionSpec::default(),
        ).unwrap());
        e.resolve().unwrap();
        all_main_reviews(&mut e, SafetyPlan::new().veto(a).veto(c));
        let facts = PermissionFacts::default();
        let restored = e
            .restore_backups(&facts, |backup| backup.actor != c)
            .unwrap();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].actor, a);
        assert_eq!(restored[0].order, "backup:8");
        assert!(matches!(
            restored[0].origin,
            DecisionOrigin::Fallback { source: "front" }
        ));
        assert!(e.restored());
        assert!(e.review_retain(ReviewStage::SiteRisk, |_| true).is_err());
        e.review_retain(ReviewStage::StrikeEscape, |_| true).unwrap();
        e.finalize(&facts).unwrap();
        let mut backend = MockBackend::default();
        let report = e.commit(&mut backend, FailureMode::Continue).unwrap();
        assert_eq!(report.committed.len(), 1);
        assert_eq!(report.committed[0].actor, a);

        let mut e2 = W15Engine::new(10);
        e2.collect(pass, [ask(1, arbiter::RANK_ENGAGE, "attack:9")]).unwrap();
        e2.register_backup(
            a,
            arbiter::RANK_ENGAGE,
            backup_pass,
            "backup:8",
            vec![],
            "front",
            PermissionSpec::default(),
        ).unwrap();
        e2.resolve().unwrap();
        all_main_reviews(&mut e2, SafetyPlan::new().veto(a));
        let mut facts2 = PermissionFacts::default();
        facts2.ballistic_blocked.insert(a);
        let restored2 = e2.restore_backups(&facts2, |_| true).unwrap();
        assert!(restored2.is_empty());
        assert!(e2.decisions().is_empty());
    }

    fn single_final(
        actor: ActorId,
        order: &'static str,
        spec: PermissionSpec,
        facts: &PermissionFacts,
    ) -> Result<FinalReport<&'static str>, W15Error> {
        let mut e = W15Engine::new(100);
        let pass = p("tactical", PassPhase::Tactical, 0);
        e.collect(pass, [
            Ask::new(actor, arbiter::RANK_ORDINARY, order).with_permission(spec),
        ]).unwrap();
        e.resolve().unwrap();
        e.finalize(facts)
    }

    #[test]
    fn w15_final_permission_filters_mirror_runtime_submit_order_gates() {
        let a = actor(1);
        let clean = PermissionSpec::default();
        assert_eq!(
            single_final(a, "clean", clean.clone(), &PermissionFacts::default())
                .unwrap()
                .kept
                .len(),
            1
        );

        let rule = PermissionFacts {
            rule_gate_active: true,
            rules_ready: false,
            ..Default::default()
        };
        let rep = single_final(a, "rule", clean.clone(), &rule).unwrap();
        assert!(matches!(
            &rep.removed[0].reason,
            RejectReason::Final(DenyReason::RuleGate)
        ));

        let ready = PermissionFacts {
            rule_gate_active: true,
            rules_ready: true,
            rules_issued_at: Some(50),
            ..Default::default()
        };
        let mut stale = clean.clone();
        stale.assigned_at = Some(49);
        let rep = single_final(a, "stale", stale, &ready).unwrap();
        assert!(matches!(
            &rep.removed[0].reason,
            RejectReason::Final(DenyReason::RuleProvenance)
        ));
        let mut current = clean.clone();
        current.assigned_at = Some(50);
        assert_eq!(
            single_final(a, "current", current, &ready)
                .unwrap()
                .kept
                .len(),
            1
        );

        let mut with_dep = clean.clone();
        with_dep.dependencies.insert(Dependency::Actor(a));
        let fatal = PermissionFacts {
            fatal_blocked: BTreeSet::from([Dependency::Actor(a)]),
            ..Default::default()
        };
        let rep = single_final(a, "fatal", with_dep, &fatal).unwrap();
        assert!(matches!(
            &rep.removed[0].reason,
            RejectReason::Final(DenyReason::DependencyFatal(Dependency::Actor(x))) if *x == a
        ));

        let no_grant = PermissionFacts {
            authority_checked: true,
            ..Default::default()
        };
        let rep = single_final(a, "ungranted", clean.clone(), &no_grant).unwrap();
        assert!(matches!(
            &rep.removed[0].reason,
            RejectReason::Final(DenyReason::Authority)
        ));
        let granted = PermissionFacts {
            authority_checked: true,
            valid_grants: BTreeSet::from([(a, Domain::Forces, 7)]),
            current_epochs: BTreeMap::from([(a, 7)]),
            ..Default::default()
        };
        assert_eq!(
            single_final(a, "allowed", clean.clone(), &granted)
                .unwrap()
                .kept
                .len(),
            1
        );
        let mut wrong_domain = clean.clone();
        wrong_domain.domain = Domain::Production;
        let rep = single_final(a, "wrong-domain", wrong_domain, &granted).unwrap();
        assert!(matches!(
            &rep.removed[0].reason,
            RejectReason::Final(DenyReason::Authority)
        ));

        let building = actor(77);
        let risk = PermissionFacts {
            structure_risk: BTreeSet::from([building]),
            ..Default::default()
        };
        let mut repair = clean.clone();
        repair.safety = SafetyClass::RepairBuilding(building);
        let rep = single_final(a, "repair", repair, &risk).unwrap();
        assert!(matches!(
            &rep.removed[0].reason,
            RejectReason::Final(DenyReason::StructureRisk(x)) if *x == building
        ));
        assert_eq!(
            single_final(a, "march", clean.clone(), &risk)
                .unwrap()
                .kept
                .len(),
            1
        );

        let transit = PermissionFacts {
            specialist_blocked: BTreeSet::from([a]),
            ..Default::default()
        };
        let rep = single_final(a, "forces", clean.clone(), &transit).unwrap();
        assert!(matches!(
            &rep.removed[0].reason,
            RejectReason::Final(DenyReason::NativeTransit)
        ));
        let mut specialist = clean.clone();
        specialist.safety = SafetyClass::Specialist;
        assert_eq!(
            single_final(a, "specialist", specialist, &transit)
                .unwrap()
                .kept
                .len(),
            1
        );
        let mut production = clean.clone();
        production.domain = Domain::Production;
        assert_eq!(
            single_final(a, "production", production, &transit)
                .unwrap()
                .kept
                .len(),
            1
        );
        // NativeTransit quarantine is not a blanket safety exemption:
        // Evade/FallBack/Withdrawal/ProtectedStrike remain denied until Owner
        // confirms and encodes the exact native constraint. Keep explicit
        // negative source tests so no later change silently widens it.
        let mut protected_transit = transit.clone();
        protected_transit.protected_actors.insert(a, BTreeSet::from([90]));
        for (label, safety) in [
            ("evade", SafetyClass::EvadeGround),
            ("fallback", SafetyClass::SafetyFallback),
            ("withdrawal", SafetyClass::Withdrawal),
            ("protected", SafetyClass::ProtectedStrike),
        ] {
            let mut spec = clean.clone();
            spec.domain = Domain::Forces;
            spec.safety = safety;
            spec.target = Some(90);
            let rep = single_final(a, label, spec, &protected_transit).unwrap();
            assert!(matches!(
                &rep.removed[0].reason,
                RejectReason::Final(DenyReason::NativeTransit)
            ), "{label} must not bypass NativeTransit without native proof");
        }

        let ballistic = PermissionFacts {
            ballistic_blocked: BTreeSet::from([a]),
            ..Default::default()
        };
        let rep = single_final(a, "ordinary", clean.clone(), &ballistic).unwrap();
        assert!(matches!(
            &rep.removed[0].reason,
            RejectReason::Final(DenyReason::BallisticSafety)
        ));
        let mut evade = clean.clone();
        evade.safety = SafetyClass::EvadeGround;
        assert_eq!(
            single_final(a, "evade", evade, &ballistic)
                .unwrap()
                .kept
                .len(),
            1
        );
        let mut fallback = clean.clone();
        fallback.safety = SafetyClass::SafetyFallback;
        assert_eq!(single_final(a, "fallback", fallback, &ballistic).unwrap().kept.len(), 1);
        let mut withdrawal = clean.clone();
        withdrawal.safety = SafetyClass::Withdrawal;
        assert_eq!(single_final(a, "withdrawal", withdrawal, &ballistic).unwrap().kept.len(), 1);
        let mut protected_order = clean.clone();
        protected_order.safety = SafetyClass::ProtectedStrike;
        assert!(matches!(
            &single_final(a, "protected-unproven", protected_order.clone(), &ballistic)
                .unwrap().removed[0].reason,
            RejectReason::Final(DenyReason::BallisticSafety)
        ));
        let protected_facts = PermissionFacts {
            protected_actors: BTreeMap::from([(a, BTreeSet::from([90]))]),
            ..ballistic.clone()
        };
        let mut protected_target = protected_order.clone();
        protected_target.target = Some(90);
        assert_eq!(
            single_final(a, "protected-proven", protected_target.clone(), &protected_facts)
                .unwrap().kept.len(),
            1
        );
        let mut wrong_target = protected_target.clone();
        wrong_target.target = Some(91);
        assert!(matches!(
            &single_final(a, "protected-wrong-target", wrong_target, &protected_facts)
                .unwrap().removed[0].reason,
            RejectReason::Final(DenyReason::BallisticSafety)
        ));
        let mut targetless = protected_target;
        targetless.target = None;
        assert!(matches!(
            &single_final(a, "protected-targetless", targetless, &protected_facts)
                .unwrap().removed[0].reason,
            RejectReason::Final(DenyReason::BallisticSafety)
        ));
        // A protected actor proof never exempts another actor or an ordinary
        // order that merely looks like a safety order.
        let other = actor(2);
        let mut other_protected = clean.clone();
        other_protected.safety = SafetyClass::ProtectedStrike;
        let mut other_facts = protected_facts.clone();
        other_facts.ballistic_blocked.insert(other);
        assert!(matches!(
            &single_final(other, "other-protected", other_protected, &other_facts)
                .unwrap().removed[0].reason,
            RejectReason::Final(DenyReason::BallisticSafety)
        ));

        let handoff = PermissionFacts {
            factory_handoff: BTreeSet::from([a]),
            ..Default::default()
        };
        let rep = single_final(a, "handoff", clean, &handoff).unwrap();
        assert!(matches!(
            &rep.removed[0].reason,
            RejectReason::Final(DenyReason::FactoryHandoff)
        ));
    }

    #[test]
    fn w15_dependencies_and_cohorts_fail_closed_through_fixpoint() {
        let pass = p("tactical", PassPhase::Tactical, 0);
        let a = actor(1);
        let b = actor(2);

        let mut unknown = W15Engine::new(10);
        let err = unknown
            .collect(pass, [ask(1, arbiter::RANK_ORDINARY, "x").depends_on(vec![99])])
            .unwrap_err();
        assert_eq!(err, W15Error::UnknownDependency { dependency: 99 });

        let mut e = W15Engine::new(10);
        let ids = e.collect(pass, [ask(1, arbiter::RANK_ORDINARY, "parent")]).unwrap();
        e.collect(pass, [
            ask(2, arbiter::RANK_ORDINARY, "child").depends_on(vec![ids[0]]),
        ]).unwrap();
        e.resolve().unwrap();
        let mut facts = PermissionFacts::default();
        facts.ballistic_blocked.insert(a);
        let rep = e.finalize(&facts).unwrap();
        assert!(e.decisions().is_empty());
        assert!(rep.removed.iter().any(|r| {
            r.actor == a
                && matches!(&r.reason, RejectReason::Final(DenyReason::BallisticSafety))
        }));
        assert!(rep.removed.iter().any(|r| {
            r.actor == b
                && matches!(
                    &r.reason,
                    RejectReason::Final(DenyReason::CausalDependency { required })
                        if *required == ids[0]
                )
        }));

        let mut ok = W15Engine::new(10);
        let root = ok.collect(pass, [ask(1, arbiter::RANK_ORDINARY, "root")]).unwrap();
        ok.collect(pass, [
            ask(2, arbiter::RANK_ORDINARY, "child").depends_on(vec![root[0]]),
        ]).unwrap();
        ok.resolve().unwrap();
        let rep = ok.finalize(&PermissionFacts::default()).unwrap();
        assert_eq!(rep.kept.len(), 2);
        assert!(rep.removed.is_empty());

        let target = actor(9);
        let c = actor(3);
        let mut cohort_engine = W15Engine::new(10);
        cohort_engine.collect(pass, [
            Ask::new(a, arbiter::RANK_ORDINARY, "attack").with_cohort("attack:9", target),
            Ask::new(b, arbiter::RANK_ORDINARY, "attack").with_cohort("attack:9", target),
            Ask::new(c, arbiter::RANK_ORDINARY, "march"),
        ]).unwrap();
        cohort_engine
            .require_cohort("attack:9", target, BTreeSet::from([a, b]))
            .unwrap();
        cohort_engine.resolve().unwrap();
        cohort_engine.safety_review(SafetyPlan::new().veto(b)).unwrap();
        let rep = cohort_engine.finalize(&PermissionFacts::default()).unwrap();
        assert_eq!(cohort_engine.decisions().len(), 1);
        assert_eq!(cohort_engine.decisions()[0].actor, c);
        assert!(rep.removed.iter().any(|r| {
            r.actor == a
                && matches!(
                    &r.reason,
                    RejectReason::Final(DenyReason::CohortUnsatisfied { key, missing })
                        if key.as_str() == "attack:9" && missing == &vec![b]
                )
        }));

        let mut standing_engine = W15Engine::new(10);
        standing_engine.collect(pass, [
            Ask::new(a, arbiter::RANK_ORDINARY, "attack").with_cohort("attack:9", target),
        ]).unwrap();
        standing_engine
            .require_cohort_with_standing(
                "attack:9",
                target,
                BTreeSet::from([a, b]),
                BTreeSet::from([b]),
            )
            .unwrap();
        standing_engine.resolve().unwrap();
        let rep = standing_engine.finalize(&PermissionFacts::default()).unwrap();
        assert_eq!(rep.kept.len(), 1);
        assert!(rep.removed.is_empty());
    }

    #[test]
    fn w15_commit_order_is_native_ask_order_with_urgent_front_and_receipts() {
        let mut e = W15Engine::new(100);
        let early = p("early", PassPhase::Economy, 0);
        let tactical = p("tactical", PassPhase::Tactical, 0);
        let a = actor(1);
        let b = actor(2);
        let c = actor(3);
        e.collect(early, [ask(1, arbiter::RANK_ORDINARY, "a-march")]).unwrap();
        e.collect(tactical, [
            ask(2, arbiter::RANK_ENGAGE, "b-attack"),
            ask(3, arbiter::RANK_DODGE, "c-evade"),
        ]).unwrap();
        e.resolve().unwrap();
        e.safety_review(
            SafetyPlan::new().replace(
                ReviewPush::new(
                    c,
                    arbiter::RANK_DODGE,
                    p("safety", PassPhase::Late, 0),
                    "c-urgent",
                ),
            ),
        ).unwrap();
        e.finalize(&PermissionFacts::default()).unwrap();
        let mut backend = MockBackend::default();
        let report = e.commit(&mut backend, FailureMode::Continue).unwrap();
        assert_eq!(
            backend.commits,
            vec![(c, "c-urgent"), (a, "a-march"), (b, "b-attack")]
        );
        assert_eq!(backend.precommits.len(), 3);
        assert_eq!(report.committed.len(), 3);
        assert_eq!(report.committed[0].actor, c);
        assert_eq!(report.committed[0].ticket, Some(0));
        assert_eq!(report.committed[1].ticket, Some(1));
        assert_eq!(report.committed[2].ticket, Some(2));
        assert_eq!(e.fairness().wins(a), 1);
        assert_eq!(e.fairness().wins(b), 1);
        assert_eq!(e.fairness().wins(c), 1);
        assert_eq!(e.lifecycle(), Lifecycle::Committed);
    }

    #[test]
    fn w15_commit_failure_fail_holds_actor_and_explicit_recovery_releases_it() {
        let mut e = W15Engine::new(10);
        let pass = p("tactical", PassPhase::Tactical, 0);
        let a = actor(1);
        let b = actor(2);
        let shared = ResourceKey::Shared("lane".into());
        e.collect(pass, [
            Ask::new(a, arbiter::RANK_ORDINARY, "a-work").with_claims(vec![shared.clone()]),
            Ask::new(b, arbiter::RANK_ORDINARY, "b-march"),
        ]).unwrap();
        e.resolve().unwrap();
        e.finalize(&PermissionFacts::default()).unwrap();
        let mut backend = MockBackend::default();
        backend.failed.insert(a, "host refused".into());
        let report = e.commit(&mut backend, FailureMode::Continue).unwrap();
        assert_eq!(backend.commits.len(), 2);
        assert_eq!(report.committed.len(), 1);
        assert_eq!(report.committed[0].actor, b);
        assert!(matches!(
            &report.outcomes[0],
            CommitOutcome::Failed { decision, .. } if decision.actor == a
        ));
        assert!(report.failed.iter().any(|r| {
            r.actor == a && matches!(&r.reason, RejectReason::CommitFailed(_))
        }));
        assert!(e.is_fail_held(a));
        assert_eq!(e.fairness().wins(a), 0);
        assert_eq!(e.fairness().wins(b), 1);
        assert!(e.resource_owner(&shared).is_none());
        assert!(e.decisions().iter().all(|d| d.actor != a));
        assert!(e.decisions().iter().any(|d| d.actor == b));

        e.begin_frame(25);
        assert!(e.is_fail_held(a));
        e.collect(pass, [
            ask(1, arbiter::RANK_ORDINARY, "a-retry"),
            ask(2, arbiter::RANK_ORDINARY, "b-next"),
        ]).unwrap();
        e.resolve().unwrap();
        let _rep = e.finalize(&PermissionFacts::default()).unwrap();
        assert!(e.decisions().iter().all(|d| d.actor != a));
        assert_eq!(e.decisions().len(), 1);
        // Fail-held candidates are rejected in the pre-resolve eligibility
        // filter so an ineligible stronger ask can never suppress a legal contender.
        assert!(e.rejections().iter().any(|r| {
            r.actor == a
                && matches!(r.reason, RejectReason::Final(DenyReason::FailHeld { .. }))
        }));

        assert!(e.release_fail_hold(a));
        assert!(!e.is_fail_held(a));
        e.begin_frame(40);
        e.collect(pass, [ask(1, arbiter::RANK_ORDINARY, "a-retry")]).unwrap();
        e.resolve().unwrap();
        let rep = e.finalize(&PermissionFacts::default()).unwrap();
        assert_eq!(rep.kept.len(), 1);
        assert!(rep.removed.is_empty());
    }

    #[test]
    fn w15_deferred_and_denied_release_claims_without_fail_hold() {
        let mut e = W15Engine::new(10);
        let pass = p("tactical", PassPhase::Tactical, 0);
        let a = actor(1);
        let b = actor(2);
        let shared = ResourceKey::Shared("slot".into());
        let c = actor(3);
        e.collect(pass, [
            Ask::new(a, arbiter::RANK_ORDINARY, "a-defer").with_claims(vec![shared.clone()]),
            Ask::new(b, arbiter::RANK_ORDINARY, "b-deny"),
            Ask::new(c, arbiter::RANK_ORDINARY, "c-precommit"),
        ]).unwrap();
        e.resolve().unwrap();
        e.finalize(&PermissionFacts::default()).unwrap();
        let mut backend = MockBackend::default();
        backend.deferred.insert(a);
        backend.denied.insert(b, "live gate refused".into());
        backend.precommit_denied.insert(c);
        let report = e.commit(&mut backend, FailureMode::Continue).unwrap();
        assert!(matches!(
            &report.outcomes[0],
            CommitOutcome::Deferred { decision } if decision.actor == a
        ));
        assert!(matches!(
            &report.outcomes[1],
            CommitOutcome::Denied { decision, .. } if decision.actor == b
        ));
        assert!(matches!(
            &report.outcomes[2],
            CommitOutcome::Denied { decision, reason }
                if decision.actor == c && reason.contains("precommit")
        ));
        assert_eq!(backend.commits.len(), 2);
        assert!(report.committed.is_empty());
        assert!(e.decisions().is_empty());
        assert!(e.resource_owner(&shared).is_none());
        assert!(!e.is_fail_held(a));
        assert!(!e.is_fail_held(b));
        assert!(!e.is_fail_held(c));
        assert_eq!(e.fairness().wins(a), 0);
        assert_eq!(e.fairness().wins(b), 0);
        assert_eq!(e.fairness().wins(c), 0);
        assert_eq!(e.lifecycle(), Lifecycle::Committed);
    }

    #[test]
    fn w15_rollback_compensates_in_reverse_and_holds_unresolved_effects() {
        let mut e = W15Engine::new(10);
        let pass = p("tactical", PassPhase::Tactical, 0);
        let a = actor(1);
        let b = actor(2);
        let shared = ResourceKey::Shared("lane".into());
        e.collect(pass, [
            Ask::new(a, arbiter::RANK_ORDINARY, "a-move").with_claims(vec![shared.clone()]),
            ask(2, arbiter::RANK_ORDINARY, "b-move"),
        ]).unwrap();
        e.resolve().unwrap();
        e.finalize(&PermissionFacts::default()).unwrap();
        let mut backend = MockBackend::default();
        backend.unresolved_rollback.insert(a);
        let report = e.commit(&mut backend, FailureMode::Continue).unwrap();
        assert_eq!(report.committed.len(), 2);

        let rb = e.rollback(&mut backend, "operator cancel").unwrap();
        assert_eq!(rb.rolled_back.len(), 1);
        assert_eq!(rb.rolled_back[0].actor, b);
        assert_eq!(rb.unresolved.len(), 1);
        assert_eq!(rb.unresolved[0].receipt.actor, a);
        assert_eq!(e.lifecycle(), Lifecycle::RollbackHeld);
        assert!(e.decisions().iter().all(|d| d.actor == a));
        assert!(e.resource_owner(&shared).is_some());
        assert!(e.is_fail_held(a));
        assert!(e
            .fail_hold(a)
            .is_some_and(|h| matches!(&h.reason, FailHoldReason::RollbackUnresolved(_))));
        assert_eq!(e.unresolved_rollbacks().len(), 1);

        // A new frame must never erase an unresolved rollback receipt,
        // retained claims or RollbackHeld lifecycle.
        e.begin_frame(100);
        assert_eq!(e.lifecycle(), Lifecycle::RollbackHeld);
        assert_eq!(e.unresolved_rollbacks().len(), 1);
        assert!(e.decisions().iter().all(|d| d.actor == a));
        assert!(e.resource_owner(&shared).is_some());

        backend.unresolved_rollback.remove(&a);
        let rb2 = e.rollback(&mut backend, "operator retry").unwrap();
        assert_eq!(rb2.rolled_back.len(), 1);
        assert_eq!(rb2.rolled_back[0].actor, a);
        assert!(rb2.unresolved.is_empty());
        assert_eq!(rb2.resources_released, 1);
        assert_eq!(e.lifecycle(), Lifecycle::RolledBack);
        assert!(e.resource_owner(&shared).is_none());
        assert!(e.decisions().is_empty());
        assert!(e.unresolved_rollbacks().is_empty());
        // Both serves were compensated; fairness is restored exactly.
        assert_eq!(e.fairness().wins(a), 0);
        assert_eq!(e.fairness().wins(b), 0);
        assert_eq!(e.fairness().last_served(a), 0);
        assert_eq!(e.fairness().last_served(b), 0);
        assert!(e.is_fail_held(a));
        assert!(e.release_fail_hold(a));
    }

    #[test]
    fn w15_rollback_frame_compensates_prior_commit_and_withdraws_uncommitted() {
        let mut e = W15Engine::new(10);
        let pass = p("tactical", PassPhase::Tactical, 0);
        let x = actor(1);
        let y = actor(2);
        let z = actor(3);
        let ids = e.collect(pass, [
            ask(1, arbiter::RANK_ORDINARY, "x"),
            ask(2, arbiter::RANK_ORDINARY, "y"),
            ask(3, arbiter::RANK_ORDINARY, "z"),
        ]).unwrap();
        e.resolve().unwrap();
        e.finalize(&PermissionFacts::default()).unwrap();
        let mut backend = MockBackend::default();
        backend.failed.insert(y, "boom".into());
        let report = e.commit(&mut backend, FailureMode::RollbackFrame).unwrap();
        assert_eq!(backend.commits, vec![(x, "x"), (y, "y")]);
        assert_eq!(backend.rollbacks.len(), 1);
        assert_eq!(report.rolled_back.len(), 1);
        assert_eq!(report.rolled_back[0].actor, x);
        assert_eq!(report.uncommitted, vec![ids[2]]);
        assert!(report.committed.is_empty());
        assert_eq!(report.outcomes.len(), 2);
        assert_eq!(e.lifecycle(), Lifecycle::RolledBack);
        assert!(e.decisions().is_empty());
        assert!(e.is_fail_held(y));
        assert!(!e.is_fail_held(z));
    }

    #[test]
    fn w15_lifecycle_guards_require_resolve_review_order_and_finalize() {
        let mut e = W15Engine::new(10);
        let pass = p("tactical", PassPhase::Tactical, 0);
        let a = actor(1);
        let mut backend = MockBackend::default();
        assert!(matches!(
            e.commit(&mut backend, FailureMode::Continue),
            Err(W15Error::WrongLifecycle { .. })
        ));
        e.collect(pass, [ask(1, arbiter::RANK_ORDINARY, "x")]).unwrap();
        assert!(matches!(
            e.soft_review(|_| true),
            Err(W15Error::WrongLifecycle { .. })
        ));
        assert!(matches!(e.resolve(), Ok(ref decisions) if decisions.len() == 1));
        assert!(matches!(
            e.collect(pass, [ask(1, arbiter::RANK_ORDINARY, "late")]),
            Err(W15Error::WrongLifecycle { .. })
        ));
        assert!(matches!(
            e.review_retain(ReviewStage::Safety, |_| true),
            Err(W15Error::WrongReviewApi(ReviewStage::Safety))
        ));
        e.safety_review(SafetyPlan::new()).unwrap();
        assert!(matches!(
            e.review_retain(ReviewStage::Continuity, |_| true),
            Err(W15Error::WrongReviewApi(ReviewStage::Continuity))
        ));
        assert!(matches!(
            e.review_retain(ReviewStage::SiteRisk, |_| true),
            Ok(ref report) if report.removed.is_empty() && report.added.is_empty()
        ));
        e.finalize(&PermissionFacts::default()).unwrap();
        e.review_retain(ReviewStage::CapturePrize, |d| d.actor == a).unwrap();
        let mut backend = MockBackend::default();
        assert!(matches!(
            e.commit(&mut backend, FailureMode::Continue),
            Err(W15Error::WrongLifecycle { .. })
        ));
        e.finalize(&PermissionFacts::default()).unwrap();
        assert!(e.commit(&mut backend, FailureMode::Continue).is_ok());
    }

    #[test]
    fn w15_pre_resolve_filter_prevents_ineligible_winner_suppressing_legal_contender() {
        let pass = p("tactical", PassPhase::Tactical, 0);
        let a = actor(1);
        let b = actor(2);
        let shared = ResourceKey::Shared("lane".into());
        let building = actor(77);

        // Higher-ranked same-actor repair is ineligible by structure risk;
        // the legal ordinary contender must win instead of being suppressed.
        let mut e = W15Engine::new(10);
        e.collect(pass, [
            Ask::new(a, arbiter::RANK_SPECIAL, "repair")
                .with_permission(PermissionSpec {
                    safety: SafetyClass::RepairBuilding(building),
                    ..Default::default()
                }),
            Ask::new(a, arbiter::RANK_ORDINARY, "march"),
        ]).unwrap();
        let mut risk = PermissionFacts::default();
        risk.structure_risk.insert(building);
        let winners = e.resolve_with_facts(&risk).unwrap();
        assert_eq!(winners.len(), 1);
        assert_eq!(winners[0].order, "march");
        assert!(e.rejections().iter().any(|r| matches!(
            &r.reason,
            RejectReason::Final(DenyReason::StructureRisk(x)) if *x == building
        )));

        // Fail-held higher-ranked resource winner never occupies the shared
        // claim; the legal contender wins it.
        let mut e = W15Engine::new(10);
        e.hold_actor(a, FailHoldReason::Operator("test hold".into()), None);
        e.collect(pass, [
            Ask::new(a, arbiter::RANK_DODGE, "held")
                .with_claims(vec![shared.clone()]),
            Ask::new(b, arbiter::RANK_ORDINARY, "legal")
                .with_claims(vec![shared.clone()]),
        ]).unwrap();
        let winners = e.resolve_with_facts(&PermissionFacts::default()).unwrap();
        assert_eq!(winners.len(), 1);
        assert_eq!(winners[0].actor, b);
        assert!(e.rejections().iter().any(|r| {
            r.actor == a
                && matches!(&r.reason, RejectReason::Final(DenyReason::FailHeld { .. }))
        }));

        // FATAL dependency isolation is enforced before rank arbitration.
        let mut e = W15Engine::new(10);
        let mut fatal_spec = PermissionSpec::default();
        fatal_spec.dependencies.insert(Dependency::Shared("fatal".into()));
        e.collect(pass, [
            Ask::new(a, arbiter::RANK_DODGE, "fatal")
                .with_claims(vec![shared.clone()])
                .with_permission(fatal_spec),
            Ask::new(b, arbiter::RANK_ORDINARY, "legal")
                .with_claims(vec![shared.clone()]),
        ]).unwrap();
        let mut facts = PermissionFacts::default();
        facts.fatal_blocked.insert(Dependency::Shared("fatal".into()));
        let winners = e.resolve_with_facts(&facts).unwrap();
        assert_eq!(winners.len(), 1);
        assert_eq!(winners[0].order, "legal");
        assert!(e.rejections().iter().any(|r| {
            r.actor == a
                && matches!(
                    &r.reason,
                    RejectReason::Final(DenyReason::DependencyFatal(Dependency::Shared(k)))
                        if k.as_str() == "fatal"
                )
        }));

        // A cohort failure during finalize revives the lower-ranked candidate
        // that had lost the shared lane to the removed cohort member.
        let target = actor(9);
        let missing = actor(7);
        let mut e = W15Engine::new(10);
        e.collect(pass, [
            Ask::new(a, arbiter::RANK_DODGE, "cohort")
                .with_claims(vec![shared.clone()])
                .with_cohort("attack:9", target),
            Ask::new(b, arbiter::RANK_ORDINARY, "b")
                .with_claims(vec![shared.clone()]),
        ]).unwrap();
        e.require_cohort("attack:9", target, BTreeSet::from([a, missing])).unwrap();
        let winners = e.resolve_with_facts(&PermissionFacts::default()).unwrap();
        assert_eq!(winners.len(), 1);
        assert_eq!(winners[0].actor, a);
        let report = e.finalize(&PermissionFacts::default()).unwrap();
        assert_eq!(e.decisions().len(), 1);
        assert_eq!(e.decisions()[0].actor, b);
        assert!(report.kept.iter().any(|d| d.actor == b));
        assert!(report.removed.iter().any(|r| {
            r.actor == a
                && matches!(
                    &r.reason,
                    RejectReason::Final(DenyReason::CohortUnsatisfied { .. })
                )
        }));
    }

    #[test]
    fn w15_commit_failure_revalidates_dependants_and_revives_alternative() {
        let pass = p("tactical", PassPhase::Tactical, 0);
        let a = actor(1);
        let b = actor(2);
        let shared = ResourceKey::Shared("lane".into());

        // Failed parent withdraws; its dependent child is removed before it
        // can be submitted, and never reaches the host backend.
        let mut e = W15Engine::new(10);
        let parent = e.collect(pass, [ask(1, arbiter::RANK_ORDINARY, "parent")]).unwrap()[0];
        e.collect(pass, [
            ask(2, arbiter::RANK_ORDINARY, "child").depends_on(vec![parent]),
        ]).unwrap();
        e.resolve().unwrap();
        e.finalize(&PermissionFacts::default()).unwrap();
        let mut backend = MockBackend::default();
        backend.failed.insert(a, "boom".into());
        let report = e.commit(&mut backend, FailureMode::Continue).unwrap();
        assert_eq!(backend.commits, vec![(a, "parent")]);
        assert_eq!(report.outcomes.len(), 1);
        assert!(matches!(&report.outcomes[0], CommitOutcome::Failed { .. }));
        assert!(e.decisions().iter().all(|d| d.actor != b));
        assert!(report.failed.iter().any(|r| {
            r.actor == b
                && matches!(&r.reason, RejectReason::Final(DenyReason::CausalDependency { .. }))
        }));

        // Denied primary is withdrawn; the lower-ranked legal alternative is
        // revived and committed, with fairness served only for that actual submit.
        let mut e = W15Engine::new(10);
        e.collect(pass, [
            ask(1, arbiter::RANK_DODGE, "primary").with_claims(vec![shared.clone()]),
            ask(1, arbiter::RANK_ORDINARY, "fallback").with_claims(vec![shared.clone()]),
        ]).unwrap();
        e.resolve().unwrap();
        e.finalize(&PermissionFacts::default()).unwrap();
        let mut backend = MockBackend::default();
        backend.denied_orders.insert("primary");
        let report = e.commit(&mut backend, FailureMode::Continue).unwrap();
        assert_eq!(backend.commits, vec![(a, "primary"), (a, "fallback")]);
        assert_eq!(report.committed.len(), 1);
        assert_eq!(report.committed[0].actor, a);
        assert!(report.outcomes.iter().any(|o| {
            matches!(o, CommitOutcome::Denied { decision, .. } if decision.order == "primary")
        }));
        assert!(report.outcomes.iter().any(|o| {
            matches!(o, CommitOutcome::Submitted { decision, .. } if decision.order == "fallback")
        }));
        assert_eq!(e.fairness().wins(a), 1);
        assert_eq!(
            e.decisions().iter().find(|d| d.actor == a).map(|d| d.order),
            Some("fallback")
        );
    }

    #[test]
    fn w15_review_order_uniqueness_and_restore_points_are_enforced() {
        let pass = p("tactical", PassPhase::Tactical, 0);
        let mut e = W15Engine::new(10);
        e.collect(pass, [ask(1, arbiter::RANK_ORDINARY, "x")]).unwrap();
        e.resolve().unwrap();
        assert!(matches!(
            e.review_retain(ReviewStage::StrikeEscape, |_| true),
            Err(W15Error::ReviewOrder { .. })
        ));
        e.soft_review(|_| true).unwrap();
        e.safety_review(SafetyPlan::new()).unwrap();
        e.review_retain(ReviewStage::SiteRisk, |_| true).unwrap();
        assert!(matches!(
            e.review_retain(ReviewStage::SiteRisk, |_| true),
            Err(W15Error::ReviewOrder { .. })
        ));
        assert!(matches!(
            e.restore_backups(&PermissionFacts::default(), |_| true),
            Err(W15Error::ReviewOrder { .. })
        ));
        for stage in [
            ReviewStage::CapturePrize,
            ReviewStage::Liberation,
            ReviewStage::Superweapon,
            ReviewStage::FactoryHandoff,
            ReviewStage::Fortification,
            ReviewStage::NativeTransit,
            ReviewStage::ControllerReconcile,
        ] {
            e.review_retain(stage, |_| true).unwrap();
        }
        assert!(e.restore_backups(&PermissionFacts::default(), |_| true).unwrap().is_empty());
        assert!(e.restored());
        assert!(matches!(
            e.finalize(&PermissionFacts::default()),
            Err(W15Error::ReviewOrder { .. })
        ));
        e.review_retain(ReviewStage::StrikeEscape, |_| true).unwrap();
        assert!(matches!(
            e.review_retain(ReviewStage::StrikeEscape, |_| true),
            Err(W15Error::ReviewOrder { .. })
        ));
        e.finalize(&PermissionFacts::default()).unwrap();
    }

    #[test]
    fn w15_rearbitration_evicts_uncommitted_lower_rank_when_higher_rank_fails() {
        let pass = p("tactical", PassPhase::Tactical, 0);
        let a = actor(1);
        let b = actor(2);
        let c = actor(3);
        let x = ResourceKey::Shared("x".into());
        let y = ResourceKey::Shared("y".into());
        let mut e = W15Engine::new(10);
        e.collect(pass, [
            Ask::new(a, 0, "a").with_claims(vec![x.clone()]),
            Ask::new(b, 1, "b").with_claims(vec![x.clone(), y.clone()]),
            Ask::new(c, 2, "c").with_claims(vec![y.clone()]),
        ]).unwrap();
        let initial = e.resolve().unwrap();
        assert!(initial.iter().any(|d| d.actor == a));
        assert!(initial.iter().any(|d| d.actor == c));
        assert!(!initial.iter().any(|d| d.actor == b));
        e.finalize(&PermissionFacts::default()).unwrap();
        let mut backend = MockBackend::default();
        backend.failed.insert(a, "boom".into());
        let report = e.commit(&mut backend, FailureMode::Continue).unwrap();
        // A fails; uncommitted C is detached and full rank/fairness/claim
        // arbitration re-runs: higher-ranked B takes X+Y and evicts C.
        assert_eq!(backend.commits, vec![(a, "a"), (b, "b")]);
        assert!(report.outcomes.iter().any(|o| matches!(
            o, CommitOutcome::Failed { decision, .. } if decision.actor == a
        )));
        assert!(report.outcomes.iter().any(|o| matches!(
            o, CommitOutcome::Submitted { decision, .. } if decision.actor == b
        )));
        assert!(e.decisions().iter().any(|d| d.actor == b && d.order == "b"));
        assert!(!e.decisions().iter().any(|d| d.actor == c || d.actor == a));
        assert!(e.is_fail_held(a));
        assert_eq!(e.fairness().wins(a), 0);
        assert_eq!(e.fairness().wins(b), 1);
        assert_eq!(e.fairness().wins(c), 0);
    }

    #[test]
    fn w15_rollback_fairness_keeps_unresolved_later_actor_served() {
        let pass = p("tactical", PassPhase::Tactical, 0);
        let a = actor(1);
        let b = actor(2);
        let mut e = W15Engine::new(10);
        e.collect(pass, [
            ask(1, arbiter::RANK_ORDINARY, "a"),
            ask(2, arbiter::RANK_ORDINARY, "b"),
        ]).unwrap();
        e.resolve().unwrap();
        e.finalize(&PermissionFacts::default()).unwrap();
        let mut backend = MockBackend::default();
        backend.unresolved_rollback.insert(b);
        let report = e.commit(&mut backend, FailureMode::Continue).unwrap();
        assert_eq!(report.committed.len(), 2);
        assert_eq!(e.fairness().wins(a), 1);
        assert_eq!(e.fairness().wins(b), 1);

        // Reverse rollback: B is unresolved (no fairness undo), then A is
        // compensated. A's undo must restore only A's prior serve, never the
        // snapshot that would erase B's still-live serve.
        let rb = e.rollback(&mut backend, "operator cancel").unwrap();
        assert_eq!(rb.rolled_back.iter().map(|r| r.actor).collect::<Vec<_>>(), vec![a]);
        assert_eq!(rb.unresolved.iter().map(|u| u.receipt.actor).collect::<Vec<_>>(), vec![b]);
        assert_eq!(e.fairness().wins(a), 0);
        assert_eq!(e.fairness().wins(b), 1, "unresolved later actor keeps its serve");
        assert_eq!(e.fairness().last_served(a), 0);
        assert_eq!(e.fairness().last_served(b), 10);
        assert_eq!(e.lifecycle(), Lifecycle::RollbackHeld);

        backend.unresolved_rollback.remove(&b);
        let rb2 = e.rollback(&mut backend, "operator retry").unwrap();
        assert!(rb2.unresolved.is_empty());
        assert_eq!(rb2.rolled_back.iter().map(|r| r.actor).collect::<Vec<_>>(), vec![b]);
        assert_eq!(e.fairness().wins(a), 0);
        assert_eq!(e.fairness().wins(b), 0);
        assert_eq!(e.fairness().last_served(b), 0);
        assert_eq!(e.lifecycle(), Lifecycle::RolledBack);
    }

    #[test]
    fn w15_begin_frame_preserves_rollback_held_and_explicit_reconcile_releases() {
        let pass = p("tactical", PassPhase::Tactical, 0);
        let a = actor(1);
        let shared = ResourceKey::Shared("lane".into());
        let mut e = W15Engine::new(10);
        e.collect(pass, [
            Ask::new(a, arbiter::RANK_ORDINARY, "a").with_claims(vec![shared.clone()]),
        ]).unwrap();
        e.resolve().unwrap();
        e.finalize(&PermissionFacts::default()).unwrap();
        let mut backend = MockBackend::default();
        backend.unresolved_rollback.insert(a);
        assert_eq!(e.commit(&mut backend, FailureMode::Continue).unwrap().committed.len(), 1);
        let _ = e.rollback(&mut backend, "operator cancel").unwrap();
        assert_eq!(e.lifecycle(), Lifecycle::RollbackHeld);
        assert!(e.has_unresolved_rollbacks());
        assert!(e.is_fail_held(a));
        assert!(e.resource_owner(&shared).is_some());

        // No silent freeze-and-forget: a new frame leaves the rollback hold
        // and its receipt/claims intact, and explicit authority reconciliation
        // releases the local hold without fabricating host compensation.
        e.begin_frame(99);
        assert_eq!(e.lifecycle(), Lifecycle::RollbackHeld);
        assert_eq!(e.unresolved_rollbacks().len(), 1);
        assert!(e.resource_owner(&shared).is_some());
        assert!(e.decisions().iter().any(|d| d.actor == a));
        let released = e.reconcile_unresolved_rollback(a, "operator reconciled");
        assert_eq!(released, 1);
        assert!(!e.has_unresolved_rollbacks());
        assert_eq!(e.lifecycle(), Lifecycle::RolledBack);
        assert!(e.unresolved_rollbacks().is_empty());
        assert!(e.resource_owner(&shared).is_none());
        assert!(e.decisions().is_empty());
        assert!(!e.is_fail_held(a));
        assert!(e.rejections().iter().any(|r| matches!(
            &r.reason,
            RejectReason::RolledBack(reason) if reason.contains("operator reconciled")
        )));
        assert_eq!(e.fairness().wins(a), 1, "reconciliation never fabricates compensation");

        e.begin_frame(100);
        assert_eq!(e.lifecycle(), Lifecycle::Collecting);
        e.collect(pass, [ask(1, arbiter::RANK_ORDINARY, "again")]).unwrap();
        assert!(e.resolve().unwrap().iter().any(|d| d.order == "again"));
    }

    struct StageReplayPolicy;
    impl ReviewReplay<&'static str> for StageReplayPolicy {
        fn keep(
            &self,
            stage: ReviewStage,
            decision: &super::arbiter::Decision<&'static str>,
            _decisions: &[super::arbiter::Decision<&'static str>],
        ) -> bool {
            !(stage == ReviewStage::Fortification && decision.order == "bad")
        }
    }

    #[test]
    fn w15_commit_with_replay_removes_revived_hard_rejected_candidate_and_keeps_legal_alternative() {
        let pass = p("tactical", PassPhase::Tactical, 0);
        let a = actor(1);
        let c = actor(2);
        let d = actor(3);
        let shared = ResourceKey::Shared("lane".into());
        let mut e = W15Engine::new(10);
        e.collect(pass, [
            Ask::new(a, 0, "a").with_claims(vec![shared.clone()]),
            Ask::new(c, 1, "bad").with_claims(vec![shared.clone()]),
            Ask::new(d, 1, "good").with_claims(vec![shared.clone()]),
        ]).unwrap();
        let initial = e.resolve().unwrap();
        assert!(initial.iter().any(|w| w.actor == a));
        assert!(!initial.iter().any(|w| w.actor == c || w.actor == d));
        e.soft_review(|_| true).unwrap();
        e.safety_review(SafetyPlan::new()).unwrap();
        for stage in [
            ReviewStage::SiteRisk,
            ReviewStage::CapturePrize,
            ReviewStage::Liberation,
            ReviewStage::Superweapon,
            ReviewStage::FactoryHandoff,
            ReviewStage::Fortification,
            ReviewStage::NativeTransit,
            ReviewStage::ControllerReconcile,
        ] {
            e.review_retain(stage, |_| true).unwrap();
        }
        e.finalize(&PermissionFacts::default()).unwrap();
        let mut backend = MockBackend::default();
        backend.failed.insert(a, "boom".into());
        let report = e.commit_with_replay(
            &mut backend,
            FailureMode::Continue,
            Some(&StageReplayPolicy as &dyn ReviewReplay<&'static str>),
        ).unwrap();
        // A fails; c ("bad") was never a winner and is revived first by rank/seq,
        // then removed by the replayed Fortification predicate; d (legal) is
        // revived and survives the replay.
        assert_eq!(backend.commits, vec![(a, "a"), (d, "good")]);
        assert!(report.outcomes.iter().any(|o| matches!(
            o, CommitOutcome::Failed { decision, .. } if decision.actor == a
        )));
        assert!(report.outcomes.iter().any(|o| matches!(
            o, CommitOutcome::Submitted { decision, .. } if decision.actor == d
        )));
        assert!(report.failed.iter().any(|r| r.actor == c
            && matches!(r.reason, RejectReason::Review {
                stage: ReviewStage::Fortification, cause: ReviewCause::Removed,
            })));
        assert!(e.decisions().iter().any(|w| w.actor == d && w.order == "good"));
        assert!(!e.decisions().iter().any(|w| w.actor == c || w.actor == a));
        assert_eq!(e.fairness().wins(d), 1);
    }
}
