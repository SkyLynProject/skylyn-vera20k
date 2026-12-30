//! W15 unified per-frame proposal arbitration.
//!
//! Native AssistBrain submits every pass's order into one Outbox: the smallest
//! rank wins an actor regardless of pass order, equal asks keep the first,
//! later final reviewers may remove/replace/prepend winners, and only explicit
//! evaluated backups may be restored after a reviewer removes a winner.
//! This module is the engine-independent version of that contract with one
//! additional deterministic claim model for shared resources and an explicit
//! fairness key so equal-rank contention cannot starve an actor forever.

use super::Order;
use crate::core::{ActorId, Tick};
use std::collections::{BTreeMap, BTreeSet};

/// Native Tracker rank ladder. Lower owns the actor's next command.
pub const RANK_DODGE: u8 = 0;
pub const RANK_KITE: u8 = 1;
pub const RANK_SPECIAL: u8 = 2;
pub const RANK_ENGAGE: u8 = 3;
pub const RANK_BREACH: u8 = 4;
pub const RANK_AVOID: u8 = 5;
pub const RANK_ORDINARY: u8 = 6;
pub const RANK_GUARD: u8 = 7;

/// Outcome priority of a Runtime order, following the native Tracker ladder:
/// evac/retreat (0) > special entry/capture/deploy (2) > immediate engagement
/// (3) > march/attack/harvest/ordinary (6) > guard (7).
pub fn rank_of_order(order: &Order) -> u8 {
    match order {
        Order::EvadeGround { .. } | Order::FallBack { .. } => RANK_DODGE,
        Order::InfantryPose { .. }
        | Order::Deploy { .. }
        | Order::Specialist { .. }
        | Order::Mobility { .. }
        | Order::HospitalApproach { .. }
        | Order::RepairVehicle { .. } => RANK_SPECIAL,
        Order::Engage { .. } | Order::CombatMove { .. } => RANK_ENGAGE,
        Order::GuardGround { .. } => RANK_GUARD,
        // Crate pickup/return is an ordinary force move; crate Stop follows
        // native crates() `out.want(id, 2, Goal::Stop)` (rank 2), above
        // ordinary moves but never the rank-0 Evade/FallBack safety tier.
        Order::CrateMove { .. } => RANK_ORDINARY,
        Order::CrateStop { .. } => RANK_SPECIAL,
        // Round18 actions: wall breach and ring-clear use the native
        // BREACH/AVOID ladder tiers; mind-control/C4/bunker/pack/superweapon
        // operations are special missions; Grind and primary-factory toggle are
        // ordinary; ProtectedStrike is an explicit engagement.
        Order::ForceAttackCell { .. } => RANK_BREACH,
        Order::FortificationMove { .. } => RANK_AVOID,
        Order::NeutralControl { .. }
        | Order::Bunker { .. }
        | Order::MusterMove { .. }
        | Order::WithdrawalMove { .. }
        | Order::WithdrawalStop { .. }
        | Order::PackYard { .. }
        | Order::PlantC4 { .. } => RANK_SPECIAL,
        Order::ProtectedStrike { .. } => RANK_ENGAGE,
        Order::Grind { .. }
        | Order::TogglePrimaryFactory { .. } => RANK_ORDINARY,
        Order::Queue(_)
        | Order::QueueDefense(_)
        | Order::PlaceDefense(..)
        | Order::Train(..)
        | Order::Collect(..)
        | Order::Place(..)
        | Order::Asset { .. }
        | Order::Ability { .. }
        | Order::Hospital { .. }
        | Order::Expansion { .. }
        | Order::Scout { .. }
        | Order::ManualMove { .. }
        | Order::ReconMove { .. }
        | Order::Attack { .. }
        | Order::Advance { .. }
        | Order::Regroup { .. }
        | Order::RegionalSupport { .. }
        | Order::RecoverHarvest { .. }
        | Order::Harvest { .. } => RANK_ORDINARY,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ResourceKey {
    /// Another actor reserved by this operation (multi-actor cohort).
    Actor(ActorId),
    /// Shared named resource such as a house building lane or capture slot.
    Shared(String),
    /// A cell that only one operation may occupy this frame.
    Cell(i64),
    /// A target actor/object that only one operation may claim this frame.
    Target(ActorId),
}

/// Persistent fairness witness. Equal-rank contention prefers the actor served
/// least recently; served() is called only after the winner was actually
/// committed to the host (never for dropped or reviewed-out asks).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FairnessBook {
    last_served: BTreeMap<ActorId, Tick>,
    wins: BTreeMap<ActorId, u64>,
}
impl FairnessBook {
    pub fn served(&mut self, actor: ActorId, tick: Tick) {
        self.last_served.insert(actor, tick);
        *self.wins.entry(actor).or_insert(0) += 1;
    }
    pub fn last_served(&self, actor: ActorId) -> Tick {
        self.last_served.get(&actor).copied().unwrap_or(0)
    }
    pub fn wins(&self, actor: ActorId) -> u64 {
        self.wins.get(&actor).copied().unwrap_or(0)
    }
    /// Undo exactly one actor's serve (per-commit fairness undo chain entry),
    /// leaving every other actor's served state untouched.
    pub fn restore_actor(&mut self, actor: ActorId, last_served: Tick, wins: u64) {
        if wins == 0 {
            self.last_served.remove(&actor);
            self.wins.remove(&actor);
        } else {
            self.last_served.insert(actor, last_served);
            self.wins.insert(actor, wins);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropReason {
    Dominated { winner: u64 },
    ResourceHeld { key: ResourceKey, winner: u64 },
    Expired,
    RemovedByReview,
    ReplacedByReview,
    Superseded { winner: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dropped<A> {
    pub id: u64,
    pub actor: ActorId,
    pub rank: u8,
    pub pass: &'static str,
    pub order: A,
    pub reason: DropReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecisionOrigin {
    Ranked,
    Review,
    Fallback { source: &'static str },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate<A> {
    pub id: u64,
    pub seq: u64,
    pub actor: ActorId,
    pub rank: u8,
    pub pass: &'static str,
    pub order: A,
    pub claims: Vec<ResourceKey>,
    pub protected: bool,
    pub expires: Option<Tick>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision<A> {
    pub id: u64,
    pub actor: ActorId,
    pub rank: u8,
    pub pass: &'static str,
    pub order: A,
    pub claims: Vec<ResourceKey>,
    pub protected: bool,
    pub origin: DecisionOrigin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backup<A> {
    pub actor: ActorId,
    pub rank: u8,
    pub pass: &'static str,
    pub order: A,
    pub claims: Vec<ResourceKey>,
    pub source: &'static str,
}

/// A final reviewer's emergency ask. It intentionally does not inherit any
/// earlier rank-arbiter provenance or disengagement permission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Urgent<A> {
    pub actor: ActorId,
    pub rank: u8,
    pub pass: &'static str,
    pub order: A,
    pub claims: Vec<ResourceKey>,
    pub protected: bool,
}

fn claim_sets_conflict(
    a_actor: ActorId,
    a_claims: &[ResourceKey],
    b_actor: ActorId,
    b_claims: &[ResourceKey],
) -> bool {
    if a_actor == b_actor {
        return true;
    }
    a_claims.iter().any(|k| b_claims.contains(k))
        || a_claims.iter().any(|k| matches!(k, ResourceKey::Actor(other) if *other == b_actor))
        || b_claims.iter().any(|k| matches!(k, ResourceKey::Actor(other) if *other == a_actor))
}

fn decision_conflicts<A>(actor: ActorId, claims: &[ResourceKey], d: &Decision<A>) -> bool {
    claim_sets_conflict(actor, claims, d.actor, &d.claims)
}

pub struct Frame<A> {
    now: Tick,
    next_id: u64,
    seq: u64,
    candidates: Vec<Candidate<A>>,
    backups: BTreeMap<ActorId, Vec<Backup<A>>>,
    decisions: Vec<Decision<A>>,
    dropped: Vec<Dropped<A>>,
    permitted: Vec<(ActorId, A)>,
    resolved: bool,
}

impl<A: Clone> Frame<A> {
    pub fn new(now: Tick) -> Self {
        Self {
            now,
            next_id: 1,
            seq: 0,
            candidates: Vec::new(),
            backups: BTreeMap::new(),
            decisions: Vec::new(),
            dropped: Vec::new(),
            permitted: Vec::new(),
            resolved: false,
        }
    }
    pub fn now(&self) -> Tick {
        self.now
    }
    pub fn is_resolved(&self) -> bool {
        self.resolved
    }
    pub fn decisions(&self) -> &[Decision<A>] {
        &self.decisions
    }
    pub fn dropped(&self) -> &[Dropped<A>] {
        &self.dropped
    }
    pub fn candidates(&self) -> &[Candidate<A>] {
        &self.candidates
    }

    /// Offer an ordinary ranked proposal. Returns the candidate's stable id.
    pub fn offer(
        &mut self,
        actor: ActorId,
        rank: u8,
        pass: &'static str,
        order: A,
        claims: Vec<ResourceKey>,
    ) -> u64 {
        self.offer_guarded(actor, rank, pass, order, claims, false, None)
    }

    /// Offer a ranked proposal with optional soft protection and expiry.
    pub fn offer_guarded(
        &mut self,
        actor: ActorId,
        rank: u8,
        pass: &'static str,
        order: A,
        claims: Vec<ResourceKey>,
        protected: bool,
        expires: Option<Tick>,
    ) -> u64 {
        if self.resolved {
            self.decisions.clear();
            self.dropped.clear();
            self.permitted.clear();
            self.candidates.clear();
            self.resolved = false;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.seq += 1;
        let candidate = Candidate {
            id,
            seq: self.seq,
            actor,
            rank,
            pass,
            order,
            claims,
            protected,
            expires,
        };
        self.candidates.push(candidate);
        id
    }

    /// Deterministically resolve all offered asks. One winner per actor and
    /// per claimed resource; distinct actors/claims survive together. Winners
    /// are returned (and stored) in commit priority order (strongest first,
    /// fairness tie-break, then offer sequence). Dropped asks never win.
    pub fn resolve(&mut self, fairness: &FairnessBook) -> Vec<Decision<A>> {
        self.resolve_filtered(fairness, |_| true)
    }

    /// Deterministically resolve only candidates accepted by the pre-resolve
    /// eligibility predicate (permission/fail-hold/causal filters). Skipped
    /// candidates never occupy an actor/resource and thus cannot suppress a
    /// legal lower-ranked contender.
    pub fn resolve_filtered(
        &mut self,
        fairness: &FairnessBook,
        mut eligible: impl FnMut(&Candidate<A>) -> bool,
    ) -> Vec<Decision<A>> {
        self.decisions.clear();
        self.dropped.clear();
        self.permitted.clear();
        self.resolved = true;
        let mut order: Vec<usize> = (0..self.candidates.len()).collect();
        order.sort_by_key(|&i| {
            let c = &self.candidates[i];
            (c.rank, fairness.last_served(c.actor), c.seq)
        });
        let mut occupied: BTreeMap<ActorId, u64> = BTreeMap::new();
        let mut claimed: BTreeMap<ResourceKey, u64> = BTreeMap::new();
        for index in order {
            let c = self.candidates[index].clone();
            if !eligible(&c) {
                continue;
            }
            // expires is an exclusive deadline: valid only while now < until.
            if c.expires.is_some_and(|until| self.now >= until) {
                self.dropped.push(Dropped {
                    id: c.id,
                    actor: c.actor,
                    rank: c.rank,
                    pass: c.pass,
                    order: c.order,
                    reason: DropReason::Expired,
                });
                continue;
            }
            if let Some(&winner) = occupied.get(&c.actor) {
                self.dropped.push(Dropped {
                    id: c.id,
                    actor: c.actor,
                    rank: c.rank,
                    pass: c.pass,
                    order: c.order,
                    reason: DropReason::Dominated { winner },
                });
                continue;
            }
            let mut conflict: Option<(ResourceKey, u64)> = None;
            for key in &c.claims {
                if let Some(&winner) = claimed.get(key) {
                    conflict = Some((key.clone(), winner));
                    break;
                }
                if let ResourceKey::Actor(other) = key
                    && let Some(&winner) = occupied.get(other)
                {
                    conflict = Some((key.clone(), winner));
                    break;
                }
            }
            if let Some((key, winner)) = conflict {
                self.dropped.push(Dropped {
                    id: c.id,
                    actor: c.actor,
                    rank: c.rank,
                    pass: c.pass,
                    order: c.order,
                    reason: DropReason::ResourceHeld { key, winner },
                });
                continue;
            }
            occupied.insert(c.actor, c.id);
            for key in &c.claims {
                claimed.insert(key.clone(), c.id);
                if let ResourceKey::Actor(other) = key {
                    occupied.insert(*other, c.id);
                }
            }
            self.decisions.push(Decision {
                id: c.id,
                actor: c.actor,
                rank: c.rank,
                pass: c.pass,
                order: c.order,
                claims: c.claims,
                protected: c.protected,
                origin: DecisionOrigin::Ranked,
            });
        }
        self.decisions.clone()
    }

    /// Re-arbitrate one previously dropped candidate after an ineligible or
    /// failed winner was removed, preserving its original stable candidate id,
    /// rank, claims, pass and protection. It is added only when its actor and
    /// every claim are currently free; conflicts with surviving decisions are
    /// refused (never forced).
    pub fn revive_candidate(&mut self, id: u64, _fairness: &FairnessBook) -> Option<Decision<A>>
    where
        A: PartialEq,
    {
        if !self.resolved { return None; }
        let c = self.candidates.iter().find(|c| c.id == id)?.clone();
        if c.expires.is_some_and(|until| self.now >= until) { return None; }
        if self.decisions.iter().any(|d| d.id == c.id || d.actor == c.actor) {
            return None;
        }
        if self.decisions.iter().any(|d| decision_conflicts(c.actor, &c.claims, d)) {
            return None;
        }
        let d = Decision {
            id: c.id,
            actor: c.actor,
            rank: c.rank,
            pass: c.pass,
            order: c.order,
            claims: c.claims,
            protected: c.protected,
            origin: DecisionOrigin::Ranked,
        };
        self.decisions.push(d.clone());
        Some(d)
    }

    /// Detach decisions that are about to be re-arbitrated (uncommitted ranked
    /// winners) without recording a reviewer drop. Fixed/committed decisions
    /// stay; caller must reapply any exact disengagement permissions desired.
    pub fn detach_for_rearbitration(
        &mut self,
        mut keep: impl FnMut(&Decision<A>) -> bool,
    ) -> Vec<Decision<A>> {
        let mut kept = Vec::new();
        let mut removed = Vec::new();
        for d in self.decisions.drain(..) {
            if keep(&d) {
                kept.push(d);
            } else {
                removed.push(d);
            }
        }
        self.decisions = kept;
        self.permitted.clear();
        removed
    }

    /// Hard final reviewer: every rejected decision is removed, regardless of
    /// soft protection, and its disengagement permission is invalidated.
    pub fn retain(&mut self, mut keep: impl FnMut(&Decision<A>) -> bool) -> usize {
        let mut removed = BTreeSet::new();
        let mut kept = Vec::new();
        let mut dropped = Vec::new();
        for d in self.decisions.drain(..) {
            if keep(&d) {
                kept.push(d);
            } else {
                removed.insert(d.actor);
                dropped.push(Dropped {
                    id: d.id,
                    actor: d.actor,
                    rank: d.rank,
                    pass: d.pass,
                    order: d.order.clone(),
                    reason: DropReason::RemovedByReview,
                });
            }
        }
        let count = dropped.len();
        self.decisions = kept;
        self.dropped.extend(dropped);
        self.permitted.retain(|(actor, _)| !removed.contains(actor));
        count
    }

    /// Continuity protection (native mission::review_soft_fire): remove only
    /// unprotected decisions; a protected winner survives a negative request.
    pub fn retain_soft(&mut self, mut keep: impl FnMut(&Decision<A>) -> bool) -> usize {
        let mut removed = BTreeSet::new();
        let mut kept = Vec::new();
        let mut dropped = Vec::new();
        for d in self.decisions.drain(..) {
            if d.protected || keep(&d) {
                kept.push(d);
            } else {
                removed.insert(d.actor);
                dropped.push(Dropped {
                    id: d.id,
                    actor: d.actor,
                    rank: d.rank,
                    pass: d.pass,
                    order: d.order.clone(),
                    reason: DropReason::RemovedByReview,
                });
            }
        }
        let count = dropped.len();
        self.decisions = kept;
        self.dropped.extend(dropped);
        self.permitted.retain(|(actor, _)| !removed.contains(actor));
        count
    }

    /// Final reviewer replacement for one actor (safety veto). Any decision
    /// claiming a conflicting resource keeps its place and the replacement is
    /// refused (returns false) rather than creating two conflicting orders.
    /// Like native Outbox::review_push_order, the replacement is appended (not
    /// moved to the original slot); urgent preemption uses prepend_review.
    pub fn review_push(
        &mut self,
        actor: ActorId,
        rank: u8,
        pass: &'static str,
        order: A,
        claims: Vec<ResourceKey>,
        protected: bool,
    ) -> bool {
        if self
            .decisions
            .iter()
            .any(|d| d.actor != actor && decision_conflicts(actor, &claims, d))
        {
            return false;
        }
        let mut removed = BTreeSet::new();
        let mut kept = Vec::new();
        let mut dropped = Vec::new();
        for d in self.decisions.drain(..) {
            if d.actor == actor {
                removed.insert(d.actor);
                dropped.push(Dropped {
                    id: d.id,
                    actor: d.actor,
                    rank: d.rank,
                    pass: d.pass,
                    order: d.order,
                    reason: DropReason::ReplacedByReview,
                });
            } else {
                kept.push(d);
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        kept.push(Decision {
            id,
            actor,
            rank,
            pass,
            order,
            claims,
            protected,
            origin: DecisionOrigin::Review,
        });
        self.decisions = kept;
        self.dropped.extend(dropped);
        self.permitted.retain(|(a, _)| !removed.contains(a));
        true
    }

    /// Final reviewer emergency block (safety::review prepend): first urgent
    /// ask per actor wins, internal conflicts are refused, any prior decision
    /// sharing the actor or a claim is replaced, and the urgent survivors are
    /// placed at the front preserving their order. Returns prior decisions
    /// replaced.
    pub fn prepend_review(&mut self, urgent: Vec<Urgent<A>>) -> usize {
        let mut chosen: Vec<Urgent<A>> = Vec::new();
        for u in urgent {
            let conflicts = chosen.iter().any(|v| {
                claim_sets_conflict(u.actor, &u.claims, v.actor, &v.claims)
            });
            if !conflicts {
                chosen.push(u);
            }
        }
        let mut removed = BTreeSet::new();
        let mut kept = Vec::new();
        let mut dropped = Vec::new();
        for d in self.decisions.drain(..) {
            if chosen
                .iter()
                .any(|u| decision_conflicts(u.actor, &u.claims, &d))
            {
                removed.insert(d.actor);
                dropped.push(Dropped {
                    id: d.id,
                    actor: d.actor,
                    rank: d.rank,
                    pass: d.pass,
                    order: d.order,
                    reason: DropReason::ReplacedByReview,
                });
            } else {
                kept.push(d);
            }
        }
        let mut front = Vec::new();
        for u in chosen {
            let id = self.next_id;
            self.next_id += 1;
            front.push(Decision {
                id,
                actor: u.actor,
                rank: u.rank,
                pass: u.pass,
                order: u.order,
                claims: u.claims,
                protected: u.protected,
                origin: DecisionOrigin::Review,
            });
        }
        front.extend(kept);
        self.decisions = front;
        let count = dropped.len();
        self.dropped.extend(dropped);
        self.permitted.retain(|(a, _)| !removed.contains(a));
        count
    }

    /// Remove every decision of one actor (e.g. actor died/authority lost) and
    /// invalidate its permission. Returns removed count.
    pub fn remove_actor(&mut self, actor: ActorId, reason: DropReason) -> usize {
        let mut kept = Vec::new();
        let mut dropped = Vec::new();
        for d in self.decisions.drain(..) {
            if d.actor == actor {
                dropped.push(Dropped {
                    id: d.id,
                    actor: d.actor,
                    rank: d.rank,
                    pass: d.pass,
                    order: d.order,
                    reason: reason.clone(),
                });
            } else {
                kept.push(d);
            }
        }
        let count = dropped.len();
        self.decisions = kept;
        self.dropped.extend(dropped);
        self.permitted.retain(|(a, _)| *a != actor);
        count
    }

    /// Ephemeral permission for one exact safety-selected movement to replace
    /// a live shot. It never belongs to an actor/Goal alias and is cleared on
    /// any removal/replacement of that actor's decision.
    pub fn allow_disengagement(&mut self, actor: ActorId, order: &A) -> bool
    where
        A: PartialEq,
    {
        let owns = self
            .decisions
            .iter()
            .any(|d| d.actor == actor && d.order == *order);
        if !owns {
            return false;
        }
        if !self
            .permitted
            .iter()
            .any(|(a, o)| *a == actor && *o == *order)
        {
            self.permitted.push((actor, order.clone()));
        }
        true
    }
    pub fn disengagement_allowed(&self, actor: ActorId, order: &A) -> bool
    where
        A: PartialEq,
    {
        self.permitted
            .iter()
            .any(|(a, o)| *a == actor && *o == *order)
    }

    /// Register a fully evaluated tactical alternative only. Arbitrary losing
    /// rank asks must never be resurrected later. At most two per actor.
    pub fn offer_backup(
        &mut self,
        actor: ActorId,
        rank: u8,
        pass: &'static str,
        order: A,
        claims: Vec<ResourceKey>,
        source: &'static str,
    ) -> bool
    where
        A: PartialEq,
    {
        let list = self.backups.entry(actor).or_default();
        if list.len() >= 2 || list.iter().any(|b| b.order == order) {
            return false;
        }
        list.push(Backup {
            actor,
            rank,
            pass,
            order,
            claims,
            source,
        });
        true
    }

    /// Last-chance restore of already evaluated alternatives for actors with
    /// no surviving decision. Caller revalidates every candidate; conflicts
    /// with surviving decisions are skipped, never forced.
    pub fn restore_backups(
        &mut self,
        mut revalidate: impl FnMut(&Backup<A>) -> bool,
    ) -> Vec<Decision<A>>
    where
        A: PartialEq,
    {
        if !self.resolved {
            return Vec::new();
        }
        // Native fallback::restore only revisits actors whose evaluated winning
        // order was removed by a final reviewer. A loser of the initial rank /
        // resource resolution is never resurrected through backups.
        let review_removed = self.review_removed_actors();
        let actors: Vec<ActorId> = self.backups.keys().copied().collect();
        let mut restored = Vec::new();
        for actor in actors {
            if !review_removed.contains(&actor) {
                continue;
            }
            if self.decisions.iter().any(|d| d.actor == actor) {
                continue;
            }
            let list = self.backups.get(&actor).cloned().unwrap_or_default();
            for b in list {
                if !revalidate(&b) {
                    continue;
                }
                let conflicts = self
                    .decisions
                    .iter()
                    .any(|d| decision_conflicts(actor, &b.claims, d));
                if conflicts {
                    continue;
                }
                let id = self.next_id;
                self.next_id += 1;
                let d = Decision {
                    id,
                    actor,
                    rank: b.rank,
                    pass: b.pass,
                    order: b.order.clone(),
                    claims: b.claims.clone(),
                    protected: false,
                    origin: DecisionOrigin::Fallback { source: b.source },
                };
                self.decisions.push(d.clone());
                restored.push(d);
                break;
            }
        }
        restored
    }

    /// Actors whose surviving review removed or replaced their decision. Used
    /// by callers to decide whether a registered backup may be considered.
    pub fn review_removed_actors(&self) -> BTreeSet<ActorId> {
        self.dropped
            .iter()
            .filter(|d| {
                matches!(
                    d.reason,
                    DropReason::RemovedByReview | DropReason::ReplacedByReview
                )
            })
            .map(|d| d.actor)
            .collect()
    }
}

/// Result of the online Runtime admission gate.
#[derive(Clone, Debug)]
pub enum GateResult<A> {
    Accepted {
        id: u64,
        superseded: Vec<Dropped<A>>,
    },
    Denied {
        winner: u64,
        existing_rank: u8,
        actor: ActorId,
        pass: &'static str,
    },
}

/// Online single-frame admission gate for Runtime passes. Passes run one
/// after another; each asks before calling Gateway. The strongest conflict
/// wins: a lower rank (or equal rank with older fairness last-served / earlier
/// admission) denies the new ask without touching Gateway; a strictly stronger
/// ask supersedes a conflicting already-admitted one (the host receives the
/// newer command last, so the stronger command is the effective one). The
/// offline Frame above remains the full collect-then-resolve model; this Gate
/// is the incremental adapter for existing sequential modules.
pub struct Gate<A> {
    decisions: Vec<Decision<A>>,
    dropped: Vec<Dropped<A>>,
    /// Decisions already handed to the Host this frame. A later stronger
    /// ask must not supersede them: two Host commands would have been sent.
    committed: BTreeSet<u64>,
    next_id: u64,
    seq: u64,
    tick: Tick,
}

impl<A: Clone> Gate<A> {
    pub fn new(tick: Tick) -> Self {
        Self {
            decisions: Vec::new(),
            dropped: Vec::new(),
            committed: BTreeSet::new(),
            next_id: 1,
            seq: 0,
            tick,
        }
    }
    pub fn begin(&mut self, tick: Tick) {
        self.decisions.clear();
        self.dropped.clear();
        self.committed.clear();
        self.next_id = 1;
        self.seq = 0;
        self.tick = tick;
    }
    pub fn tick(&self) -> Tick {
        self.tick
    }
    pub fn decisions(&self) -> &[Decision<A>] {
        &self.decisions
    }
    pub fn dropped(&self) -> &[Dropped<A>] {
        &self.dropped
    }

    /// Remove an accepted decision whose Gateway submission did not succeed,
    /// so a failed ask never blocks a later retry in the same frame.
    pub fn withdraw(&mut self, id: u64) -> bool {
        let before = self.decisions.len();
        self.decisions.retain(|d| d.id != id);
        self.committed.remove(&id);
        self.decisions.len() != before
    }
    /// Record that this accepted decision's Gateway submission actually
    /// reached the Host. It can no longer be superseded in the same frame.
    pub fn commit(&mut self, id: u64) -> bool {
        if !self.decisions.iter().any(|d| d.id == id) { return false; }
        self.committed.insert(id)
    }
    pub fn is_committed(&self, id: u64) -> bool { self.committed.contains(&id) }

    /// Admit or deny one candidate against this frame's admitted decisions.
    pub fn admit(
        &mut self,
        actor: ActorId,
        rank: u8,
        pass: &'static str,
        order: A,
        claims: Vec<ResourceKey>,
        fairness: &FairnessBook,
    ) -> GateResult<A> {
        self.seq += 1;
        let conflicts: Vec<usize> = self
            .decisions
            .iter()
            .enumerate()
            .filter(|(_, d)| claim_sets_conflict(actor, &claims, d.actor, &d.claims))
            .map(|(i, _)| i)
            .collect();
        for &i in &conflicts {
            let d = &self.decisions[i];
            let existing_wins = if d.actor == actor {
                d.rank <= rank
            } else if d.rank < rank {
                true
            } else if d.rank > rank {
                false
            } else {
                // Equal rank across actors: fairness (older last served wins),
                // then earlier admission wins.
                let da = fairness.last_served(d.actor);
                let na = fairness.last_served(actor);
                da < na || (da == na)
            };
            if existing_wins || self.committed.contains(&d.id) {
                let id = self.next_id;
                self.next_id += 1;
                let reason = if d.actor == actor {
                    DropReason::Dominated { winner: d.id }
                } else {
                    let key = shared_conflict_key(actor, &claims, d.actor, &d.claims)
                        .unwrap_or_else(|| ResourceKey::Actor(d.actor));
                    DropReason::ResourceHeld { key, winner: d.id }
                };
                self.dropped.push(Dropped {
                    id,
                    actor,
                    rank,
                    pass,
                    order,
                    reason,
                });
                return GateResult::Denied {
                    winner: d.id,
                    existing_rank: d.rank,
                    actor,
                    pass,
                };
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        // Stronger new ask supersedes every conflicting admitted decision.
        let mut superseded = Vec::new();
        if !conflicts.is_empty() {
            let conflict_set: BTreeSet<usize> = conflicts.into_iter().collect();
            let mut kept = Vec::with_capacity(self.decisions.len());
            for (i, d) in self.decisions.drain(..).enumerate() {
                if conflict_set.contains(&i) {
                    let reason = if d.actor == actor {
                        DropReason::Dominated { winner: id }
                    } else {
                        DropReason::Superseded { winner: id }
                    };
                    let drop = Dropped {
                        id: d.id,
                        actor: d.actor,
                        rank: d.rank,
                        pass: d.pass,
                        order: d.order,
                        reason,
                    };
                    self.dropped.push(drop.clone());
                    superseded.push(drop);
                } else {
                    kept.push(d);
                }
            }
            self.decisions = kept;
        }
        self.decisions.push(Decision {
            id,
            actor,
            rank,
            pass,
            order,
            claims,
            protected: false,
            origin: DecisionOrigin::Ranked,
        });
        let _ = self.seq;
        GateResult::Accepted { id, superseded }
    }
}

fn shared_conflict_key(
    a_actor: ActorId,
    a_claims: &[ResourceKey],
    b_actor: ActorId,
    b_claims: &[ResourceKey],
) -> Option<ResourceKey> {
    if let Some(k) = a_claims.iter().find(|k| b_claims.contains(k)) {
        return Some(k.clone());
    }
    if let Some(k) = a_claims
        .iter()
        .find(|k| matches!(k, ResourceKey::Actor(other) if *other == b_actor))
    {
        return Some(k.clone());
    }
    b_claims
        .iter()
        .find(|k| matches!(k, ResourceKey::Actor(other) if *other == a_actor))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actor(n: i64) -> ActorId {
        ActorId {
            session: 1,
            native: n,
            incarnation: 1,
        }
    }

    #[test]
    fn rank_ladder_matches_native_priority() {
        assert!(RANK_DODGE < RANK_KITE);
        assert!(RANK_KITE < RANK_SPECIAL);
        assert!(RANK_SPECIAL < RANK_ENGAGE);
        assert!(RANK_ENGAGE < RANK_BREACH);
        assert!(RANK_BREACH < RANK_AVOID);
        assert!(RANK_AVOID < RANK_ORDINARY);
        assert!(RANK_ORDINARY < RANK_GUARD);
        assert_eq!(rank_of_order(&Order::Queue(7)), RANK_ORDINARY);
        assert_eq!(
            rank_of_order(&Order::Deploy {
                from: 1,
                into: 2,
                at: crate::ra2::CellKey(3)
            }),
            RANK_SPECIAL
        );
    }

    #[test]
    fn strongest_rank_wins_regardless_of_offer_order() {
        let mut frame = Frame::new(10);
        let a = actor(1);
        frame.offer(a, RANK_ORDINARY, "march", 6u8, vec![]);
        frame.offer(a, RANK_DODGE, "dodge", 0u8, vec![]);
        let winners = frame.resolve(&FairnessBook::default());
        assert_eq!(winners.len(), 1);
        assert_eq!(winners[0].order, 0);
        assert_eq!(winners[0].pass, "dodge");
        assert!(frame.dropped().iter().any(|d| d.order == 6
            && d.reason == (DropReason::Dominated { winner: 2 })));
    }

    #[test]
    fn equal_rank_keeps_first_for_same_actor() {
        let mut frame = Frame::new(10);
        let a = actor(1);
        frame.offer(a, RANK_ORDINARY, "first", 1u8, vec![]);
        frame.offer(a, RANK_ORDINARY, "second", 2u8, vec![]);
        let winners = frame.resolve(&FairnessBook::default());
        assert_eq!(winners.len(), 1);
        assert_eq!(winners[0].order, 1);
        assert_eq!(winners[0].pass, "first");
    }

    #[test]
    fn equal_rank_resource_conflict_prefers_least_recently_served() {
        let mut fairness = FairnessBook::default();
        fairness.served(actor(1), 100);
        fairness.served(actor(2), 50);
        assert_eq!(fairness.last_served(actor(1)), 100);
        assert_eq!(fairness.wins(actor(2)), 1);

        let shared = ResourceKey::Shared("capture:9".into());
        let mut frame = Frame::new(120);
        frame.offer(actor(1), RANK_ORDINARY, "cap-a", 1u8, vec![shared.clone()]);
        frame.offer(actor(2), RANK_ORDINARY, "cap-b", 2u8, vec![shared]);
        let winners = frame.resolve(&fairness);
        assert_eq!(winners.len(), 1);
        assert_eq!(winners[0].actor, actor(2));
        assert!(frame.dropped().iter().any(|d| d.actor == actor(1)
            && matches!(d.reason, DropReason::ResourceHeld { .. })));
    }

    #[test]
    fn distinct_actors_and_multi_action_frames_all_survive() {
        let mut frame = Frame::new(10);
        for n in 1..=4 {
            frame.offer(
                actor(n),
                RANK_ORDINARY,
                "march",
                n as u8,
                vec![ResourceKey::Cell(n)],
            );
        }
        let winners = frame.resolve(&FairnessBook::default());
        assert_eq!(winners.len(), 4);
        assert_eq!(
            winners.iter().map(|d| d.actor).collect::<BTreeSet<_>>().len(),
            4
        );
    }

    #[test]
    fn multi_actor_cohort_claim_blocks_double_booking() {
        let mut frame = Frame::new(10);
        let (a, b, c) = (actor(1), actor(2), actor(3));
        frame.offer(a, RANK_SPECIAL, "cohort", 1u8, vec![ResourceKey::Actor(b)]);
        frame.offer(b, RANK_SPECIAL, "capture", 2u8, vec![]);
        frame.offer(c, RANK_ORDINARY, "march", 3u8, vec![]);
        let winners = frame.resolve(&FairnessBook::default());
        assert!(winners.iter().any(|d| d.actor == a && d.order == 1));
        assert!(!winners.iter().any(|d| d.actor == b));
        assert!(winners.iter().any(|d| d.actor == c && d.order == 3));
        assert!(frame.dropped().iter().any(|d| d.actor == b
            && matches!(d.reason, DropReason::Dominated { .. })));
    }

    #[test]
    fn review_retain_invalidates_permission_and_allows_validated_backup() {
        let mut frame = Frame::new(20);
        let a = actor(1);
        frame.offer(a, RANK_ORDINARY, "attack", 7u8, vec![]);
        frame.resolve(&FairnessBook::default());
        assert!(frame.allow_disengagement(a, &7u8));
        assert!(!frame.allow_disengagement(actor(2), &7u8));
        frame.offer_backup(a, RANK_ORDINARY, "fallback", 8u8, vec![], "fallback");
        assert!(!frame.offer_backup(a, RANK_ORDINARY, "fallback", 8u8, vec![], "fallback"));

        let removed = frame.retain(|d| d.actor != a);
        assert_eq!(removed, 1);
        assert!(frame.decisions().is_empty());
        assert!(!frame.disengagement_allowed(a, &7u8));
        assert!(frame.review_removed_actors().contains(&a));

        let restored = frame.restore_backups(|b| b.order == 8);
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].order, 8);
        assert_eq!(
            restored[0].origin,
            DecisionOrigin::Fallback { source: "fallback" }
        );
        assert!(frame.restore_backups(|_| true).is_empty());
    }

    #[test]
    fn backup_not_restored_when_winner_survives_or_revalidation_fails() {
        let mut frame = Frame::new(20);
        let a = actor(1);
        frame.offer(a, RANK_ORDINARY, "attack", 7u8, vec![]);
        frame.resolve(&FairnessBook::default());
        frame.offer_backup(a, RANK_ORDINARY, "fallback", 8u8, vec![], "fallback");
        assert!(frame.restore_backups(|_| true).is_empty());
        frame.retain(|_| false);
        assert!(frame.restore_backups(|_| false).is_empty());
        assert!(frame.decisions().is_empty());
    }

    #[test]
    fn prepend_review_replaces_conflicts_and_keeps_urgent_order() {
        let mut frame = Frame::new(30);
        let (a, b, c) = (actor(1), actor(2), actor(3));
        frame.offer(a, RANK_ORDINARY, "march", 1u8, vec![]);
        frame.offer(b, RANK_ORDINARY, "march", 2u8, vec![]);
        frame.offer(c, RANK_ORDINARY, "march", 3u8, vec![ResourceKey::Shared("s".into())]);
        frame.resolve(&FairnessBook::default());
        let replaced = frame.prepend_review(vec![
            Urgent { actor: c, rank: 0, pass: "safety", order: 9u8, claims: vec![ResourceKey::Shared("s".into())], protected: false },
            Urgent { actor: c, rank: 0, pass: "safety-dup", order: 10u8, claims: vec![], protected: false },
        ]);
        assert_eq!(replaced, 1);
        let ds = frame.decisions();
        assert_eq!(ds[0].actor, c);
        assert_eq!(ds[0].order, 9);
        assert_eq!(ds[0].origin, DecisionOrigin::Review);
        assert!(ds.iter().any(|d| d.actor == a) && ds.iter().any(|d| d.actor == b));
    }

    #[test]
    fn review_push_replaces_actor_but_refuses_resource_conflict() {
        let mut frame = Frame::new(40);
        let (a, b) = (actor(1), actor(2));
        frame.offer(a, RANK_ORDINARY, "march", 1u8, vec![ResourceKey::Shared("s".into())]);
        frame.offer(b, RANK_ORDINARY, "march", 2u8, vec![]);
        frame.resolve(&FairnessBook::default());
        assert!(!frame.review_push(b, 0, "safety", 7u8, vec![ResourceKey::Shared("s".into())], false));
        assert!(frame.review_push(a, 0, "safety", 7u8, vec![ResourceKey::Shared("s".into())], false));
        assert_eq!(frame.decisions().len(), 2);
        let ad = frame.decisions().iter().find(|d| d.actor == a).unwrap();
        assert_eq!(ad.order, 7);
        assert_eq!(ad.origin, DecisionOrigin::Review);
    }

    #[test]
    fn expired_candidate_is_never_admitted() {
        let mut frame = Frame::new(50);
        let a = actor(1);
        frame.offer_guarded(a, RANK_DODGE, "dodge", 0u8, vec![], false, Some(50));
        assert!(frame.resolve(&FairnessBook::default()).is_empty());
        assert_eq!(frame.dropped()[0].reason, DropReason::Expired);
        let mut boundary = Frame::new(50);
        boundary.offer_guarded(a, RANK_DODGE, "dodge", 0u8, vec![], false, Some(51));
        assert_eq!(boundary.resolve(&FairnessBook::default()).len(), 1);
    }

    #[test]
    fn backup_never_resurrects_initial_loser_or_runs_before_resolve() {
        let mut frame = Frame::new(70);
        let (a, b) = (actor(1), actor(2));
        frame.offer_backup(a, RANK_ORDINARY, "backup", 8u8, vec![], "fallback");
        assert!(frame.restore_backups(|_| true).is_empty());
        let shared = ResourceKey::Shared("s".into());
        frame.offer(a, RANK_ORDINARY, "winner", 1u8, vec![shared.clone()]);
        frame.offer(b, RANK_ORDINARY, "loser", 2u8, vec![shared]);
        assert_eq!(frame.resolve(&FairnessBook::default()).len(), 1);
        assert!(frame.restore_backups(|_| true).is_empty());
        assert_eq!(frame.decisions().len(), 1);
    }

    #[test]
    fn soft_review_keeps_protected_but_hard_review_can_remove() {
        let mut frame = Frame::new(60);
        let (a, b) = (actor(1), actor(2));
        frame.offer_guarded(a, RANK_ORDINARY, "continuity", 1u8, vec![], true, None);
        frame.offer_guarded(b, RANK_ORDINARY, "ordinary", 2u8, vec![], false, None);
        frame.resolve(&FairnessBook::default());
        assert_eq!(frame.retain_soft(|_| false), 1);
        assert_eq!(frame.decisions().len(), 1);
        assert_eq!(frame.decisions()[0].actor, a);
        assert_eq!(frame.retain(|_| false), 1);
        assert!(frame.decisions().is_empty());
    }

    #[test]
    fn incremental_gate_denies_weaker_and_supersedes_stronger() {
        let mut gate: Gate<u8> = Gate::new(10);
        let fairness = FairnessBook::default();
        assert!(matches!(gate.admit(actor(1), RANK_ORDINARY, "march", 6, vec![], &fairness), GateResult::Accepted { .. }));
        assert!(matches!(gate.admit(actor(1), RANK_ORDINARY, "dup", 7, vec![], &fairness), GateResult::Denied { .. }));
        assert_eq!(gate.decisions().len(), 1);
        let stronger = gate.admit(actor(1), RANK_DODGE, "dodge", 0, vec![], &fairness);
        match stronger {
            GateResult::Accepted { superseded, .. } => {
                assert_eq!(superseded.len(), 1);
                assert_eq!(superseded[0].order, 6);
                assert!(matches!(superseded[0].reason, DropReason::Dominated { .. }));
            }
            _ => panic!("stronger ask must be accepted"),
        }
        assert_eq!(gate.decisions().len(), 1);
        assert_eq!(gate.decisions()[0].rank, RANK_DODGE);
    }

    #[test]
    fn incremental_gate_resource_conflict_is_deterministic() {
        let shared = ResourceKey::Shared("house.building".into());
        let mut fairness = FairnessBook::default();
        fairness.served(actor(1), 10);
        fairness.served(actor(2), 100);
        let mut gate: Gate<u8> = Gate::new(20);
        assert!(matches!(gate.admit(actor(1), RANK_ORDINARY, "a", 1, vec![shared.clone()], &fairness), GateResult::Accepted { .. }));
        assert!(matches!(gate.admit(actor(2), RANK_ORDINARY, "b", 2, vec![shared], &fairness), GateResult::Denied { .. }));
        assert_eq!(gate.decisions().len(), 1);
        let id = gate.decisions()[0].id;
        assert!(gate.withdraw(id));
        assert!(gate.decisions().is_empty());
        gate.begin(30);
        assert!(gate.decisions().is_empty() && gate.dropped().is_empty());
    }

    #[test]
    fn incremental_gate_never_supersedes_a_host_committed_decision() {
        let mut gate: Gate<u8> = Gate::new(40);
        let fairness = FairnessBook::default();
        let first = match gate.admit(actor(1), RANK_ORDINARY, "march", 6, vec![], &fairness) {
            GateResult::Accepted { id, .. } => id,
            _ => panic!("first ask accepted"),
        };
        assert!(gate.commit(first));
        // A later stronger conflicting ask must not cause a second Host command
        // in the same frame: the committed winner stays and the late ask is denied.
        assert!(matches!(gate.admit(actor(1), RANK_DODGE, "dodge", 0, vec![], &fairness),
            GateResult::Denied { winner, .. } if winner == first));
        assert_eq!(gate.decisions().len(), 1);
        assert_eq!(gate.decisions()[0].id, first);
        assert!(gate.is_committed(first));
        assert!(gate.withdraw(first));
        assert!(!gate.is_committed(first));
        // Uncommitted provisional asks retain the original supersede semantics.
        assert!(matches!(gate.admit(actor(1), RANK_ORDINARY, "march", 6, vec![], &fairness),
            GateResult::Accepted { .. }));
        match gate.admit(actor(1), RANK_DODGE, "dodge", 0, vec![], &fairness) {
            GateResult::Accepted { superseded, .. } => assert_eq!(superseded.len(), 1),
            _ => panic!("provisional ask may still be superseded"),
        }
    }

    #[test]
    fn committed_shared_claim_blocks_stronger_other_actor_until_next_frame() {
        let shared = ResourceKey::Shared("house.building".into());
        let mut fairness = FairnessBook::default();
        let mut gate: Gate<u8> = Gate::new(50);
        let id = match gate.admit(actor(1), RANK_ORDINARY, "a", 1, vec![shared.clone()], &fairness) {
            GateResult::Accepted { id, .. } => id,
            _ => panic!("accepted"),
        };
        assert!(gate.commit(id));
        assert!(matches!(gate.admit(actor(2), RANK_DODGE, "b", 2, vec![shared], &fairness),
            GateResult::Denied { winner, .. } if winner == id));
        assert_eq!(gate.decisions().len(), 1);
        gate.begin(51);
        assert!(!gate.is_committed(id));
        assert!(matches!(gate.admit(actor(2), RANK_DODGE, "b", 2, vec![], &fairness),
            GateResult::Accepted { .. }));
        let _ = &mut fairness;
    }
}
