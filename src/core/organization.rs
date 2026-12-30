//! L2 organization awareness (OA): bounded, deterministic task event history.
//! The coordinator remains the sole owner of tasks and leases; this log is
//! append-only evidence for authorized queries and never grants control.
use super::coordination::{EndReason, Task, TaskState};
use super::{ActorId, Domain, TaskId, Tick};
use std::collections::VecDeque;

/// Bound keeps per-frame work and memory deterministic. Overflow is explicit
/// in `dropped`; no caller may infer completeness from a truncated log.
pub const MAX_OA_EVENTS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrgEventKind {
    Assigned,
    Resumed,
    Progress,
    StateChanged,
    Ended,
    StubRemoved,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrgEvent {
    pub tick: Tick,
    pub task: TaskId,
    pub revision: u64,
    pub actor: ActorId,
    pub domain: Domain,
    pub kind: OrgEventKind,
    pub state: TaskState,
    pub end: Option<EndReason>,
}

/// Portable archive carried across a Runtime/session suspension. Only
/// terminal task stubs and the bounded event history travel; active leases,
/// live commands and authority never do, and must be reconciled afresh.
#[derive(Clone, Debug)]
pub struct OrganizationArchive<G> {
    pub stubs: Vec<Task<G>>,
    pub events: Vec<OrgEvent>,
    pub dropped: u64,
}

#[derive(Default)]
pub struct OrganizationLog {
    events: VecDeque<OrgEvent>,
    dropped: u64,
}
impl OrganizationLog {
    /// Merge an older archived history ahead of locally recorded events while
    /// preserving the bounded-memory guarantee and explicit drop count.
    pub(crate) fn merge_archive(&mut self, events: Vec<OrgEvent>, dropped: u64) {
        let mut merged: VecDeque<OrgEvent> = VecDeque::from(events);
        for event in self.events.drain(..) { merged.push_back(event); }
        self.dropped = self.dropped.saturating_add(dropped);
        while merged.len() > MAX_OA_EVENTS {
            merged.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.events = merged;
    }
    pub(crate) fn record(&mut self, event: OrgEvent) {
        if self.events.len() >= MAX_OA_EVENTS {
            self.events.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.events.push_back(event);
    }
    pub fn events(&self) -> impl Iterator<Item = &OrgEvent> {
        self.events.iter()
    }
    pub fn dropped(&self) -> u64 { self.dropped }
    pub fn len(&self) -> usize { self.events.len() }
    pub fn is_empty(&self) -> bool { self.events.is_empty() }
}
