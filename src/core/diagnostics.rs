//! P0-08 DIAG-01: FATAL L1 contradiction diagnostics with evidence,
//! authorized reporting and dependency-scoped isolation (never global stop).
use super::rule_gate::RuleVersion;
use super::{ActorId, HandId, Resource, TaskId, Tick};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_FATAL_DIAGNOSTICS: usize = 64;
pub const MAX_FATAL_HISTORY: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DiagnosticId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiagnosticRecipient {
    Player(HandId),
    L1,
    L2,
    Safety,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DecisionAuthority {
    L1,
    L2,
    L3(ActorId),
}

/// Dependency granularity for isolation: only the actual declared actors,
/// tasks or shared resources of the contradictory decisions are quarantined;
/// unrelated work continues.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Dependency {
    Actor(ActorId),
    Task(TaskId),
    Shared(String),
}
impl From<Resource> for Dependency {
    fn from(resource: Resource) -> Self {
        match resource {
            Resource::Actor(actor) => Self::Actor(actor),
            Resource::Shared(key) => Self::Shared(key),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecisionClaim {
    pub issuer: DecisionAuthority,
    pub choice: String,
    pub dependencies: BTreeSet<Dependency>,
    pub evidence: String,
}
impl DecisionClaim {
    fn valid(&self) -> bool {
        !self.choice.is_empty() && self.choice.len() <= 128
            && !self.evidence.is_empty() && self.evidence.len() <= 512
            && !self.dependencies.is_empty()
    }
    pub fn l1(choice: impl Into<String>, dependencies: impl IntoIterator<Item = Dependency>,
        evidence: impl Into<String>) -> Self
    {
        Self { issuer: DecisionAuthority::L1, choice: choice.into(),
            dependencies: dependencies.into_iter().collect(), evidence: evidence.into() }
    }
    pub fn l2(choice: impl Into<String>, dependencies: impl IntoIterator<Item = Dependency>,
        evidence: impl Into<String>) -> Self
    {
        Self { issuer: DecisionAuthority::L2, choice: choice.into(),
            dependencies: dependencies.into_iter().collect(), evidence: evidence.into() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FatalError {
    NotValidL1Claim,
    NotIrreconcilable,
    EmptyRecipients,
    CapacityReached,
    UnknownDiagnostic,
    UnauthorizedRecipient,
    UnauthorizedResolver,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FatalDiagnostic {
    pub id: DiagnosticId,
    pub at: Tick,
    pub left: DecisionClaim,
    pub right: DecisionClaim,
    pub affected: BTreeSet<Dependency>,
    pub recipients: BTreeSet<DiagnosticRecipient>,
    pub rule_version: Option<RuleVersion>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FatalReport {
    pub id: DiagnosticId,
    pub at: Tick,
    pub recipient: DiagnosticRecipient,
    pub left: DecisionClaim,
    pub right: DecisionClaim,
    pub affected: BTreeSet<Dependency>,
    pub rule_version: Option<RuleVersion>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedDiagnostic {
    pub diagnostic: FatalDiagnostic,
    pub resolved_at: Tick,
    pub resolved_by: DiagnosticRecipient,
}

pub struct FatalDiagnostics {
    next_id: u64,
    active: BTreeMap<DiagnosticId, FatalDiagnostic>,
    quarantined: BTreeMap<Dependency, BTreeSet<DiagnosticId>>,
    delivered: BTreeMap<DiagnosticId, BTreeSet<DiagnosticRecipient>>,
    history: Vec<ResolvedDiagnostic>,
    history_dropped: u64,
}
impl Default for FatalDiagnostics {
    fn default() -> Self {
        Self { next_id: 1, active: BTreeMap::new(), quarantined: BTreeMap::new(),
            delivered: BTreeMap::new(), history: Vec::new(), history_dropped: 0 }
    }
}
impl FatalDiagnostics {
    pub fn new() -> Self { Self::default() }
    pub fn active_len(&self) -> usize { self.active.len() }
    pub fn is_empty(&self) -> bool { self.active.is_empty() }
    pub fn active(&self) -> impl Iterator<Item = &FatalDiagnostic> + '_ {
        self.active.values()
    }
    pub fn get(&self, id: DiagnosticId) -> Option<&FatalDiagnostic> {
        self.active.get(&id)
    }
    pub fn history(&self) -> &[ResolvedDiagnostic] { &self.history }
    pub fn history_dropped(&self) -> u64 { self.history_dropped }

    /// Record an irreconcilable conflict between two valid, currently active
    /// L1 decisions. Both must be L1 claims with distinct choices and concrete
    /// dependencies; only their actual union of dependencies is quarantined.
    /// The diagnostic is reported only to the explicit authorized recipients.
    pub fn record_l1_conflict(
        &mut self,
        at: Tick,
        left: DecisionClaim,
        right: DecisionClaim,
        recipients: impl IntoIterator<Item = DiagnosticRecipient>,
        rule_version: Option<RuleVersion>,
    ) -> Result<DiagnosticId, FatalError> {
        if left.issuer != DecisionAuthority::L1 || right.issuer != DecisionAuthority::L1
            || !left.valid() || !right.valid()
        {
            return Err(FatalError::NotValidL1Claim);
        }
        if left.choice == right.choice {
            return Err(FatalError::NotIrreconcilable);
        }
        let recipients: BTreeSet<_> = recipients.into_iter().collect();
        if recipients.is_empty() { return Err(FatalError::EmptyRecipients); }
        if self.active.len() >= MAX_FATAL_DIAGNOSTICS {
            return Err(FatalError::CapacityReached);
        }
        let mut affected = left.dependencies.clone();
        affected.extend(right.dependencies.iter().cloned());
        let id = DiagnosticId(self.next_id);
        self.next_id = self.next_id.saturating_add(1).max(1);
        let diagnostic = FatalDiagnostic { id, at, left, right, affected,
            recipients, rule_version };
        for dependency in &diagnostic.affected {
            self.quarantined.entry(dependency.clone()).or_default().insert(id);
        }
        self.delivered.insert(id, BTreeSet::new());
        self.active.insert(id, diagnostic);
        Ok(id)
    }

    /// Produce an evidence-bearing FATAL report to an authorized recipient.
    /// Idempotent for the same recipient; unauthorized recipients are refused.
    pub fn report_for(&mut self, id: DiagnosticId, recipient: DiagnosticRecipient)
        -> Result<FatalReport, FatalError>
    {
        let diagnostic = self.active.get(&id).ok_or(FatalError::UnknownDiagnostic)?;
        if !diagnostic.recipients.contains(&recipient) {
            return Err(FatalError::UnauthorizedRecipient);
        }
        let report = FatalReport { id, at: diagnostic.at, recipient,
            left: diagnostic.left.clone(), right: diagnostic.right.clone(),
            affected: diagnostic.affected.clone(), rule_version: diagnostic.rule_version };
        self.delivered.entry(id).or_default().insert(recipient);
        Ok(report)
    }

    /// True when this exact dependency is quarantined by any active FATAL.
    pub fn is_quarantined(&self, dependency: &Dependency) -> bool {
        self.quarantined.get(dependency).is_some_and(|ids| !ids.is_empty())
    }

    /// Return the first active FATAL diagnostic blocking work that declares
    /// any of these dependencies (or None when none are affected). Work with
    /// no dependency on the conflict is never globally blocked.
    pub fn blocks_work(&self, dependencies: &BTreeSet<Dependency>) -> Option<DiagnosticId> {
        for dependency in dependencies {
            if let Some(ids) = self.quarantined.get(dependency)
                && let Some(id) = ids.iter().next()
            {
                return Some(*id);
            }
        }
        None
    }
    pub fn work_allowed(&self, dependencies: &BTreeSet<Dependency>) -> bool {
        self.blocks_work(dependencies).is_none()
    }

    /// Resolve/clear one FATAL after an authorized recipient's decision. Only
    /// dependencies no longer covered by any other active FATAL become usable.
    pub fn resolve(&mut self, id: DiagnosticId, by: DiagnosticRecipient, at: Tick)
        -> Result<(), FatalError>
    {
        let diagnostic = self.active.get(&id).ok_or(FatalError::UnknownDiagnostic)?.clone();
        if !diagnostic.recipients.contains(&by) {
            return Err(FatalError::UnauthorizedResolver);
        }
        self.active.remove(&id);
        self.delivered.remove(&id);
        for dependency in &diagnostic.affected {
            if let Some(ids) = self.quarantined.get_mut(dependency) {
                ids.remove(&id);
                if ids.is_empty() { self.quarantined.remove(dependency); }
            }
        }
        self.history.push(ResolvedDiagnostic { diagnostic, resolved_at: at, resolved_by: by });
        if self.history.len() > MAX_FATAL_HISTORY {
            self.history.remove(0);
            self.history_dropped = self.history_dropped.saturating_add(1);
        }
        Ok(())
    }
}

#[cfg(test)]
mod diagnostic_tests {
    use super::*;
    use super::super::rule_gate::RuleVersion;

    fn actor(n: i64) -> ActorId { ActorId { session: 1, native: n, incarnation: 1 } }
    fn deps(items: impl IntoIterator<Item = Dependency>) -> BTreeSet<Dependency> {
        items.into_iter().collect()
    }

    #[test]
    fn l1_contradiction_is_fatal_reported_and_isolates_only_affected_dependencies() {
        let hand = HandId(7);
        let a = actor(1);
        let b = actor(2);
        let unrelated = actor(3);
        let task = TaskId(9);
        let lane = Dependency::Shared("front:main".into());
        let left = DecisionClaim::l1("assault-main", [Dependency::Actor(a), lane.clone(),
            Dependency::Task(task)], "ap022:front-desire=assault");
        let right = DecisionClaim::l1("hold-main", [Dependency::Actor(b), lane.clone()],
            "ap022:front-desire=hold");
        let rv = RuleVersion { generation: 2, digest: 0xfeed };
        let mut book = FatalDiagnostics::new();
        let id = book.record_l1_conflict(10, left.clone(), right.clone(),
            [DiagnosticRecipient::Player(hand), DiagnosticRecipient::Safety], Some(rv)).unwrap();
        assert_eq!(id, DiagnosticId(1));
        assert_eq!(book.active_len(), 1);
        let affected = deps([Dependency::Actor(a), Dependency::Actor(b),
            Dependency::Task(task), lane.clone()]);
        assert_eq!(book.get(id).unwrap().affected, affected);
        // Only the actual declared dependencies are quarantined; unrelated
        // actor/work continues and nothing globally halts.
        for dep in &affected { assert!(book.is_quarantined(dep)); }
        assert!(!book.is_quarantined(&Dependency::Actor(unrelated)));
        assert_eq!(book.blocks_work(&deps([Dependency::Actor(a)])), Some(id));
        assert!(book.blocks_work(&deps([Dependency::Actor(unrelated)])).is_none());
        assert!(book.work_allowed(&deps([Dependency::Actor(unrelated)])));
        assert!(!book.work_allowed(&deps([lane.clone()])));
        // Authorized recipient receives complete evidence; unauthorized
        // recipients cannot obtain or resolve it.
        let report = book.report_for(id, DiagnosticRecipient::Player(hand)).unwrap();
        assert_eq!(report.left, left);
        assert_eq!(report.right, right);
        assert_eq!(report.affected, affected);
        assert_eq!(report.rule_version, Some(rv));
        assert_eq!(book.report_for(id, DiagnosticRecipient::L2),
            Err(FatalError::UnauthorizedRecipient));
        assert_eq!(book.resolve(id, DiagnosticRecipient::L2, 11),
            Err(FatalError::UnauthorizedResolver));
        assert_eq!(book.active_len(), 1);
        // Authorized recipient resolves; isolation clears and bounded history
        // preserves the full evidence.
        assert_eq!(book.resolve(id, DiagnosticRecipient::Player(hand), 12), Ok(()));
        assert!(book.is_empty());
        for dep in &affected { assert!(!book.is_quarantined(dep)); }
        assert!(book.work_allowed(&deps([lane.clone()])));
        assert_eq!(book.history().len(), 1);
        assert_eq!(book.history()[0].diagnostic.left, left);
        assert_eq!(book.history()[0].resolved_at, 12);
        assert_eq!(book.history()[0].resolved_by, DiagnosticRecipient::Player(hand));

        // Negative: L2/L3 or malformed claims are not FATAL L1 contradictions.
        let bad_l2 = DecisionClaim::l2("assault-main", [Dependency::Actor(a)], "l2");
        assert_eq!(book.record_l1_conflict(13, bad_l2.clone(), right.clone(),
            [DiagnosticRecipient::Player(hand)], None), Err(FatalError::NotValidL1Claim));
        let l3 = DecisionClaim { issuer: DecisionAuthority::L3(a), ..left.clone() };
        assert_eq!(book.record_l1_conflict(13, l3, right.clone(),
            [DiagnosticRecipient::Player(hand)], None), Err(FatalError::NotValidL1Claim));
        assert_eq!(book.record_l1_conflict(13, left.clone(), left.clone(),
            [DiagnosticRecipient::Player(hand)], None), Err(FatalError::NotIrreconcilable));
        let no_deps = DecisionClaim::l1("assault-main", std::iter::empty::<Dependency>(), "rule");
        assert_eq!(book.record_l1_conflict(13, no_deps, right.clone(),
            [DiagnosticRecipient::Player(hand)], None), Err(FatalError::NotValidL1Claim));
        assert_eq!(book.record_l1_conflict(13, left, right,
            std::iter::empty::<DiagnosticRecipient>(), None),
            Err(FatalError::EmptyRecipients));
        assert!(book.is_empty());
    }

    #[test]
    fn overlapping_fatal_quarantines_remain_isolated_until_each_is_resolved() {
        let hand = HandId(7);
        let a = actor(10);
        let b = actor(11);
        let c = actor(12);
        let lane = Dependency::Shared("capture:88".into());
        let mut book = FatalDiagnostics::new();
        let first = book.record_l1_conflict(1,
            DecisionClaim::l1("capture-A", [Dependency::Actor(a), lane.clone()], "claim:1"),
            DecisionClaim::l1("support-B", [lane.clone()], "rule:1"),
            [DiagnosticRecipient::Player(hand)], None).unwrap();
        let second = book.record_l1_conflict(2,
            DecisionClaim::l1("capture-B", [Dependency::Actor(b), lane.clone()], "claim:2"),
            DecisionClaim::l1("withdraw", [lane.clone()], "rule:2"),
            [DiagnosticRecipient::Player(hand)], None).unwrap();
        assert_ne!(first, second);
        assert_eq!(book.active_len(), 2);
        assert_eq!(book.blocks_work(&deps([Dependency::Actor(a)])), Some(first));
        assert_eq!(book.blocks_work(&deps([Dependency::Actor(b)])), Some(second));
        assert_eq!(book.blocks_work(&deps([lane.clone()])), Some(first));
        assert!(book.work_allowed(&deps([Dependency::Actor(c)])));
        // Resolving first releases actor a only; shared lane and actor b stay
        // quarantined by the second active FATAL.
        assert_eq!(book.resolve(first, DiagnosticRecipient::Player(hand), 3), Ok(()));
        assert!(!book.is_quarantined(&Dependency::Actor(a)));
        assert!(book.work_allowed(&deps([Dependency::Actor(a)])));
        assert_eq!(book.blocks_work(&deps([Dependency::Actor(b)])), Some(second));
        assert_eq!(book.blocks_work(&deps([lane.clone()])), Some(second));
        assert_eq!(book.history().len(), 1);
        // Resolving second clears remaining isolation; both records preserved.
        assert_eq!(book.resolve(second, DiagnosticRecipient::Player(hand), 4), Ok(()));
        assert!(book.work_allowed(&deps([Dependency::Actor(b), lane.clone()])));
        assert!(book.is_empty());
        assert_eq!(book.history().len(), 2);
        assert_eq!(book.history()[0].diagnostic.id, first);
        assert_eq!(book.history()[1].diagnostic.id, second);
    }
}
