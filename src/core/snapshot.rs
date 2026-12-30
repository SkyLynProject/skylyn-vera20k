//! Evidence for one callback's reads and continuity of observed own entities.
use std::collections::{BTreeMap, BTreeSet};

use super::{ActorId, Fact, Tick};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Incomplete {
    Budget,
    PageLimit,
    Host,
    InvalidPage,
    ClockChanged,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Scan {
    pub handles: Vec<i64>,
    pub pages: u16,
    pub incomplete: Option<Incomplete>,
}

impl Scan {
    pub fn complete(self) -> Result<Vec<i64>, Incomplete> {
        match self.incomplete {
            Some(reason) => Err(reason),
            None => Ok(self.handles),
        }
    }
}

/// A zero cursor ends the scan. Empty pages can have a continuation.
/// Callers may use a valid prefix for positive observations only.
pub fn scan<const N: usize>(
    page_limit: u16,
    mut read: impl FnMut(i64, &mut [i64; N]) -> Result<(usize, i64), Incomplete>,
) -> Scan {
    let mut result = Scan {
        handles: Vec::new(),
        pages: 0,
        incomplete: Some(Incomplete::PageLimit),
    };
    let mut cursor = 0;
    let mut seen = BTreeSet::new();
    for _ in 0..page_limit {
        let mut page = [0; N];
        let (count, next) = match read(cursor, &mut page) {
            Ok(response) => response,
            Err(reason) => {
                result.incomplete = Some(reason);
                break;
            }
        };
        result.pages += 1;
        if count > N
            || (next != 0 && next <= cursor)
            || page[..count]
                .iter()
                .any(|&handle| handle == 0 || !seen.insert(handle))
        {
            result.handles.clear();
            result.incomplete = Some(Incomplete::InvalidPage);
            break;
        }
        result.handles.extend_from_slice(&page[..count]);
        if next == 0 {
            result.incomplete = None;
            break;
        }
        cursor = next;
    }
    result
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SnapshotStamp {
    pub tick: Tick,
    pub revision: u64,
    pub host_generation: Fact<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OwnIdentity {
    pub id: ActorId,
    pub ty: i64,
}

/// Continuity is scoped to one viewer session and the complete on-map census.
/// Removal forgets command authority. It carries no assertion of destruction.
#[derive(Clone, Default)]
pub struct IdentityLedger {
    own: BTreeMap<i64, OwnIdentity>,
    sequence: u64,
    stamp: Option<SnapshotStamp>,
    gap: bool,
    /// Handles whose old incarnation/authority must not be used until they are
    /// re-observed (partial pages) or a complete same-frame census replaces the
    /// ledger. Per-handle withholding lets a fresh partial page authorize only
    /// the actors it actually refreshed after a continuity gap.
    withheld: BTreeSet<i64>,
    /// Tick at which each current identity was observed. Host final admission
    /// requires freshness; stale/withheld actors cannot dispatch.
    seen_at: BTreeMap<i64, Tick>,
}

impl IdentityLedger {
    /// A skipped/invalid census supplies no disappearance evidence. Withhold
    /// every previous command identity until it is re-observed or a complete
    /// same-frame census arrives.
    pub fn mark_gap(&mut self) {
        self.gap = true;
        self.withheld.extend(self.own.keys().copied());
    }
    pub fn has_gap(&self) -> bool { self.gap }
    /// Consume one hard gap signal without restoring withheld identities. Host
    /// uses this to reset session/runtime exactly once per gap even when a
    /// subsequent survey is budget-deferred.
    pub fn consume_gap(&mut self) -> bool {
        let g = self.gap;
        self.gap = false;
        g
    }
    /// Withhold specific handles immediately (e.g. freshly observed dead).
    pub fn withhold_handles(&mut self, handles: impl IntoIterator<Item = i64>) {
        self.withheld.extend(handles);
    }
    /// Retire handles absent from a complete same-frame owned handle census.
    pub fn retire_absent(&mut self, current: &BTreeSet<i64>) {
        self.own.retain(|h, _| current.contains(h));
        self.seen_at.retain(|h, _| current.contains(h));
        self.withheld.retain(|h| current.contains(h));
    }
    /// True when some previously known handles are still withheld; callers must
    /// not prune manual holds against a partial set in that state.
    pub fn has_withheld(&self) -> bool { !self.withheld.is_empty() }
    pub fn own(&self, handle: i64) -> Option<OwnIdentity> {
        if self.gap || self.withheld.contains(&handle) { return None; }
        self.own.get(&handle).copied()
    }
    /// Last tick at which this handle was part of a fresh observation. Returns
    /// None for withheld/gap actors so final admission fails closed.
    pub fn seen_at(&self, handle: i64) -> Option<Tick> {
        if self.gap || self.withheld.contains(&handle) { return None; }
        self.seen_at.get(&handle).copied()
    }
    /// Live observed actor incarnations, including own objects temporarily in
    /// native limbo. Withheld actors are excluded so no stale incarnation is
    /// used; callers skip destructive hold pruning while `has_withheld()`.
    pub fn actors(&self) -> BTreeSet<ActorId> {
        if self.gap { return BTreeSet::new(); }
        self.own.iter().filter(|(handle, _)| !self.withheld.contains(handle))
            .map(|(_, entry)| entry.id).collect()
    }
    /// Current non-withheld own entries. Unrefreshed actors remain known for a
    /// later incremental page, but stale/withheld entries are never exposed as
    /// fresh authority.
    pub fn entries(&self) -> impl Iterator<Item = (i64, OwnIdentity)> + '_ {
        self.own.iter().filter(move |(handle, _)| !self.gap && !self.withheld.contains(handle))
            .map(|(&handle, &entry)| (handle, entry))
    }
    /// Observe one incremental page of same-frame own rows without removing
    /// previously known handles. Existing non-withheld same-type incarnations
    /// stay stable; new, withheld or type-changed handles allocate a new
    /// ActorId. Global completeness is never implied by this call.
    pub fn observe_incremental(
        &mut self,
        session: u64,
        start: Tick,
        end: Tick,
        own: impl IntoIterator<Item = (i64, i64)>,
    ) -> Result<SnapshotStamp, Incomplete> {
        if start != end || self.stamp.as_ref().is_some_and(|s| start <= s.tick) {
            return Err(Incomplete::ClockChanged);
        }
        // A session change or gap breaks continuity for every handle that was
        // not explicitly re-observed in this page.
        if self.gap || self.own.values().any(|entry| entry.id.session != session)
            || self.withheld.iter().any(|h| self.own.get(h).is_some_and(|e| e.id.session != session))
        {
            self.withheld.extend(self.own.iter().filter(|(_, entry)| entry.id.session != session).map(|(h, _)| *h));
        }
        let mut sequence = self.sequence;
        let mut seen = BTreeSet::new();
        let mut observed: Vec<(i64, OwnIdentity)> = Vec::new();
        for (handle, ty) in own {
            if handle == 0 || ty == 0 || !seen.insert(handle) {
                return Err(Incomplete::InvalidPage);
            }
            let continuous = !self.gap && !self.withheld.contains(&handle)
                && self.own.get(&handle).is_some_and(|prior|
                    prior.ty == ty && prior.id.session == session);
            let entry = if continuous {
                *self.own.get(&handle).ok_or(Incomplete::InvalidPage)?
            } else {
                sequence = sequence.checked_add(1).ok_or(Incomplete::InvalidPage)?;
                OwnIdentity { id: ActorId { session, native: handle, incarnation: sequence }, ty }
            };
            observed.push((handle, entry));
        }
        for (handle, entry) in observed {
            self.own.insert(handle, entry);
            self.withheld.remove(&handle);
            self.seen_at.insert(handle, start);
        }
        // A gap remains active until a complete cycle/census re-observes every
        // current handle; individual fresh pages are usable locally through
        // own()/entries() above without claiming global completeness.
        let revision = self.stamp.as_ref().map_or(1, |s| s.revision.saturating_add(1));
        let stamp = SnapshotStamp { tick: start, revision, host_generation: Fact::Unknown };
        self.sequence = sequence;
        self.stamp = Some(stamp.clone());
        self.gap = false;
        Ok(stamp)
    }
    /// Complete an incremental rotation after every current owned handle has
    /// been observed in `session`. Absent/retired handles are removed, withheld
    /// state is cleared and global completeness is restored. Returns false
    /// without mutating if any current handle was never observed.
    pub fn finish_incremental_cycle(&mut self, session: u64, current: &BTreeSet<i64>) -> bool {
        if !current.iter().all(|h| self.own.get(h).is_some_and(|e|
            e.id.session == session && !self.withheld.contains(h)))
        {
            return false;
        }
        self.own.retain(|handle, _| current.contains(handle));
        self.seen_at.retain(|handle, _| current.contains(handle));
        self.withheld.clear();
        self.gap = false;
        true
    }

    pub fn observe(
        self: &mut Self,
        session: u64,
        start: Tick,
        end: Tick,
        own: impl IntoIterator<Item = (i64, i64)>,
    ) -> Result<SnapshotStamp, Incomplete> {
        if start != end || self.stamp.as_ref().is_some_and(|s| start <= s.tick) {
            return Err(Incomplete::ClockChanged);
        }
        let mut next = BTreeMap::new();
        let mut sequence = self.sequence;
        for (handle, ty) in own {
            let id = if let Some(prior) = self
                .own(handle)
                .filter(|p| p.ty == ty && p.id.session == session)
            {
                prior.id
            } else {
                sequence = sequence.checked_add(1).ok_or(Incomplete::InvalidPage)?;
                ActorId {
                    session,
                    native: handle,
                    incarnation: sequence,
                }
            };
            if handle == 0 || ty == 0 || next.insert(handle, OwnIdentity { id, ty }).is_some() {
                return Err(Incomplete::InvalidPage);
            }
        }
        let revision = self
            .stamp
            .as_ref()
            .map_or(1, |s| s.revision.saturating_add(1));
        let stamp = SnapshotStamp {
            tick: start,
            revision,
            host_generation: Fact::Unknown,
        };
        self.seen_at = next.keys().map(|handle| (*handle, start)).collect();
        self.own = next;
        self.sequence = sequence;
        self.stamp = Some(stamp.clone());
        self.gap=false;
        self.withheld.clear();
        Ok(stamp)
    }
}

#[cfg(test)]
mod round21_snapshot_tests {
    use super::*;
    #[test]
    fn scan_rejects_partial_invalid_or_repeated_pages() {
        let mut calls = 0;
        let complete = scan::<2>(4, |cursor, out| {
            calls += 1;
            match cursor {
                0 => { out[0] = 10; out[1] = 11; Ok((2, 11)) }
                11 => { out[0] = 12; Ok((1, 0)) }
                _ => Err(Incomplete::Host),
            }
        });
        let pages = complete.pages;
        assert_eq!(complete.complete(), Ok(vec![10, 11, 12]));
        assert_eq!(pages, 2);
        let partial = scan::<2>(1, |_, out| { out[0] = 1; Ok((1, 1)) });
        assert_eq!(partial.complete(), Err(Incomplete::PageLimit));
        let duplicate = scan::<2>(2, |cursor, out| {
            if cursor == 0 { out[0] = 1; out[1] = 2; Ok((2, 2)) }
            else { out[0] = 2; Ok((1, 0)) }
        });
        assert_eq!(duplicate.complete(), Err(Incomplete::InvalidPage));
        assert_eq!(calls, 2, "scan calls the page reader once per consumed page");
    }
    #[test]
    fn identity_reallocates_after_gap_and_forgets_only_removed_handles() {
        let mut ledger = IdentityLedger::default();
        let first = ledger.observe(9, 1, 1, [(5, 100), (6, 100)]).unwrap();
        let id5 = ledger.own(5).unwrap().id;
        assert_eq!(first.revision, 1);
        assert_eq!(ledger.observe(9, 2, 3, [(5, 100)]), Err(Incomplete::ClockChanged));
        let second = ledger.observe(9, 2, 2, [(5, 100)]).unwrap();
        assert_eq!(second.revision, 2);
        assert_eq!(ledger.own(5).unwrap().id, id5, "same session/type stays continuous");
        assert!(ledger.own(6).is_none(), "removed handle loses command authority");
        ledger.mark_gap();
        assert!(ledger.own(5).is_none());
        ledger.observe(9, 3, 3, [(5, 100)]).unwrap();
        let refreshed = ledger.own(5).unwrap().id;
        assert_ne!(refreshed, id5, "gap withholds old command identity");
        assert_eq!(refreshed.native, 5);
        assert_eq!(refreshed.session, 9);
    }
    #[test]
    fn actors_keeps_limbo_observations_and_hides_identities_during_gap() {
        let mut ledger = IdentityLedger::default();
        ledger.observe(9, 1, 1, [(5, 100), (6, 100)]).unwrap();
        let ids = ledger.actors();
        assert_eq!(ids.len(), 2);
        // Host includes owned-alive limbo objects in owned_rows, so observing
        // the same handle/type preserves its ActorId across absence from roster.
        ledger.observe(9, 2, 2, [(5, 100), (6, 100)]).unwrap();
        assert_eq!(ledger.actors(), ids);
        ledger.mark_gap();
        assert!(ledger.actors().is_empty(), "gap withholds identities from hold pruning");
        ledger.observe(9, 3, 3, [(5, 100)]).unwrap();
        assert_eq!(ledger.actors().len(), 1);
    }
    #[test]
    fn incremental_pages_preserve_unrefreshed_incarnations_and_add_new_handles() {
        let mut ledger = IdentityLedger::default();
        ledger.observe(9, 1, 1, [(5, 100), (6, 100)]).unwrap();
        let id5 = ledger.own(5).unwrap().id;
        let id6 = ledger.own(6).unwrap().id;
        // Page 1 only observes handle 5: handle 6 must not be removed, and 5
        // keeps the exact same ActorId. Same-frame and monotone ticks hold.
        let page = ledger.observe_incremental(9, 2, 2, [(5, 100)]).unwrap();
        assert_eq!(page.revision, 2);
        assert_eq!(ledger.own(5).unwrap().id, id5);
        assert_eq!(ledger.own(6).unwrap().id, id6);
        assert_eq!(ledger.actors().len(), 2);
        // A second page adds a newly visible handle and updates handle 5's
        // type (a new incarnation); unrefreshed handle 6 stays intact.
        ledger.observe_incremental(9, 3, 3, [(5, 101), (7, 100)]).unwrap();
        assert_ne!(ledger.own(5).unwrap().id, id5);
        assert_eq!(ledger.own(5).unwrap().ty, 101);
        assert!(ledger.own(7).is_some());
        assert_eq!(ledger.own(6).unwrap().id, id6);
        // Invalid duplicate page and non-monotone tick fail closed without
        // mutating the previously accepted ledger.
        assert_eq!(ledger.observe_incremental(9, 4, 4, [(5, 101), (5, 101)]), Err(Incomplete::InvalidPage));
        assert_eq!(ledger.observe_incremental(9, 3, 3, [(5, 101)]), Err(Incomplete::ClockChanged));
        assert_eq!(ledger.own(7).unwrap().ty, 100);
        // A gap still withholds all identities from commands until observed.
        ledger.mark_gap();
        assert!(ledger.own(5).is_none());
        ledger.observe_incremental(9, 5, 5, [(7, 100)]).unwrap();
        assert!(ledger.own(7).is_some());
    }
    #[test]
    fn gap_partial_pages_require_new_incarnations_and_finish_cycle_reconciles() {
        let mut ledger = IdentityLedger::default();
        ledger.observe(9, 1, 1, [(5, 100), (6, 100)]).unwrap();
        let old5 = ledger.own(5).unwrap().id;
        ledger.mark_gap();
        assert!(ledger.own(5).is_none());
        assert!(ledger.has_withheld());
        // A partial page after gap authorizes only freshly observed actors,
        // with new incarnations; unobserved handle 6 stays withheld.
        ledger.observe_incremental(10, 2, 2, [(5, 100), (7, 100)]).unwrap();
        assert_ne!(ledger.own(5).unwrap().id, old5);
        assert!(ledger.own(6).is_none());
        assert_eq!(ledger.actors().len(), 2);
        assert!(ledger.has_withheld());
        assert_eq!(ledger.entries().count(), 2);
        // Completing a rotation containing only live handles clears withheld
        // and retires absent handle 6.
        assert!(ledger.finish_incremental_cycle(10, &[5, 7].into_iter().collect()));
        assert!(!ledger.has_withheld());
        assert!(ledger.own(6).is_none());
        assert_eq!(ledger.actors().len(), 2);
    }
}
