//! P0-08 KNOW-09: global rule-version gate.
//!
//! Host rules identity (e.g. native simulation_config_hash) must be observed
//! with an explicit completeness fact. While rules are unknown or an update is
//! incomplete, decision-relevant analysis publication is blocked; old cached
//! stamps are invalid. A complete observation publishes a new monotonic
//! generation. Stable complete observations keep stamps valid.
use super::{TaskId, Tick};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RuleVersion {
    pub generation: u64,
    pub digest: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleGatePhase {
    Unknown,
    Ready,
    Updating,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuleStamp {
    pub version: RuleVersion,
    pub issued_at: Tick,
}

/// Recheck outcome for an old stamped decision/result under the current gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleRecheck {
    /// Rules are Ready and the stamped version is the current generation.
    Valid,
    /// Rules are Ready but the old result belongs to a retired generation:
    /// it must be recomputed under `required` and must not be reused.
    Recompute { required: RuleVersion },
    /// Rules are Unknown/Updating (or no current version): freeze new decisions
    /// and retain old obligations conservatively for settlement only.
    Blocked,
}

/// Runtime-facing report for explicit old-result recheck. Stale uncommitted
/// tasks are cancelled; already submitted/pending attempts are retained for
/// exact receipt/obligation settlement but flagged as stale results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleRecheckReport {
    pub state: RuleRecheck,
    pub version: Option<RuleVersion>,
    pub stale_uncommitted: Vec<TaskId>,
    pub stale_submitted: Vec<TaskId>,
    pub cache_generation: u64,
    pub blocked: bool,
}

/// Bounded owner-queryable record for a submitted/pending old-rule task.
/// Uncommitted stale tasks are cancelled ("stale_uncommitted" in the last
/// report); submitted/pending stale tasks remain for exact settlement and are
/// retained here (bounded) until explicitly cleared or evicted by age.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StaleRuleResult {
    pub task: TaskId,
    pub state: RuleRecheck,
    pub version: Option<RuleVersion>,
    pub cache_generation: u64,
    pub first_seen: Tick,
    pub last_seen: Tick,
}
pub const MAX_STALE_RULE_RESULTS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuleUpdate {
    pub version: Option<RuleVersion>,
    pub state: RuleGatePhase,
    /// True only when analysis publication is allowed after this observation.
    pub published: bool,
    /// True when previously issued stamps became invalid (update started or a
    /// new generation was published).
    pub invalidated: bool,
}

#[derive(Clone, Debug)]
pub struct RuleGate {
    phase: RuleGatePhase,
    current: Option<RuleVersion>,
    pending_digest: Option<u64>,
    last_observed_at: Tick,
    /// Tick at which the current generation was published. Old L2 tasks
    /// assigned before this tick carry stale rule-derived analysis.
    issued_at: Tick,
}
impl Default for RuleGate {
    fn default() -> Self {
        Self { phase: RuleGatePhase::Unknown, current: None,
            pending_digest: None, last_observed_at: 0, issued_at: 0 }
    }
}
impl RuleGate {
    pub fn new() -> Self { Self::default() }
    pub fn phase(&self) -> RuleGatePhase { self.phase }
    pub fn current(&self) -> Option<RuleVersion> { self.current }
    pub fn pending_digest(&self) -> Option<u64> { self.pending_digest }
    pub fn last_observed_at(&self) -> Tick { self.last_observed_at }
    pub fn issued_at(&self) -> Tick { self.issued_at }
    /// No decision-relevant analysis result may be published unless the rules
    /// are known and a complete observation established the current version.
    pub fn publish_allowed(&self) -> bool {
        self.phase == RuleGatePhase::Ready && self.current.is_some()
    }
    /// Observe a rules snapshot. `digest` is the Host rules identity when
    /// read successfully (None = unreadable/unknown); `complete` is false for
    /// partial/in-progress rule updates. Incomplete/unknown observations enter
    /// Updating and invalidate all old stamps. A subsequent complete reading
    /// starts a new generation (even if the digest equals the previous one),
    /// forcing old analyses to be revalidated.
    pub fn observe(&mut self, at: Tick, digest: Option<u64>, complete: bool) -> RuleUpdate {
        self.last_observed_at = at;
        if digest.is_none() || !complete {
            let was_ready = self.phase == RuleGatePhase::Ready;
            self.phase = RuleGatePhase::Updating;
            if let Some(d) = digest { self.pending_digest = Some(d); }
            return RuleUpdate { version: self.current, state: RuleGatePhase::Updating,
                published: false, invalidated: was_ready };
        }
        let digest = digest.unwrap();
        if self.phase == RuleGatePhase::Ready
            && self.current.is_some_and(|v| v.digest == digest)
        {
            return RuleUpdate { version: self.current, state: RuleGatePhase::Ready,
                published: true, invalidated: false };
        }
        let generation = self.current.map_or(1, |v| v.generation.saturating_add(1));
        let version = RuleVersion { generation, digest };
        let had_current = self.current.is_some();
        self.current = Some(version);
        self.pending_digest = None;
        self.phase = RuleGatePhase::Ready;
        self.issued_at = at;
        RuleUpdate { version: Some(version), state: RuleGatePhase::Ready,
            published: true, invalidated: had_current }
    }
    /// Issue a stamp for a newly computed analysis result, or None when
    /// publication is blocked (Unknown/Updating).
    pub fn stamp(&self, at: Tick) -> Option<RuleStamp> {
        self.publish_allowed().then(|| RuleStamp {
            version: self.current.expect("ready gate has version"), issued_at: at })
    }
    /// Validate an analysis result before publishing/acting on it. False after
    /// any update start or new generation; old decisions cannot be reused.
    pub fn validate(&self, stamp: RuleStamp) -> bool {
        self.publish_allowed() && self.current == Some(stamp.version)
    }
    /// Validate an old result/decision by its rule version. A retired
    /// generation returns Recompute (never silently reused); Unknown/Updating
    /// returns Blocked.
    pub fn recheck_version(&self, version: RuleVersion) -> RuleRecheck {
        if !self.publish_allowed() { return RuleRecheck::Blocked; }
        match self.current {
            Some(current) if current == version => RuleRecheck::Valid,
            Some(required) => RuleRecheck::Recompute { required },
            None => RuleRecheck::Blocked,
        }
    }
    pub fn recheck(&self, stamp: RuleStamp) -> RuleRecheck {
        self.recheck_version(stamp.version)
    }
    pub fn validate_version(&self, version: RuleVersion) -> bool {
        self.recheck_version(version) == RuleRecheck::Valid
    }
}

#[cfg(test)]
mod rule_gate_tests {
    use super::*;

    #[test]
    fn unknown_and_partial_rule_reads_block_publication_and_invalidate_old_stamps() {
        let mut gate = RuleGate::new();
        assert_eq!(gate.phase(), RuleGatePhase::Unknown);
        assert!(!gate.publish_allowed());
        assert!(gate.stamp(1).is_none());
        // Unknown digest or incomplete read never publishes.
        let u = gate.observe(2, None, true);
        assert!(!u.published && u.version.is_none() && !u.invalidated);
        assert_eq!(gate.phase(), RuleGatePhase::Updating);
        let u = gate.observe(3, Some(0xaaaa), false);
        assert!(!u.published && u.version.is_none());
        assert_eq!(gate.pending_digest(), Some(0xaaaa));
        assert!(gate.stamp(3).is_none());
        // Complete observation publishes generation 1.
        let u = gate.observe(4, Some(0xaaaa), true);
        assert!(u.published);
        let v1 = u.version.unwrap();
        assert_eq!(v1, RuleVersion { generation: 1, digest: 0xaaaa });
        assert_eq!(gate.issued_at(), 4);
        assert!(gate.publish_allowed());
        let s1 = gate.stamp(4).unwrap();
        assert!(gate.validate(s1));
        // Stable complete re-observation keeps same generation/stamp valid.
        let u = gate.observe(5, Some(0xaaaa), true);
        assert!(u.published && !u.invalidated);
        assert_eq!(u.version, Some(v1));
        assert_eq!(gate.issued_at(), 4, "stable observation keeps generation issue tick");
        assert!(gate.validate(s1));
        // Update starts (new digest incomplete): immediately blocks/invalidate.
        let u = gate.observe(6, Some(0xbbbb), false);
        assert!(!u.published && u.invalidated);
        assert_eq!(gate.phase(), RuleGatePhase::Updating);
        assert!(!gate.validate(s1));
        assert!(gate.stamp(6).is_none());
        // Completing the same digest as old current still mints a fresh
        // generation so old analyses must be revalidated.
        let u = gate.observe(7, Some(0xaaaa), true);
        let v2 = u.version.unwrap();
        assert!(u.published && u.invalidated);
        assert_eq!(v2, RuleVersion { generation: 2, digest: 0xaaaa });
        assert!(!gate.validate(s1));
        let s2 = gate.stamp(7).unwrap();
        assert!(gate.validate(s2));
        // Complete new digest publishes next generation and invalidates s2.
        let u = gate.observe(8, Some(0xbbbb), true);
        let v3 = u.version.unwrap();
        assert_eq!(v3, RuleVersion { generation: 3, digest: 0xbbbb });
        assert_eq!(gate.issued_at(), 8);
        assert!(u.published && u.invalidated);
        assert!(!gate.validate(s2));
        assert!(gate.validate(gate.stamp(8).unwrap()));
        // Unknown after ready blocks again without changing version until complete.
        let u = gate.observe(9, None, false);
        assert!(!u.published && u.invalidated);
        assert!(!gate.publish_allowed());
        assert_eq!(gate.current(), Some(v3));
    }

    #[test]
    fn rule_update_recheck_blocks_freezes_and_requires_recompute_for_retired_results() {
        let mut gate = RuleGate::new();
        let old = RuleVersion { generation: 1, digest: 0x1111 };
        assert_eq!(gate.recheck_version(old), RuleRecheck::Blocked);
        assert!(!gate.validate_version(old));
        assert_eq!(gate.observe(1, None, true).state, RuleGatePhase::Updating);
        assert_eq!(gate.recheck_version(old), RuleRecheck::Blocked);
        let u1 = gate.observe(2, Some(0x1111), true);
        let v1 = gate.current().unwrap();
        assert!(u1.published);
        let s1 = gate.stamp(2).unwrap();
        assert_eq!(gate.recheck(s1), RuleRecheck::Valid);
        assert!(gate.validate_version(v1));
        // Unchanged complete observation does not disturb generation/stamp.
        let stable = gate.observe(3, Some(0x1111), true);
        assert!(stable.published && !stable.invalidated);
        assert_eq!(gate.issued_at(), 2);
        assert_eq!(gate.recheck(s1), RuleRecheck::Valid);
        // Incomplete/new digest freezes publication and blocks old results.
        let updating = gate.observe(4, Some(0x2222), false);
        assert!(!updating.published && updating.invalidated);
        let repeated = gate.observe(4, None, false);
        assert!(!repeated.published && !repeated.invalidated,
            "repeated incomplete observation does not claim a fresh invalidation");
        assert_eq!(gate.recheck(s1), RuleRecheck::Blocked);
        assert!(!gate.validate(s1));
        // Complete new digest retires old generation; old stamp must recompute.
        let u2 = gate.observe(5, Some(0x2222), true);
        let v2 = gate.current().unwrap();
        assert_ne!(v1, v2);
        assert!(u2.published && u2.invalidated);
        assert_eq!(gate.recheck(s1), RuleRecheck::Recompute { required: v2 });
        assert!(!gate.validate_version(v1));
        let s2 = gate.stamp(5).unwrap();
        assert_eq!(gate.recheck(s2), RuleRecheck::Valid);
        assert_eq!(gate.observe(6, None, false).state, RuleGatePhase::Updating);
        assert_eq!(gate.recheck(s2), RuleRecheck::Blocked);
        assert!(gate.stamp(6).is_none());
        // Completing update after unknown restores Ready with a new generation.
        let u3 = gate.observe(7, Some(0x2222), true);
        let v3 = gate.current().unwrap();
        assert_eq!(v3.generation, v2.generation + 1);
        assert!(u3.published && u3.invalidated);
        assert_eq!(gate.recheck(s2), RuleRecheck::Recompute { required: v3 });
    }
}
