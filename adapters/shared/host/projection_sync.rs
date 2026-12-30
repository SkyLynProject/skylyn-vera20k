//! Adapter helper wrapping skylyn::core::projection for the shared host.
//!
//! Owns one per-session ProjectionStore, one bounded ProjectionBatch per feed
//! (own roster and visible contacts), and the session EventInbox. Host survey
//! code queues complete or partial legal pages; each callback calls
//! apply_slice (or apply_slice_for_budget with the caller-supplied remaining
//! budget) and at most ~100 rows are applied per frame. The helper never reads
//! SDK/host globals directly and contains no StandardPlayer imports.
//!
//! Context changes (seat/session/authority epoch/rules digest) go through
//! observe_context: the core bumps its generation, hides stale rows, invalidates
//! rules on digest change and quarantines own identity on seat/session change;
//! this wrapper cancels any in-flight batch queued under the old generation and
//! recreates the EventInbox when session/match/seat changes.
//!
//! Semantic note for own census: queue complete=true only with the same complete
//! legal owned-alive set used by IdentityLedger (including native-limbo rows).
//! If only a page or OnMap-only subset is available, queue complete=false; the
//! core then upserts positively and never removes absent own rows.

pub use skylyn::core::projection::{
    ActionClass, AuthorityVerdict, ContactObservation, ContextChangeReport, Coverage, DirtyMask,
    EntityKey, EntityScope, EntityView, EventInbox, FactGroup, FactState, FeedProgress,
    InboxApplyReport, InboxEvent, InboxEventKind, InboxPush, MemoryReport, OwnObservation,
    PageReport, ProjectionBatch, ProjectionConfig, ProjectionContext, ProjectionError,
    ProjectionStats, Revalidation, ScanBatch, ScanPhase, ScanScope, SectorHotspot, SliceReport,
    ViewFilter, Visibility, FLAG_ACTIVE, FLAG_GROUPED, FLAG_IDLE, FLAG_MANUAL_HOLD,
    FLAG_PRODUCER, FLAG_PROTECTED, FLAG_SELECTED, FLAG_WARNING, HARD_MEMORY_LIMIT_BYTES,
    SOFT_MEMORY_LIMIT_BYTES,
};
use skylyn::core::projection::ProjectionStore;

/// Conservative default row cap per callback across both feeds while wasm fuel
/// measurements settle. The host may still pass an explicit measured budget to
/// `apply_slice`; budget-scaled callers via `apply_slice_for_budget` are capped
/// here at 2 rows. Raise only after a guest fuel measurement proves headroom.
pub const SLICE_UNITS_PER_FRAME: usize = 2;
/// Conservative guest ops charged per applied row when scaling under pressure.
/// Measured Bot/Copilot wasm guest cost was ~7,000 ops/row for a 17-row own
/// feed (initial dense insert + index/census overhead), NOT 500 ops/row. Use
/// 12,000 as the conservative bound until the optimized path is re-measured.
pub const SLICE_COST_PER_ROW_OPS: i64 = 12_000;
/// Minimum remaining callback budget before starting projection slice work.
/// One applied row can cost up to SLICE_COST_PER_ROW_OPS; never start work
/// below that floor (previously 2,000 let a 500-cost model overspend).
pub const SLICE_MIN_BUDGET_OPS: i64 = SLICE_COST_PER_ROW_OPS;
/// Groups checked by revalidate_for_send. Authority must be marked Current by
/// the legal authority observation bridge; otherwise the check fails closed.
pub const SEND_GROUPS: [FactGroup; 2] = [FactGroup::Identity, FactGroup::Authority];

/// Derive a bounded apply_slice unit count from the caller-supplied remaining
/// callback budget (e.g. crate::client::budget_left()). Returns 0 when the
/// remaining budget is too low to start; returns at most SLICE_UNITS_PER_FRAME.
pub fn slice_units_for_budget(remaining_ops: i64) -> usize {
    if remaining_ops < SLICE_MIN_BUDGET_OPS {
        return 0;
    }
    let units = (remaining_ops / SLICE_COST_PER_ROW_OPS) as usize;
    units.min(SLICE_UNITS_PER_FRAME)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncError {
    FeedBusy,
    Projection(ProjectionError),
}
impl From<ProjectionError> for SyncError {
    fn from(value: ProjectionError) -> Self {
        Self::Projection(value)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncSlice {
    pub requested_units: usize,
    pub own: Option<SliceReport>,
    pub contacts: Option<SliceReport>,
    pub own_error: Option<ProjectionError>,
    pub contacts_error: Option<ProjectionError>,
    /// True when the own feed finished (partial or complete, or failed).
    pub own_done: bool,
    /// True when the contact feed finished (partial or complete, or failed).
    pub contacts_done: bool,
    /// True when the own feed finished as a complete census this call.
    pub own_complete: bool,
    /// True when the contact feed finished as a complete scan this call.
    pub contacts_complete: bool,
    /// True when no slice work was started (budget too low or no active feed).
    pub deferred: bool,
    pub any_progress: bool,
    /// Paged scan feed result for this slice (ScanBatch), if any page ran.
    pub feed: Option<PageReport>,
    /// Explicit error for the paged scan feed; the failing scan is aborted.
    pub feed_error: Option<ProjectionError>,
    /// True when the own paged scan finished its final page this call.
    pub own_scan_done: bool,
    /// True when the visible-contact paged scan finished its final page this call.
    pub contacts_scan_done: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContextSyncReport {
    pub change: ContextChangeReport,
    pub cancelled_own_rows: usize,
    pub cancelled_contact_rows: usize,
    pub inbox_reset: bool,
    pub authority_barrier: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoverageSnapshot {
    pub own: Coverage,
    pub visible: Coverage,
    pub own_active: bool,
    pub own_complete_queued: bool,
    pub own_pending_rows: usize,
    pub contacts_active: bool,
    pub contacts_complete_queued: bool,
    pub contact_pending_rows: usize,
    pub context_generation: u64,
    pub continuity_gap: bool,
    pub own_progress: FeedProgress,
    pub visible_progress: FeedProgress,
    pub own_scan_active: bool,
    pub contacts_scan_active: bool,
    pub own_page_pending: bool,
    pub contacts_page_pending: bool,
    pub inbox_gap: bool,
}

/// Aggregate result of enqueueing a batch of host event inbox events.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventSeedReport {
    pub queued: usize,
    pub merged: usize,
    pub hint_stored: usize,
    pub overflow_gap: usize,
    pub duplicate_ticket: usize,
    pub stale_session: usize,
    pub future_tick: usize,
    pub late_ignored: usize,
    pub isolated_actors: usize,
    pub gap: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncMetrics {
    pub stats: ProjectionStats,
    pub memory: MemoryReport,
    pub coverage: CoverageSnapshot,
    pub own_slices: u64,
    pub contact_slices: u64,
    pub empty_slices: u64,
    pub own_errors: u64,
    pub contact_errors: u64,
    pub events_seeded: u64,
    pub inbox_len: usize,
    pub inbox_gap: bool,
    pub inbox_overflow_dropped: u64,
    pub inbox_merged_hints: u64,
    pub inbox_pending_hint_markers: usize,
    pub inbox_duplicate_tickets: u64,
    pub inbox_stale_sessions: u64,
    pub inbox_late_ignored: u64,
    pub last_context: ContextSyncReport,
}

/// Cheap pre-send token captured when a plan observes an entity row. The token
/// is valid only while the same context generation and row versions remain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RevisionToken {
    pub key: EntityKey,
    pub context_generation: u64,
    pub version: u64,
    pub owner_revision: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct FeedState {
    active: bool,
    complete: bool,
}

/// Per-session projection wrapper used by the shared host callbacks.
pub struct ProjectionSync {
    store: ProjectionStore,
    own_batch: ProjectionBatch,
    contact_batch: ProjectionBatch,
    scan: ScanBatch,
    own_feed: FeedState,
    contact_feed: FeedState,
    inbox: EventInbox,
    own_slices: u64,
    contact_slices: u64,
    empty_slices: u64,
    own_errors: u64,
    contact_errors: u64,
    events_seeded: u64,
    last_context: ContextSyncReport,
}

impl ProjectionSync {
    pub fn new(context: ProjectionContext, config: ProjectionConfig) -> Self {
        let config = config.sanitized();
        let inbox_capacity = config.event_capacity;
        let session = context.session;
        Self {
            store: ProjectionStore::new(context, config),
            own_batch: ProjectionBatch::new(),
            contact_batch: ProjectionBatch::new(),
            scan: ScanBatch::new(),
            own_feed: FeedState::default(),
            contact_feed: FeedState::default(),
            inbox: EventInbox::new(session, inbox_capacity),
            own_slices: 0,
            contact_slices: 0,
            empty_slices: 0,
            own_errors: 0,
            contact_errors: 0,
            events_seeded: 0,
            last_context: ContextSyncReport::default(),
        }
    }

    pub fn with_defaults(context: ProjectionContext) -> Self {
        Self::new(context, ProjectionConfig::default())
    }

    pub fn store(&self) -> &ProjectionStore {
        &self.store
    }

    /// Escape hatch for domain updates (mark_fact, set_flags, refresh_rule_batch,
    /// houses, cleanup_stale_rows). Context changes and row feeds must go through
    /// this wrapper so generation and batch invariants remain coherent.
    pub fn store_mut(&mut self) -> &mut ProjectionStore {
        &mut self.store
    }

    pub fn context(&self) -> ProjectionContext {
        self.store.context()
    }

    pub fn session(&self) -> u64 {
        self.store.context().session
    }

    pub fn generation(&self) -> u64 {
        self.store.generation()
    }

    pub fn inbox(&self) -> &EventInbox {
        &self.inbox
    }

    pub fn own_active(&self) -> bool {
        self.own_feed.active
    }

    pub fn contacts_active(&self) -> bool {
        self.contact_feed.active
    }

    pub fn is_idle(&self) -> bool {
        !self.own_feed.active && !self.contact_feed.active
    }

    pub fn own_pending_rows(&self) -> usize {
        if self.own_feed.active {
            self.own_batch.remaining()
        } else {
            0
        }
    }

    pub fn contact_pending_rows(&self) -> usize {
        if self.contact_feed.active {
            self.contact_batch.remaining()
        } else {
            0
        }
    }

    pub fn remaining_rows(&self) -> usize {
        self.own_pending_rows() + self.contact_pending_rows()
    }

    /// Queue one legal own page (or a complete same-frame owned-alive census).
    /// Returns the number of rows queued. Fails with FeedBusy while the previous
    /// own feed is still draining. Complete inputs require tick > last complete
    /// own tick (enforced by the core on the first slice).
    pub fn queue_own(
        &mut self,
        tick: u64,
        complete: bool,
        rows: impl IntoIterator<Item = OwnObservation>,
    ) -> Result<usize, SyncError> {
        if self.own_feed.active || self.scan.own_scan_active() || self.scan.own_page_active() {
            return Err(SyncError::FeedBusy);
        }
        self.own_batch = ProjectionBatch::new();
        let rows: Vec<OwnObservation> = rows.into_iter().collect();
        let total = rows.len();
        let generation = self.store.generation();
        self.own_batch.queue_own(tick, generation, complete, rows)?;
        self.store
            .begin_scan_progress(ScanScope::OwnRoster, tick, complete);
        self.own_feed = FeedState {
            active: true,
            complete,
        };
        Ok(total)
    }

    /// Convenience for host (raw, type) own census/page rows.
    pub fn queue_own_natives(
        &mut self,
        tick: u64,
        complete: bool,
        rows: impl IntoIterator<Item = (i64, i64)>,
    ) -> Result<usize, SyncError> {
        self.queue_own(
            tick,
            complete,
            rows.into_iter()
                .map(|(native, ty)| OwnObservation::new(native, ty)),
        )
    }

    /// Queue one legal visible-contact page or complete visible scan.
    pub fn queue_contacts(
        &mut self,
        tick: u64,
        complete: bool,
        rows: impl IntoIterator<Item = ContactObservation>,
    ) -> Result<usize, SyncError> {
        if self.contact_feed.active
            || self.scan.contacts_scan_active()
            || self.scan.contacts_page_active()
        {
            return Err(SyncError::FeedBusy);
        }
        self.contact_batch = ProjectionBatch::new();
        let rows: Vec<ContactObservation> = rows.into_iter().collect();
        let total = rows.len();
        let generation = self.store.generation();
        self.contact_batch
            .queue_contacts(tick, generation, complete, rows)?;
        self.store
            .begin_scan_progress(ScanScope::VisibleContacts, tick, complete);
        self.contact_feed = FeedState {
            active: true,
            complete,
        };
        Ok(total)
    }

    /// Convenience for host (native, type, owner) visible contact rows.
    pub fn queue_contact_natives(
        &mut self,
        tick: u64,
        complete: bool,
        rows: impl IntoIterator<Item = (i64, i64, i64)>,
    ) -> Result<usize, SyncError> {
        self.queue_contacts(
            tick,
            complete,
            rows.into_iter()
                .map(|(native, ty, owner)| ContactObservation::new(native, ty, owner)),
        )
    }

    /// Apply up to max_units rows in total across active feeds this callback.
    /// When both feeds are active the budget is split fairly (~half each).
    /// Errors are explicit in SyncSlice and cancel only the failing feed; the
    /// remaining queued rows of that feed are discarded with the error report.
    pub fn apply_slice(&mut self, max_units: usize, now: u64) -> SyncSlice {
        let max_units = max_units.max(1);
        let mut out = SyncSlice {
            requested_units: max_units,
            ..SyncSlice::default()
        };
        let own_active = self.own_feed.active;
        let contacts_active = self.contact_feed.active;
        let legacy_active = own_active || contacts_active;
        let scan_active = self.scan.has_pending_pages();
        if !legacy_active && !scan_active {
            out.deferred = true;
            self.empty_slices = self.empty_slices.saturating_add(1);
            return out;
        }
        // One-shot batches keep their historical whole-budget behavior when no
        // paged scan page is pending; a pending page shares the slice fairly.
        let legacy_budget = if legacy_active {
            if scan_active { max_units.div_ceil(2) } else { max_units }
        } else {
            0
        };
        let (own_budget, contact_budget) = match (own_active, contacts_active) {
            (true, true) => {
                let own = legacy_budget.div_ceil(2);
                (own, legacy_budget - own)
            }
            (true, false) => (legacy_budget, 0),
            (false, true) => (0, legacy_budget),
            (false, false) => (0, 0),
        };
        if own_active && own_budget > 0 {
            match self
                .own_batch
                .apply_slice(&mut self.store, own_budget, now)
            {
                Ok(report) => {
                    out.own = Some(report);
                    out.any_progress |= report.examined > 0;
                    self.own_slices = self.own_slices.saturating_add(1);
                    if self.own_batch.is_done() {
                        out.own_done = true;
                        out.own_complete = report.own_complete;
                        self.own_batch = ProjectionBatch::new();
                        self.own_feed = FeedState::default();
                    }
                }
                Err(error) => {
                    out.own_error = Some(error);
                    out.own_done = true;
                    self.own_errors = self.own_errors.saturating_add(1);
                    self.own_batch = ProjectionBatch::new();
                    self.own_feed = FeedState::default();
                    self.store.cancel_scan_progress(ScanScope::OwnRoster, now);
                }
            }
        }
        if contacts_active && contact_budget > 0 {
            match self
                .contact_batch
                .apply_slice(&mut self.store, contact_budget, now)
            {
                Ok(report) => {
                    out.contacts = Some(report);
                    out.any_progress |= report.examined > 0;
                    self.contact_slices = self.contact_slices.saturating_add(1);
                    if self.contact_batch.is_done() {
                        out.contacts_done = true;
                        out.contacts_complete = report.contacts_complete;
                        self.contact_batch = ProjectionBatch::new();
                        self.contact_feed = FeedState::default();
                    }
                }
                Err(error) => {
                    out.contacts_error = Some(error);
                    out.contacts_done = true;
                    self.contact_errors = self.contact_errors.saturating_add(1);
                    self.contact_batch = ProjectionBatch::new();
                    self.contact_feed = FeedState::default();
                    self.store.cancel_scan_progress(ScanScope::VisibleContacts, now);
                }
            }
        }
        let scan_budget = max_units.saturating_sub(legacy_budget);
        if scan_active && scan_budget > 0 {
            let scan_own_pending = self.scan.own_page_active();
            let scan_contacts_pending = self.scan.contacts_page_active();
            match self.scan.apply_slice(&mut self.store, scan_budget, now) {
                Ok(report) => {
                    out.any_progress |= report.examined > 0;
                    if report.own_page_done {
                        self.own_slices = self.own_slices.saturating_add(1);
                    }
                    if report.contacts_page_done {
                        self.contact_slices = self.contact_slices.saturating_add(1);
                    }
                    if report.own_scan_done {
                        out.own_scan_done = true;
                    }
                    if report.contacts_scan_done {
                        out.contacts_scan_done = true;
                    }
                    out.feed = Some(report);
                }
                Err(error) => {
                    out.feed_error = Some(error);
                    if scan_own_pending {
                        self.own_errors = self.own_errors.saturating_add(1);
                        out.own_done = true;
                    }
                    if scan_contacts_pending {
                        self.contact_errors = self.contact_errors.saturating_add(1);
                        out.contacts_done = true;
                    }
                    self.scan.abort_all();
                    self.store.cancel_scan_progress(ScanScope::OwnRoster, now);
                    self.store.cancel_scan_progress(ScanScope::VisibleContacts, now);
                }
            }
        }
        if out.own.is_none() && out.contacts.is_none() && out.feed.is_none() {
            self.empty_slices = self.empty_slices.saturating_add(1);
        }
        out
    }

    /// Apply a slice scaled to the caller-supplied remaining callback budget.
    /// No work is started when remaining_ops < SLICE_MIN_BUDGET_OPS.
    pub fn apply_slice_for_budget(&mut self, now: u64, remaining_ops: i64) -> SyncSlice {
        let units = slice_units_for_budget(remaining_ops);
        if units == 0 {
            self.empty_slices = self.empty_slices.saturating_add(1);
            return SyncSlice {
                deferred: true,
                ..SyncSlice::default()
            };
        }
        self.apply_slice(units, now)
    }

    pub fn own_coverage(&self) -> Coverage {
        self.store.own_coverage()
    }

    pub fn visible_coverage(&self) -> Coverage {
        self.store.visible_coverage()
    }

    pub fn own_complete(&self) -> bool {
        self.store.own_coverage().is_complete()
    }

    pub fn visible_complete(&self) -> bool {
        self.store.visible_coverage().is_complete()
    }

    pub fn own_complete_empty(&self) -> bool {
        self.store.own_complete_empty()
    }

    pub fn visible_complete_empty(&self) -> bool {
        self.store.visible_complete_empty()
    }

    pub fn coverage(&self) -> CoverageSnapshot {
        let own_active = self.own_feed.active;
        let contacts_active = self.contact_feed.active;
        CoverageSnapshot {
            own: self.store.own_coverage(),
            visible: self.store.visible_coverage(),
            own_active,
            own_complete_queued: own_active && self.own_feed.complete,
            own_pending_rows: if own_active {
                self.own_batch.remaining()
            } else {
                0
            },
            contacts_active,
            contacts_complete_queued: contacts_active && self.contact_feed.complete,
            contact_pending_rows: if contacts_active {
                self.contact_batch.remaining()
            } else {
                0
            },
            context_generation: self.store.generation(),
            continuity_gap: self.store.is_continuity_gap(),
            own_progress: self.store.own_progress(),
            visible_progress: self.store.visible_progress(),
            own_scan_active: self.scan.own_scan_active(),
            contacts_scan_active: self.scan.contacts_scan_active(),
            own_page_pending: self.scan.own_page_active(),
            contacts_page_pending: self.scan.contacts_page_active(),
            inbox_gap: self.store.is_inbox_gap(),
        }
    }

    /// Observe seat/session/authority epoch/rules digest changes. Any changed
    /// context bumps the core generation; in-flight feeds queued under the old
    /// generation are cancelled (explicit counts in the report). Session/
    /// match/seat changes also recreate the EventInbox for the new session.
    pub fn observe_context(&mut self, next: ProjectionContext) -> ContextSyncReport {
        let old = self.store.context();
        let change = self.store.observe_context(next);
        if !change.changed {
            self.last_context = ContextSyncReport {
                change,
                cancelled_own_rows: 0,
                cancelled_contact_rows: 0,
                inbox_reset: false,
                authority_barrier: self.store.authority_barrier(),
            };
            return self.last_context;
        }
        let cancelled_own_rows = if self.own_feed.active {
            self.own_batch.remaining()
        } else {
            0
        };
        let cancelled_contact_rows = if self.contact_feed.active {
            self.contact_batch.remaining()
        } else {
            0
        };
        self.own_batch = ProjectionBatch::new();
        self.own_feed = FeedState::default();
        self.contact_batch = ProjectionBatch::new();
        self.contact_feed = FeedState::default();
        let cancelled_scan_own = self.scan.cancel_own_pending_rows();
        let cancelled_scan_contacts = self.scan.cancel_contact_pending_rows();
        self.scan.abort_all();
        let reset_inbox = next.match_id != old.match_id
            || next.session != old.session
            || next.seat != old.seat;
        if reset_inbox {
            let capacity = self.store.config().event_capacity;
            self.inbox = EventInbox::new(next.session, capacity);
        }
        self.store.mark_inbox_gap(self.inbox.has_gap());
        self.last_context = ContextSyncReport {
            change,
            cancelled_own_rows: cancelled_own_rows.saturating_add(cancelled_scan_own),
            cancelled_contact_rows: cancelled_contact_rows.saturating_add(cancelled_scan_contacts),
            inbox_reset: reset_inbox,
            authority_barrier: self.store.authority_barrier(),
        };
        self.last_context
    }

    /// Convenience for host tick: build ProjectionContext from individual
    /// values and observe it. Pass rule_digest 0 when rules are unavailable.
    pub fn observe_context_fields(
        &mut self,
        match_id: u64,
        session: u64,
        seat: i64,
        authority_epoch: u64,
        rule_digest: u64,
    ) -> ContextSyncReport {
        self.observe_context(ProjectionContext {
            match_id,
            session,
            seat,
            authority_epoch,
            rule_digest,
        })
    }

    pub fn last_context_report(&self) -> ContextSyncReport {
        self.last_context
    }

    /// Resolve the projection EntityKey for the current-generation own row of a
    /// native handle. Keys carry the projection's own incarnation; do not reuse
    /// host IdentityLedger incarnations blindly.
    pub fn own_key_for_native(&self, native: i64) -> Option<EntityKey> {
        self.store
            .row_by_native(EntityScope::Own, native)
            .map(|row| row.key)
    }

    /// Resolve the projection EntityKey for a current-generation contact row
    /// (visible or hidden/last-known).
    pub fn contact_key_for_native(&self, native: i64) -> Option<EntityKey> {
        self.store
            .row_by_native(EntityScope::Contact, native)
            .map(|row| row.key)
    }

    pub fn key_for_native(&self, scope: EntityScope, native: i64) -> Option<EntityKey> {
        self.store.row_by_native(scope, native).map(|row| row.key)
    }

    // -- paged incremental feed facade -------------------------------------

    /// True while a paged scan is between its first and final page.
    pub fn own_scan_active(&self) -> bool {
        self.scan.own_scan_active()
    }

    pub fn contacts_scan_active(&self) -> bool {
        self.scan.contacts_scan_active()
    }

    pub fn own_page_pending(&self) -> bool {
        self.scan.own_page_active()
    }

    pub fn contacts_page_pending(&self) -> bool {
        self.scan.contacts_page_active()
    }

    pub fn scan_pending_rows(&self) -> usize {
        self.scan.remaining_rows()
    }

    pub fn own_progress(&self) -> FeedProgress {
        self.store.own_progress()
    }

    pub fn visible_progress(&self) -> FeedProgress {
        self.store.visible_progress()
    }

    pub fn scan_progress(&self, scope: ScanScope) -> FeedProgress {
        self.store.progress(scope)
    }

    /// Abort an unfinished paged scan (e.g. host scan abandoned). Already
    /// applied rows stay Partial evidence; no Complete is claimed.
    pub fn reset_scan(&mut self, scope: ScanScope) {
        match scope {
            ScanScope::OwnRoster => {
                self.scan.abort_own_scan();
                self.store.cancel_scan_progress(ScanScope::OwnRoster, 0);
            }
            ScanScope::VisibleContacts => {
                self.scan.abort_contacts_scan();
                self.store.cancel_scan_progress(ScanScope::VisibleContacts, 0);
            }
        }
    }

    /// Feed one bounded legal own page. The first page starts a paged scan;
    /// `complete` states whether the whole multi-page scan is a complete
    /// owned-alive census and must stay identical on every page. `cursor` is
    /// the caller's resume cursor after this page (reported in progress; 0 on
    /// the final page). Only one page may be buffered: while it is draining a
    /// second page returns FeedBusy. Non-final pages upsert positively and
    /// never remove rows or claim Complete; absence reconciliation happens only
    /// when final_page=true is applied. Host Find::page `after` is a stable
    /// ascending sort key (native handle), so resuming a page in a later
    /// callback is legal; the scan is not a snapshot, so an interleaved event
    /// gap still blocks global Complete authority.
    pub fn feed_own_page(
        &mut self,
        tick: u64,
        cursor: u64,
        complete: bool,
        rows: impl IntoIterator<Item = OwnObservation>,
        final_page: bool,
    ) -> Result<usize, SyncError> {
        if self.scan.own_page_active() || self.own_feed.active {
            return Err(SyncError::FeedBusy);
        }
        let started = !self.scan.own_scan_active();
        if started {
            self.scan
                .begin_own_scan(tick, self.store.generation(), complete)?;
            self.store
                .begin_scan_progress(ScanScope::OwnRoster, tick, complete);
        } else if self.scan.own_scan_complete_requested() != complete {
            return Err(SyncError::Projection(ProjectionError::InvalidData));
        }
        match self.scan.queue_own_page(
            tick,
            self.store.generation(),
            cursor,
            rows,
            final_page,
        ) {
            Ok(n) => Ok(n),
            Err(error) => {
                if started {
                    self.scan.abort_own_scan();
                    self.store
                        .cancel_scan_progress(ScanScope::OwnRoster, tick);
                }
                Err(SyncError::Projection(error))
            }
        }
    }

    /// Convenience for (native, type) own page rows.
    pub fn feed_own_page_natives(
        &mut self,
        tick: u64,
        cursor: u64,
        complete: bool,
        rows: impl IntoIterator<Item = (i64, i64)>,
        final_page: bool,
    ) -> Result<usize, SyncError> {
        self.feed_own_page(
            tick,
            cursor,
            complete,
            rows.into_iter().map(|(native, ty)| OwnObservation::new(native, ty)),
            final_page,
        )
    }

    /// Feed one bounded legal visible-contact page (same paging contract as
    /// feed_own_page). Complete visible scans demote absent visible contacts to
    /// Hidden/LastKnown on the final page; they are never marked dead here.
    pub fn feed_contacts_page(
        &mut self,
        tick: u64,
        cursor: u64,
        complete: bool,
        rows: impl IntoIterator<Item = ContactObservation>,
        final_page: bool,
    ) -> Result<usize, SyncError> {
        if self.scan.contacts_page_active() || self.contact_feed.active {
            return Err(SyncError::FeedBusy);
        }
        let started = !self.scan.contacts_scan_active();
        if started {
            self.scan
                .begin_contacts_scan(tick, self.store.generation(), complete)?;
            self.store
                .begin_scan_progress(ScanScope::VisibleContacts, tick, complete);
        } else if self.scan.contacts_scan_complete_requested() != complete {
            return Err(SyncError::Projection(ProjectionError::InvalidData));
        }
        match self.scan.queue_contacts_page(
            tick,
            self.store.generation(),
            cursor,
            rows,
            final_page,
        ) {
            Ok(n) => Ok(n),
            Err(error) => {
                if started {
                    self.scan.abort_contacts_scan();
                    self.store
                        .cancel_scan_progress(ScanScope::VisibleContacts, tick);
                }
                Err(SyncError::Projection(error))
            }
        }
    }

    /// Convenience for (native, type, owner) visible-contact page rows.
    pub fn feed_contact_page_natives(
        &mut self,
        tick: u64,
        cursor: u64,
        complete: bool,
        rows: impl IntoIterator<Item = (i64, i64, i64)>,
        final_page: bool,
    ) -> Result<usize, SyncError> {
        self.feed_contacts_page(
            tick,
            cursor,
            complete,
            rows.into_iter()
                .map(|(native, ty, owner)| ContactObservation::new(native, ty, owner)),
            final_page,
        )
    }

    // -- local scope authority and bounded scoped views --------------------

    /// Authority gate. LocalIndependent needs only fresh facts for its single
    /// own actor or currently visible contact and works under Partial coverage.
    /// SharedResource spending and RosterMutation require a complete current
    /// own scan with no continuity/inbox gap. Host admission stays final.
    pub fn authority_for(
        &self,
        class: ActionClass,
        key: Option<EntityKey>,
        now: u64,
        max_age: u64,
    ) -> AuthorityVerdict {
        self.store.authority_for(class, key, now, max_age)
    }

    pub fn authority_for_native(
        &self,
        class: ActionClass,
        scope: EntityScope,
        native: i64,
        now: u64,
        max_age: u64,
    ) -> AuthorityVerdict {
        let key = self.key_for_native(scope, native);
        self.store.authority_for(class, key, now, max_age)
    }

    pub fn local_authority(
        &self,
        key: EntityKey,
        groups: &[FactGroup],
        now: u64,
        max_age: u64,
    ) -> AuthorityVerdict {
        self.store.local_authority(key, groups, now, max_age)
    }

    /// Record a fresh legal own-actor authority observation (e.g. after the
    /// host authority/control check for this actor). LocalIndependent own
    /// actions require Current Identity + Authority facts; manual holds and
    /// authority barrier events keep revoking until this is called again.
    pub fn mark_authority(&mut self, key: EntityKey, at: u64) -> bool {
        self.store
            .mark_fact(key, FactGroup::Authority, FactState::Current, at)
    }

    pub fn mark_authority_native(&mut self, scope: EntityScope, native: i64, at: u64) -> bool {
        match self.key_for_native(scope, native) {
            Some(key) => self.mark_authority(key, at),
            None => false,
        }
    }

    pub fn global_own_ready(&self) -> bool {
        self.store.global_own_ready()
    }

    pub fn global_visible_ready(&self) -> bool {
        self.store.global_visible_ready()
    }

    pub fn view(&self, key: EntityKey) -> Option<EntityView> {
        self.store.entity_view(key)
    }

    /// Bounded indexed scoped view; default queries exclude fogged contacts.
    pub fn views(&self, filter: &ViewFilter) -> Vec<EntityView> {
        self.store.views(filter)
    }

    pub fn own_views(&self, limit: usize) -> Vec<EntityView> {
        self.store.own_views(limit)
    }

    pub fn visible_views(&self, limit: usize) -> Vec<EntityView> {
        self.store.visible_views(limit)
    }

    /// Explicit strategic LastKnown view (non-actionable clues only).
    pub fn last_known_views(&self, limit: usize) -> Vec<EntityView> {
        self.store.last_known_views(limit)
    }

    pub fn views_by_keys(&self, keys: &[EntityKey], limit: usize) -> Vec<EntityView> {
        self.store.views_by_keys(keys, limit)
    }

    pub fn visible_hotspots(&self, limit: usize) -> Vec<SectorHotspot> {
        self.store.visible_hotspots(limit)
    }

    pub fn dirty_count(&self) -> usize {
        self.store.dirty_count()
    }

    pub fn dirty_urgent_count(&self) -> usize {
        self.store.dirty_urgent_count()
    }

    pub fn take_dirty(&mut self, max: usize) -> Vec<EntityKey> {
        self.store.take_dirty(max)
    }

    // -- cheap pre-send revision / revalidation ----------------------------

    pub fn revision_token(&self, key: EntityKey) -> Option<RevisionToken> {
        let row = self.store.row_by_key(key)?;
        Some(RevisionToken {
            key,
            context_generation: row.context_generation,
            version: row.version,
            owner_revision: row.owner_revision,
        })
    }

    /// Cheap revision/context check; no Host reads.
    pub fn cheap_revision(&self, token: RevisionToken) -> bool {
        token.context_generation == self.store.generation()
            && self.store.cheap_revision_check(
                token.key,
                token.version,
                token.owner_revision,
            )
    }

    pub fn cheap_revision_check(
        &self,
        key: EntityKey,
        expected_version: u64,
        expected_owner_revision: u64,
    ) -> bool {
        self.store
            .cheap_revision_check(key, expected_version, expected_owner_revision)
    }

    /// Cheap freshness/authority/rules revalidation; callers pass the fact
    /// groups their final send depends on. Final Host admission remains
    /// authoritative after this guest check.
    pub fn revalidate(
        &self,
        key: EntityKey,
        groups: &[FactGroup],
        now: u64,
        max_age: u64,
    ) -> Revalidation {
        self.store.revalidate(key, groups, now, max_age)
    }

    /// Final-send convenience over SEND_GROUPS (Identity + Authority). Authority
    /// must be marked Current by the legal authority-fact bridge; otherwise this
    /// fails closed.
    pub fn revalidate_for_send(&self, key: EntityKey, now: u64, max_age: u64) -> Revalidation {
        self.store.revalidate(key, &SEND_GROUPS, now, max_age)
    }

    // -- event inbox seeding / drain ---------------------------------------

    /// Push a host event into the bounded session inbox. now is the logical
    /// current frame; future-tick events are rejected by the inbox.
    pub fn seed_event(&mut self, event: InboxEvent, now: u64) -> InboxPush {
        self.events_seeded = self.events_seeded.saturating_add(1);
        let push = self.inbox.push(event, now);
        if push == InboxPush::OverflowGap {
            // Dropped critical/urgent event: mark the gap (denies shared
            // spending and roster mutations) and isolate the affected actor so
            // stale authority cannot authorize even a local action.
            self.store.mark_inbox_gap(true);
            if let Some(key) = event.key {
                self.isolate_actor(key, event.tick);
            }
        } else if self.inbox.has_gap() {
            self.store.mark_inbox_gap(true);
        }
        push
    }

    /// Enqueue a batch of host events (e.g. from on_events). Returns aggregate
    /// counts including overflow gap and isolated actors.
    pub fn enqueue_events(
        &mut self,
        events: impl IntoIterator<Item = InboxEvent>,
        now: u64,
    ) -> EventSeedReport {
        let mut report = EventSeedReport::default();
        for event in events {
            let had_key = event.key.is_some();
            match self.seed_event(event, now) {
                InboxPush::Queued => report.queued += 1,
                InboxPush::Merged => report.merged += 1,
                InboxPush::HintStored => report.hint_stored += 1,
                InboxPush::OverflowGap => {
                    report.overflow_gap += 1;
                    if had_key {
                        report.isolated_actors += 1;
                    }
                }
                InboxPush::DuplicateTicket => report.duplicate_ticket += 1,
                InboxPush::StaleSession => report.stale_session += 1,
                InboxPush::FutureTick => report.future_tick += 1,
                InboxPush::LateIgnored => report.late_ignored += 1,
            }
        }
        report.gap = self.inbox.has_gap();
        report
    }

    /// Isolate one affected actor on event loss/overflow: own rows lose Current
    /// authority and become dirty urgent (must be re-observed); contact rows
    /// are demoted to Hidden/LastKnown, never marked dead. Returns whether a
    /// current-generation row was affected.
    pub fn isolate_actor(&mut self, key: EntityKey, tick: u64) -> bool {
        let Some(row) = self.store.row_by_key(key) else {
            return false;
        };
        let scope = row.key.scope;
        match scope {
            EntityScope::Own => {
                let lost = self
                    .store
                    .mark_fact(key, FactGroup::Authority, FactState::Unknown, tick);
                let dirtied = self.store.set_dirty(
                    key,
                    DirtyMask::AUTHORITY.union(DirtyMask::IDENTITY),
                );
                lost || dirtied
            }
            EntityScope::Contact => {
                let hidden = self.store.mark_visibility_lost(key, tick);
                let _ = self.store.set_dirty(key, DirtyMask::AUTHORITY);
                hidden
            }
        }
    }

    /// Generic native-addressed event seeding (key resolved from the current
    /// generation). Returns None when no row currently maps to the native so
    /// death/visibility events never fabricate a key.
    pub fn seed_event_native(
        &mut self,
        scope: EntityScope,
        native: i64,
        kind: InboxEventKind,
        tick: u64,
        now: u64,
    ) -> Option<InboxPush> {
        let key = self.key_for_native(scope, native)?;
        let event = InboxEvent::new(tick, self.session(), kind, Some(key));
        Some(self.seed_event(event, now))
    }

    pub fn seed_hint(
        &mut self,
        key: EntityKey,
        field: DirtyMask,
        tick: u64,
        now: u64,
    ) -> InboxPush {
        let event = InboxEvent::hint(tick, self.session(), key, field);
        self.seed_event(event, now)
    }

    pub fn seed_hint_native(
        &mut self,
        scope: EntityScope,
        native: i64,
        field: DirtyMask,
        tick: u64,
        now: u64,
    ) -> Option<InboxPush> {
        let key = self.key_for_native(scope, native)?;
        Some(self.seed_hint(key, field, tick, now))
    }

    pub fn seed_birth(&mut self, key: EntityKey, tick: u64, now: u64) -> InboxPush {
        let event = InboxEvent::new(tick, self.session(), InboxEventKind::Birth, Some(key));
        self.seed_event(event, now)
    }

    pub fn seed_death(&mut self, key: EntityKey, tick: u64, now: u64) -> InboxPush {
        let event = InboxEvent::new(tick, self.session(), InboxEventKind::Death, Some(key));
        self.seed_event(event, now)
    }

    pub fn seed_owner_changed(
        &mut self,
        key: EntityKey,
        owner: i64,
        tick: u64,
        now: u64,
    ) -> InboxPush {
        let event = InboxEvent::new(
            tick,
            self.session(),
            InboxEventKind::OwnerChanged,
            Some(key),
        )
        .owner(owner);
        self.seed_event(event, now)
    }

    pub fn seed_visibility_lost(
        &mut self,
        key: EntityKey,
        tick: u64,
        now: u64,
    ) -> InboxPush {
        let event = InboxEvent::new(
            tick,
            self.session(),
            InboxEventKind::VisibilityLost,
            Some(key),
        );
        self.seed_event(event, now)
    }

    pub fn seed_control_lost(&mut self, key: EntityKey, tick: u64, now: u64) -> InboxPush {
        let event = InboxEvent::new(
            tick,
            self.session(),
            InboxEventKind::ControlLost,
            Some(key),
        );
        self.seed_event(event, now)
    }

    pub fn seed_manual_hold(&mut self, key: EntityKey, tick: u64, now: u64) -> InboxPush {
        let event = InboxEvent::new(
            tick,
            self.session(),
            InboxEventKind::ManualHold,
            Some(key),
        );
        self.seed_event(event, now)
    }

    pub fn seed_user_takeover(&mut self, key: EntityKey, tick: u64, now: u64) -> InboxPush {
        let event = InboxEvent::new(
            tick,
            self.session(),
            InboxEventKind::UserTakeover,
            Some(key),
        );
        self.seed_event(event, now)
    }

    pub fn seed_receipt(
        &mut self,
        key: EntityKey,
        issuer: u64,
        ticket: u64,
        tick: u64,
        now: u64,
    ) -> InboxPush {
        let event = InboxEvent::new(
            tick,
            self.session(),
            InboxEventKind::DispatchReceipt,
            Some(key),
        )
        .receipt(issuer, ticket);
        self.seed_event(event, now)
    }

    pub fn seed_continuity_gap(&mut self, tick: u64, now: u64) -> InboxPush {
        let event = InboxEvent::new(
            tick,
            self.session(),
            InboxEventKind::ContinuityGap,
            None,
        );
        self.seed_event(event, now)
    }

    /// Bounded seeding of dirty hints from current own rows (deterministic
    /// native order). Returns how many hint events were accepted by the inbox.
    pub fn seed_dirty_hints(
        &mut self,
        tick: u64,
        now: u64,
        limit: usize,
    ) -> usize {
        let rows: Vec<(EntityKey, DirtyMask)> = self
            .store
            .own_rows()
            .filter(|r| !r.dirty.is_empty())
            .take(limit.max(1))
            .map(|r| (r.key, r.dirty))
            .collect();
        let mut accepted = 0usize;
        for (key, dirty) in rows {
            match self.seed_hint(key, dirty, tick, now) {
                InboxPush::Queued | InboxPush::Merged | InboxPush::HintStored => {
                    accepted += 1;
                }
                _ => {}
            }
        }
        accepted
    }

    /// Bounded dirty-hint seeding for a scope. Contact hints cover currently
    /// Visible rows only (fogged rows are not active dirty candidates).
    pub fn seed_dirty_hints_scoped(
        &mut self,
        scope: EntityScope,
        tick: u64,
        now: u64,
        limit: usize,
    ) -> usize {
        let rows: Vec<(EntityKey, DirtyMask)> = match scope {
            EntityScope::Own => self
                .store
                .own_rows()
                .filter(|r| !r.dirty.is_empty())
                .take(limit.max(1))
                .map(|r| (r.key, r.dirty))
                .collect(),
            EntityScope::Contact => self
                .store
                .contact_rows()
                .filter(|r| r.visibility == Visibility::Visible && !r.dirty.is_empty())
                .take(limit.max(1))
                .map(|r| (r.key, r.dirty))
                .collect(),
        };
        let mut accepted = 0usize;
        for (key, dirty) in rows {
            match self.seed_hint(key, dirty, tick, now) {
                InboxPush::Queued | InboxPush::Merged | InboxPush::HintStored => {
                    accepted += 1;
                }
                _ => {}
            }
        }
        accepted
    }

    /// Apply up to max inbox events to the projection (critical/high first).
    pub fn drain_inbox(&mut self, max: usize, now: u64) -> InboxApplyReport {
        let report = self.store.apply_inbox(&mut self.inbox, max, now);
        if self.inbox.has_gap() {
            self.store.mark_inbox_gap(true);
        }
        report
    }

    pub fn inbox_gap(&self) -> bool {
        self.inbox.has_gap()
    }

    /// Explicitly clear inbox overflow gap after bounded host reconcile. Never
    /// fabricates missing receipts; callers should stop dangerous sends while
    /// the gap is set.
    pub fn clear_inbox_gap_after_reconcile(&mut self) -> bool {
        let had = self.inbox.clear_gap_after_reconcile();
        self.store.mark_inbox_gap(self.inbox.has_gap());
        had
    }

    // -- metrics ------------------------------------------------------------

    pub fn memory_report(&self) -> MemoryReport {
        self.store.memory_report()
    }

    pub fn stats(&self) -> ProjectionStats {
        self.store.stats()
    }

    pub fn metrics(&self) -> SyncMetrics {
        let coverage = self.coverage();
        SyncMetrics {
            stats: self.store.stats(),
            memory: self.store.memory_report(),
            coverage,
            own_slices: self.own_slices,
            contact_slices: self.contact_slices,
            empty_slices: self.empty_slices,
            own_errors: self.own_errors,
            contact_errors: self.contact_errors,
            events_seeded: self.events_seeded,
            inbox_len: self.inbox.len(),
            inbox_gap: self.inbox.has_gap(),
            inbox_overflow_dropped: self.inbox.overflow_dropped(),
            inbox_merged_hints: self.inbox.merged_hints(),
            inbox_pending_hint_markers: self.inbox.pending_hint_markers(),
            inbox_duplicate_tickets: self.inbox.duplicate_tickets(),
            inbox_stale_sessions: self.inbox.stale_sessions(),
            inbox_late_ignored: self.inbox.late_ignored(),
            last_context: self.last_context,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(session: u64, seat: i64) -> ProjectionContext {
        ProjectionContext {
            match_id: 1,
            session,
            seat,
            authority_epoch: 1,
            rule_digest: 0x11,
        }
    }

    fn drain_own(sync: &mut ProjectionSync, now: u64) -> Vec<SyncSlice> {
        let mut out = Vec::new();
        loop {
            let slice = sync.apply_slice(SLICE_UNITS_PER_FRAME, now);
            out.push(slice);
            if !sync.own_active() {
                break;
            }
        }
        out
    }

    #[test]
    fn budget_scaling_caps_at_2_and_defers_below_one_row_cost() {
        assert_eq!(SLICE_UNITS_PER_FRAME, 2);
        assert_eq!(SLICE_COST_PER_ROW_OPS, 12_000);
        assert_eq!(SLICE_MIN_BUDGET_OPS, SLICE_COST_PER_ROW_OPS);
        assert_eq!(slice_units_for_budget(500_000), 2);
        assert_eq!(slice_units_for_budget(100_000), 2);
        assert_eq!(slice_units_for_budget(24_000), 2);
        assert_eq!(slice_units_for_budget(12_000), 1);
        assert_eq!(slice_units_for_budget(11_999), 0);
        assert_eq!(slice_units_for_budget(2_000), 0);
        assert_eq!(slice_units_for_budget(0), 0);
        assert_eq!(slice_units_for_budget(-5), 0);
        // Budget-scaled apply never starts below one row cost and caps at 2 rows.
        let mut sync = ProjectionSync::with_defaults(ctx(9, 7));
        sync.queue_own_natives(1, false, (1..=10).map(|n| (n, 100))).unwrap();
        let deferred = sync.apply_slice_for_budget(1, 11_999);
        assert!(deferred.deferred && !deferred.any_progress);
        assert_eq!(sync.own_pending_rows(), 10);
        let capped = sync.apply_slice_for_budget(1, 500_000);
        assert_eq!(capped.requested_units, 2);
        assert_eq!(capped.own.unwrap().own_applied, 2);
        assert_eq!(sync.own_pending_rows(), 8);
        let one = sync.apply_slice_for_budget(1, 12_000);
        assert_eq!(one.requested_units, 1);
        assert_eq!(one.own.unwrap().own_applied, 1);
        assert_eq!(sync.own_pending_rows(), 7);
        let two = sync.apply_slice_for_budget(1, 24_000);
        assert_eq!(two.requested_units, 2);
        assert_eq!(two.own.unwrap().own_applied, 2);
    }

    #[test]
    fn partial_own_page_drains_in_bounded_slices_and_stays_partial() {
        let mut sync = ProjectionSync::with_defaults(ctx(9, 7));
        let total = sync
            .queue_own_natives(1, false, (1..=250).map(|n| (n, 100)))
            .unwrap();
        assert_eq!(total, 250);
        assert_eq!(sync.own_pending_rows(), 250);
        assert!(sync.own_active());
        assert!(sync.own_coverage().is_partial() || sync.own_coverage() == Coverage::Unavailable);
        // Busy while active.
        assert_eq!(
            sync.queue_own_natives(1, false, [(999, 100)]),
            Err(SyncError::FeedBusy)
        );
        let mut slices = 0usize;
        let mut applied = 0usize;
        loop {
            let slice = sync.apply_slice(100, 1);
            assert_eq!(slice.requested_units, 100);
            assert!(slice.own_error.is_none());
            assert!(slice.contacts.is_none());
            let report = slice.own.expect("own slice report");
            assert!(report.own_applied <= 100);
            applied += report.own_applied;
            slices += 1;
            if slice.own_done {
                assert!(!slice.own_complete);
                break;
            }
            assert!(slices < 10);
        }
        assert_eq!(applied, 250);
        assert_eq!(slices, 3);
        assert_eq!(sync.store().own_len(), 250);
        assert!(!sync.own_active());
        assert_eq!(sync.own_pending_rows(), 0);
        assert!(matches!(sync.own_coverage(), Coverage::Partial { .. }));
        assert!(!sync.own_complete());
        // A subsequent partial page is accepted after the previous feed drains.
        assert_eq!(sync.queue_own_natives(2, false, [(251, 100)]), Ok(1));
        let slice = sync.apply_slice(100, 2);
        assert!(slice.own_done && !slice.own_complete);
        assert_eq!(sync.store().own_len(), 251);
        assert!(matches!(sync.own_coverage(), Coverage::Partial { .. }));
    }

    #[test]
    fn complete_own_census_reconciles_only_at_completion_and_can_be_empty() {
        let mut sync = ProjectionSync::with_defaults(ctx(9, 7));
        sync.queue_own_natives(1, true, [(1, 100), (2, 100), (3, 100)])
            .unwrap();
        drain_own(&mut sync, 1);
        assert!(sync.own_complete());
        assert_eq!(sync.store().own_len(), 3);

        // Next complete census has 150 rows (one old excluded). First 100-row
        // slice must leave the feed active and coverage Partial; the final slice
        // publishes Complete at tick 2.
        let rows: Vec<(i64, i64)> = (1..=150).map(|n| (n, 100)).collect();
        assert_eq!(sync.queue_own_natives(2, true, rows), Ok(150));
        let first = sync.apply_slice(100, 2);
        assert!(first.own.is_some());
        assert!(!first.own_done);
        assert!(sync.own_active());
        assert_eq!(sync.own_pending_rows(), 50);
        assert!(matches!(sync.own_coverage(), Coverage::Partial { .. }));
        assert!(!sync.own_complete());
        assert!(sync.coverage().own_complete_queued);
        let second = sync.apply_slice(100, 2);
        assert!(second.own_done && second.own_complete);
        assert!(!sync.own_active());
        assert_eq!(sync.own_coverage(), Coverage::Complete { at: 2, scope: ScanScope::OwnRoster });
        assert!(sync.own_complete());
        assert_eq!(sync.store().own_len(), 150);
        assert!(sync.own_key_for_native(1).is_some());
        assert!(sync.own_key_for_native(150).is_some());

        // Complete empty census is legal and distinct for honest CompleteEmpty.
        sync.queue_own_natives(3, true, Vec::<(i64, i64)>::new())
            .unwrap();
        let empty = sync.apply_slice(100, 3);
        assert!(empty.own_done && empty.own_complete);
        assert!(sync.own_complete());
        assert!(sync.own_complete_empty());
        assert_eq!(sync.store().own_len(), 0);
        assert!(matches!(sync.own_coverage(), Coverage::Complete { at: 3, .. }));
    }

    #[test]
    fn contact_complete_scan_hides_absent_but_never_marks_dead_without_evidence() {
        let mut sync = ProjectionSync::with_defaults(ctx(9, 7));
        sync.queue_contact_natives(1, true, [(10, 200, 3), (11, 200, 3)])
            .unwrap();
        let s = sync.apply_slice(100, 1);
        assert!(s.contacts_done && s.contacts_complete);
        assert_eq!(sync.store().visible_len(), 2);
        assert!(sync.visible_complete());
        assert_eq!(sync.visible_coverage(), Coverage::Complete { at: 1, scope: ScanScope::VisibleContacts });
        let key10 = sync.contact_key_for_native(10).unwrap();
        let key11 = sync.contact_key_for_native(11).unwrap();

        // Tick 2 complete visible scan sees only 10; 11 becomes Hidden/LastKnown.
        sync.queue_contact_natives(2, true, [(10, 200, 3)]).unwrap();
        let s = sync.apply_slice(100, 2);
        assert!(s.contacts_done && s.contacts_complete);
        assert_eq!(sync.store().visible_len(), 1);
        assert_eq!(sync.store().hidden_len(), 1);
        assert!(sync.visible_complete());
        assert_eq!(sync.store().row_by_native(EntityScope::Contact, 11).unwrap().visibility, Visibility::Hidden);
        assert!(!sync.store().is_dead(key11));
        let rv = sync.revalidate(key11, &[FactGroup::Identity], 2, 10);
        assert!(rv.allows_strategic());
        assert!(!rv.allows_irreversible());
        assert!(sync.store().row_by_key(key11).is_some());

        // Explicit death evidence is the only path to Gone/dead.
        assert_eq!(sync.seed_death(key11, 3, 3), InboxPush::Queued);
        let report = sync.drain_inbox(10, 3);
        assert!(report.deaths >= 1);
        assert!(sync.store().is_dead(key11));
        assert_eq!(sync.revalidate(key11, &[FactGroup::Identity], 3, 10), Revalidation::Dead);
        assert_eq!(sync.contact_key_for_native(10), Some(key10));
    }

    #[test]
    fn both_feeds_share_bounded_slice_budget_fairly() {
        let mut sync = ProjectionSync::with_defaults(ctx(9, 7));
        sync.queue_own_natives(1, false, (1..=20).map(|n| (n, 100)))
            .unwrap();
        sync.queue_contact_natives(1, false, (100..=119).map(|n| (n, 200, 3)))
            .unwrap();
        assert_eq!(sync.remaining_rows(), 40);
        let first = sync.apply_slice(10, 1);
        let own_report = first.own.expect("own slice");
        let contact_report = first.contacts.expect("contact slice");
        assert_eq!(own_report.own_applied, 5);
        assert_eq!(contact_report.contacts_applied, 5);
        assert_eq!(first.own.unwrap().examined + first.contacts.unwrap().examined, 10);
        assert!(!sync.own_active() || !sync.contacts_active() || sync.remaining_rows() == 30);
        let mut guard = 0;
        while !sync.is_idle() {
            let s = sync.apply_slice(10, 1);
            assert!(s.requested_units == 10);
            if let Some(r) = s.own {
                assert!(r.own_applied <= 5);
            }
            if let Some(r) = s.contacts {
                assert!(r.contacts_applied <= 5);
            }
            guard += 1;
            assert!(guard < 20, "both feeds must drain in bounded slices");
        }
        assert_eq!(sync.store().own_len(), 20);
        assert_eq!(sync.store().visible_len(), 20);
        // Drain when idle is explicitly deferred, not an error.
        let idle = sync.apply_slice(100, 2);
        assert!(idle.deferred && !idle.any_progress);
        let idle_budget = sync.apply_slice_for_budget(2, 1_000);
        assert!(idle_budget.deferred);
        assert!(sync.own_key_for_native(1).is_some());
    }

    #[test]
    fn context_change_cancels_inflight_and_resets_inbox_on_session_change() {
        let mut sync = ProjectionSync::with_defaults(ctx(9, 7));
        sync.queue_own_natives(1, false, (1..=20).map(|n| (n, 100)))
            .unwrap();
        let _ = sync.apply_slice(5, 1);
        assert_eq!(sync.own_pending_rows(), 15);

        // Same seat/session but rules digest changes -> generation bump and
        // in-flight feed cancelled; nothing from old generation is applied later.
        let report = sync.observe_context(ProjectionContext {
            rule_digest: 0x22,
            ..ctx(9, 7)
        });
        assert!(report.change.changed && report.change.rules_invalidated);
        assert_eq!(report.change.generation, 2);
        assert_eq!(report.cancelled_own_rows, 15);
        assert!(!report.inbox_reset);
        assert!(!sync.own_active());
        assert_eq!(sync.own_pending_rows(), 0);
        assert_eq!(sync.store().own_rows().count(), 0);
        assert_eq!(sync.store().stale_row_count(), 5);

        // Re-queue under new generation; rows receive the new context generation.
        sync.queue_own_natives(2, true, [(1, 100), (2, 100)])
            .unwrap();
        let done = sync.apply_slice(100, 2);
        assert!(done.own_done && done.own_complete);
        assert_eq!(sync.generation(), 2);
        let key = sync.own_key_for_native(1).unwrap();
        assert_eq!(sync.store().row_by_key(key).unwrap().context_generation, 2);

        // Seed an event, then switch session/seat: inbox is recreated for the
        // new session and the core quarantines the old own identity/coverage.
        let _ = sync.seed_hint(key, DirtyMask::COMBAT, 2, 2);
        assert_eq!(sync.inbox().session(), 9);
        let report = sync.observe_context(ProjectionContext {
            match_id: 1,
            session: 10,
            seat: 8,
            authority_epoch: 2,
            rule_digest: 0x22,
        });
        assert!(report.change.changed && report.change.seat_changed);
        assert!(report.inbox_reset);
        assert_eq!(sync.inbox().session(), 10);
        assert!(sync.inbox().is_empty());
        assert!(sync.store().is_continuity_gap());
        assert_eq!(sync.revalidate(key, &[FactGroup::Identity], 2, 10), Revalidation::Quarantined);
        assert!(sync.own_coverage() == Coverage::Unavailable);
        // Observing the identical context again is a no-op.
        let again = sync.observe_context_fields(1, 10, 8, 2, 0x22);
        assert!(!again.change.changed);
        assert_eq!(sync.generation(), report.change.generation);
    }

    #[test]
    fn revision_token_and_send_revalidation_fail_closed_on_changes() {
        let mut sync = ProjectionSync::with_defaults(ctx(9, 7));
        sync.queue_own_natives(5, true, [(10, 100), (11, 100)])
            .unwrap();
        let done = sync.apply_slice(100, 5);
        assert!(done.own_done && done.own_complete);
        let key = sync.own_key_for_native(10).unwrap();
        let key11 = sync.own_key_for_native(11).unwrap();
        assert!(sync.store_mut().mark_fact(key, FactGroup::Authority, FactState::Current, 5));
        assert_eq!(sync.revalidate_for_send(key, 5, 10), Revalidation::Current);
        let token = sync.revision_token(key).unwrap();
        assert_eq!(token.context_generation, 1);
        assert!(sync.cheap_revision(token));
        assert!(sync.cheap_revision_check(key, token.version, token.owner_revision));

        // Aging past max_age fails closed.
        assert!(matches!(
            sync.revalidate_for_send(key, 20, 10),
            Revalidation::Stale { group: FactGroup::Identity, .. }
        ));
        assert!(matches!(
            sync.revalidate(key, &[FactGroup::Identity], 5, 0),
            Revalidation::Current
        ));

        // A manual hold refuses Authority before final send.
        assert!(sync.store_mut().set_flags(key, 1 << 5, 6));
        assert!(matches!(
            sync.revalidate_for_send(key, 6, 10),
            Revalidation::Stale { group: FactGroup::Authority, state: FactState::Refused, .. }
        ));
        // Row version/owner revision changed -> old cheap token invalid.
        assert!(!sync.cheap_revision(token));
        let fresh = sync.revision_token(key).unwrap();
        assert!(sync.cheap_revision(fresh));

        // Authority epoch/context change hides old rows; token and keys fail.
        let report = sync.observe_context(ProjectionContext {
            authority_epoch: 2,
            ..ctx(9, 7)
        });
        assert!(report.change.authority_invalidated);
        assert!(!sync.cheap_revision(fresh));
        assert_eq!(sync.revalidate_for_send(key, 6, 10), Revalidation::Missing);
        assert_eq!(sync.own_key_for_native(10), None);
        assert_eq!(sync.revision_token(key11), None);
    }

    #[test]
    fn inbox_seeding_drain_receipts_and_overflow_gap() {
        let mut config = ProjectionConfig::default();
        config.event_capacity = 4;
        let mut sync = ProjectionSync::new(ctx(9, 7), config);
        sync.queue_own_natives(1, true, [(10, 100), (11, 100)])
            .unwrap();
        let done = sync.apply_slice(100, 1);
        assert!(done.own_done);
        let key = sync.own_key_for_native(10).unwrap();

        // Dirty hint seeds and drains into the row dirty mask.
        assert_eq!(sync.seed_hint(key, DirtyMask::COMBAT, 1, 1), InboxPush::Queued);
        let report = sync.drain_inbox(10, 1);
        assert!(report.dirtied >= 1);
        assert!(sync.store().row_by_key(key).unwrap().dirty.contains(DirtyMask::COMBAT));

        // Owner change and receipt seeding; receipt archive/duplicate handling.
        assert_eq!(sync.seed_owner_changed(key, 42, 2, 2), InboxPush::Queued);
        assert_eq!(sync.seed_receipt(key, 3, 99, 2, 2), InboxPush::Queued);
        let report = sync.drain_inbox(10, 2);
        assert!(report.owner_changes >= 1);
        assert!(report.receipts >= 1);
        assert_eq!(sync.store().row_by_key(key).unwrap().owner, 42);
        // Same issuer+ticket is rejected as duplicate even after drain.
        assert_eq!(sync.seed_receipt(key, 3, 99, 3, 3), InboxPush::DuplicateTicket);
        assert_eq!(sync.seed_receipt(key, 3, 100, 3, 3), InboxPush::Queued);
        let _ = sync.drain_inbox(10, 3);

        // Visibility loss on a contact is LastKnown (Hidden), not dead.
        sync.queue_contact_natives(4, true, [(50, 200, 3)]).unwrap();
        let _ = sync.apply_slice(100, 4);
        let ckey = sync.contact_key_for_native(50).unwrap();
        assert_eq!(sync.seed_visibility_lost(ckey, 4, 4), InboxPush::Queued);
        let _ = sync.drain_inbox(10, 4);
        assert_eq!(sync.store().row_by_key(ckey).unwrap().visibility, Visibility::Hidden);
        assert!(!sync.store().is_dead(ckey));

        // Fill the bounded inbox with critical events that do not merge.
        let mut overflowed = false;
        for ticket in 200..210 {
            match sync.seed_receipt(key, 7, ticket, 5, 5) {
                InboxPush::Queued => {}
                InboxPush::OverflowGap => {
                    overflowed = true;
                    break;
                }
                other => panic!("unexpected push outcome {other:?}"),
            }
        }
        assert!(overflowed, "bounded inbox must report overflow");
        let metrics = sync.metrics();
        assert!(metrics.inbox_gap);
        assert!(metrics.inbox_overflow_dropped > 0);
        assert!(metrics.events_seeded > 0);
        assert!(sync.inbox_gap());
        assert!(sync.clear_inbox_gap_after_reconcile());
        assert!(!sync.inbox_gap());
        // Explicit death after drain removes the row and rejects later hints.
        let key11 = sync.own_key_for_native(11).unwrap();
        let _ = sync.drain_inbox(10, 5);
        assert!(sync.inbox().is_empty());
        assert_eq!(sync.seed_death(key11, 6, 6), InboxPush::Queued);
        let _ = sync.drain_inbox(10, 6);
        assert!(sync.store().is_dead(key11));
    }

    #[test]
    fn capacity_error_is_explicit_and_does_not_corrupt_feed_state() {
        let mut config = ProjectionConfig::default();
        config.own_capacity = 2;
        let mut sync = ProjectionSync::new(ctx(9, 7), config);
        // Queueing validates rows; capacity is enforced atomically on first slice.
        sync.queue_own_natives(1, true, [(1, 100), (2, 100), (3, 100)])
            .unwrap();
        let slice = sync.apply_slice(100, 1);
        assert_eq!(
            slice.own_error,
            Some(ProjectionError::CapacityExceeded(
                skylyn::core::projection::CollectionKind::OwnRoster
            ))
        );
        assert!(slice.own_done && !slice.own_complete);
        assert!(!sync.own_active());
        assert_eq!(sync.store().own_len(), 0);
        assert_eq!(sync.metrics().own_errors, 1);
        // Wrapper recovers cleanly for a legal feed within capacity.
        sync.queue_own_natives(2, true, [(1, 100), (2, 100)]).unwrap();
        let ok = sync.apply_slice(100, 2);
        assert!(ok.own_done && ok.own_complete && ok.own_error.is_none());
        assert_eq!(sync.store().own_len(), 2);
        // Invalid row is reported at queue time and leaves feed idle for retry.
        assert!(matches!(
            sync.queue_own_natives(3, false, [(0, 100)]),
            Err(SyncError::Projection(ProjectionError::InvalidPage))
        ));
        assert!(!sync.own_active());
        assert_eq!(sync.queue_own_natives(3, false, [(5, 100)]), Ok(1));
        let over = sync.apply_slice(100, 3);
        assert_eq!(
            over.own_error,
            Some(ProjectionError::CapacityExceeded(
                skylyn::core::projection::CollectionKind::OwnRoster
            ))
        );
        assert_eq!(sync.store().own_len(), 2);
        assert_eq!(sync.metrics().own_errors, 2);
    }

    #[test]
    fn metrics_snapshot_tracks_coverage_memory_and_inbox() {
        let mut sync = ProjectionSync::with_defaults(ctx(9, 7));
        let rows: Vec<(i64, i64)> = (1..=200).map(|n| (n, 100 + (n % 7))).collect();
        sync.queue_own_natives(1, false, rows).unwrap();
        let first = sync.apply_slice(100, 1);
        assert!(first.any_progress);
        let metrics = sync.metrics();
        assert_eq!(metrics.own_slices, 1);
        assert_eq!(metrics.contact_slices, 0);
        assert_eq!(metrics.coverage.own_pending_rows, 100);
        assert!(metrics.coverage.own_active);
        assert_eq!(metrics.coverage.context_generation, 1);
        assert_eq!(metrics.stats.own_upserts, 100);
        assert!(metrics.memory.own_rows >= 100);
        assert!(metrics.memory.estimated_total_bytes > 0);
        assert!(metrics.memory.estimated_total_bytes < metrics.memory.hard_limit_bytes);
        assert_eq!(metrics.inbox_len, 0);
        assert_eq!(metrics.events_seeded, 0);
        // Drain remainder; coverage stays Partial for a partial page.
        let second = sync.apply_slice(100, 1);
        assert!(second.own_done);
        let metrics = sync.metrics();
        assert_eq!(metrics.own_slices, 2);
        assert!(!metrics.coverage.own_active);
        assert_eq!(metrics.coverage.own_pending_rows, 0);
        assert!(matches!(metrics.coverage.own, Coverage::Partial { .. }));
        assert_eq!(metrics.memory.own_rows, 200);
        // Seeded dirty hints are counted and can be applied in bounded batches.
        let seeded = sync.seed_dirty_hints(1, 1, 50);
        assert!(seeded > 0);
        let metrics = sync.metrics();
        assert_eq!(metrics.events_seeded as usize, seeded);
        assert!(metrics.inbox_len > 0);
    }

    #[test]
    fn paged_own_feed_56_100_200_advances_every_frame_and_reaches_tail_actor() {
        for n in [56usize, 100, 200] {
            let mut sync = ProjectionSync::with_defaults(ctx(9, 7));
            let rows: Vec<OwnObservation> = (1..=n as i64)
                .map(|i| {
                    let mut o = OwnObservation::new(i, 100 + (i % 5));
                    o.cell = i * 4;
                    o.role = (i % 4) as u16;
                    o.group = 3;
                    o.region = 1;
                    o.flags = if i % 3 == 0 { FLAG_PRODUCER } else { 0 };
                    o
                })
                .collect();
            let page = 24usize;
            let mut idx = 0usize;
            let mut now = 10u64;
            let mut tick = 5u64;
            while idx < rows.len() {
                let end = (idx + page).min(rows.len());
                let final_page = end == rows.len();
                let after = if final_page { 0 } else { rows[end - 1].native as u64 + 1 };
                assert_eq!(
                    sync.feed_own_page(tick, after, true, rows[idx..end].to_vec(), final_page)
                        .unwrap(),
                    end - idx
                );
                assert!(sync.own_page_pending());
                assert_eq!(
                    sync.feed_own_page(tick, after, true, rows[..1].to_vec(), final_page),
                    Err(SyncError::FeedBusy)
                );
                loop {
                    let slice = sync.apply_slice(2, now);
                    assert!(slice.feed_error.is_none());
                    let feed = slice.feed.expect("paged page consumes the slice when legacy feeds idle");
                    assert!(feed.examined <= 2);
                    if feed.own_page_done {
                        let p = sync.own_progress();
                        assert_eq!(p.scope, ScanScope::OwnRoster);
                        assert_eq!((p.viewer, p.session, p.generation), (7, 9, 1));
                        assert_eq!(p.cursor, after);
                        assert_eq!(p.pages as usize, idx / page + 1);
                        assert_eq!(p.rows_seen as usize, end);
                        assert_eq!(p.started_at, 5);
                        assert_eq!(p.last_progress_at, now);
                        assert_eq!(
                            p.phase,
                            if final_page { ScanPhase::Complete } else { ScanPhase::Active }
                        );
                        break;
                    }
                    assert_eq!(sync.own_progress().phase, ScanPhase::Active);
                    now += 1;
                    tick += 1;
                }
                idx = end;
                now += 1;
                tick += 1;
            }
            assert!(sync.global_own_ready());
            assert_eq!(sync.store().own_len(), n);
            let tail = sync.own_key_for_native(n as i64).expect("tail actor in scoped view");
            let at = sync.store().row_by_key(tail).unwrap().observed_at;
            assert!(sync.store_mut().mark_fact(tail, FactGroup::Authority, FactState::Current, at));
            assert_eq!(
                sync.authority_for(ActionClass::LocalIndependent, Some(tail), at, 0),
                AuthorityVerdict::Allowed
            );
            assert_eq!(
                sync.authority_for(ActionClass::SharedResource, None, at, 0),
                AuthorityVerdict::Allowed
            );
            let views = sync.views(&ViewFilter::own().sector(n as i64 * 4 / 16).limit(64));
            assert!(views.iter().all(|v| v.context_generation == sync.generation()));
            assert_eq!(sync.views_by_keys(&[tail, tail], 4).len(), 1);
            let hotspots = sync.visible_hotspots(4);
            assert!(hotspots.is_empty());
        }
    }

    #[test]
    fn paged_partial_authority_context_reset_and_fog_denial() {
        let mut sync = ProjectionSync::with_defaults(ctx(9, 7));
        let rows: Vec<OwnObservation> = (1..=56).map(|i| OwnObservation::new(i, 100)).collect();
        sync.feed_own_page(1, 57, false, rows, true).unwrap();
        loop {
            let s = sync.apply_slice(20, 1);
            if s.feed.is_some_and(|f| f.own_page_done) {
                assert!(!s.feed.unwrap().own_complete);
                break;
            }
        }
        assert!(!sync.global_own_ready());
        assert!(matches!(sync.own_coverage(), Coverage::Partial { .. }));
        assert_eq!(sync.own_progress().phase, ScanPhase::Partial);
        let tail = sync.own_key_for_native(56).unwrap();
        assert!(sync.store_mut().mark_fact(tail, FactGroup::Authority, FactState::Current, 1));
        assert_eq!(
            sync.authority_for(ActionClass::LocalIndependent, Some(tail), 1, 0),
            AuthorityVerdict::Allowed
        );
        assert_eq!(
            sync.authority_for(ActionClass::SharedResource, None, 1, 0),
            AuthorityVerdict::DeniedCoverage
        );
        assert_eq!(
            sync.authority_for(ActionClass::RosterMutation, Some(tail), 1, 0),
            AuthorityVerdict::DeniedCoverage
        );
        // Visible contact feed: current contact actionable, fogged last-known not.
        sync.feed_contact_page_natives(1, 0, true, [(500, 200, 3), (501, 200, 3)], true)
            .unwrap();
        while sync.contacts_page_pending() {
            let _ = sync.apply_slice(10, 1);
        }
        assert!(sync.visible_complete());
        let c500 = sync.contact_key_for_native(500).unwrap();
        let c501 = sync.contact_key_for_native(501).unwrap();
        assert_eq!(
            sync.authority_for(ActionClass::LocalIndependent, Some(c500), 1, 0),
            AuthorityVerdict::Allowed
        );
        assert_eq!(sync.seed_visibility_lost(c501, 1, 1), InboxPush::Queued);
        let _ = sync.drain_inbox(10, 1);
        assert_eq!(
            sync.authority_for(ActionClass::LocalIndependent, Some(c501), 1, 0),
            AuthorityVerdict::DeniedHidden
        );
        assert!(sync.visible_views(16).iter().all(|v| v.key != c501));
        let lk = sync.last_known_views(16);
        assert_eq!(lk.len(), 1);
        assert_eq!(lk[0].key, c501);
        assert!(!lk[0].is_actionable_visible());
        assert_eq!(sync.visible_hotspots(4).len(), 1);
        // Start a complete paged own scan, drain a few rows, then invalidate context.
        sync.feed_own_page(2, 57, true, (1..=56).map(|i| OwnObservation::new(i, 100)).collect::<Vec<_>>(), true)
            .unwrap();
        let _ = sync.apply_slice(5, 2);
        assert_eq!(sync.scan_pending_rows(), 51);
        let report = sync.observe_context(ProjectionContext { rule_digest: 0x99, ..ctx(9, 7) });
        assert!(report.change.changed && report.change.rules_invalidated);
        assert_eq!(report.cancelled_own_rows, 51);
        assert!(!sync.own_scan_active() && !sync.own_page_pending());
        assert_eq!(sync.own_progress().phase, ScanPhase::Idle);
        assert_eq!(sync.own_progress().generation, report.change.generation);
        assert_eq!(sync.own_progress().pages, 0);
        assert!(!sync.global_own_ready());
        assert_eq!(
            sync.authority_for(ActionClass::SharedResource, None, 2, 0),
            AuthorityVerdict::DeniedCoverage
        );
        assert_eq!(
            sync.authority_for(ActionClass::LocalIndependent, Some(c500), 2, 0),
            AuthorityVerdict::DeniedMissing
        );
        // Next page after the barrier starts a fresh scan under the new
        // generation; the old generation never applies.
        sync.feed_own_page(
            2,
            0,
            true,
            (1..=56).map(|i| OwnObservation::new(i, 100)).collect::<Vec<_>>(),
            true,
        )
        .unwrap();
        while sync.own_page_pending() {
            let _ = sync.apply_slice(20, 2);
        }
        assert!(sync.global_own_ready());
        assert_eq!(sync.own_progress().generation, report.change.generation);
        assert_eq!(
            sync.authority_for(ActionClass::SharedResource, None, 2, 0),
            AuthorityVerdict::Allowed
        );
        // Seat change resets inbox and viewer-scoped progress.
        let seat = sync.observe_context(ProjectionContext { seat: 8, authority_epoch: 2, ..ctx(9, 8) });
        assert!(seat.change.seat_changed && seat.inbox_reset);
        assert_eq!(sync.inbox().session(), 9);
        assert_eq!(sync.own_progress().viewer, 8);
        assert!(sync.store().is_continuity_gap());
    }

    #[test]
    fn event_enqueue_overflow_isolates_actor_and_drain_applies_dirty_hold() {
        let mut config = ProjectionConfig::default();
        config.event_capacity = 2;
        let mut sync = ProjectionSync::new(ctx(9, 7), config);
        sync.feed_own_page(
            1,
            0,
            true,
            [(10, 100), (11, 100), (12, 100)]
                .map(|(n, t)| OwnObservation::new(n, t)),
            true,
        )
        .unwrap();
        while sync.own_page_pending() {
            let _ = sync.apply_slice(10, 1);
        }
        let k10 = sync.own_key_for_native(10).unwrap();
        let k11 = sync.own_key_for_native(11).unwrap();
        let k12 = sync.own_key_for_native(12).unwrap();
        for k in [k10, k11, k12] {
            assert!(sync.store_mut().mark_fact(k, FactGroup::Authority, FactState::Current, 1));
        }
        assert_eq!(
            sync.authority_for(ActionClass::SharedResource, None, 1, 0),
            AuthorityVerdict::Allowed
        );
        let rep = sync.enqueue_events(
            [
                InboxEvent::hint(2, 9, k10, DirtyMask::PRODUCTION),
                InboxEvent::new(2, 9, InboxEventKind::ManualHold, Some(k11)),
                InboxEvent::new(2, 9, InboxEventKind::Death, Some(k12)),
            ],
            2,
        );
        assert_eq!((rep.queued, rep.overflow_gap, rep.isolated_actors), (2, 1, 1));
        assert!(rep.gap && sync.inbox_gap() && sync.store().is_inbox_gap());
        // Gap denies shared/roster authority; dropped actor is isolated so even
        // a local action fails closed until re-observed.
        assert_eq!(
            sync.authority_for(ActionClass::SharedResource, None, 2, 0),
            AuthorityVerdict::DeniedGap
        );
        assert_eq!(
            sync.authority_for(ActionClass::LocalIndependent, Some(k12), 2, 0),
            AuthorityVerdict::DeniedStale
        );
        assert_eq!(
            sync.authority_for(ActionClass::LocalIndependent, Some(k10), 2, 1),
            AuthorityVerdict::Allowed
        );
        let drained = sync.drain_inbox(10, 2);
        assert_eq!(drained.processed, 2);
        assert_eq!(drained.revocations, 1);
        assert!(sync.store().authority_barrier() >= 2);
        assert!(sync.store().row_by_key(k10).unwrap().dirty.contains(DirtyMask::PRODUCTION));
        assert!(sync.dirty_count() > 0);
        // Manual hold revoked authority facts at/below tick 2.
        assert_eq!(
            sync.authority_for(ActionClass::LocalIndependent, Some(k10), 2, 0),
            AuthorityVerdict::DeniedStale
        );
        assert!(sync.clear_inbox_gap_after_reconcile());
        assert!(!sync.inbox_gap() && !sync.store().is_inbox_gap());
        assert_eq!(
            sync.authority_for(ActionClass::SharedResource, Some(k10), 2, 0),
            AuthorityVerdict::DeniedStale
        );
        let dirty = sync.take_dirty(8);
        assert!(!dirty.is_empty());
    }
}
