//! Per-actor authority model for AUTH-01/AUTH-04.
//!
//! Host attributes (Owner, selected/group membership, revocation, delegation)
//! are projected by the adapter as [`ActorFacts`]. This module owns the Guest
//! state machine: manual holds, owned_by_hand, grouped/revoked, per-actor
//! authorization epochs and re-authorization. Revocation removes new-command
//! permission immediately; historical Gateway/Coordinator obligations are not
//! erased and settle independently under their exact identity/ticket. A
//! re-authorized actor receives a strictly newer actor epoch, so delayed old
//! authorization/proposals cannot authorize new facts while unrelated actors
//! keep their own epochs unchanged.
use super::{ActorId, Authority, Delegation, Domain, Fact, Tick};
use std::collections::{BTreeMap, BTreeSet};

/// Owning player hand identifier (native house id). Zero is invalid/unowned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HandId(pub i64);

/// Host-projected facts for one exact actor incarnation.
/// `Fact::Unknown`/`Fact::Stale` never expands authorization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActorFacts {
    pub actor: ActorId,
    pub owner: Fact<HandId>,
    /// Host group-scope fact for `Delegation.group_scope`; None is unknown.
    pub grouped: Option<bool>,
    /// Host per-actor revocation fact; only Known(false) permits authorization.
    pub revoked: Fact<bool>,
}
impl ActorFacts {
    pub fn new(actor: ActorId, owner: Fact<HandId>, grouped: Option<bool>,
        revoked: Fact<bool>) -> Self
    {
        Self { actor, owner, grouped, revoked }
    }
    /// Convenience constructor for an own, unrevoked, ungrouped actor.
    pub fn owned(actor: ActorId, hand: HandId) -> Self {
        Self { actor, owner: Fact::Known(hand), grouped: Some(false),
            revoked: Fact::Known(false) }
    }
}

/// Manual takeover/hold per exact ActorId. Unlike raw native handles, a new
/// incarnation is a distinct actor: an old hold never silently applies to a
/// replacement unit. Explicit release or toggle is the only way to clear it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ManualHolds {
    hands: BTreeMap<HandId, BTreeSet<ActorId>>,
}
impl ManualHolds {
    pub fn contains(&self, hand: HandId, actor: ActorId) -> bool {
        self.hands.get(&hand).is_some_and(|set| set.contains(&actor))
    }
    pub fn reserve(&mut self, hand: HandId, actor: ActorId) -> bool {
        if hand.0 == 0 || actor.native == 0 || actor.incarnation == 0 { return false; }
        self.hands.entry(hand).or_default().insert(actor)
    }
    pub fn release(&mut self, hand: HandId, actor: ActorId) -> bool {
        self.hands.get_mut(&hand).is_some_and(|set| set.remove(&actor))
    }
    /// Release every held incarnation of one raw native object (used only on
    /// explicit own kill/transfer/sale facts; limbo and ambiguity retain holds).
    pub fn release_native(&mut self, hand: HandId, native: i64) -> usize {
        let Some(set) = self.hands.get_mut(&hand) else { return 0; };
        let before = set.len();
        set.retain(|actor| actor.native != native);
        before.saturating_sub(set.len())
    }
    /// Atomic selection toggle: all selected actors are released iff all were
    /// held; otherwise all are reserved. Invalid input changes nothing.
    pub fn toggle(&mut self, hand: HandId, actors: &[ActorId]) -> Option<bool> {
        if hand.0 == 0 || actors.is_empty() || actors.iter().any(|a| a.native == 0 || a.incarnation == 0)
            || actors.iter().collect::<BTreeSet<_>>().len() != actors.len()
        { return None; }
        let holds = self.hands.entry(hand).or_default();
        let reserve = !actors.iter().all(|actor| holds.contains(actor));
        for actor in actors {
            if reserve { holds.insert(*actor); } else { holds.remove(actor); }
        }
        Some(reserve)
    }
    pub fn for_hand(&self, hand: HandId) -> BTreeSet<ActorId> {
        self.hands.get(&hand).cloned().unwrap_or_default()
    }
    /// Remove entries for actors that are no longer live (e.g. retired
    /// incarnations). Returns the number of removed holds.
    pub fn retain_live(&mut self, hand: HandId, live: &BTreeSet<ActorId>) -> usize {
        let Some(set) = self.hands.get_mut(&hand) else { return 0; };
        let before = set.len();
        set.retain(|actor| live.contains(actor));
        before.saturating_sub(set.len())
    }
    pub fn clear_match(&mut self) { self.hands.clear(); }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevokeReason {
    ManualHold,
    OwnershipChanged,
    OwnerUnknown,
    HostRevoked,
    HostRevokeUnknown,
    GroupExcluded,
    GroupUnknown,
    DomainNotDelegated,
    NotObserved,
    InvalidHand,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthorityDenial {
    UnknownActor,
    StaleEpoch,
    ManualHold,
    OwnershipChanged,
    OwnerUnknown,
    HostRevoked,
    HostRevokeUnknown,
    GroupExcluded,
    GroupUnknown,
    DomainNotDelegated,
    NotObserved,
    InvalidHand,
}
impl From<RevokeReason> for AuthorityDenial {
    fn from(reason: RevokeReason) -> Self {
        match reason {
            RevokeReason::ManualHold => Self::ManualHold,
            RevokeReason::OwnershipChanged => Self::OwnershipChanged,
            RevokeReason::OwnerUnknown => Self::OwnerUnknown,
            RevokeReason::HostRevoked => Self::HostRevoked,
            RevokeReason::HostRevokeUnknown => Self::HostRevokeUnknown,
            RevokeReason::GroupExcluded => Self::GroupExcluded,
            RevokeReason::GroupUnknown => Self::GroupUnknown,
            RevokeReason::DomainNotDelegated => Self::DomainNotDelegated,
            RevokeReason::NotObserved => Self::NotObserved,
            RevokeReason::InvalidHand => Self::InvalidHand,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActorGrant {
    pub actor: ActorId,
    pub hand: HandId,
    pub epoch: u64,
    pub domains: BTreeSet<Domain>,
    pub owner: Fact<HandId>,
    pub grouped: Option<bool>,
    pub revoked: Fact<bool>,
    pub manual_hold: bool,
    pub denial: Option<RevokeReason>,
    pub observed_at: Tick,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthorityDelta {
    Unchanged { actor: ActorId, epoch: u64 },
    Authorized { actor: ActorId, epoch: u64, domains: BTreeSet<Domain> },
    Changed { actor: ActorId, epoch: u64, domains: BTreeSet<Domain> },
    Revoked { actor: ActorId, epoch: u64, reason: RevokeReason },
}

/// Guest authority ledger. One owning hand, exact actor incarnations, and an
/// independent monotonic epoch per actor. Changes to one actor never bump or
/// invalidate another actor's epoch.
#[derive(Clone, Debug)]
pub struct ActorAuthorityBook {
    hand: HandId,
    base_epoch: u64,
    next_epoch: u64,
    actors: BTreeMap<ActorId, ActorGrant>,
}
impl ActorAuthorityBook {
    pub fn new(hand: HandId, base_epoch: u64) -> Self {
        let initial = base_epoch.max(1);
        Self { hand, base_epoch: initial, next_epoch: initial, actors: BTreeMap::new() }
    }
    pub fn hand(&self) -> HandId { self.hand }
    pub fn base_epoch(&self) -> u64 { self.base_epoch }
    /// Snapshot of current per-actor epochs for Coordinator synchronization.
    pub fn epoch_snapshot(&self) -> BTreeMap<ActorId, u64> {
        self.actors.iter().map(|(actor, grant)| (*actor, grant.epoch)).collect()
    }
    pub fn actor(&self, actor: ActorId) -> Option<&ActorGrant> { self.actors.get(&actor) }
    pub fn current_epoch(&self, actor: ActorId) -> Option<u64> {
        self.actors.get(&actor).map(|g| g.epoch)
    }
    pub fn domains(&self, actor: ActorId) -> BTreeSet<Domain> {
        self.actors.get(&actor).map_or_else(BTreeSet::new, |g| g.domains.clone())
    }
    pub fn denied_reason(&self, actor: ActorId) -> Option<RevokeReason> {
        self.actors.get(&actor).and_then(|g| g.denial)
    }
    pub fn owner(&self, actor: ActorId) -> Option<Fact<HandId>> {
        self.actors.get(&actor).map(|g| g.owner.clone())
    }
    pub fn grouped(&self, actor: ActorId) -> Option<bool> {
        self.actors.get(&actor).and_then(|g| g.grouped)
    }
    pub fn revoked(&self, actor: ActorId) -> Option<Fact<bool>> {
        self.actors.get(&actor).map(|g| g.revoked.clone())
    }
    pub fn owned_by_hand(&self, actor: ActorId) -> bool {
        self.actors.get(&actor).is_some_and(|g|
            matches!(&g.owner, Fact::Known(hand) if *hand == self.hand)
            && matches!(g.revoked, Fact::Known(false)) && g.denial.is_none())
    }
    pub fn is_manual_hold(&self, actor: ActorId) -> bool {
        self.actors.get(&actor).is_some_and(|g| g.manual_hold)
    }
    fn allocate_epoch(&mut self, previous: Option<u64>) -> u64 {
        let next = self.next_epoch.saturating_add(1)
            .max(previous.map_or(0, |e| e.saturating_add(1)));
        self.next_epoch = next.max(1);
        self.next_epoch
    }
    fn desired(&self, delegation: &Delegation, facts: &ActorFacts, holds: &ManualHolds)
        -> (BTreeSet<Domain>, Option<RevokeReason>)
    {
        let mut domains = BTreeSet::new();
        let owner_ok = matches!(&facts.owner, Fact::Known(hand) if *hand == self.hand)
            && self.hand.0 != 0;
        if !owner_ok {
            let reason = if self.hand.0 == 0 {
                RevokeReason::InvalidHand
            } else if facts.owner.known().is_some() {
                RevokeReason::OwnershipChanged
            } else {
                RevokeReason::OwnerUnknown
            };
            return (domains, Some(reason));
        }
        if holds.contains(self.hand, facts.actor) {
            return (domains, Some(RevokeReason::ManualHold));
        }
        if !matches!(facts.revoked, Fact::Known(false)) {
            let reason = if facts.revoked.known().is_some() {
                RevokeReason::HostRevoked
            } else {
                RevokeReason::HostRevokeUnknown
            };
            return (domains, Some(reason));
        }
        for domain in [Domain::Production, Domain::Forces, Domain::Abilities] {
            if delegation.domain_enabled(domain)
                && delegation.allows_entity(domain, facts.grouped)
            {
                domains.insert(domain);
            }
        }
        if domains.is_empty() {
            let reason = if facts.grouped.is_none() {
                RevokeReason::GroupUnknown
            } else if !facts.grouped.is_some_and(|grouped|
                (delegation.group_scope == super::GroupScope::Inside) == grouped)
            {
                RevokeReason::GroupExcluded
            } else {
                RevokeReason::DomainNotDelegated
            };
            return (domains, Some(reason));
        }
        (domains, None)
    }
    /// Observe current host facts for one actor and update only that actor.
    pub fn observe_actor(&mut self, now: Tick, delegation: &Delegation,
        facts: ActorFacts, holds: &ManualHolds) -> AuthorityDelta
    {
        let (domains, denial) = self.desired(delegation, &facts, holds);
        let manual_hold = holds.contains(self.hand, facts.actor);
        let actor = facts.actor;
        let Some(prev) = self.actors.get(&actor).cloned() else {
            let epoch = self.base_epoch;
            self.actors.insert(actor, ActorGrant { actor, hand: self.hand, epoch,
                domains: domains.clone(), owner: facts.owner, grouped: facts.grouped,
                revoked: facts.revoked, manual_hold, denial, observed_at: now });
            return match denial {
                None => AuthorityDelta::Authorized { actor, epoch, domains },
                Some(reason) => AuthorityDelta::Revoked { actor, epoch, reason },
            };
        };
        let epoch = if domains != prev.domains {
            self.allocate_epoch(Some(prev.epoch))
        } else {
            prev.epoch
        };
        let changed = domains != prev.domains || denial != prev.denial
            || facts.owner != prev.owner || facts.grouped != prev.grouped
            || facts.revoked != prev.revoked || manual_hold != prev.manual_hold;
        self.actors.insert(actor, ActorGrant { actor, hand: self.hand, epoch,
            domains: domains.clone(), owner: facts.owner, grouped: facts.grouped,
            revoked: facts.revoked, manual_hold, denial, observed_at: now });
        if !changed {
            return AuthorityDelta::Unchanged { actor, epoch };
        }
        match denial {
            None if prev.domains.is_empty() => AuthorityDelta::Authorized {
                actor, epoch, domains },
            None => AuthorityDelta::Changed { actor, epoch, domains },
            Some(reason) => AuthorityDelta::Revoked { actor, epoch, reason },
        }
    }
    /// Observe a census/frame of actors. If `complete`, previously observed
    /// actors not present in this frame are revoked as NotObserved (retired
    /// incarnation/ownership loss); if incomplete, absent actors are retained
    /// but never granted new domains by this call. The caller must still gate
    /// submissions with `admit` and fresh complete facts.
    pub fn observe_frame(&mut self, now: Tick, delegation: &Delegation,
        facts: impl IntoIterator<Item = ActorFacts>, holds: &ManualHolds, complete: bool)
        -> Vec<AuthorityDelta>
    {
        let mut seen = BTreeSet::new();
        let mut deltas = Vec::new();
        for fact in facts {
            seen.insert(fact.actor);
            deltas.push(self.observe_actor(now, delegation, fact, holds));
        }
        if complete {
            let missing: Vec<_> = self.actors.iter()
                .filter(|(actor, _)| !seen.contains(actor))
                .map(|(actor, _)| *actor).collect();
            for actor in missing {
                let prev = self.actors[&actor].clone();
                if prev.denial == Some(RevokeReason::NotObserved) { continue; }
                let epoch = if prev.domains.is_empty() {
                    prev.epoch
                } else {
                    self.allocate_epoch(Some(prev.epoch))
                };
                let grant = ActorGrant { domains: BTreeSet::new(), epoch,
                    manual_hold: false, denial: Some(RevokeReason::NotObserved),
                    observed_at: now, ..prev };
                self.actors.insert(actor, grant);
                deltas.push(AuthorityDelta::Revoked { actor, epoch,
                    reason: RevokeReason::NotObserved });
            }
        }
        deltas
    }
    /// Guest submission/consumption gate: exact actor, domain, and current
    /// per-actor epoch are all required. Any revoked/held/wrong-owner/group/
    /// unknown fact is denied; a delayed old epoch proposal is StaleEpoch.
    pub fn admit(&self, actor: ActorId, domain: Domain, epoch: u64) -> Result<(), AuthorityDenial> {
        let Some(grant) = self.actors.get(&actor) else {
            return Err(AuthorityDenial::UnknownActor);
        };
        if let Some(reason) = grant.denial {
            return Err(reason.into());
        }
        if grant.epoch != epoch {
            return Err(AuthorityDenial::StaleEpoch);
        }
        if !matches!(&grant.owner, Fact::Known(hand) if *hand == self.hand)
            || !matches!(grant.revoked, Fact::Known(false))
            || grant.manual_hold
        {
            return Err(AuthorityDenial::StaleEpoch);
        }
        if !grant.domains.contains(&domain) {
            return Err(AuthorityDenial::DomainNotDelegated);
        }
        Ok(())
    }
    pub fn permits(&self, actor: ActorId, domain: Domain, epoch: u64) -> bool {
        self.admit(actor, domain, epoch).is_ok()
    }
    /// Compatibility snapshot for existing Runtime/Coordinator call sites:
    /// allowed set reflects current actor/domain authorization immediately;
    /// global base epoch stays stable. Per-actor epochs are enforced through
    /// [`Self::admit`]/[`Self::actor_authority`] by the wired Guest gate.
    pub fn legacy_authority(&self) -> Authority {
        let mut allowed = BTreeSet::new();
        for grant in self.actors.values() {
            if grant.denial.is_some() { continue; }
            for &domain in &grant.domains {
                allowed.insert((grant.actor, domain));
            }
        }
        Authority { epoch: self.base_epoch, allowed }
    }
    /// Exact scoped Authority for one actor, carrying its current actor epoch.
    pub fn actor_authority(&self, actor: ActorId) -> Option<Authority> {
        let grant = self.actors.get(&actor)?;
        if grant.denial.is_some() { return None; }
        Some(Authority { epoch: grant.epoch,
            allowed: grant.domains.iter().map(|&domain| (actor, domain)).collect() })
    }
}

#[cfg(test)]
mod authority_tests {
    use super::*;
    use crate::core::{AssignError, CommandScope, CommandSink, Coordinator, Gateway, GroupScope,
        NativeDispatchReceipt, NativeDispatchState, NativeTicket, Proposal, Submit,
        TaskId, TaskSpec, TaskState};

    fn hand(n: i64) -> HandId { HandId(n) }
    fn actor(n: i64, incarnation: u64) -> ActorId {
        ActorId { session: 1, native: n, incarnation }
    }
    fn outside() -> Delegation {
        Delegation { production: true, forces: true, abilities: false,
            super_weapons: false, group_scope: GroupScope::Outside }
    }
    struct TicketSink(NativeTicket);
    impl CommandSink<i32> for TicketSink {
        fn execution_protocol(&self) -> crate::core::ExecutionProtocol {
            crate::core::ExecutionProtocol::Ticketed
        }
        fn submit(&mut self, _: ActorId, _: &i32) -> bool { panic!("ticket required") }
        fn submit_with_ticket(&mut self, _: ActorId, _: &i32)
            -> (bool, Option<NativeTicket>) { (true, Some(self.0)) }
    }

    #[test]
    fn manual_hold_blocks_release_reauthors_new_epoch_and_never_leaks_to_new_incarnation() {
        let h = hand(7);
        let old = actor(10, 1);
        let new = actor(10, 2);
        let mut holds = ManualHolds::default();
        let mut book = ActorAuthorityBook::new(h, 1);
        let d = outside();
        let delta = book.observe_actor(1, &d, ActorFacts::owned(old, h), &holds);
        let e1 = match delta { AuthorityDelta::Authorized { epoch, .. } => epoch, _ => panic!() };
        assert!(book.admit(old, Domain::Production, e1).is_ok());
        assert!(book.admit(old, Domain::Forces, e1).is_ok());
        assert_eq!(book.admit(old, Domain::Abilities, e1), Err(AuthorityDenial::DomainNotDelegated));
        // Invalid/zero manual selection never mutates holds.
        assert!(holds.reserve(HandId(0), old) == false);
        assert!(holds.reserve(h, actor(10, 0)) == false);
        assert!(holds.toggle(h, &[old, old]).is_none());
        assert!(holds.reserve(h, old));
        assert!(holds.contains(h, old));
        let delta = book.observe_actor(2, &d, ActorFacts::owned(old, h), &holds);
        let (revoked_epoch, reason) = match delta {
            AuthorityDelta::Revoked { epoch, reason, .. } => (epoch, reason),
            _ => panic!(),
        };
        assert_eq!(reason, RevokeReason::ManualHold);
        assert!(revoked_epoch > e1);
        assert_eq!(book.admit(old, Domain::Production, e1), Err(AuthorityDenial::ManualHold));
        assert_eq!(book.admit(old, Domain::Production, revoked_epoch), Err(AuthorityDenial::ManualHold));
        assert!(!book.legacy_authority().permits(old, Domain::Production));
        // Release yields another strictly newer epoch; old grant epochs stay stale.
        assert!(holds.release(h, old));
        let delta = book.observe_actor(3, &d, ActorFacts::owned(old, h), &holds);
        let e2 = match delta { AuthorityDelta::Authorized { epoch, .. } => epoch, _ => panic!() };
        assert!(e2 > revoked_epoch);
        assert_eq!(book.admit(old, Domain::Production, e1), Err(AuthorityDenial::StaleEpoch));
        assert_eq!(book.admit(old, Domain::Production, revoked_epoch), Err(AuthorityDenial::StaleEpoch));
        assert!(book.admit(old, Domain::Production, e2).is_ok());
        // A manual hold on the old incarnation does not hold the replacement.
        assert!(holds.reserve(h, old));
        assert!(!holds.contains(h, new));
        // AuthorityBook records hold state from observations; re-observe the
        // held old incarnation so the hold is in its current grant snapshot.
        assert!(matches!(book.observe_actor(4, &d, ActorFacts::owned(old, h), &holds),
            AuthorityDelta::Revoked { actor, reason: RevokeReason::ManualHold, .. } if actor == old));
        let delta = book.observe_actor(4, &d, ActorFacts::owned(new, h), &holds);
        assert!(matches!(delta, AuthorityDelta::Authorized { actor, .. } if actor == new));
        assert!(book.admit(new, Domain::Forces, book.current_epoch(new).unwrap()).is_ok());
        assert_eq!(book.admit(old, Domain::Production, e2), Err(AuthorityDenial::ManualHold));
        // Complete census retires the absent old incarnation without affecting new.
        let deltas = book.observe_frame(5, &d, [ActorFacts::owned(new, h)], &holds, true);
        assert!(deltas.iter().any(|d| matches!(d, AuthorityDelta::Revoked { actor, reason: RevokeReason::NotObserved, .. } if *actor == old)));
        assert_eq!(book.admit(old, Domain::Production, e2), Err(AuthorityDenial::NotObserved));
        assert!(book.admit(new, Domain::Forces, book.current_epoch(new).unwrap()).is_ok());
        assert_eq!(holds.retain_live(h, &BTreeSet::from([new])), 1);
        assert!(!holds.contains(h, old));
        // Atomic toggle reserves all if not all held, releases all iff all held.
        assert_eq!(holds.toggle(h, &[old, new]), Some(true));
        assert!(holds.contains(h, old) && holds.contains(h, new));
        assert_eq!(holds.toggle(h, &[old, new]), Some(false));
        assert!(!holds.contains(h, old) && !holds.contains(h, new));
        assert!(holds.toggle(h, &[old, actor(10, 0)]).is_none());
        assert!(!holds.contains(h, old));
    }

    #[test]
    fn ownership_group_and_revocation_facts_fail_closed_and_reauthorize_only_that_actor() {
        let h = hand(7);
        let other_hand = hand(8);
        let a = actor(20, 1);
        let b = actor(21, 1);
        let d = outside();
        let mut holds = ManualHolds::default();
        let mut book = ActorAuthorityBook::new(h, 1);
        assert!(book.current_epoch(a).is_none());
        let delta = book.observe_actor(1, &d, ActorFacts::owned(a, h), &holds);
        let ea1 = match delta { AuthorityDelta::Authorized { epoch, .. } => epoch, _ => panic!() };
        book.observe_actor(1, &d, ActorFacts::owned(b, h), &holds);
        let eb = book.current_epoch(b).unwrap();
        // Ownership transfer, unknown owner, wrong/unknown group and host
        // revocation all deny without fabricating authorization.
        for (facts, expected) in [
            (ActorFacts::new(a, Fact::Known(other_hand), Some(false), Fact::Known(false)),
                RevokeReason::OwnershipChanged),
            (ActorFacts::new(a, Fact::Unknown, Some(false), Fact::Known(false)),
                RevokeReason::OwnerUnknown),
            (ActorFacts::new(a, Fact::Known(h), Some(true), Fact::Known(false)),
                RevokeReason::GroupExcluded),
            (ActorFacts::new(a, Fact::Known(h), None, Fact::Known(false)),
                RevokeReason::GroupUnknown),
            (ActorFacts::new(a, Fact::Known(h), Some(false), Fact::Known(true)),
                RevokeReason::HostRevoked),
            (ActorFacts::new(a, Fact::Known(h), Some(false), Fact::Unknown),
                RevokeReason::HostRevokeUnknown),
        ] {
            let delta = book.observe_actor(2, &d, facts, &holds);
            assert!(matches!(delta, AuthorityDelta::Revoked { actor, reason, .. }
                if actor == a && reason == expected), "expected {expected:?}");
            assert!(book.admit(a, Domain::Production, book.current_epoch(a).unwrap())
                .is_err());
            assert_eq!(book.current_epoch(b), Some(eb), "unrelated actor epoch unchanged");
            assert!(book.admit(b, Domain::Production, eb).is_ok());
        }
        // Re-authorize only a: new epoch, old epoch stays stale; b unchanged.
        let a_old_epoch = ea1;
        let delta = book.observe_actor(3, &d, ActorFacts::owned(a, h), &holds);
        let a_new_epoch = match delta { AuthorityDelta::Authorized { epoch, .. } => epoch, _ => panic!() };
        assert!(a_new_epoch > a_old_epoch);
        assert_eq!(book.admit(a, Domain::Production, a_old_epoch), Err(AuthorityDenial::StaleEpoch));
        assert!(book.admit(a, Domain::Production, a_new_epoch).is_ok());
        assert_eq!(book.current_epoch(b), Some(eb));
        // Group-scope switch (Inside + grouped=true) changes only a's domains/epoch;
        // changing grouped without delegation change revokes, late old proposals fail.
        let inside = Delegation { group_scope: GroupScope::Inside, ..outside() };
        let grouped = ActorFacts::new(a, Fact::Known(h), Some(true), Fact::Known(false));
        let delta = book.observe_actor(4, &inside, grouped.clone(), &holds);
        let a_group_epoch = match delta {
            AuthorityDelta::Authorized { epoch, .. }
            | AuthorityDelta::Changed { epoch, .. }
            | AuthorityDelta::Unchanged { epoch, .. } => epoch,
            _ => panic!(),
        };
        assert_eq!(book.current_epoch(b), Some(eb));
        let delta = book.observe_actor(5, &inside,
            ActorFacts::new(a, Fact::Known(h), Some(false), Fact::Known(false)), &holds);
        assert!(matches!(delta, AuthorityDelta::Revoked { reason: RevokeReason::GroupExcluded, .. }));
        assert_eq!(book.admit(a, Domain::Production, a_group_epoch), Err(AuthorityDenial::GroupExcluded));
        // Changing only Production/Forces while keeping one domain bumps epoch too.
        let forces_only = Delegation { production: false, ..outside() };
        let delta = book.observe_actor(6, &forces_only,
            ActorFacts::new(a, Fact::Known(h), Some(false), Fact::Known(false)), &holds);
        let a_forces_epoch = match delta { AuthorityDelta::Authorized { epoch, .. } => epoch, _ => panic!() };
        assert_eq!(book.domains(a), BTreeSet::from([Domain::Forces]));
        assert_eq!(book.admit(a, Domain::Forces, a_group_epoch), Err(AuthorityDenial::StaleEpoch));
        assert!(book.admit(a, Domain::Forces, a_forces_epoch).is_ok());
        assert_eq!(book.admit(a, Domain::Production, a_forces_epoch), Err(AuthorityDenial::DomainNotDelegated));
        assert_eq!(book.current_epoch(b), Some(eb));
    }

    #[test]
    fn revoked_authority_stops_new_actions_but_historical_pending_settles_and_reauth_is_new_only() {
        let h = hand(7);
        let a = actor(30, 1);
        let d = outside();
        let mut holds = ManualHolds::default();
        let mut book = ActorAuthorityBook::new(h, 1);
        let delta = book.observe_actor(1, &d, ActorFacts::owned(a, h), &holds);
        let old_epoch = match delta { AuthorityDelta::Authorized { epoch, .. } => epoch, _ => panic!() };
        let old_auth = book.legacy_authority();
        assert!(old_auth.permits(a, Domain::Production));
        let mut l2: Coordinator<i32> = Coordinator::default();
        let task = l2.assign(TaskSpec { actor: a, domain: Domain::Production, goal: 77,
            claims: vec![], deadline: 100, no_progress_limit: 50 }, &old_auth, 1).unwrap();
        let ticket = NativeTicket { owner: 7, key: 1_u64 << 32 };
        let scope = CommandScope::Building;
        let mut gate = Gateway::new(1);
        assert_eq!(gate.submit_guarded(scope, &l2, &old_auth, 1,
            Proposal { actor: a, task, revision: 1, domain: Domain::Production, action: 77 },
            &mut TicketSink(ticket)), Submit::Submitted);
        assert!(gate.pending(scope));
        // Revocation (manual takeover): new authority excludes a; active L2 task
        // is cancelled, but the exact old Gateway obligation remains intact.
        assert!(holds.reserve(h, a));
        let delta = book.observe_actor(2, &d, ActorFacts::owned(a, h), &holds);
        assert!(matches!(delta, AuthorityDelta::Revoked { reason: RevokeReason::ManualHold, .. }));
        let current = book.legacy_authority();
        assert!(!current.permits(a, Domain::Production));
        l2.reconcile_actor_authority(&book, 3);
        assert_eq!(l2.task(task).unwrap().state, TaskState::Cancelled);
        assert!(!l2.permits_actor(task, a, Domain::Production, &book, 3));
        let new_task = l2.assign(TaskSpec { actor: a, domain: Domain::Production, goal: 78,
            claims: vec![], deadline: 100, no_progress_limit: 50 }, &current, 3);
        assert!(new_task.is_err(), "no new action under revoked authority");
        assert!(gate.pending(scope), "historical pending not erased by revocation");
        // Late exact dispatch receipt and effect settle the old obligation even
        // while current authority is revoked (independent historical path).
        let receipt = NativeDispatchReceipt { ticket, tick: 2,
            state: NativeDispatchState::ReceiverResults, requested: 1, applied: 1,
            refused: 0, product_entity: None };
        assert!(gate.dispatch_receipt(receipt).is_some());
        assert!(gate.effect_checked(scope, task, 1, a, &77, 4));
        assert!(!gate.pending(scope));
        // Re-authorization produces a new actor epoch; old grant is stale and
        // only a newly admitted proposal can create new facts.
        assert!(holds.release(h, a));
        let delta = book.observe_actor(5, &d, ActorFacts::owned(a, h), &holds);
        let new_epoch = match delta { AuthorityDelta::Authorized { epoch, .. } => epoch, _ => panic!() };
        assert!(new_epoch > old_epoch);
        assert_eq!(book.admit(a, Domain::Production, old_epoch), Err(AuthorityDenial::StaleEpoch));
        assert!(book.admit(a, Domain::Production, new_epoch).is_ok());
        let scoped = book.actor_authority(a).unwrap();
        assert_eq!(scoped.epoch, new_epoch);
        let next_task = l2.assign(TaskSpec { actor: a, domain: Domain::Production, goal: 79,
            claims: vec![], deadline: 100, no_progress_limit: 50 }, &scoped, 5).unwrap();
        assert_ne!(next_task, task);
        assert!(l2.task(task).unwrap().state == TaskState::Cancelled);
    }

    #[test]
    fn per_actor_revocation_preserves_unrelated_tasks_and_reauthorization_is_new_only() {
        let h = hand(7);
        let a = actor(40, 1);
        let b = actor(41, 1);
        let d = outside();
        let mut holds = ManualHolds::default();
        let mut book = ActorAuthorityBook::new(h, 1);
        book.observe_frame(1, &d,
            [ActorFacts::owned(a, h), ActorFacts::owned(b, h)], &holds, true);
        let ea = book.current_epoch(a).unwrap();
        let eb = book.current_epoch(b).unwrap();
        let auth_a = book.actor_authority(a).unwrap();
        let auth_b = book.actor_authority(b).unwrap();
        let mut l2: Coordinator<i32> = Coordinator::default();
        let task_a = l2.assign(TaskSpec { actor: a, domain: Domain::Production, goal: 1,
            claims: vec![], deadline: 100, no_progress_limit: 50 }, &auth_a, 1).unwrap();
        let task_b = l2.assign(TaskSpec { actor: b, domain: Domain::Production, goal: 2,
            claims: vec![], deadline: 100, no_progress_limit: 50 }, &auth_b, 1).unwrap();
        assert!(l2.permits_actor(task_a, a, Domain::Production, &book, 2));
        assert!(l2.permits_actor(task_b, b, Domain::Production, &book, 2));
        // Revoke only a via manual hold; b's task and epoch stay untouched.
        assert!(holds.reserve(h, a));
        let delta = book.observe_actor(2, &d, ActorFacts::owned(a, h), &holds);
        assert!(matches!(delta, AuthorityDelta::Revoked { reason: RevokeReason::ManualHold, .. }));
        l2.reconcile_actor_authority(&book, 2);
        assert_eq!(l2.task(task_a).unwrap().state, TaskState::Cancelled);
        assert!(l2.task(task_b).unwrap().state.active());
        assert_eq!(book.current_epoch(b), Some(eb));
        assert!(!l2.permits_actor(task_a, a, Domain::Production, &book, 2));
        assert!(l2.permits_actor(task_b, b, Domain::Production, &book, 2));
        // Re-authorize a: new epoch; old task stays cancelled (never revived);
        // unrelated b remains on its original epoch/task; new task a uses new epoch.
        assert!(holds.release(h, a));
        let delta = book.observe_actor(3, &d, ActorFacts::owned(a, h), &holds);
        let new_a = match delta { AuthorityDelta::Authorized { epoch, .. } => epoch, _ => panic!() };
        assert!(new_a > ea);
        l2.reconcile_actor_authority(&book, 4);
        assert_eq!(l2.task(task_a).unwrap().state, TaskState::Cancelled);
        assert!(l2.task(task_b).unwrap().state.active());
        assert_eq!(book.current_epoch(b), Some(eb));
        assert_eq!(book.admit(a, Domain::Production, ea), Err(AuthorityDenial::StaleEpoch));
        assert!(book.permits(a, Domain::Production, new_a));
        let scoped_a = book.actor_authority(a).unwrap();
        let new_task_a = l2.assign(TaskSpec { actor: a, domain: Domain::Production, goal: 3,
            claims: vec![], deadline: 100, no_progress_limit: 50 }, &scoped_a, 4).unwrap();
        assert_ne!(new_task_a, task_a);
        l2.reconcile_actor_authority(&book, 5);
        assert!(l2.task(new_task_a).unwrap().state.active());
        assert!(l2.task(task_b).unwrap().state.active());
        assert_eq!(l2.task(task_a).unwrap().state, TaskState::Cancelled);
        assert!(l2.permits_actor(new_task_a, a, Domain::Production, &book, 5));
        assert!(l2.permits_actor(task_b, b, Domain::Production, &book, 5));
        assert!(!l2.permits_actor(task_a, a, Domain::Production, &book, 5));
    }

    #[test]
    fn coordinator_actor_epoch_map_lets_legacy_submodules_submit_with_scoped_epochs() {
        let h = hand(9);
        let a = actor(50, 1);
        let b = actor(51, 1);
        let d = outside();
        let mut holds = ManualHolds::default();
        let mut book = ActorAuthorityBook::new(h, 1);
        book.observe_frame(1, &d, [ActorFacts::owned(a, h), ActorFacts::owned(b, h)], &holds, true);
        let mut l2: Coordinator<i32> = Coordinator::default();
        l2.sync_actor_epochs(&book);
        let global = book.legacy_authority();
        assert_eq!(global.epoch, 1);
        let task_a = l2.assign(TaskSpec { actor: a, domain: Domain::Production, goal: 1,
            claims: vec![], deadline: 100, no_progress_limit: 50 }, &global, 1).unwrap();
        let task_b = l2.assign(TaskSpec { actor: b, domain: Domain::Production, goal: 2,
            claims: vec![], deadline: 100, no_progress_limit: 50 }, &global, 1).unwrap();
        assert_eq!(l2.task(task_a).unwrap().grant_epoch, 1);
        assert_eq!(l2.task(task_b).unwrap().grant_epoch, 1);
        // AUTH-04 revocation/re-authorization only changes a's effective epoch;
        // existing submodule call sites can keep passing the legacy global
        // Authority because Coordinator resolves the actor's own epoch.
        assert!(holds.reserve(h, a));
        book.observe_actor(2, &d, ActorFacts::owned(a, h), &holds);
        l2.sync_actor_epochs(&book);
        let revoked = book.legacy_authority();
        assert!(!revoked.permits(a, Domain::Production));
        l2.reconcile_authority(&revoked, 2);
        assert_eq!(l2.task(task_a).unwrap().state, TaskState::Cancelled);
        assert!(l2.task(task_b).unwrap().state.active());
        assert!(holds.release(h, a));
        book.observe_actor(3, &d, ActorFacts::owned(a, h), &holds);
        let new_epoch = book.current_epoch(a).unwrap();
        assert!(new_epoch > 1);
        l2.sync_actor_epochs(&book);
        let current = book.legacy_authority();
        // Global legacy epoch remains 1 while a's task binds to new_epoch.
        let new_a = l2.assign(TaskSpec { actor: a, domain: Domain::Production, goal: 3,
            claims: vec![], deadline: 100, no_progress_limit: 50 }, &current, 4).unwrap();
        assert_eq!(l2.task(new_a).unwrap().grant_epoch, new_epoch);
        assert_eq!(l2.task(task_b).unwrap().grant_epoch, 1);
        assert!(l2.permits(new_a, a, Domain::Production, &current, 5));
        assert!(l2.permits(task_b, b, Domain::Production, &current, 5));
        assert!(!l2.permits(task_a, a, Domain::Production, &current, 5));
        // Existing l2.reconcile_authority with legacy global auth keeps b and
        // new_a active (per-actor epochs) and cancels only stale-authority tasks.
        l2.reconcile_authority(&current, 5);
        assert!(l2.task(new_a).unwrap().state.active());
        assert!(l2.task(task_b).unwrap().state.active());
        // A task assigned before re-authorization (old a epoch) can never pass
        // permits/resume even if some caller retained it paused.
        let mut old_claim = l2.task(task_a).cloned().unwrap();
        old_claim.state = TaskState::Paused;
        assert_eq!(l2.resume(task_a, 100, &BTreeSet::new(), &current, 5),
            Err(AssignError::NotPaused), "cancelled task stays terminal");
        assert_ne!(old_claim.grant_epoch, new_epoch);
    }
    #[test]
    fn manual_hold_release_native_removes_every_held_incarnation_only_for_that_raw() {
        let hand = HandId(3);
        let a1 = ActorId { session: 1, native: 42, incarnation: 1 };
        let a2 = ActorId { session: 2, native: 42, incarnation: 2 };
        let other = ActorId { session: 1, native: 43, incarnation: 1 };
        let mut holds = ManualHolds::default();
        assert!(holds.reserve(hand, a1) && holds.reserve(hand, a2) && holds.reserve(hand, other));
        assert_eq!(holds.release_native(hand, 42), 2);
        assert!(!holds.contains(hand, a1) && !holds.contains(hand, a2));
        assert!(holds.contains(hand, other));
        assert_eq!(holds.release_native(hand, 42), 0);
    }
}
