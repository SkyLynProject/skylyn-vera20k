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
    gap:bool,
}

impl IdentityLedger {
    /// A skipped/invalid census supplies no disappearance evidence. Withhold
    /// the previous command identity until the next complete same-frame census.
    pub fn mark_gap(&mut self){self.gap=true;}
    pub fn has_gap(&self)->bool{self.gap}
    pub fn own(&self, handle: i64) -> Option<OwnIdentity> {
        if self.gap{return None;}
        self.own.get(&handle).copied()
    }
    /// Live observed actor incarnations, including own objects temporarily in
    /// native limbo. Manual holds are pruned only against this complete set.
    pub fn actors(&self) -> BTreeSet<ActorId> {
        if self.gap { return BTreeSet::new(); }
        self.own.values().map(|entry| entry.id).collect()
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
        self.own = next;
        self.sequence = sequence;
        self.stamp = Some(stamp.clone());
        self.gap=false;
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
}
