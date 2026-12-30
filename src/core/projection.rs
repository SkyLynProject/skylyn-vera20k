//! Persistent world projection store for SkyLyn scale workloads (architecture §3).
//!
//! Pure Rust core: per-seat/session compact dense own rows + dense visible/last-known
//! contact rows, sparse type-level rules cache, house table, incremental indexes
//! (role/group/region/sector/flags/dirty/visibility), bounded EventInbox with
//! explicit overflow Gap, deterministic ordering and chunked cleanup/reconcile.
//! No Host/SDK reads happen here; adapters feed legal observations/events and
//! Runtime revalidates cheap generation/freshness before final native reads and
//! Host admission. Hidden contacts are LastKnown, never dead; only explicit
//! lifecycle death or complete own reconcile removes an own row.

use super::{ActorId, Tick};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub const DEFAULT_OWN_CAPACITY: usize = 24_576;
pub const DEFAULT_CONTACT_CAPACITY: usize = 24_576;
pub const DEFAULT_LAST_KNOWN_CAPACITY: usize = 20_000;
pub const DEFAULT_HOUSE_CAPACITY: usize = 256;
pub const DEFAULT_EVENT_CAPACITY: usize = 1024;
pub const DEFAULT_SECTOR_CELLS: i64 = 16;
pub const MAX_ENCODED_TICK: Tick = (1u64 << 61) - 1;

pub const FLAG_IDLE: u32 = 1 << 0;
pub const FLAG_ACTIVE: u32 = 1 << 1;
pub const FLAG_PROTECTED: u32 = 1 << 2;
pub const FLAG_PRODUCER: u32 = 1 << 3;
pub const FLAG_WARNING: u32 = 1 << 4;
pub const FLAG_MANUAL_HOLD: u32 = 1 << 5;
pub const FLAG_SELECTED: u32 = 1 << 6;
pub const FLAG_GROUPED: u32 = 1 << 7;
const FLAG_BITS: [u32; 8] = [FLAG_IDLE, FLAG_ACTIVE, FLAG_PROTECTED, FLAG_PRODUCER,
    FLAG_WARNING, FLAG_MANUAL_HOLD, FLAG_SELECTED, FLAG_GROUPED];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EntityScope { Own, Contact }

/// Stable identity: scope + seat/session ActorId (session/native/incarnation).
/// The store's fixed seat context is part of the projection context; changing
/// seat/session triggers a generation barrier/quarantine. Native raw reuse with
/// a different incarnation never aliases the old key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntityKey {
    pub scope: EntityScope,
    pub id: ActorId,
}
impl EntityKey {
    pub const fn own(id: ActorId) -> Self { Self { scope: EntityScope::Own, id } }
    pub const fn contact(id: ActorId) -> Self { Self { scope: EntityScope::Contact, id } }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    OwnLive,
    Visible,
    /// Fogged/visibility-loss contact: last-known only, not confirmed dead.
    Hidden,
    /// Explicit lifecycle death/Gone only; hidden is never Gone.
    Gone,
}
impl Visibility {
    pub const fn is_own_live(self) -> bool { matches!(self, Self::OwnLive) }
    pub const fn is_visible(self) -> bool { matches!(self, Self::Visible) }
    pub const fn is_hidden(self) -> bool { matches!(self, Self::Hidden) }
    pub const fn is_gone(self) -> bool { matches!(self, Self::Gone) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FactState { Unknown, Current, LastKnown, Unsupported, Refused, Gone }
impl FactState {
    const fn code(self) -> u64 {
        match self { Self::Unknown => 0, Self::Current => 1, Self::LastKnown => 2,
            Self::Unsupported => 3, Self::Refused => 4, Self::Gone => 5 }
    }
    const fn from_code(code: u64) -> Self {
        match code { 1 => Self::Current, 2 => Self::LastKnown, 3 => Self::Unsupported,
            4 => Self::Refused, 5 => Self::Gone, _ => Self::Unknown }
    }
    pub const fn is_current(self) -> bool { matches!(self, Self::Current) }
    pub const fn allows_irreversible(self) -> bool { matches!(self, Self::Current) }
    pub const fn allows_strategic(self) -> bool {
        matches!(self, Self::Current | Self::LastKnown)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FactGroup { Identity, Authority, Kinematics, Combat, Health, Production, Hazard }
const FACT_GROUP_COUNT: usize = 7;
impl FactGroup {
    pub const ALL: [FactGroup; FACT_GROUP_COUNT] = [Self::Identity, Self::Authority,
        Self::Kinematics, Self::Combat, Self::Health, Self::Production, Self::Hazard];
    const fn index(self) -> usize { self as usize }
}

/// Packed state+tick stamp (3-bit state + 61-bit tick; simulation ticks).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct FactStamp(u64);
impl FactStamp {
    pub const UNKNOWN: Self = Self(0);
    pub fn new(state: FactState, at: Tick) -> Self {
        let tick = at.min(MAX_ENCODED_TICK);
        Self((state.code() << 61) | tick)
    }
    pub const fn state(self) -> FactState { FactState::from_code(self.0 >> 61) }
    pub const fn at(self) -> Tick { self.0 & MAX_ENCODED_TICK }
    pub fn current(at: Tick) -> Self { Self::new(FactState::Current, at) }
    pub fn last_known(at: Tick) -> Self { Self::new(FactState::LastKnown, at) }
    pub const fn is_current(self) -> bool { self.state().is_current() }
    pub fn is_current_within(self, now: Tick, max_age: Tick) -> bool {
        self.is_current() && now >= self.at() && now - self.at() <= max_age
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct DirtyMask(pub u16);
impl DirtyMask {
    pub const NONE: Self = Self(0);
    pub const IDENTITY: Self = Self(1 << 0);
    pub const OWNER: Self = Self(1 << 1);
    pub const AUTHORITY: Self = Self(1 << 2);
    pub const KINEMATICS: Self = Self(1 << 3);
    pub const COMBAT: Self = Self(1 << 4);
    pub const HEALTH: Self = Self(1 << 5);
    pub const PRODUCTION: Self = Self(1 << 6);
    pub const HAZARD: Self = Self(1 << 7);
    pub const VISIBILITY: Self = Self(1 << 8);
    pub const SELECTION: Self = Self(1 << 9);
    pub const URGENT: Self = Self(Self::IDENTITY.0 | Self::OWNER.0 | Self::AUTHORITY.0 | Self::HAZARD.0);
    pub const fn union(self, other: Self) -> Self { Self(self.0 | other.0) }
    pub const fn contains(self, other: Self) -> bool { self.0 & other.0 == other.0 }
    pub const fn intersects(self, other: Self) -> bool { self.0 & other.0 != 0 }
    pub const fn is_empty(self) -> bool { self.0 == 0 }
    pub const fn group(group: FactGroup) -> Self {
        match group {
            FactGroup::Identity => Self::IDENTITY, FactGroup::Authority => Self::AUTHORITY,
            FactGroup::Kinematics => Self::KINEMATICS, FactGroup::Combat => Self::COMBAT,
            FactGroup::Health => Self::HEALTH, FactGroup::Production => Self::PRODUCTION,
            FactGroup::Hazard => Self::HAZARD,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntityRow {
    pub key: EntityKey,
    pub ty: i64,
    pub owner: i64,
    pub cell: i64,
    pub sector: i64,
    pub role: u16,
    pub group: u32,
    pub region: u32,
    pub flags: u32,
    pub visibility: Visibility,
    pub observed_at: Tick,
    pub last_seen: Tick,
    pub owner_revision: u64,
    pub version: u64,
    pub context_generation: u64,
    pub dirty: DirtyMask,
    stamps: [FactStamp; FACT_GROUP_COUNT],
}
impl EntityRow {
    pub fn fact(&self, group: FactGroup) -> FactStamp { self.stamps[group.index()] }
    pub fn fact_state(&self, group: FactGroup) -> FactState { self.fact(group).state() }
    fn mark_fact(&mut self, group: FactGroup, stamp: FactStamp) { self.stamps[group.index()] = stamp; }
    fn make_all_last_known(&mut self) {
        for stamp in &mut self.stamps {
            if stamp.state() == FactState::Current { *stamp = FactStamp::last_known(stamp.at()); }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnObservation {
    pub native: i64,
    pub ty: i64,
    pub cell: i64,
    pub role: u16,
    pub group: u32,
    pub region: u32,
    pub flags: u32,
}
impl OwnObservation {
    pub const fn new(native: i64, ty: i64) -> Self {
        Self { native, ty, cell: 0, role: 0, group: 0, region: 0, flags: 0 }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContactObservation {
    pub native: i64,
    pub ty: i64,
    pub owner: i64,
    /// Exact Host native generation when legally available; otherwise None
    /// establishes/preserves incarnation only from continuity/lifecycle evidence.
    pub incarnation: Option<u64>,
    pub cell: i64,
    pub role: u16,
    pub group: u32,
    pub region: u32,
    pub flags: u32,
}
impl ContactObservation {
    pub const fn new(native: i64, ty: i64, owner: i64) -> Self {
        Self { native, ty, owner, incarnation: None, cell: 0, role: 0, group: 0, region: 0, flags: 0 }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProjectionContext {
    pub match_id: u64,
    pub session: u64,
    pub seat: i64,
    pub authority_epoch: u64,
    pub rule_digest: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectionConfig {
    pub own_capacity: usize,
    pub contact_capacity: usize,
    pub last_known_capacity: usize,
    pub house_capacity: usize,
    pub event_capacity: usize,
    pub sector_cells: i64,
}
impl Default for ProjectionConfig {
    fn default() -> Self {
        Self { own_capacity: DEFAULT_OWN_CAPACITY,
            contact_capacity: DEFAULT_CONTACT_CAPACITY,
            last_known_capacity: DEFAULT_LAST_KNOWN_CAPACITY,
            house_capacity: DEFAULT_HOUSE_CAPACITY,
            event_capacity: DEFAULT_EVENT_CAPACITY,
            sector_cells: DEFAULT_SECTOR_CELLS }
    }
}
impl ProjectionConfig {
    pub fn sanitized(mut self) -> Self {
        self.sector_cells = self.sector_cells.max(1);
        self.house_capacity = self.house_capacity.max(1);
        self.event_capacity = self.event_capacity.max(1);
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectionKind { OwnRoster, VisibleContacts, ContactPool, LastKnown, Houses }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionError {
    CapacityExceeded(CollectionKind),
    ClockChanged,
    InvalidPage,
    InvalidData,
    RuleDigestMismatch,
    UnknownKey,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanScope { OwnRoster, VisibleContacts }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coverage {
    Complete { at: Tick, scope: ScanScope },
    Partial { at: Tick, cursor: u64, generation: u64, scope: ScanScope },
    Truncated { at: Tick, omitted: usize, generation: u64, scope: ScanScope },
    Unavailable,
}
impl Coverage {
    pub const fn scope(self) -> Option<ScanScope> {
        match self { Self::Complete { scope, .. } | Self::Partial { scope, .. }
            | Self::Truncated { scope, .. } => Some(scope), Self::Unavailable => None }
    }
    pub const fn is_complete(self) -> bool { matches!(self, Self::Complete { .. }) }
    pub const fn is_partial(self) -> bool { matches!(self, Self::Partial { .. }) }
    pub const fn is_truncated(self) -> bool { matches!(self, Self::Truncated { .. }) }
    pub const fn at(self) -> Option<Tick> {
        match self { Self::Complete { at, .. } | Self::Partial { at, .. }
            | Self::Truncated { at, .. } => Some(at), Self::Unavailable => None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeInfo { pub class: u16, pub is_building: bool, pub power: i32, pub flags: u32 }
#[derive(Clone, Debug, Default)]
pub struct RulesCache { digest: u64, generation: u64, types: BTreeMap<i64, TypeInfo> }
impl RulesCache {
    pub fn digest(&self) -> u64 { self.digest }
    pub fn generation(&self) -> u64 { self.generation }
    pub fn len(&self) -> usize { self.types.len() }
    pub fn is_empty(&self) -> bool { self.types.is_empty() }
    pub fn get(&self, ty: i64) -> Option<&TypeInfo> { self.types.get(&ty) }
    fn invalidate(&mut self, digest: u64) {
        self.digest = digest; self.generation = self.generation.saturating_add(1);
        self.types.clear();
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HouseRelation {
    pub house: i64,
    pub ally: bool,
    pub enemy: bool,
    pub neutral: bool,
    pub public_standing: i8,
}
#[derive(Clone, Debug, Default)]
pub struct HouseTable { capacity: usize, rows: BTreeMap<i64, HouseRelation> }
impl HouseTable {
    pub fn new(capacity: usize) -> Self { Self { capacity: capacity.max(1), rows: BTreeMap::new() } }
    pub fn len(&self) -> usize { self.rows.len() }
    pub fn is_empty(&self) -> bool { self.rows.is_empty() }
    pub fn get(&self, house: i64) -> Option<&HouseRelation> { self.rows.get(&house) }
    pub fn insert(&mut self, relation: HouseRelation) -> Result<(), ProjectionError> {
        if !self.rows.contains_key(&relation.house) && self.rows.len() >= self.capacity {
            return Err(ProjectionError::CapacityExceeded(CollectionKind::Houses));
        }
        self.rows.insert(relation.house, relation); Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Revalidation {
    Current,
    /// Current+LastKnown facts are usable for strategic/coarse work only.
    LastKnownOnly { group: FactGroup, at: Tick },
    Stale { group: FactGroup, state: FactState, at: Tick },
    Missing,
    Dead,
    Quarantined,
}
impl Revalidation {
    pub const fn is_current(self) -> bool { matches!(self, Self::Current) }
    pub const fn allows_irreversible(self) -> bool { matches!(self, Self::Current) }
    pub const fn allows_strategic(self) -> bool {
        matches!(self, Self::Current | Self::LastKnownOnly { .. })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OwnCensusReport {
    pub tick: Tick,
    pub inserted: usize,
    pub updated: usize,
    pub removed: usize,
    pub reincarnated: usize,
    pub evicted_quarantined: usize,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContactScanReport {
    pub tick: Tick,
    pub upserted: usize,
    pub hidden: usize,
    pub evicted_last_known: usize,
    pub evicted_pool: usize,
    pub retired_keys: usize,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContextChangeReport {
    pub changed: bool,
    pub generation: u64,
    pub seat_changed: bool,
    pub rules_invalidated: bool,
    pub authority_invalidated: bool,
    pub stale_rows: usize,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CleanupReport { pub examined: usize, pub removed: usize, pub scan_complete: bool }
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InboxApplyReport {
    pub processed: usize, pub deaths: usize, pub owner_changes: usize,
    pub hidden: usize, pub revocations: usize, pub dirtied: usize,
    pub continuity_gaps: usize, pub receipts: usize,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProjectionStats {
    pub own_upserts: u64, pub own_removed: u64, pub own_reincarnated: u64,
    pub contact_upserts: u64, pub contacts_hidden: u64, pub contacts_dead: u64,
    pub last_known_evicted: u64, pub retired_keys: u64, pub capacity_rejections: u64,
    pub rule_batches: u64, pub rule_types: u64, pub context_changes: u64,
    pub dirty_marked: u64, pub dirty_taken: u64, pub events_applied: u64,
    pub stale_rows_removed: u64,
}

pub const SOFT_MEMORY_LIMIT_BYTES: usize = 20 * 1024 * 1024;
pub const HARD_MEMORY_LIMIT_BYTES: usize = 24 * 1024 * 1024;
pub const DEFAULT_SLICE_UNITS: usize = 100;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryReport {
    pub own_rows: usize,
    pub contact_rows: usize,
    pub visible: usize,
    pub hidden: usize,
    pub dirty: usize,
    pub sector_buckets: usize,
    pub dead_keys: usize,
    pub row_size: usize,
    pub row_bytes: usize,
    pub index_entries: usize,
    pub estimated_total_bytes: usize,
    pub soft_limit_bytes: usize,
    pub hard_limit_bytes: usize,
}

#[derive(Default)]
struct DensePool { rows: Vec<EntityRow>, index: BTreeMap<i64, usize> }
impl DensePool {
    fn len(&self) -> usize { self.rows.len() }
    fn get(&self, key: EntityKey) -> Option<&EntityRow> {
        let &slot = self.index.get(&key.id.native)?;
        let row = self.rows.get(slot)?;
        (row.key == key).then_some(row)
    }
    fn get_mut(&mut self, key: EntityKey) -> Option<&mut EntityRow> {
        let &slot = self.index.get(&key.id.native)?;
        let row = self.rows.get_mut(slot)?;
        (row.key == key).then_some(row)
    }
    fn get_native(&self, native: i64) -> Option<&EntityRow> {
        self.index.get(&native).and_then(|&slot| self.rows.get(slot))
    }
    fn insert_new(&mut self, row: EntityRow) {
        let native = row.key.id.native;
        debug_assert!(!self.index.contains_key(&native));
        self.index.insert(native, self.rows.len());
        self.rows.push(row);
    }
    fn remove_native(&mut self, native: i64) -> Option<EntityRow> {
        let slot = self.index.remove(&native)?;
        let removed = self.rows.swap_remove(slot);
        if slot < self.rows.len() {
            self.index.insert(self.rows[slot].key.id.native, slot);
        }
        Some(removed)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct RowIndex {
    role: u16, group: u32, region: u32, sector: i64, flags: u32,
    visibility: Visibility, dirty: DirtyMask,
}
impl RowIndex {
    fn of(row: &EntityRow) -> Self {
        Self { role: row.role, group: row.group, region: row.region, sector: row.sector,
            flags: row.flags, visibility: row.visibility, dirty: row.dirty }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum DirtyClass { None, Normal, Urgent }
fn dirty_class(mask: DirtyMask) -> DirtyClass {
    if mask.is_empty() { DirtyClass::None }
    else if mask.intersects(DirtyMask::URGENT) { DirtyClass::Urgent }
    else { DirtyClass::Normal }
}
fn set_remove<K: Ord + Copy>(map: &mut BTreeMap<K, BTreeSet<EntityKey>>, k: K, key: EntityKey) {
    if let Some(set) = map.get_mut(&k) {
        set.remove(&key);
        if set.is_empty() { map.remove(&k); }
    }
}
fn set_add<K: Ord + Copy>(map: &mut BTreeMap<K, BTreeSet<EntityKey>>, k: K, key: EntityKey) {
    map.entry(k).or_default().insert(key);
}

pub struct ProjectionStore {
    context: ProjectionContext,
    config: ProjectionConfig,
    generation: u64,
    authority_barrier: Tick,
    continuity_gap: bool,
    next_incarnation: u64,
    own_identity: BTreeMap<i64, (u64, i64)>,
    last_own_complete: Option<Tick>,
    last_visible_complete: Option<Tick>,
    last_accept_tick: Option<Tick>,
    own: DensePool,
    contacts: DensePool,
    visible_keys: BTreeSet<EntityKey>,
    hidden_keys: BTreeSet<EntityKey>,
    dead_keys: BTreeSet<EntityKey>,
    by_role: BTreeMap<u16, BTreeSet<EntityKey>>,
    by_group: BTreeMap<u32, BTreeSet<EntityKey>>,
    by_region: BTreeMap<u32, BTreeSet<EntityKey>>,
    by_sector: BTreeMap<i64, BTreeSet<EntityKey>>,
    by_flag: BTreeMap<u32, BTreeSet<EntityKey>>,
    dirty_high: BTreeSet<EntityKey>,
    dirty_normal: BTreeSet<EntityKey>,
    own_coverage: Coverage,
    visible_coverage: Coverage,
    rules: RulesCache,
    houses: HouseTable,
    stats: ProjectionStats,
}

impl ProjectionStore {
    pub fn new(context: ProjectionContext, config: ProjectionConfig) -> Self {
        let config = config.sanitized();
        let event_capacity = config.event_capacity;
        let house_capacity = config.house_capacity;
        let _ = event_capacity;
        Self {
            context, config, generation: 1, authority_barrier: 0, continuity_gap: false,
            next_incarnation: 1, own_identity: BTreeMap::new(),
            last_own_complete: None, last_visible_complete: None, last_accept_tick: None,
            own: DensePool::default(), contacts: DensePool::default(),
            visible_keys: BTreeSet::new(), hidden_keys: BTreeSet::new(), dead_keys: BTreeSet::new(),
            by_role: BTreeMap::new(), by_group: BTreeMap::new(), by_region: BTreeMap::new(),
            by_sector: BTreeMap::new(), by_flag: BTreeMap::new(),
            dirty_high: BTreeSet::new(), dirty_normal: BTreeSet::new(),
            own_coverage: Coverage::Unavailable, visible_coverage: Coverage::Unavailable,
            rules: RulesCache::default(), houses: HouseTable::new(house_capacity),
            stats: ProjectionStats::default(),
        }
    }
    pub fn context(&self) -> ProjectionContext { self.context }
    pub fn config(&self) -> ProjectionConfig { self.config }
    pub fn generation(&self) -> u64 { self.generation }
    pub fn stats(&self) -> ProjectionStats { self.stats }
    pub fn rules(&self) -> &RulesCache { &self.rules }
    pub fn houses(&self) -> &HouseTable { &self.houses }
    pub fn houses_mut(&mut self) -> &mut HouseTable { &mut self.houses }
    pub fn own_coverage(&self) -> Coverage { self.own_coverage }
    pub fn visible_coverage(&self) -> Coverage { self.visible_coverage }
    pub fn own_len(&self) -> usize { self.own.len() }
    pub fn contact_len(&self) -> usize { self.contacts.len() }
    pub fn visible_len(&self) -> usize { self.visible_keys.len() }
    pub fn hidden_len(&self) -> usize { self.hidden_keys.len() }
    pub fn is_continuity_gap(&self) -> bool { self.continuity_gap }
    pub fn authority_barrier(&self) -> Tick { self.authority_barrier }
    pub fn own_complete_empty(&self) -> bool {
        matches!(self.own_coverage, Coverage::Complete { scope: ScanScope::OwnRoster, .. })
            && self.own.len() == 0
    }
    pub fn visible_complete_empty(&self) -> bool {
        matches!(self.visible_coverage, Coverage::Complete { scope: ScanScope::VisibleContacts, .. })
            && self.visible_keys.is_empty()
    }

    fn sector_of(&self, cell: i64) -> i64 { cell.div_euclid(self.config.sector_cells) }
    fn check_tick(&self, tick: Tick) -> Result<(), ProjectionError> {
        if self.last_accept_tick.is_some_and(|t| tick < t) {
            return Err(ProjectionError::ClockChanged);
        }
        if tick > MAX_ENCODED_TICK { return Err(ProjectionError::InvalidData); }
        Ok(())
    }
    fn note_tick(&mut self, tick: Tick) { self.last_accept_tick = Some(tick); }
    fn next_inc(&mut self) -> u64 {
        let id = self.next_incarnation;
        self.next_incarnation = self.next_incarnation.saturating_add(1);
        id
    }

    fn active_indexed(scope: EntityScope, visibility: Visibility) -> bool {
        scope == EntityScope::Own || visibility == Visibility::Visible
    }
    fn index_attach(&mut self, key: EntityKey, scope: EntityScope, idx: RowIndex,
        visibility: Visibility) {
        if scope == EntityScope::Contact {
            match visibility {
                Visibility::Visible => { self.visible_keys.insert(key); }
                Visibility::Hidden => { self.hidden_keys.insert(key); }
                _ => {}
            }
        }
        // LastKnown/Gone contacts never enter active role/group/region/spatial/
        // flag/dirty indexes; they remain in the dense pool + hidden index only.
        if !Self::active_indexed(scope, visibility) { return; }
        set_add(&mut self.by_role, idx.role, key);
        set_add(&mut self.by_group, idx.group, key);
        set_add(&mut self.by_region, idx.region, key);
        set_add(&mut self.by_sector, idx.sector, key);
        for &bit in &FLAG_BITS {
            if idx.flags & bit != 0 { set_add(&mut self.by_flag, bit, key); }
        }
        if !idx.dirty.is_empty() {
            if idx.dirty.intersects(DirtyMask::URGENT) { self.dirty_high.insert(key); }
            else { self.dirty_normal.insert(key); }
        }
    }
    fn index_detach(&mut self, key: EntityKey, scope: EntityScope, idx: RowIndex,
        visibility: Visibility) {
        if scope == EntityScope::Contact {
            self.visible_keys.remove(&key);
            self.hidden_keys.remove(&key);
        }
        if !Self::active_indexed(scope, visibility) { return; }
        set_remove(&mut self.by_role, idx.role, key);
        set_remove(&mut self.by_group, idx.group, key);
        set_remove(&mut self.by_region, idx.region, key);
        set_remove(&mut self.by_sector, idx.sector, key);
        for &bit in &FLAG_BITS {
            if idx.flags & bit != 0 { set_remove(&mut self.by_flag, bit, key); }
        }
        self.dirty_high.remove(&key);
        self.dirty_normal.remove(&key);
    }
    fn index_add(&mut self, row: &EntityRow) {
        let idx = RowIndex::of(row);
        self.index_attach(row.key, row.key.scope, idx, row.visibility);
    }
    fn index_remove(&mut self, row: &EntityRow) {
        let idx = RowIndex::of(row);
        self.index_detach(row.key, row.key.scope, idx, row.visibility);
    }
    fn reindex(&mut self, key: EntityKey, old: RowIndex, new: RowIndex) {
        // Diff only changed memberships. Row updates are frequent (kinematics/
        // flags) and full BTreeSet detach+reattach on every update dominates guest
        // wasm fuel; unchanged rows now skip all index operations.
        if old == new { return; }
        let scope = key.scope;
        if scope == EntityScope::Contact && old.visibility != new.visibility {
            match old.visibility {
                Visibility::Visible => { self.visible_keys.remove(&key); }
                Visibility::Hidden => { self.hidden_keys.remove(&key); }
                _ => {}
            }
            match new.visibility {
                Visibility::Visible => { self.visible_keys.insert(key); }
                Visibility::Hidden => { self.hidden_keys.insert(key); }
                _ => {}
            }
        }
        let old_active = Self::active_indexed(scope, old.visibility);
        let new_active = Self::active_indexed(scope, new.visibility);
        if old_active && new_active {
            if old.role != new.role {
                set_remove(&mut self.by_role, old.role, key);
                set_add(&mut self.by_role, new.role, key);
            }
            if old.group != new.group {
                set_remove(&mut self.by_group, old.group, key);
                set_add(&mut self.by_group, new.group, key);
            }
            if old.region != new.region {
                set_remove(&mut self.by_region, old.region, key);
                set_add(&mut self.by_region, new.region, key);
            }
            if old.sector != new.sector {
                set_remove(&mut self.by_sector, old.sector, key);
                set_add(&mut self.by_sector, new.sector, key);
            }
            let removed_flags = old.flags & !new.flags;
            let added_flags = new.flags & !old.flags;
            if removed_flags | added_flags != 0 {
                for &bit in &FLAG_BITS {
                    if removed_flags & bit != 0 { set_remove(&mut self.by_flag, bit, key); }
                    if added_flags & bit != 0 { set_add(&mut self.by_flag, bit, key); }
                }
            }
            let old_dirty = dirty_class(old.dirty);
            let new_dirty = dirty_class(new.dirty);
            if old_dirty != new_dirty {
                match old_dirty {
                    DirtyClass::Urgent => { self.dirty_high.remove(&key); }
                    DirtyClass::Normal => { self.dirty_normal.remove(&key); }
                    DirtyClass::None => {}
                }
                match new_dirty {
                    DirtyClass::Urgent => { self.dirty_high.insert(key); }
                    DirtyClass::Normal => { self.dirty_normal.insert(key); }
                    DirtyClass::None => {}
                }
            }
        } else if old_active || new_active {
            // Entering or leaving the active index surface (e.g. visible<->hidden
            // contacts): detach old, then attach new.
            if old_active {
                set_remove(&mut self.by_role, old.role, key);
                set_remove(&mut self.by_group, old.group, key);
                set_remove(&mut self.by_region, old.region, key);
                set_remove(&mut self.by_sector, old.sector, key);
                for &bit in &FLAG_BITS {
                    if old.flags & bit != 0 { set_remove(&mut self.by_flag, bit, key); }
                }
                self.dirty_high.remove(&key);
                self.dirty_normal.remove(&key);
            }
            if new_active {
                set_add(&mut self.by_role, new.role, key);
                set_add(&mut self.by_group, new.group, key);
                set_add(&mut self.by_region, new.region, key);
                set_add(&mut self.by_sector, new.sector, key);
                for &bit in &FLAG_BITS {
                    if new.flags & bit != 0 { set_add(&mut self.by_flag, bit, key); }
                }
                match dirty_class(new.dirty) {
                    DirtyClass::Urgent => { self.dirty_high.insert(key); }
                    DirtyClass::Normal => { self.dirty_normal.insert(key); }
                    DirtyClass::None => {}
                }
            }
        }
    }
    fn remove_row(&mut self, scope: EntityScope, native: i64) -> Option<EntityRow> {
        let removed = match scope {
            EntityScope::Own => self.own.remove_native(native),
            EntityScope::Contact => self.contacts.remove_native(native),
        }?;
        self.index_remove(&removed);
        Some(removed)
    }
    fn row_ref(&self, key: EntityKey) -> Option<&EntityRow> {
        let row = match key.scope {
            EntityScope::Own => self.own.get(key),
            EntityScope::Contact => self.contacts.get(key),
        }?;
        (row.context_generation == self.generation).then_some(row)
    }
    pub fn row_by_key(&self, key: EntityKey) -> Option<&EntityRow> { self.row_ref(key) }
    pub fn row_by_native(&self, scope: EntityScope, native: i64) -> Option<&EntityRow> {
        let row = match scope {
            EntityScope::Own => self.own.get_native(native),
            EntityScope::Contact => self.contacts.get_native(native),
        }?;
        (row.context_generation == self.generation).then_some(row)
    }
    pub fn is_dead(&self, key: EntityKey) -> bool {
        self.dead_keys.contains(&key) || self.row_ref(key).is_some_and(|r| r.visibility.is_gone())
    }
    pub fn visibility(&self, key: EntityKey) -> Option<Visibility> {
        if let Some(row) = self.row_ref(key) { return Some(row.visibility); }
        self.dead_keys.contains(&key).then_some(Visibility::Gone)
    }
    pub fn keys_by_role(&self, role: u16) -> impl Iterator<Item = EntityKey> + '_ {
        self.by_role.get(&role).into_iter().flatten().copied()
    }
    pub fn keys_by_group(&self, group: u32) -> impl Iterator<Item = EntityKey> + '_ {
        self.by_group.get(&group).into_iter().flatten().copied()
    }
    pub fn keys_by_region(&self, region: u32) -> impl Iterator<Item = EntityKey> + '_ {
        self.by_region.get(&region).into_iter().flatten().copied()
    }
    pub fn keys_in_sector(&self, sector: i64) -> impl Iterator<Item = EntityKey> + '_ {
        self.by_sector.get(&sector).into_iter().flatten().copied()
    }
    pub fn keys_with_flag(&self, flag: u32) -> impl Iterator<Item = EntityKey> + '_ {
        self.by_flag.get(&flag).into_iter().flatten().copied()
    }
    pub fn visible_keys(&self) -> impl Iterator<Item = EntityKey> + '_ { self.visible_keys.iter().copied() }
    pub fn hidden_keys(&self) -> impl Iterator<Item = EntityKey> + '_ { self.hidden_keys.iter().copied() }
    pub fn own_keys(&self) -> impl Iterator<Item = EntityKey> + '_ {
        self.own.rows.iter().filter(|r| r.context_generation == self.generation).map(|r| r.key)
    }
    pub fn contact_rows(&self) -> impl Iterator<Item = &EntityRow> {
        self.contacts.rows.iter().filter(|r| r.context_generation == self.generation)
    }
    pub fn own_rows(&self) -> impl Iterator<Item = &EntityRow> {
        self.own.rows.iter().filter(|r| r.context_generation == self.generation)
    }
    pub fn stale_row_count(&self) -> usize {
        self.own.rows.iter().filter(|r| r.context_generation != self.generation).count()
            + self.contacts.rows.iter().filter(|r| r.context_generation != self.generation).count()
    }
    pub fn dead_key_count(&self) -> usize { self.dead_keys.len() }
    /// Deterministic memory breakdown (row bytes + estimated index/allocator
    /// overhead). Small seats grow on demand; 20k own + 20k contacts stays under
    /// the 24 MiB hard / 20 MiB soft targets after dirty refresh is drained.
    pub fn memory_report(&self) -> MemoryReport {
        let count_sets = |m: &BTreeMap<u32, BTreeSet<EntityKey>>| -> usize {
            m.values().map(|s| s.len()).sum()
        };
        let index_entries = self.by_role.values().map(|s| s.len()).sum::<usize>()
            + self.by_group.values().map(|s| s.len()).sum::<usize>()
            + self.by_region.values().map(|s| s.len()).sum::<usize>()
            + self.by_sector.values().map(|s| s.len()).sum::<usize>()
            + count_sets(&self.by_flag)
            + self.dirty_high.len() + self.dirty_normal.len()
            + self.visible_keys.len() + self.hidden_keys.len();
        let row_size = std::mem::size_of::<EntityRow>();
        let row_bytes = (self.own.len() + self.contacts.len()).saturating_mul(row_size);
        let native_entries = self.own.len() + self.contacts.len();
        let estimated_total_bytes = row_bytes
            .saturating_add(index_entries.saturating_mul(56))
            .saturating_add(native_entries.saturating_mul(48))
            .saturating_add(self.dead_keys.len().saturating_mul(32));
        MemoryReport {
            own_rows: self.own.len(), contact_rows: self.contacts.len(),
            visible: self.visible_keys.len(), hidden: self.hidden_keys.len(),
            dirty: self.dirty_count(), sector_buckets: self.by_sector.len(),
            dead_keys: self.dead_keys.len(), row_size, row_bytes, index_entries,
            estimated_total_bytes, soft_limit_bytes: SOFT_MEMORY_LIMIT_BYTES,
            hard_limit_bytes: HARD_MEMORY_LIMIT_BYTES,
        }
    }

    fn dirty_sets_clear(&mut self, key: EntityKey) {
        self.dirty_high.remove(&key);
        self.dirty_normal.remove(&key);
    }
    pub fn set_dirty(&mut self, key: EntityKey, mask: DirtyMask) -> bool {
        let Some(row) = self.row_ref(key).cloned() else { return false; };
        let old = RowIndex::of(&row);
        let Some(target) = (match key.scope { EntityScope::Own => self.own.get_mut(key),
            EntityScope::Contact => self.contacts.get_mut(key) }) else { return false; };
        target.dirty = target.dirty.union(mask);
        let new = RowIndex::of(target);
        self.reindex(key, old, new);
        self.stats.dirty_marked = self.stats.dirty_marked.saturating_add(1);
        true
    }
    pub fn take_dirty(&mut self, max: usize) -> Vec<EntityKey> {
        let mut out = Vec::new();
        while out.len() < max {
            let next = self.dirty_high.iter().next().copied()
                .or_else(|| self.dirty_normal.iter().next().copied());
            let Some(key) = next else { break; };
            self.dirty_sets_clear(key);
            if let Some(row) = match key.scope { EntityScope::Own => self.own.get_mut(key),
                EntityScope::Contact => self.contacts.get_mut(key) } {
                row.dirty = DirtyMask::NONE;
                row.version = row.version.saturating_add(1);
                out.push(key);
            }
            self.stats.dirty_taken = self.stats.dirty_taken.saturating_add(1);
        }
        out
    }
    pub fn dirty_count(&self) -> usize { self.dirty_high.len() + self.dirty_normal.len() }
    pub fn dirty_urgent_count(&self) -> usize { self.dirty_high.len() }

    fn upsert_own_row(&mut self, key: EntityKey, obs: &OwnObservation, tick: Tick)
        -> Result<(bool, bool), ProjectionError> {
        let sector = self.sector_of(obs.cell);
        if let Some(row) = self.own.get_mut(key) {
            let old = RowIndex::of(row);
            let changed = row.cell != obs.cell || row.role != obs.role || row.group != obs.group
                || row.region != obs.region || row.flags != obs.flags || row.ty != obs.ty
                || row.sector != sector;
            row.ty = obs.ty; row.owner = self.context.seat; row.cell = obs.cell;
            row.sector = sector; row.role = obs.role; row.group = obs.group;
            row.region = obs.region; row.flags = obs.flags; row.visibility = Visibility::OwnLive;
            row.observed_at = tick; row.last_seen = tick; row.context_generation = self.generation;
            row.mark_fact(FactGroup::Identity, FactStamp::current(tick));
            row.mark_fact(FactGroup::Kinematics, FactStamp::current(tick));
            row.dirty = DirtyMask::IDENTITY;
            if changed { row.version = row.version.saturating_add(1); }
            let new = RowIndex::of(row);
            if old != new { self.reindex(key, old, new); }
            self.stats.own_upserts = self.stats.own_upserts.saturating_add(1);
            Ok((true, false))
        } else {
            if self.own.len() >= self.config.own_capacity {
                self.stats.capacity_rejections = self.stats.capacity_rejections.saturating_add(1);
                return Err(ProjectionError::CapacityExceeded(CollectionKind::OwnRoster));
            }
            let mut row = EntityRow {
                key, ty: obs.ty, owner: self.context.seat, cell: obs.cell, sector,
                role: obs.role, group: obs.group, region: obs.region, flags: obs.flags,
                visibility: Visibility::OwnLive, observed_at: tick, last_seen: tick,
                owner_revision: 1, version: 1, context_generation: self.generation,
                dirty: DirtyMask::IDENTITY, stamps: [FactStamp::UNKNOWN; FACT_GROUP_COUNT],
            };
            row.mark_fact(FactGroup::Identity, FactStamp::current(tick));
            row.mark_fact(FactGroup::Kinematics, FactStamp::current(tick));
            self.index_add(&row);
            self.own.insert_new(row);
            self.stats.own_upserts = self.stats.own_upserts.saturating_add(1);
            Ok((false, true))
        }
    }

    /// Complete own census (same identity semantics as IdentityLedger): tick must
    /// increase, same native+type preserves ActorId, a continuity gap or changed
    /// type reallocates a fresh incarnation, absence in a complete census removes
    /// the old own row. Never silently drops own rows on capacity: returns
    /// CapacityExceeded without mutating and preserves every live own row.
    pub fn apply_own_census(&mut self, tick: Tick, rows: &[OwnObservation])
        -> Result<OwnCensusReport, ProjectionError> {
        if self.last_own_complete.is_some_and(|t| tick <= t) {
            return Err(ProjectionError::ClockChanged);
        }
        self.check_tick(tick)?;
        if rows.len() > self.config.own_capacity {
            self.stats.capacity_rejections = self.stats.capacity_rejections.saturating_add(1);
            return Err(ProjectionError::CapacityExceeded(CollectionKind::OwnRoster));
        }
        let mut seen = BTreeSet::new();
        for row in rows {
            if row.native == 0 || row.ty == 0 || !seen.insert(row.native) {
                return Err(ProjectionError::InvalidPage);
            }
        }
        self.note_tick(tick);
        let mut identities = BTreeMap::new();
        let mut next = self.next_incarnation;
        for obs in rows {
            let prior = if self.continuity_gap { None } else {
                self.own_identity.get(&obs.native).copied()
                    .filter(|&(_, ty)| ty == obs.ty)
            };
            let incarnation = match prior {
                Some((inc, _)) => inc,
                None => { let inc = next; next = next.saturating_add(1); inc },
            };
            identities.insert(obs.native, (incarnation, obs.ty));
        }
        let old_keys: Vec<EntityKey> = self.own.rows.iter().map(|r| r.key).collect();
        let mut report = OwnCensusReport { tick, ..OwnCensusReport::default() };
        // Remove rows whose native disappeared or whose incarnation changed.
        for key in old_keys {
            let keep = identities.get(&key.id.native)
                .is_some_and(|&(inc, _)| inc == key.id.incarnation);
            if !keep {
                if let Some(removed) = self.remove_row(EntityScope::Own, key.id.native) {
                    if identities.contains_key(&key.id.native) { report.reincarnated += 1; }
                    else { report.removed += 1; }
                    let _ = removed;
                }
            }
        }
        for obs in rows {
            let (inc, _) = identities[&obs.native];
            let key = EntityKey::own(ActorId { session: self.context.session,
                native: obs.native, incarnation: inc });
            let (updated, inserted) = self.upsert_own_row(key, obs, tick)?;
            if updated { report.updated += 1; } else if inserted { report.inserted += 1; }
        }
        self.own_identity = identities;
        self.next_incarnation = next;
        self.continuity_gap = false;
        self.last_own_complete = Some(tick);
        self.own_coverage = Coverage::Complete { at: tick, scope: ScanScope::OwnRoster };
        self.stats.own_removed = self.stats.own_removed.saturating_add(report.removed as u64);
        self.stats.own_reincarnated = self.stats.own_reincarnated.saturating_add(report.reincarnated as u64);
        Ok(report)
    }

    /// Partial own roster page: positive upsert only; never removes absent own
    /// rows and never claims Complete. Capacity overflow is explicit and atomic
    /// for a page (no silently dropped own row).
    pub fn observe_own_partial(&mut self, tick: Tick, generation: u64, cursor: u64,
        rows: &[OwnObservation]) -> Result<OwnCensusReport, ProjectionError> {
        self.check_tick(tick)?;
        let mut seen = BTreeSet::new();
        for row in rows {
            if row.native == 0 || row.ty == 0 || !seen.insert(row.native) {
                return Err(ProjectionError::InvalidPage);
            }
        }
        self.observe_own_prevalidated(tick, generation, cursor, rows)
    }
    /// Batch fast path: caller validated non-zero unique natives for the whole
    /// feed. Avoids per-slice duplicate BTreeSet and work-vector allocations;
    /// capacity is preflighted only when the page could actually approach it.
    fn observe_own_prevalidated(&mut self, tick: Tick, generation: u64, cursor: u64,
        rows: &[OwnObservation]) -> Result<OwnCensusReport, ProjectionError> {
        self.check_tick(tick)?;
        if self.own.len() + rows.len() > self.config.own_capacity {
            let mut new_count = 0usize;
            for obs in rows {
                if !self.own.index.contains_key(&obs.native) { new_count += 1; }
            }
            if self.own.len() + new_count > self.config.own_capacity {
                self.stats.capacity_rejections = self.stats.capacity_rejections.saturating_add(1);
                return Err(ProjectionError::CapacityExceeded(CollectionKind::OwnRoster));
            }
        }
        self.note_tick(tick);
        let mut report = OwnCensusReport { tick, ..OwnCensusReport::default() };
        for obs in rows {
            let existing = self.own.get_native(obs.native)
                .map(|r| (r.key.id.incarnation, r.ty));
            let (inc, replace) = match existing {
                Some((inc, ty)) if !self.continuity_gap && inc != 0 && ty == obs.ty => (inc, false),
                Some(_) => (0u64, true),
                None => (0u64, false),
            };
            let incarnation = if inc != 0 { inc } else { self.next_inc() };
            if replace {
                if let Some(old) = self.remove_row(EntityScope::Own, obs.native) {
                    let _ = old;
                    report.reincarnated += 1;
                }
            }
            let key = EntityKey::own(ActorId { session: self.context.session,
                native: obs.native, incarnation });
            let (updated, inserted) = self.upsert_own_row(key, obs, tick)?;
            if updated { report.updated += 1; } else if inserted { report.inserted += 1; }
            if !self.continuity_gap {
                self.own_identity.insert(obs.native, (incarnation, obs.ty));
            }
        }
        self.own_coverage = Coverage::Partial { at: tick, cursor, generation,
            scope: ScanScope::OwnRoster };
        Ok(report)
    }

    fn contact_key_for(&mut self, obs: &ContactObservation) -> (EntityKey, Option<EntityKey>) {
        let existing = self.contacts.get_native(obs.native).map(|r| (r.key, r.ty, r.owner, r.visibility));
        let incarnation = if let Some(g) = obs.incarnation.filter(|&g| g > 0) {
            g
        } else if let Some((key, ty, owner, vis)) = existing {
            if vis != Visibility::Gone && ty == obs.ty && owner == obs.owner { key.id.incarnation }
            else if self.dead_keys.contains(&key) { self.next_inc() }
            else { self.next_inc() }
        } else { self.next_inc() };
        let key = EntityKey::contact(ActorId { session: self.context.session,
            native: obs.native, incarnation });
        let old = existing.and_then(|(k, _, _, _)| (k != key).then_some(k));
        (key, old)
    }
    fn evict_oldest_hidden(&mut self) -> bool {
        let victim = self.hidden_keys.iter().copied().min_by_key(|&k| {
            let row = self.contacts.get(k);
            (row.map_or(0, |r| r.last_seen), k)
        });
        let Some(key) = victim else { return false; };
        if self.remove_row(EntityScope::Contact, key.id.native).is_some() {
            self.stats.last_known_evicted = self.stats.last_known_evicted.saturating_add(1);
            true
        } else { false }
    }
    fn mark_contact_hidden(&mut self, key: EntityKey, tick: Tick) -> bool {
        let Some(row) = self.contacts.get_mut(key) else { return false; };
        if row.visibility != Visibility::Visible { return false; }
        let old = RowIndex::of(row);
        row.visibility = Visibility::Hidden;
        row.make_all_last_known();
        row.mark_fact(FactGroup::Identity, FactStamp::last_known(row.observed_at.min(tick)));
        row.dirty = row.dirty.union(DirtyMask::VISIBILITY);
        row.version = row.version.saturating_add(1);
        let new = RowIndex::of(row);
        let _ = row;
        self.reindex(key, old, new);
        self.stats.contacts_hidden = self.stats.contacts_hidden.saturating_add(1);
        true
    }
    fn enforce_last_known_cap(&mut self) -> usize {
        let mut evicted = 0usize;
        while self.hidden_keys.len() > self.config.last_known_capacity {
            if !self.evict_oldest_hidden() { break; }
            evicted += 1;
        }
        evicted
    }

    fn validate_visible_rows(rows: &[ContactObservation])
        -> Result<BTreeSet<i64>, ProjectionError> {
        let mut seen = BTreeSet::new();
        for row in rows {
            if row.native == 0 || row.ty == 0 || row.owner == 0 || !seen.insert(row.native) {
                return Err(ProjectionError::InvalidData);
            }
        }
        Ok(seen)
    }
    fn apply_visible_rows_prevalidated(&mut self, tick: Tick, rows: &[ContactObservation])
        -> Result<ContactScanReport, ProjectionError> {
        // Preflight capacity/new-row accounting so overflow is atomic/explicit.
        let mut new_natives = 0usize;
        if self.contacts.len() + rows.len() > self.config.contact_capacity {
            for obs in rows {
                if !self.contacts.index.contains_key(&obs.native) { new_natives += 1; }
            }
        }
        let need_free = (self.contacts.len() + new_natives).saturating_sub(self.config.contact_capacity);
        if need_free > self.hidden_keys.len() {
            self.stats.capacity_rejections = self.stats.capacity_rejections.saturating_add(1);
            return Err(ProjectionError::CapacityExceeded(CollectionKind::ContactPool));
        }
        let mut report = ContactScanReport { tick, ..ContactScanReport::default() };
        for _ in 0..need_free {
            if self.evict_oldest_hidden() { report.evicted_pool += 1; }
        }
        for obs in rows {
            let (key, old_key) = self.contact_key_for(obs);
            if let Some(old) = old_key {
                let _ = self.remove_row(EntityScope::Contact, old.id.native);
                if old.scope == EntityScope::Contact {
                    self.dead_keys.remove(&old);
                }
                report.retired_keys += 1;
                self.stats.retired_keys = self.stats.retired_keys.saturating_add(1);
            }
            let sector = self.sector_of(obs.cell);
            if let Some(row) = self.contacts.get_mut(key) {
                let old = RowIndex::of(row);
                row.ty = obs.ty; row.owner = obs.owner; row.cell = obs.cell; row.sector = sector;
                row.role = obs.role; row.group = obs.group; row.region = obs.region;
                row.flags = obs.flags; row.visibility = Visibility::Visible;
                row.observed_at = tick; row.last_seen = tick; row.context_generation = self.generation;
                row.mark_fact(FactGroup::Identity, FactStamp::current(tick));
                row.mark_fact(FactGroup::Kinematics, FactStamp::current(tick));
                row.dirty = row.dirty.union(DirtyMask::IDENTITY.union(DirtyMask::KINEMATICS));
                row.version = row.version.saturating_add(1);
                let new = RowIndex::of(row);
                if old != new { self.reindex(key, old, new); }
            } else {
                if self.contacts.len() >= self.config.contact_capacity {
                    self.stats.capacity_rejections = self.stats.capacity_rejections.saturating_add(1);
                    return Err(ProjectionError::CapacityExceeded(CollectionKind::ContactPool));
                }
                let mut row = EntityRow {
                    key, ty: obs.ty, owner: obs.owner, cell: obs.cell, sector,
                    role: obs.role, group: obs.group, region: obs.region, flags: obs.flags,
                    visibility: Visibility::Visible, observed_at: tick, last_seen: tick,
                    owner_revision: 1, version: 1, context_generation: self.generation,
                    dirty: DirtyMask::IDENTITY.union(DirtyMask::KINEMATICS),
                    stamps: [FactStamp::UNKNOWN; FACT_GROUP_COUNT],
                };
                row.mark_fact(FactGroup::Identity, FactStamp::current(tick));
                row.mark_fact(FactGroup::Kinematics, FactStamp::current(tick));
                self.index_add(&row);
                self.contacts.insert_new(row);
            }
            report.upserted += 1;
            self.stats.contact_upserts = self.stats.contact_upserts.saturating_add(1);
        }
        Ok(report)
    }
    fn apply_visible_rows(&mut self, tick: Tick, rows: &[ContactObservation])
        -> Result<(ContactScanReport, BTreeSet<i64>), ProjectionError> {
        let seen = Self::validate_visible_rows(rows)?;
        let report = self.apply_visible_rows_prevalidated(tick, rows)?;
        Ok((report, seen))
    }

    pub fn observe_visible_partial(&mut self, tick: Tick, generation: u64, cursor: u64,
        rows: &[ContactObservation]) -> Result<ContactScanReport, ProjectionError> {
        self.check_tick(tick)?;
        let _ = Self::validate_visible_rows(rows)?;
        self.observe_visible_prevalidated(tick, generation, cursor, rows)
    }
    /// Batch fast path: duplicate/non-zero validation already happened at queue
    /// time; avoids rebuilding the per-slice seen BTreeSet.
    fn observe_visible_prevalidated(&mut self, tick: Tick, generation: u64, cursor: u64,
        rows: &[ContactObservation]) -> Result<ContactScanReport, ProjectionError> {
        self.check_tick(tick)?;
        let mut report = self.apply_visible_rows_prevalidated(tick, rows)?;
        self.note_tick(tick);
        self.visible_coverage = Coverage::Partial { at: tick, cursor, generation,
            scope: ScanScope::VisibleContacts };
        report.evicted_last_known = self.enforce_last_known_cap();
        Ok(report)
    }
    /// Complete visible-contact scan: absent currently-visible rows become
    /// Hidden/LastKnown, never dead. CompleteEmpty is only legal for this exact
    /// complete scope at the same tick; no cross-tick page stitching is claimed.
    pub fn observe_visible_complete(&mut self, tick: Tick, generation: u64,
        rows: &[ContactObservation]) -> Result<ContactScanReport, ProjectionError> {
        if self.last_visible_complete.is_some_and(|t| tick <= t) {
            return Err(ProjectionError::ClockChanged);
        }
        self.check_tick(tick)?;
        if generation == 0 { return Err(ProjectionError::InvalidData); }
        let (mut report, seen) = self.apply_visible_rows(tick, rows)?;
        self.note_tick(tick);
        let missing: Vec<EntityKey> = self.visible_keys.iter().copied()
            .filter(|k| !seen.contains(&k.id.native))
            .collect();
        for key in missing {
            if self.mark_contact_hidden(key, tick) { report.hidden += 1; }
        }
        report.evicted_last_known = self.enforce_last_known_cap();
        self.last_visible_complete = Some(tick);
        self.visible_coverage = Coverage::Complete { at: tick, scope: ScanScope::VisibleContacts };
        Ok(report)
    }
    pub fn mark_visible_truncated(&mut self, tick: Tick, generation: u64, omitted: usize) {
        self.visible_coverage = Coverage::Truncated { at: tick, omitted, generation,
            scope: ScanScope::VisibleContacts };
    }

    pub fn mark_continuity_gap(&mut self, tick: Tick) {
        self.continuity_gap = true;
        self.authority_barrier = self.authority_barrier.max(tick);
        self.own_coverage = Coverage::Unavailable;
    }
    pub fn mark_visibility_lost(&mut self, key: EntityKey, tick: Tick) -> bool {
        if key.scope != EntityScope::Contact { return false; }
        self.mark_contact_hidden(key, tick)
    }
    /// Explicit lifecycle death/Gone only. Hidden contact is never converted to
    /// dead by visibility loss. The old key enters bounded dead-key tombstones
    /// so a raw-id reuse with a new incarnation cannot alias it.
    pub fn mark_dead(&mut self, key: EntityKey, tick: Tick) -> bool {
        let Some(row) = self.row_ref(key).cloned() else { return false; };
        if row.visibility.is_gone() || self.dead_keys.contains(&key) { return false; }
        let _ = self.remove_row(key.scope, key.id.native);
        if key.scope == EntityScope::Contact || key.scope == EntityScope::Own {
            self.dead_keys.insert(key);
            let cap = self.config.contact_capacity.max(self.config.own_capacity);
            while self.dead_keys.len() > cap {
                let Some(old) = self.dead_keys.iter().next().copied() else { break; };
                self.dead_keys.remove(&old);
            }
        }
        if key.scope == EntityScope::Own { self.own_identity.remove(&key.id.native); }
        self.stats.contacts_dead = self.stats.contacts_dead.saturating_add(1);
        let _ = tick;
        true
    }

    /// Observed rule digest change/seat/authority context update. O(1) barrier:
    /// increments context generation (old row evidence is no longer Current),
    /// invalidates rule-derived cache on rule digest/seat change, quarantines
    /// own identity mapping on seat/session/match change. Heavy cleanup is
    /// incremental via `cleanup_stale_rows`.
    pub fn observe_context(&mut self, next: ProjectionContext) -> ContextChangeReport {
        if next == self.context {
            return ContextChangeReport { changed: false, generation: self.generation,
                ..ContextChangeReport::default() };
        }
        let seat_changed = next.match_id != self.context.match_id
            || next.session != self.context.session || next.seat != self.context.seat;
        let rules_changed = next.rule_digest != self.context.rule_digest;
        let authority_changed = next.authority_epoch != self.context.authority_epoch || seat_changed;
        self.context = next;
        self.generation = self.generation.saturating_add(1);
        self.stats.context_changes = self.stats.context_changes.saturating_add(1);
        if seat_changed {
            self.own_identity.clear();
            self.continuity_gap = true;
            self.own_coverage = Coverage::Unavailable;
            self.visible_coverage = Coverage::Unavailable;
            self.last_own_complete = None;
            self.last_visible_complete = None;
        }
        if rules_changed || seat_changed {
            self.rules.invalidate(self.context.rule_digest);
        }
        if authority_changed {
            self.authority_barrier = self.authority_barrier.max(self.last_accept_tick.unwrap_or(0));
        }
        let stale_rows = self.stale_row_count();
        ContextChangeReport { changed: true, generation: self.generation, seat_changed,
            rules_invalidated: rules_changed || seat_changed, authority_invalidated: authority_changed,
            stale_rows }
    }

    pub fn refresh_rule_batch(&mut self, digest: u64,
        batch: impl IntoIterator<Item = (i64, TypeInfo)>, limit: usize)
        -> Result<usize, ProjectionError> {
        if digest == 0 || digest != self.context.rule_digest {
            return Err(ProjectionError::RuleDigestMismatch);
        }
        if self.rules.digest != digest {
            self.rules.invalidate(digest);
        }
        let mut n = 0usize;
        for (ty, info) in batch {
            if n >= limit { break; }
            if ty == 0 { continue; }
            self.rules.types.insert(ty, info);
            n += 1;
            self.stats.rule_types = self.stats.rule_types.saturating_add(1);
        }
        if n > 0 { self.stats.rule_batches = self.stats.rule_batches.saturating_add(1); }
        Ok(n)
    }
    pub fn type_info(&self, ty: i64) -> Option<&TypeInfo> {
        (self.rules.digest == self.context.rule_digest).then(|| self.rules.get(ty)).flatten()
    }

    /// Cheap pre-native-read generation/version/owner check.
    pub fn cheap_revision_check(&self, key: EntityKey, expected_version: u64,
        expected_owner_revision: u64) -> bool {
        self.row_ref(key).is_some_and(|r| r.version == expected_version
            && r.owner_revision == expected_owner_revision)
    }
    /// Final-send freshness revalidation hook. Current facts can permit
    /// irreversible admission; LastKnown/Unknown/Refused/Unsupported/Gone/aged
    /// or manually held/revoked rows cannot. Final Host admission remains
    /// authoritative after this cheap guest check.
    pub fn revalidate(&self, key: EntityKey, groups: &[FactGroup], now: Tick, max_age: Tick)
        -> Revalidation {
        if self.continuity_gap && key.scope == EntityScope::Own { return Revalidation::Quarantined; }
        let Some(row) = self.row_ref(key) else {
            return if self.is_dead(key) { Revalidation::Dead } else { Revalidation::Missing };
        };
        if row.visibility.is_gone() || self.dead_keys.contains(&key) { return Revalidation::Dead; }
        let mut last_known: Option<Revalidation> = None;
        for &group in groups {
            let stamp = row.fact(group);
            let state = stamp.state();
            if group == FactGroup::Authority
                && (row.flags & FLAG_MANUAL_HOLD != 0 || stamp.at() <= self.authority_barrier) {
                return Revalidation::Stale { group, state: FactState::Refused, at: stamp.at() };
            }
            if state == FactState::Current {
                if stamp.at() <= now && now - stamp.at() <= max_age { continue; }
                return Revalidation::Stale { group, state, at: stamp.at() };
            }
            if state == FactState::LastKnown {
                if last_known.is_none() {
                    last_known = Some(Revalidation::LastKnownOnly { group, at: stamp.at() });
                }
                continue;
            }
            return Revalidation::Stale { group, state, at: stamp.at() };
        }
        last_known.unwrap_or(Revalidation::Current)
    }
    /// Explicit fact update hook for sidecars/observers (e.g., combat/health.
    pub fn mark_fact(&mut self, key: EntityKey, group: FactGroup, state: FactState, at: Tick) -> bool {
        let Some(row) = self.row_ref(key).cloned() else { return false; };
        let old = RowIndex::of(&row);
        let Some(target) = (match key.scope { EntityScope::Own => self.own.get_mut(key),
            EntityScope::Contact => self.contacts.get_mut(key) }) else { return false; };
        target.mark_fact(group, FactStamp::new(state, at));
        target.observed_at = target.observed_at.max(at);
        target.dirty = target.dirty.union(DirtyMask::group(group));
        target.version = target.version.saturating_add(1);
        let new = RowIndex::of(target);
        let _ = target;
        self.reindex(key, old, new);
        true
    }
    pub fn set_flags(&mut self, key: EntityKey, flags: u32, tick: Tick) -> bool {
        let Some(row) = self.row_ref(key).cloned() else { return false; };
        let old = RowIndex::of(&row);
        let Some(target) = (match key.scope { EntityScope::Own => self.own.get_mut(key),
            EntityScope::Contact => self.contacts.get_mut(key) }) else { return false; };
        target.flags = flags; target.version = target.version.saturating_add(1);
        if target.flags & FLAG_MANUAL_HOLD != 0 {
            target.dirty = target.dirty.union(DirtyMask::SELECTION.union(DirtyMask::AUTHORITY));
        }
        target.last_seen = target.last_seen.max(tick);
        let new = RowIndex::of(target);
        let _ = target;
        self.reindex(key, old, new);
        true
    }
    pub fn revoke_authority(&mut self, at: Tick) -> u64 {
        self.authority_barrier = self.authority_barrier.max(at);
        self.authority_barrier
    }
    pub fn cleanup_stale_rows(&mut self, limit: usize) -> CleanupReport {
        let generation = self.generation;
        let mut examined = 0usize;
        let mut removed = 0usize;
        let mut i = 0usize;
        while i < self.own.rows.len() && examined < limit {
            examined += 1;
            if self.own.rows[i].context_generation != generation {
                let native = self.own.rows[i].key.id.native;
                if self.remove_row(EntityScope::Own, native).is_some() { removed += 1; }
            } else { i += 1; }
        }
        let mut i = 0usize;
        while i < self.contacts.rows.len() && examined < limit {
            examined += 1;
            if self.contacts.rows[i].context_generation != generation {
                let native = self.contacts.rows[i].key.id.native;
                if self.remove_row(EntityScope::Contact, native).is_some() { removed += 1; }
            } else { i += 1; }
        }
        let scan_complete = self.stale_row_count() == 0;
        self.stats.stale_rows_removed = self.stats.stale_rows_removed.saturating_add(removed as u64);
        CleanupReport { examined, removed, scan_complete }
    }

    /// Apply up to `max` deterministic EventInbox events to rows/dirty/revoke state.
    pub fn apply_inbox(&mut self, inbox: &mut EventInbox, max: usize, now: Tick) -> InboxApplyReport {
        let events = inbox.drain(max, now);
        let mut report = InboxApplyReport::default();
        for event in events {
            report.processed += 1;
            self.stats.events_applied = self.stats.events_applied.saturating_add(1);
            match event.kind {
                InboxEventKind::ContinuityGap => {
                    self.mark_continuity_gap(event.tick);
                    report.continuity_gaps += 1;
                }
                InboxEventKind::Death => {
                    if let Some(key) = event.key {
                        if self.mark_dead(key, event.tick) { report.deaths += 1; }
                    }
                }
                InboxEventKind::OwnerChanged => {
                    if let Some(key) = event.key {
                        if let Some(row) = self.row_ref(key).cloned() {
                            let old = RowIndex::of(&row);
                            if let Some(target) = (match key.scope { EntityScope::Own => self.own.get_mut(key),
                                EntityScope::Contact => self.contacts.get_mut(key) }) {
                                if target.owner != event.owner || event.tick >= target.observed_at {
                                    target.owner = event.owner;
                                    target.owner_revision = target.owner_revision.saturating_add(1);
                                    target.mark_fact(FactGroup::Identity, FactStamp::current(event.tick));
                                    target.dirty = target.dirty.union(DirtyMask::OWNER.union(DirtyMask::IDENTITY));
                                    target.version = target.version.saturating_add(1);
                                    let new = RowIndex::of(target);
                                    let _ = target;
                                    self.reindex(key, old, new);
                                    report.owner_changes += 1;
                                }
                            }
                        }
                    }
                }
                InboxEventKind::ControlLost | InboxEventKind::ManualHold | InboxEventKind::UserTakeover => {
                    self.authority_barrier = self.authority_barrier.max(event.tick);
                    report.revocations += 1;
                    if let Some(key) = event.key {
                        let _ = self.set_dirty(key, DirtyMask::AUTHORITY);
                    }
                }
                InboxEventKind::VisibilityLost => {
                    if let Some(key) = event.key {
                        if self.mark_contact_hidden(key, event.tick) { report.hidden += 1; }
                    }
                }
                InboxEventKind::VisibilityGained => {
                    if let Some(key) = event.key {
                        if let Some(row) = self.row_ref(key).cloned() {
                            let old = RowIndex::of(&row);
                            if let Some(target) = self.contacts.get_mut(key) {
                                target.visibility = Visibility::Visible;
                                target.mark_fact(FactGroup::Identity, FactStamp::current(event.tick));
                                target.observed_at = event.tick; target.last_seen = event.tick;
                                target.dirty = target.dirty.union(DirtyMask::VISIBILITY);
                                target.version = target.version.saturating_add(1);
                                let new = RowIndex::of(target);
                                let _ = target;
                                self.reindex(key, old, new);
                            }
                        }
                    }
                }
                InboxEventKind::DispatchReceipt => {
                    report.receipts += 1;
                    if let Some(key) = event.key { let _ = self.set_dirty(key, event.dirty); }
                }
                InboxEventKind::Birth | InboxEventKind::TargetChanged | InboxEventKind::EffectObserved
                | InboxEventKind::ProductionHolder | InboxEventKind::Refund
                | InboxEventKind::EmergencyHazard | InboxEventKind::DirtyHint => {
                    if let Some(key) = event.key {
                        let mask = if event.dirty.is_empty() { DirtyMask::IDENTITY } else { event.dirty };
                        if self.set_dirty(key, mask) { report.dirtied += 1; }
                    } else if !event.dirty.is_empty() {
                        // Global dirty hint: no entity row to mark; caller reads dirty budget.
                        report.dirtied += 1;
                    }
                }
            }
        }
        report
    }

    fn prepare_own_census_slice(&mut self, seen: &BTreeSet<i64>) -> usize {
        // In-place removal via swap_remove avoids cloning the whole own key list.
        let mut removed = 0usize;
        let mut i = 0usize;
        while i < self.own.rows.len() {
            let native = self.own.rows[i].key.id.native;
            if !seen.contains(&native) {
                if self.remove_row(EntityScope::Own, native).is_some() { removed += 1; }
            } else {
                i += 1;
            }
        }
        self.stats.own_removed = self.stats.own_removed.saturating_add(removed as u64);
        removed
    }
    fn finish_own_census_slice(&mut self, tick: Tick, seen: &BTreeSet<i64>) {
        self.note_tick(tick);
        let mut mapping = BTreeMap::new();
        for row in &self.own.rows {
            if row.context_generation == self.generation && seen.contains(&row.key.id.native) {
                mapping.insert(row.key.id.native, (row.key.id.incarnation, row.ty));
            }
        }
        self.own_identity = mapping;
        self.continuity_gap = false;
        self.last_own_complete = Some(tick);
        self.own_coverage = Coverage::Complete { at: tick, scope: ScanScope::OwnRoster };
    }
    fn prepare_contact_complete_slice(&mut self, seen: &BTreeSet<i64>) -> Result<usize, ProjectionError> {
        let new_natives = seen.iter().filter(|n| !self.contacts.index.contains_key(n)).count();
        let need_free = (self.contacts.len() + new_natives)
            .saturating_sub(self.config.contact_capacity);
        if need_free > self.hidden_keys.len() {
            self.stats.capacity_rejections = self.stats.capacity_rejections.saturating_add(1);
            return Err(ProjectionError::CapacityExceeded(CollectionKind::ContactPool));
        }
        let mut evicted = 0usize;
        for _ in 0..need_free { if self.evict_oldest_hidden() { evicted += 1; } }
        Ok(evicted)
    }
    fn finish_visible_complete_slice(&mut self, tick: Tick, _generation: u64,
        seen: &BTreeSet<i64>) -> Result<ContactScanReport, ProjectionError> {
        let mut report = ContactScanReport { tick, ..ContactScanReport::default() };
        let missing: Vec<EntityKey> = self.visible_keys.iter().copied()
            .filter(|k| !seen.contains(&k.id.native)).collect();
        for key in missing {
            if self.mark_contact_hidden(key, tick) { report.hidden += 1; }
        }
        report.evicted_last_known = self.enforce_last_known_cap();
        self.last_visible_complete = Some(tick);
        self.visible_coverage = Coverage::Complete { at: tick, scope: ScanScope::VisibleContacts };
        Ok(report)
    }
    fn note_own_partial_coverage(&mut self, tick: Tick, generation: u64, cursor: u64) {
        self.own_coverage = Coverage::Partial { at: tick, cursor, generation, scope: ScanScope::OwnRoster };
    }
    fn note_visible_partial_coverage(&mut self, tick: Tick, generation: u64, cursor: u64) {
        self.visible_coverage = Coverage::Partial { at: tick, cursor, generation, scope: ScanScope::VisibleContacts };
    }
}

/// Bounded per-frame ingestion batch: queue whole inputs, call `apply_slice`
/// with a unit budget (default target ~100 rows/frame). Complete own/contact
/// inputs only claim Complete and reconcile absence on the final slice.
pub struct ProjectionBatch {
    // Vec + head cursor: slices borrow contiguous observation slices directly,
    // avoiding per-slice VecDeque drain/collect allocations in the wasm guest.
    own_pending: Vec<OwnObservation>,
    own_head: usize,
    own_tick: Tick, own_generation: u64, own_complete: bool,
    own_queued: bool, own_started: bool, own_done: bool, own_chunks: u64,
    own_seen: BTreeSet<i64>,
    own_total: OwnCensusReport, own_removed: usize,
    contacts_pending: Vec<ContactObservation>,
    contact_head: usize,
    contact_tick: Tick, contact_generation: u64, contact_complete: bool,
    contacts_queued: bool, contacts_started: bool, contacts_done: bool, contact_chunks: u64,
    contact_seen: BTreeSet<i64>,
    contact_total: ContactScanReport,
}
impl Default for ProjectionBatch { fn default() -> Self { Self::new() } }
impl ProjectionBatch {
    pub fn new() -> Self {
        Self { own_pending: Vec::new(), own_head: 0, own_tick: 0, own_generation: 0,
            own_complete: false, own_queued: false, own_started: false, own_done: false,
            own_chunks: 0, own_seen: BTreeSet::new(),
            own_total: OwnCensusReport::default(), own_removed: 0,
            contacts_pending: Vec::new(), contact_head: 0, contact_tick: 0,
            contact_generation: 0, contact_complete: false, contacts_queued: false,
            contacts_started: false, contacts_done: false, contact_chunks: 0,
            contact_seen: BTreeSet::new(), contact_total: ContactScanReport::default() }
    }
    pub fn queue_own(&mut self, tick: Tick, generation: u64, complete: bool,
        rows: impl IntoIterator<Item = OwnObservation>) -> Result<(), ProjectionError> {
        if self.own_queued { return Err(ProjectionError::InvalidData); }
        let mut seen = BTreeSet::new();
        let mut pending = Vec::new();
        for row in rows {
            if row.native == 0 || row.ty == 0 || !seen.insert(row.native) {
                return Err(ProjectionError::InvalidPage);
            }
            pending.push(row);
        }
        self.own_tick = tick; self.own_generation = generation; self.own_complete = complete;
        self.own_pending = pending; self.own_head = 0;
        // Partial pages never reconcile absence; retain seen only for complete census.
        self.own_seen = if complete { seen } else { BTreeSet::new() };
        self.own_queued = true;
        Ok(())
    }
    pub fn queue_contacts(&mut self, tick: Tick, generation: u64, complete: bool,
        rows: impl IntoIterator<Item = ContactObservation>) -> Result<(), ProjectionError> {
        if self.contacts_queued { return Err(ProjectionError::InvalidData); }
        let mut seen = BTreeSet::new();
        let mut pending = Vec::new();
        for row in rows {
            if row.native == 0 || row.ty == 0 || row.owner == 0 || !seen.insert(row.native) {
                return Err(ProjectionError::InvalidData);
            }
            pending.push(row);
        }
        self.contact_tick = tick; self.contact_generation = generation; self.contact_complete = complete;
        self.contacts_pending = pending; self.contact_head = 0;
        self.contact_seen = if complete { seen } else { BTreeSet::new() };
        self.contacts_queued = true;
        Ok(())
    }
    pub fn is_done(&self) -> bool {
        (!self.own_queued || self.own_done) && (!self.contacts_queued || self.contacts_done)
    }
    pub fn remaining(&self) -> usize {
        self.own_pending.len().saturating_sub(self.own_head)
            + self.contacts_pending.len().saturating_sub(self.contact_head)
    }
    pub fn apply_slice(&mut self, store: &mut ProjectionStore, max_units: usize, _now: Tick)
        -> Result<SliceReport, ProjectionError> {
        let budget = max_units.max(1);
        let mut used = 0usize;
        let mut report = SliceReport::default();
        if self.own_queued && !self.own_done {
            if !self.own_started {
                store.check_tick(self.own_tick)?;
                if self.own_complete {
                    if self.own_seen.len() > store.config.own_capacity {
                        store.stats.capacity_rejections = store.stats.capacity_rejections.saturating_add(1);
                        return Err(ProjectionError::CapacityExceeded(CollectionKind::OwnRoster));
                    }
                    if store.last_own_complete.is_some_and(|t| self.own_tick <= t) {
                        return Err(ProjectionError::ClockChanged);
                    }
                    let removed = store.prepare_own_census_slice(&self.own_seen);
                    self.own_removed += removed;
                }
                self.own_started = true;
            }
            if self.own_head >= self.own_pending.len() && !self.own_complete {
                store.note_tick(self.own_tick);
                store.note_own_partial_coverage(self.own_tick, self.own_generation, self.own_chunks);
            }
            while used < budget && self.own_head < self.own_pending.len() {
                let take = (budget - used).min(self.own_pending.len() - self.own_head);
                let start = self.own_head;
                let end = start + take;
                let tick = self.own_tick;
                let generation = self.own_generation;
                let chunks = self.own_chunks;
                let r = store.observe_own_prevalidated(tick, generation, chunks,
                    &self.own_pending[start..end])?;
                self.own_head = end;
                self.own_chunks += 1;
                self.own_total.inserted += r.inserted;
                self.own_total.updated += r.updated;
                self.own_total.reincarnated += r.reincarnated;
                used += take; report.examined += take; report.own_applied += take;
            }
            if self.own_head >= self.own_pending.len() {
                if self.own_complete {
                    store.finish_own_census_slice(self.own_tick, &self.own_seen);
                    report.own_complete = true;
                }
                self.own_total.removed += self.own_removed;
                report.own_inserted += self.own_total.inserted;
                report.own_updated += self.own_total.updated;
                report.own_removed += self.own_total.removed;
                self.own_done = true;
                self.own_pending.clear();
                self.own_head = 0;
            }
        }
        if self.contacts_queued && !self.contacts_done && used < budget {
            if !self.contacts_started {
                store.check_tick(self.contact_tick)?;
                if self.contact_complete {
                    if self.contact_generation == 0 { return Err(ProjectionError::InvalidData); }
                    if store.last_visible_complete.is_some_and(|t| self.contact_tick <= t) {
                        return Err(ProjectionError::ClockChanged);
                    }
                    let evicted = store.prepare_contact_complete_slice(&self.contact_seen)?;
                    self.contact_total.evicted_pool += evicted;
                }
                self.contacts_started = true;
            }
            if self.contact_head >= self.contacts_pending.len() && !self.contact_complete {
                store.note_tick(self.contact_tick);
                store.note_visible_partial_coverage(self.contact_tick, self.contact_generation, self.contact_chunks);
            }
            while used < budget && self.contact_head < self.contacts_pending.len() {
                let take = (budget - used).min(self.contacts_pending.len() - self.contact_head);
                let start = self.contact_head;
                let end = start + take;
                let tick = self.contact_tick;
                let generation = self.contact_generation;
                let chunks = self.contact_chunks;
                let r = store.observe_visible_prevalidated(tick, generation, chunks,
                    &self.contacts_pending[start..end])?;
                self.contact_head = end;
                self.contact_chunks += 1;
                self.contact_total.upserted += r.upserted;
                self.contact_total.retired_keys += r.retired_keys;
                used += take; report.examined += take; report.contacts_applied += take;
            }
            if self.contact_head >= self.contacts_pending.len() {
                if self.contact_complete {
                    let r = store.finish_visible_complete_slice(self.contact_tick,
                        self.contact_generation, &self.contact_seen)?;
                    self.contact_total.hidden += r.hidden;
                    self.contact_total.evicted_last_known += r.evicted_last_known;
                    report.contacts_complete = true;
                }
                report.contacts_upserted += self.contact_total.upserted;
                report.contacts_hidden += self.contact_total.hidden;
                report.evicted_last_known += self.contact_total.evicted_last_known;
                self.contacts_done = true;
                self.contacts_pending.clear();
                self.contact_head = 0;
            }
        }
        report.done = self.is_done();
        report.own_complete = self.own_queued && self.own_done && self.own_complete;
        report.contacts_complete = self.contacts_queued && self.contacts_done && self.contact_complete;
        Ok(report)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SliceReport {
    pub examined: usize,
    pub own_applied: usize,
    pub contacts_applied: usize,
    pub own_inserted: usize,
    pub own_updated: usize,
    pub own_removed: usize,
    pub contacts_upserted: usize,
    pub contacts_hidden: usize,
    pub evicted_last_known: usize,
    pub own_complete: bool,
    pub contacts_complete: bool,
    pub done: bool,
}

pub const EVENT_CRITICAL: u8 = 3;
pub const EVENT_HIGH: u8 = 2;
pub const EVENT_NORMAL: u8 = 1;
pub const EVENT_LOW: u8 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum InboxEventKind {
    Birth, Death, OwnerChanged, ControlLost, ManualHold, UserTakeover,
    TargetChanged, DispatchReceipt, EffectObserved, ProductionHolder, Refund,
    EmergencyHazard, VisibilityLost, VisibilityGained, ContinuityGap, DirtyHint,
}
impl InboxEventKind {
    pub const fn is_mergeable_hint(self) -> bool {
        matches!(self, Self::DirtyHint | Self::TargetChanged | Self::EffectObserved)
    }
    pub const fn default_priority(self) -> u8 {
        match self {
            Self::Death | Self::ControlLost | Self::ManualHold | Self::UserTakeover
            | Self::ContinuityGap | Self::EmergencyHazard | Self::VisibilityLost => EVENT_CRITICAL,
            Self::OwnerChanged | Self::DispatchReceipt | Self::ProductionHolder => EVENT_HIGH,
            Self::Birth | Self::Refund | Self::VisibilityGained => EVENT_NORMAL,
            Self::TargetChanged | Self::EffectObserved | Self::DirtyHint => EVENT_LOW,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InboxEvent {
    pub tick: Tick,
    pub session: u64,
    pub issuer: u64,
    pub ticket: Option<u64>,
    pub key: Option<EntityKey>,
    pub owner: i64,
    pub kind: InboxEventKind,
    pub priority: u8,
    pub dirty: DirtyMask,
    pub merge_field: u16,
    pub critical: bool,
}
impl InboxEvent {
    pub fn new(tick: Tick, session: u64, kind: InboxEventKind, key: Option<EntityKey>) -> Self {
        Self { tick, session, issuer: 0, ticket: None, key, owner: 0, kind,
            priority: kind.default_priority(), dirty: DirtyMask::NONE, merge_field: 0,
            critical: matches!(kind, InboxEventKind::Death | InboxEventKind::DispatchReceipt
                | InboxEventKind::ContinuityGap | InboxEventKind::ControlLost
                | InboxEventKind::ManualHold | InboxEventKind::UserTakeover) }
    }
    pub fn hint(tick: Tick, session: u64, key: EntityKey, field: DirtyMask) -> Self {
        Self { tick, session, issuer: 0, ticket: None, key: Some(key), owner: 0,
            kind: InboxEventKind::DirtyHint, priority: EVENT_LOW, dirty: field,
            merge_field: 0, critical: false }
    }
    pub fn owner(mut self, owner: i64) -> Self { self.owner = owner; self }
    pub fn receipt(mut self, issuer: u64, ticket: u64) -> Self {
        self.issuer = issuer; self.ticket = Some(ticket); self.critical = true;
        if self.priority < EVENT_HIGH { self.priority = EVENT_HIGH; }
        self
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboxPush {
    Queued, Merged, HintStored, OverflowGap, DuplicateTicket, StaleSession,
    FutureTick, LateIgnored,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct InboxOrder { priority_rank: u8, tick: Tick, seq: u64 }
pub struct EventInbox {
    session: u64,
    capacity: usize,
    next_seq: u64,
    events: BTreeMap<InboxOrder, InboxEvent>,
    seen_tickets: BTreeSet<(u64, u64)>,
    ticket_order: VecDeque<(u64, u64)>,
    overflow_hints: BTreeMap<(Option<EntityKey>, u16), InboxEvent>,
    last_tick: Option<Tick>,
    gap: bool,
    merged: u64,
    overflow_dropped: u64,
    stale_session: u64,
    late_ignored: u64,
    duplicate_tickets: u64,
}
impl EventInbox {
    pub fn new(session: u64, capacity: usize) -> Self {
        Self { session, capacity: capacity.max(1), next_seq: 1, events: BTreeMap::new(),
            seen_tickets: BTreeSet::new(), ticket_order: VecDeque::new(),
            overflow_hints: BTreeMap::new(), last_tick: None, gap: false, merged: 0,
            overflow_dropped: 0, stale_session: 0, late_ignored: 0, duplicate_tickets: 0 }
    }
    pub fn session(&self) -> u64 { self.session }
    pub fn capacity(&self) -> usize { self.capacity }
    pub fn len(&self) -> usize { self.events.len() }
    pub fn is_empty(&self) -> bool { self.events.is_empty() }
    pub fn has_gap(&self) -> bool { self.gap }
    pub fn clear_gap_after_reconcile(&mut self) -> bool {
        let had = self.gap; self.gap = false; had
    }
    pub fn overflow_dropped(&self) -> u64 { self.overflow_dropped }
    pub fn merged_hints(&self) -> u64 { self.merged }
    pub fn pending_hint_markers(&self) -> usize { self.overflow_hints.len() }
    pub fn duplicate_tickets(&self) -> u64 { self.duplicate_tickets }
    pub fn stale_sessions(&self) -> u64 { self.stale_session }
    pub fn late_ignored(&self) -> u64 { self.late_ignored }
    fn ticket_seen_insert(&mut self, issuer: u64, ticket: u64) {
        let key = (issuer, ticket);
        if self.seen_tickets.insert(key) {
            self.ticket_order.push_back(key);
            while self.seen_tickets.len() > self.capacity.saturating_mul(4).max(16) {
                if let Some(old) = self.ticket_order.pop_front() { self.seen_tickets.remove(&old); }
            }
        }
    }
    fn promote_overflow_hints(&mut self) {
        while self.events.len() < self.capacity {
            let Some(key) = self.overflow_hints.keys().next().copied() else { break; };
            let Some(event) = self.overflow_hints.remove(&key) else { break; };
            let order = InboxOrder { priority_rank: 255u8.saturating_sub(event.priority),
                tick: event.tick, seq: self.next_seq };
            self.next_seq = self.next_seq.saturating_add(1);
            self.events.insert(order, event);
        }
    }
    pub fn push(&mut self, event: InboxEvent, now: Tick) -> InboxPush {
        if event.session != self.session {
            self.stale_session += 1; return InboxPush::StaleSession;
        }
        if event.tick > now { return InboxPush::FutureTick; }
        if !event.critical && self.last_tick.is_some_and(|t| event.tick < t) {
            self.late_ignored += 1; return InboxPush::LateIgnored;
        }
        if event.critical {
            if let Some(ticket) = event.ticket {
                if self.seen_tickets.contains(&(event.issuer, ticket)) {
                    self.duplicate_tickets += 1; return InboxPush::DuplicateTicket;
                }
                self.ticket_seen_insert(event.issuer, ticket);
            }
        }
        self.last_tick = Some(self.last_tick.map_or(event.tick, |t| t.max(event.tick)));
        let hint_field = if event.kind.is_mergeable_hint() || event.merge_field != 0 {
            Some(event.merge_field)
        } else { None };
        if let Some(field) = hint_field {
            let merge_key = (event.key, field);
            if let Some(existing) = self.events.values_mut().find(|e|
                (e.kind.is_mergeable_hint() || e.merge_field != 0)
                    && (e.key, e.merge_field) == merge_key) {
                existing.dirty = existing.dirty.union(event.dirty);
                existing.priority = existing.priority.max(event.priority);
                existing.tick = existing.tick.max(event.tick);
                self.merged += 1;
                return InboxPush::Merged;
            }
            if let Some(existing) = self.overflow_hints.get_mut(&merge_key) {
                existing.dirty = existing.dirty.union(event.dirty);
                existing.priority = existing.priority.max(event.priority);
                existing.tick = existing.tick.max(event.tick);
                self.merged += 1;
                return InboxPush::Merged;
            }
            if self.events.len() >= self.capacity {
                if self.overflow_hints.len() >= self.capacity {
                    self.gap = true; self.overflow_dropped += 1;
                    return InboxPush::OverflowGap;
                }
                self.overflow_hints.insert(merge_key, event);
                return InboxPush::HintStored;
            }
        }
        if self.events.len() >= self.capacity {
            self.gap = true;
            self.overflow_dropped += 1;
            return InboxPush::OverflowGap;
        }
        let order = InboxOrder { priority_rank: 255u8.saturating_sub(event.priority),
            tick: event.tick, seq: self.next_seq };
        self.next_seq = self.next_seq.saturating_add(1);
        self.events.insert(order, event);
        InboxPush::Queued
    }
    /// Deterministic priority order: critical/high first, then tick, then sequence.
    pub fn drain(&mut self, max: usize, _now: Tick) -> Vec<InboxEvent> {
        self.promote_overflow_hints();
        let mut out = Vec::new();
        while out.len() < max {
            let Some(order) = self.events.keys().next().copied() else { break; };
            if let Some(event) = self.events.remove(&order) { out.push(event); }
        }
        self.promote_overflow_hints();
        out
    }
    pub fn drain_all(&mut self, now: Tick) -> Vec<InboxEvent> {
        let mut out = Vec::new();
        loop {
            self.promote_overflow_hints();
            let n = self.events.len();
            if n == 0 { break; }
            let chunk = self.drain(n, now);
            if chunk.is_empty() { break; }
            out.extend(chunk);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ctx() -> ProjectionContext {
        ProjectionContext { match_id: 1, session: 9, seat: 7, authority_epoch: 1, rule_digest: 0x11 }
    }
    fn own_row(n: i64, ty: i64) -> OwnObservation {
        OwnObservation { native: n, ty, cell: n, role: (n % 3) as u16,
            group: (n % 5) as u32, region: (n % 7) as u32,
            flags: if n % 2 == 0 { FLAG_IDLE } else { 0 } }
    }
    fn contact(n: i64, ty: i64, owner: i64) -> ContactObservation {
        ContactObservation { native: n, ty, owner, incarnation: None, cell: n * 16,
            role: (n % 3) as u16, group: (n % 5) as u32, region: (n % 7) as u32,
            flags: if n % 2 == 0 { FLAG_IDLE } else { 0 } }
    }
    fn key_own(s: &ProjectionStore, n: i64) -> EntityKey {
        s.row_by_native(EntityScope::Own, n).expect("own row").key
    }
    fn key_contact(s: &ProjectionStore, n: i64) -> EntityKey {
        s.row_by_native(EntityScope::Contact, n).expect("contact row").key
    }
    fn info(power: i32) -> TypeInfo { TypeInfo { class: 1, is_building: false, power, flags: 0 } }

    #[test]
    fn own_identity_census_partial_gap_and_id_reuse() {
        let mut s = ProjectionStore::new(ctx(), ProjectionConfig::default());
        let rows = vec![own_row(5, 100), own_row(6, 100)];
        let r = s.apply_own_census(1, &rows).unwrap();
        assert_eq!((r.inserted, r.updated, r.removed), (2, 0, 0));
        assert_eq!(s.own_len(), 2);
        assert_eq!(s.own_coverage(), Coverage::Complete { at: 1, scope: ScanScope::OwnRoster });
        let k5 = key_own(&s, 5);
        let k6 = key_own(&s, 6);
        assert_ne!(k5.id.incarnation, k6.id.incarnation);
        assert_eq!(s.revalidate(k5, &[FactGroup::Identity, FactGroup::Kinematics], 1, 0),
            Revalidation::Current);
        let r = s.apply_own_census(2, &[own_row(5, 100)]).unwrap();
        assert_eq!((r.removed, r.updated), (1, 1));
        assert_eq!(key_own(&s, 5), k5, "same session/native/type keeps ActorId");
        assert!(s.row_by_key(k6).is_none(), "complete census absence removes old own row");
        assert_eq!(s.apply_own_census(2, &[own_row(5, 100)]), Err(ProjectionError::ClockChanged));
        assert_eq!(s.own_len(), 1, "rejected same-tick census is atomic");
        // Partial own page never removes absent own rows; coverage stays Partial.
        let mut p = ProjectionStore::new(ctx(), ProjectionConfig::default());
        p.apply_own_census(1, &[own_row(5, 100), own_row(6, 100)]).unwrap();
        let p5 = key_own(&p, 5);
        let r = p.observe_own_partial(2, 7, 3, &[own_row(7, 101)]).unwrap();
        assert_eq!(r.inserted, 1);
        assert_eq!(p.own_len(), 3);
        assert_eq!(key_own(&p, 5), p5);
        assert!(matches!(p.own_coverage(), Coverage::Partial { at: 2, cursor: 3, generation: 7, .. }));
        assert_eq!(p.observe_own_partial(1, 7, 4, &[own_row(8, 101)]), Err(ProjectionError::ClockChanged));
        assert_eq!(p.own_len(), 3, "late partial page rejected atomically");
        // Continuity gap quarantines own authority; next complete census fresh ids.
        s.mark_continuity_gap(3);
        assert!(s.is_continuity_gap());
        assert_eq!(s.revalidate(k5, &[FactGroup::Identity], 3, 10), Revalidation::Quarantined);
        let r = s.apply_own_census(3, &[own_row(5, 100)]).unwrap();
        assert!(!s.is_continuity_gap());
        let k5b = key_own(&s, 5);
        assert_ne!(k5b.id.incarnation, k5.id.incarnation, "gap allocates fresh incarnation");
        assert!(s.row_by_key(k5).is_none());
        // Type change reincarnates too.
        let r = s.apply_own_census(4, &[own_row(5, 101)]).unwrap();
        assert_eq!(r.reincarnated, 1);
        let k5c = key_own(&s, 5);
        assert_ne!(k5c.id.incarnation, k5b.id.incarnation);
        assert_eq!(k5c.id.native, 5);
        assert!(s.row_by_key(k5b).is_none());
        // Native reuse after complete removal never aliases old keys.
        s.apply_own_census(5, &[own_row(9, 103)]).unwrap();
        let k9 = key_own(&s, 9);
        s.apply_own_census(6, &[own_row(5, 100)]).unwrap();
        let k5d = key_own(&s, 5);
        assert_ne!(k5d.id.incarnation, k5c.id.incarnation);
        assert!(s.row_by_key(k5c).is_none() && s.row_by_key(k9).is_none());
        let r = s.apply_own_census(7, &[]).unwrap();
        assert_eq!(r.removed, 1);
        assert!(s.own_complete_empty(), "CompleteEmpty only after complete same-frame census");
        assert_eq!(s.own_len(), 0);
    }

    #[test]
    fn contacts_hidden_last_known_gone_death_and_reuse() {
        let mut s = ProjectionStore::new(ctx(), ProjectionConfig::default());
        let rows = vec![contact(100, 200, 2), contact(101, 200, 2)];
        let r = s.observe_visible_complete(10, 1, &rows).unwrap();
        assert_eq!(r.upserted, 2);
        assert_eq!((s.visible_len(), s.contact_len(), s.hidden_len()), (2, 2, 0));
        assert_eq!(s.visible_coverage(), Coverage::Complete { at: 10, scope: ScanScope::VisibleContacts });
        let k100 = key_contact(&s, 100);
        let k101 = key_contact(&s, 101);
        assert_eq!(s.revalidate(k100, &[FactGroup::Identity, FactGroup::Kinematics], 10, 0),
            Revalidation::Current);
        assert!(s.keys_in_sector(101).any(|k| k == k101));
        // Partial scan never hides absent visible rows.
        let r = s.observe_visible_partial(11, 1, 1, &[contact(102, 200, 2)]).unwrap();
        assert_eq!(r.hidden, 0);
        assert_eq!(s.visible_len(), 3);
        assert!(matches!(s.visible_coverage(), Coverage::Partial { at: 11, cursor: 1, generation: 1, .. }));
        // Complete scan absence demotes to Hidden/LastKnown, never dead.
        let r = s.observe_visible_complete(12, 2, &[contact(100, 200, 2), contact(102, 200, 2)]).unwrap();
        assert_eq!(r.hidden, 1);
        assert_eq!(s.visibility(k101), Some(Visibility::Hidden));
        assert!(!s.is_dead(k101), "fog/hidden is never death");
        assert_eq!(s.visible_len(), 2);
        assert_eq!(s.hidden_len(), 1);
        assert!(!s.keys_in_sector(101).any(|k| k == k101), "LastKnown excluded from spatial index");
        assert_eq!(s.revalidate(k101, &[FactGroup::Identity, FactGroup::Kinematics], 12, 100),
            Revalidation::LastKnownOnly { group: FactGroup::Identity, at: 10 });
        let rv = s.revalidate(k101, &[FactGroup::Identity], 12, 100);
        assert!(!rv.allows_irreversible() && rv.allows_strategic());
        // Explicit death only.
        assert!(s.mark_dead(k101, 13));
        assert!(s.is_dead(k101));
        assert_eq!(s.visibility(k101), Some(Visibility::Gone));
        assert!(s.row_by_key(k101).is_none());
        assert_eq!(s.dead_key_count(), 1);
        assert!(!s.mark_dead(k101, 14));
        // Reuse same raw native with a new exact generation never aliases dead key.
        let mut reused = contact(101, 200, 2);
        reused.incarnation = Some(77);
        s.observe_visible_complete(15, 3, &[contact(100, 200, 2), contact(102, 200, 2), reused]).unwrap();
        let k101_new = key_contact(&s, 101);
        assert_eq!(k101_new.id.incarnation, 77);
        assert_ne!(k101_new, k101);
        assert!(s.row_by_key(k101).is_none());
        assert!(s.is_dead(k101), "dead tombstone retained for old key");
        assert_eq!(s.visibility(k101_new), Some(Visibility::Visible));
        // Exact generation replacement retires old key (not death).
        let mut g1 = contact(300, 200, 2); g1.incarnation = Some(5);
        s.observe_visible_complete(16, 4, &[g1]).unwrap();
        let kg1 = key_contact(&s, 300);
        let mut g2 = contact(300, 200, 2); g2.incarnation = Some(6);
        let r = s.observe_visible_complete(17, 5, &[g2]).unwrap();
        let kg2 = key_contact(&s, 300);
        assert_ne!(kg1, kg2);
        assert!(s.row_by_key(kg1).is_none());
        assert!(r.retired_keys >= 1);
        assert!(!s.is_dead(kg1));
        // LastKnown cap evicts oldest hidden explicitly, never live own.
        let cfg = ProjectionConfig { last_known_capacity: 2, ..ProjectionConfig::default() };
        let mut cap = ProjectionStore::new(ctx(), cfg);
        cap.observe_visible_complete(1, 1, &[contact(1, 200, 2), contact(2, 200, 2), contact(3, 200, 2)]).unwrap();
        let r = cap.observe_visible_complete(2, 2, &[]).unwrap();
        assert_eq!(r.hidden, 3);
        assert_eq!(r.evicted_last_known, 1);
        assert!(cap.hidden_len() <= 2);
        assert!(cap.visible_complete_empty());
        assert_eq!(cap.dead_key_count(), 0, "hidden eviction is not death");
    }

    #[test]
    fn capacity_overflow_is_explicit_atomic_and_houses_hold_120() {
        let cfg = ProjectionConfig { own_capacity: 2, contact_capacity: 3, last_known_capacity: 1,
            house_capacity: 3, event_capacity: 4, sector_cells: 16 };
        let mut s = ProjectionStore::new(ctx(), cfg);
        assert_eq!(s.apply_own_census(1, &[own_row(1, 10), own_row(2, 10), own_row(3, 10)]),
            Err(ProjectionError::CapacityExceeded(CollectionKind::OwnRoster)));
        assert_eq!(s.own_len(), 0, "failed own capacity admission is atomic");
        s.apply_own_census(1, &[own_row(1, 10), own_row(2, 10)]).unwrap();
        assert_eq!(s.observe_own_partial(2, 1, 0, &[own_row(3, 10)]),
            Err(ProjectionError::CapacityExceeded(CollectionKind::OwnRoster)));
        assert_eq!(s.own_len(), 2, "no live own row dropped or partially added");
        // Contact pool overflow: explicit error and no partial mutation.
        s.observe_visible_complete(1, 1, &[contact(1, 200, 2), contact(2, 200, 2), contact(3, 200, 2)]).unwrap();
        assert_eq!(s.observe_visible_complete(2, 2,
            &[contact(1, 200, 2), contact(2, 200, 2), contact(3, 200, 2), contact(4, 200, 2)]),
            Err(ProjectionError::CapacityExceeded(CollectionKind::ContactPool)));
        assert_eq!(s.contact_len(), 3);
        let r = s.observe_visible_complete(2, 2, &[contact(1, 200, 2), contact(2, 200, 2)]).unwrap();
        assert_eq!(r.hidden, 1);
        assert_eq!(s.hidden_len(), 1);
        // New visible row at full pool deterministically evicts hidden last-known.
        let r = s.observe_visible_complete(3, 3,
            &[contact(1, 200, 2), contact(2, 200, 2), contact(4, 200, 2)]).unwrap();
        assert!(r.evicted_pool >= 1);
        assert_eq!(s.visible_len(), 3);
        assert_eq!(s.contact_len(), 3);
        // House table >=120 houses with explicit bounded capacity.
        let mut h = HouseTable::new(DEFAULT_HOUSE_CAPACITY);
        for house in 1..=120 {
            h.insert(HouseRelation { house, ally: house % 2 == 0, enemy: house % 3 == 0,
                neutral: false, public_standing: 0 }).unwrap();
        }
        assert_eq!(h.len(), 120);
        assert!(h.get(120).is_some());
        let mut small = HouseTable::new(3);
        for house in 1..=3 { small.insert(HouseRelation { house, ..Default::default() }).unwrap(); }
        assert_eq!(small.insert(HouseRelation { house: 4, ..Default::default() }),
            Err(ProjectionError::CapacityExceeded(CollectionKind::Houses)));
        small.insert(HouseRelation { house: 1, ally: true, ..Default::default() }).unwrap();
        assert!(small.get(1).unwrap().ally);
    }

    #[test]
    fn rules_context_generation_and_authority_revalidation() {
        let mut s = ProjectionStore::new(ctx(), ProjectionConfig::default());
        assert_eq!(s.refresh_rule_batch(0x12, [(5, info(10))], 1),
            Err(ProjectionError::RuleDigestMismatch));
        assert_eq!(s.refresh_rule_batch(0x11, [(5, info(10)), (6, info(20))], 1), Ok(1));
        assert!(s.type_info(5).is_some() && s.type_info(6).is_none());
        assert_eq!(s.refresh_rule_batch(0x11, [(5, info(10)), (6, info(20))], 5), Ok(2));
        assert_eq!(s.rules().generation(), 1);
        s.apply_own_census(5, &[own_row(5, 100)]).unwrap();
        let key = key_own(&s, 5);
        assert!(s.mark_fact(key, FactGroup::Authority, FactState::Current, 5));
        assert_eq!(s.revalidate(key, &[FactGroup::Identity, FactGroup::Kinematics,
            FactGroup::Authority], 5, 0), Revalidation::Current);
        assert_eq!(s.revoke_authority(6), 6);
        let rv = s.revalidate(key, &[FactGroup::Authority], 6, 0);
        assert!(matches!(rv, Revalidation::Stale { group: FactGroup::Authority,
            state: FactState::Refused, .. }));
        assert!(s.mark_fact(key, FactGroup::Authority, FactState::Current, 7));
        assert_eq!(s.revalidate(key, &[FactGroup::Authority], 7, 0), Revalidation::Current);
        assert!(s.set_flags(key, FLAG_MANUAL_HOLD, 7));
        assert!(!s.revalidate(key, &[FactGroup::Authority], 7, 0).allows_irreversible());
        s.set_flags(key, 0, 7);
        assert_eq!(s.revalidate(key, &[FactGroup::Authority], 7, 0), Revalidation::Current);
        // Rule digest change: O(1) generation bump + rules cache invalidated; rows
        // retained stale, old evidence never Current until refreshed.
        let gen_before = s.generation();
        let rc = s.observe_context(ProjectionContext { rule_digest: 0x22, ..ctx() });
        assert!(rc.changed && rc.rules_invalidated && !rc.seat_changed);
        assert_eq!(rc.generation, gen_before + 1);
        assert_eq!(rc.stale_rows, 1);
        assert!(s.rules().is_empty());
        assert!(s.type_info(5).is_none());
        assert!(s.row_by_key(key).is_none());
        assert_eq!(s.revalidate(key, &[FactGroup::Identity], 7, 10), Revalidation::Missing);
        assert_eq!(s.refresh_rule_batch(0x11, [(5, info(10))], 1),
            Err(ProjectionError::RuleDigestMismatch));
        assert_eq!(s.refresh_rule_batch(0x22, [(5, info(11))], 1), Ok(1));
        assert_eq!(s.type_info(5).unwrap().power, 11);
        let clean = s.cleanup_stale_rows(10);
        assert_eq!((clean.removed, clean.scan_complete), (1, true));
        // Same seat/rule change preserves own ActorId on the next complete census.
        s.apply_own_census(6, &[own_row(5, 100)]).unwrap();
        assert_eq!(key_own(&s, 5), key, "rule change preserves identity continuity");
        let k5 = key;
        // Authority epoch change also bumps generation, preserves own identity.
        let rc = s.observe_context(ProjectionContext { authority_epoch: 2, ..s.context() });
        assert!(rc.changed && rc.authority_invalidated && !rc.seat_changed);
        assert!(s.row_by_key(k5).is_none());
        s.apply_own_census(7, &[own_row(5, 100)]).unwrap();
        assert_eq!(key_own(&s, 5), k5);
        // Seat change: continuity gap/quarantine and fresh incarnations.
        let rc = s.observe_context(ProjectionContext { seat: 8, ..s.context() });
        assert!(rc.seat_changed && rc.rules_invalidated);
        assert!(s.is_continuity_gap());
        assert_eq!(s.revalidate(k5, &[FactGroup::Identity], 7, 10), Revalidation::Quarantined);
        s.apply_own_census(8, &[own_row(5, 100)]).unwrap();
        let k5_new = key_own(&s, 5);
        assert_ne!(k5_new.id.incarnation, k5.id.incarnation);
        assert!(!s.is_continuity_gap());
    }

    #[test]
    fn indexes_dirty_spatial_revision_and_aging_freshness() {
        let mut s = ProjectionStore::new(ctx(), ProjectionConfig::default());
        let mut rows = Vec::new();
        rows.push(OwnObservation { native: 1, ty: 100, cell: 16, role: 4, group: 9, region: 3, flags: FLAG_IDLE | FLAG_PROTECTED });
        rows.push(OwnObservation { native: 2, ty: 100, cell: 32, role: 5, group: 9, region: 4, flags: FLAG_ACTIVE });
        s.apply_own_census(1, &rows).unwrap();
        let k1 = key_own(&s, 1);
        let k2 = key_own(&s, 2);
        assert_eq!(s.keys_by_role(4).collect::<Vec<_>>(), vec![k1]);
        assert_eq!(s.keys_by_group(9).count(), 2);
        assert_eq!(s.keys_by_region(3).collect::<Vec<_>>(), vec![k1]);
        assert_eq!(s.keys_in_sector(1).collect::<Vec<_>>(), vec![k1]);
        assert_eq!(s.keys_in_sector(2).collect::<Vec<_>>(), vec![k2]);
        assert_eq!(s.keys_with_flag(FLAG_PROTECTED).collect::<Vec<_>>(), vec![k1]);
        // Move row: old spatial bucket removed, new added; role/flag indexes update.
        s.observe_own_partial(2, 1, 0, &[OwnObservation { native: 1, ty: 100, cell: 80,
            role: 6, group: 9, region: 3, flags: FLAG_ACTIVE }]).unwrap();
        assert!(!s.keys_in_sector(1).any(|k| k == k1));
        assert!(s.keys_in_sector(5).any(|k| k == k1));
        assert_eq!(s.keys_by_role(4).count(), 0);
        assert_eq!(s.keys_by_role(6).collect::<Vec<_>>(), vec![k1]);
        assert_eq!(s.keys_with_flag(FLAG_PROTECTED).count(), 0);
        assert!(s.keys_with_flag(FLAG_ACTIVE).any(|k| k == k1));
        // Dirty priority ordering and clearing.
        let d = s.take_dirty(10);
        assert_eq!(d.len(), 2, "census rows start dirty urgent");
        assert_eq!(s.take_dirty(10).len(), 0);
        assert!(s.set_dirty(k2, DirtyMask::KINEMATICS));
        assert!(s.set_dirty(k1, DirtyMask::HAZARD));
        assert_eq!(s.dirty_urgent_count(), 1);
        let urgent = s.take_dirty(1);
        assert_eq!(urgent, vec![k1], "urgent dirty served first");
        assert_eq!(s.take_dirty(2), vec![k2]);
        assert_eq!(s.dirty_count(), 0);
        // Cheap generation/version check and aging freshness.
        s.apply_own_census(10, &[own_row(5, 100)]).unwrap();
        let k5 = key_own(&s, 5);
        let row = *s.row_by_key(k5).unwrap();
        assert!(s.cheap_revision_check(k5, row.version, row.owner_revision));
        assert!(s.mark_fact(k5, FactGroup::Identity, FactState::Current, 10));
        assert!(s.mark_fact(k5, FactGroup::Kinematics, FactState::Current, 10));
        assert_eq!(s.revalidate(k5, &[FactGroup::Identity, FactGroup::Kinematics], 12, 5),
            Revalidation::Current);
        assert!(!s.revalidate(k5, &[FactGroup::Identity, FactGroup::Kinematics], 20, 5)
            .allows_irreversible());
        assert!(!s.cheap_revision_check(k5, row.version, row.owner_revision));
        // Owner revision hook via OwnerChanged inbox event.
        let mut inbox = EventInbox::new(9, 8);
        let mut ev = InboxEvent::new(12, 9, InboxEventKind::OwnerChanged, Some(k5));
        ev.owner = 44;
        assert_eq!(inbox.push(ev, 20), InboxPush::Queued);
        let rep = s.apply_inbox(&mut inbox, 4, 20);
        assert_eq!(rep.owner_changes, 1);
        let row2 = *s.row_by_key(k5).unwrap();
        assert_eq!(row2.owner, 44);
        assert_eq!(row2.owner_revision, row.owner_revision + 1);
        // Hidden contacts removed from spatial/active indexes.
        s.observe_visible_complete(11, 1, &[contact(50, 200, 2)]).unwrap();
        let k50 = key_contact(&s, 50);
        assert!(s.keys_in_sector(50).any(|k| k == k50));
        s.mark_visibility_lost(k50, 12);
        assert!(!s.keys_in_sector(50).any(|k| k == k50));
        assert!(!s.keys_with_flag(FLAG_IDLE).any(|k| k == k50));
        assert!(s.hidden_keys().any(|k| k == k50));
    }

    #[test]
    fn event_inbox_merge_priority_overflow_gap_and_apply() {
        let k1 = EntityKey::own(ActorId { session: 9, native: 1, incarnation: 1 });
        let k2 = EntityKey::own(ActorId { session: 9, native: 2, incarnation: 2 });
        let mut inbox = EventInbox::new(9, 3);
        let now = 30;
        assert_eq!(inbox.push(InboxEvent::hint(10, 8, k1, DirtyMask::KINEMATICS), now),
            InboxPush::StaleSession);
        assert_eq!(inbox.push(InboxEvent::hint(31, 9, k1, DirtyMask::KINEMATICS), now),
            InboxPush::FutureTick);
        assert_eq!(inbox.push(InboxEvent::hint(10, 9, k1, DirtyMask::KINEMATICS), now),
            InboxPush::Queued);
        assert_eq!(inbox.push(InboxEvent::hint(11, 9, k1, DirtyMask::COMBAT), now),
            InboxPush::Merged);
        assert_eq!(inbox.merged_hints(), 1);
        let receipt = InboxEvent::new(10, 9, InboxEventKind::DispatchReceipt, Some(k1)).receipt(5, 9);
        assert_eq!(inbox.push(receipt.clone(), now), InboxPush::Queued);
        assert_eq!(inbox.push(receipt, now), InboxPush::DuplicateTicket);
        let death2 = InboxEvent::new(12, 9, InboxEventKind::Death, Some(k2));
        assert_eq!(inbox.push(death2, now), InboxPush::Queued);
        let death1 = InboxEvent::new(13, 9, InboxEventKind::Death, Some(k1));
        assert_eq!(inbox.push(death1, now), InboxPush::OverflowGap);
        assert!(inbox.has_gap() && inbox.overflow_dropped() == 1);
        // Mergeable hints fold into bounded overflow markers even when full.
        let h4 = EntityKey::own(ActorId { session: 9, native: 4, incarnation: 4 });
        let h5 = EntityKey::own(ActorId { session: 9, native: 5, incarnation: 5 });
        let h6 = EntityKey::own(ActorId { session: 9, native: 6, incarnation: 6 });
        let h7 = EntityKey::own(ActorId { session: 9, native: 7, incarnation: 7 });
        assert_eq!(inbox.push(InboxEvent::hint(14, 9, h4, DirtyMask::KINEMATICS), now), InboxPush::HintStored);
        assert_eq!(inbox.push(InboxEvent::hint(15, 9, h5, DirtyMask::KINEMATICS), now), InboxPush::HintStored);
        assert_eq!(inbox.push(InboxEvent::hint(16, 9, h6, DirtyMask::KINEMATICS), now), InboxPush::HintStored);
        assert_eq!(inbox.push(InboxEvent::hint(17, 9, h7, DirtyMask::KINEMATICS), now), InboxPush::OverflowGap);
        assert_eq!(inbox.overflow_dropped(), 2);
        assert!(inbox.clear_gap_after_reconcile() && !inbox.has_gap());
        // Late non-critical hint after watermark is ignored.
        assert_eq!(inbox.push(InboxEvent::hint(9, 9, h4, DirtyMask::HEALTH), now), InboxPush::LateIgnored);
        // Deterministic order: critical first, then tick, then sequence.
        let first = inbox.drain(2, now);
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].kind, InboxEventKind::Death);
        assert_eq!(first[1].kind, InboxEventKind::DispatchReceipt);
        assert_eq!(inbox.pending_hint_markers(), 1, "promotion refills queue to capacity");
        let rest = inbox.drain_all(now);
        assert_eq!(rest.len(), 4, "all promoted overflow hints are drained too");
        assert_eq!(rest[0].kind, InboxEventKind::DirtyHint);
        assert!(rest.iter().any(|e| e.key == Some(h4)));
        assert_eq!(inbox.len(), 0);
        // Store apply: death removes contact/dead tombstone; visibility loss hidden not dead;
        // control loss revokes authority; continuity gap quarantines own.
        let mut s = ProjectionStore::new(ctx(), ProjectionConfig::default());
        s.apply_own_census(1, &[own_row(5, 100)]).unwrap();
        s.observe_visible_complete(1, 1, &[contact(100, 200, 2), contact(101, 200, 2)]).unwrap();
        let kown = key_own(&s, 5);
        let k100 = key_contact(&s, 100);
        let k101 = key_contact(&s, 101);
        let mut store_inbox = EventInbox::new(9, 12);
        store_inbox.push(InboxEvent::new(2, 9, InboxEventKind::OwnerChanged, Some(kown)).owner(42), 20);
        store_inbox.push(InboxEvent::new(3, 9, InboxEventKind::Death, Some(k100)), 20);
        store_inbox.push(InboxEvent::new(4, 9, InboxEventKind::VisibilityLost, Some(k101)), 20);
        store_inbox.push(InboxEvent::new(5, 9, InboxEventKind::ControlLost, Some(kown)), 20);
        store_inbox.push(InboxEvent::hint(6, 9, kown, DirtyMask::PRODUCTION), 20);
        store_inbox.push(InboxEvent::new(7, 9, InboxEventKind::ContinuityGap, None), 20);
        let rep = s.apply_inbox(&mut store_inbox, 10, 20);
        assert_eq!(rep.processed, 6);
        assert_eq!(rep.deaths, 1);
        assert_eq!(rep.owner_changes, 1);
        assert_eq!(rep.hidden, 1);
        assert_eq!(rep.revocations, 1);
        assert_eq!(rep.continuity_gaps, 1);
        assert!(rep.dirtied >= 1);
        assert!(s.is_dead(k100));
        assert!(!s.is_dead(k101) && s.visibility(k101) == Some(Visibility::Hidden));
        assert_eq!(s.row_by_key(kown).unwrap().owner, 42);
        assert!(s.authority_barrier() >= 5);
        assert!(s.is_continuity_gap());
        assert_eq!(s.revalidate(kown, &[FactGroup::Identity], 10, 20), Revalidation::Quarantined);
        assert!(s.row_by_key(kown).unwrap().dirty.contains(DirtyMask::PRODUCTION));
    }

    #[test]
    fn scale_17_to_20k_own_and_contacts_with_memory_report() {
        for n in [17usize, 200, 1_000, 5_000, 10_000, 20_000] {
            let mut s = ProjectionStore::new(ctx(), ProjectionConfig::default());
            let own: Vec<OwnObservation> = (1..=n as i64).map(|i| own_row(i, 100 + i % 7)).collect();
            s.apply_own_census(1, &own).unwrap();
            assert_eq!(s.own_len(), n);
            assert!(s.own_coverage().is_complete());
            assert!(!s.own_complete_empty());
            let contacts: Vec<ContactObservation> = (1..=n as i64)
                .map(|i| contact(1_000_000 + i, 200 + i % 5, 2 + i % 3)).collect();
            s.observe_visible_complete(2, 1, &contacts).unwrap();
            assert_eq!(s.visible_len(), n);
            assert_eq!(s.contact_len(), n);
            assert!(s.visible_coverage().is_complete());
            let last_own = key_own(&s, n as i64);
            let last_contact = key_contact(&s, 1_000_000 + n as i64);
            assert_eq!(s.revalidate(last_own, &[FactGroup::Identity, FactGroup::Kinematics], 2, 10),
                Revalidation::Current);
            assert_eq!(s.revalidate(last_contact, &[FactGroup::Identity, FactGroup::Kinematics], 2, 10),
                Revalidation::Current);
            // Visibility loss on half: hidden/LastKnown not dead, excluded from spatial.
            let half = n / 2;
            let keep: Vec<ContactObservation> = (1..=half as i64)
                .map(|i| contact(1_000_000 + i, 200 + i % 5, 2 + i % 3)).collect();
            let r = s.observe_visible_complete(3, 2, &keep).unwrap();
            assert_eq!(r.hidden, n - half);
            assert_eq!(s.visible_len(), half);
            assert!(s.hidden_len() <= DEFAULT_LAST_KNOWN_CAPACITY);
            let hidden_key = key_contact(&s, 1_000_000 + n as i64);
            assert!(!s.is_dead(hidden_key));
            assert!(!s.keys_in_sector((1_000_000 + n as i64) * 16).any(|k| k == hidden_key));
            let _ = s.take_dirty(n * 2 + 16);
            let m = s.memory_report();
            assert!(m.row_size <= 256, "row size {} should stay compact", m.row_size);
            assert!(m.estimated_total_bytes <= HARD_MEMORY_LIMIT_BYTES,
                "n={n} estimate {} exceeds 24MiB", m.estimated_total_bytes);
            if n == 20_000 {
                assert!(m.estimated_total_bytes <= SOFT_MEMORY_LIMIT_BYTES,
                    "20k estimate {} should fit 20MiB soft target (rows={} idx={} row_size={})",
                    m.estimated_total_bytes, m.row_bytes, m.index_entries, m.row_size);
                assert_eq!((m.own_rows, m.contact_rows), (20_000, 20_000));
                println!("projection20k rows={} row_size={} row_bytes={} index_entries={} dirty={} visible={} hidden={} estimated={} soft={} hard={}",
                    m.own_rows + m.contact_rows, m.row_size, m.row_bytes, m.index_entries,
                    m.dirty, m.visible, m.hidden, m.estimated_total_bytes,
                    m.soft_limit_bytes, m.hard_limit_bytes);
            }
        }
    }

    #[test]
    fn projection_batch_slices_20k_at_100_units_per_frame() {
        let mut s = ProjectionStore::new(ctx(), ProjectionConfig::default());
        let mut batch = ProjectionBatch::new();
        let own = (1..=20_000i64).map(|i| own_row(i, 100 + i % 7));
        batch.queue_own(1, 1, true, own).unwrap();
        let contacts = (1..=20_000i64)
            .map(|i| contact(1_000_000 + i, 200 + i % 5, 2 + i % 3));
        batch.queue_contacts(2, 1, true, contacts).unwrap();
        let mut frames = 0usize;
        let mut own_applied = 0usize;
        let mut contacts_applied = 0usize;
        let mut last = SliceReport::default();
        while !batch.is_done() {
            frames += 1;
            assert!(frames <= 1000, "bounded slice loop");
            let r = batch.apply_slice(&mut s, DEFAULT_SLICE_UNITS, 100).unwrap();
            assert!(r.examined <= DEFAULT_SLICE_UNITS);
            own_applied += r.own_applied;
            contacts_applied += r.contacts_applied;
            last = r;
        }
        assert!(last.done);
        assert!(last.own_complete && last.contacts_complete);
        assert_eq!(frames, 400, "20k own + 20k contacts at 100 units/frame");
        assert_eq!((own_applied, contacts_applied), (20_000, 20_000));
        assert_eq!(s.own_len(), 20_000);
        assert_eq!(s.visible_len(), 20_000);
        assert_eq!(s.own_coverage(), Coverage::Complete { at: 1, scope: ScanScope::OwnRoster });
        assert_eq!(s.visible_coverage(), Coverage::Complete { at: 2, scope: ScanScope::VisibleContacts });
        let k = key_contact(&s, 1_020_000);
        assert_eq!(s.revalidate(k, &[FactGroup::Identity, FactGroup::Kinematics], 2, 10),
            Revalidation::Current);
        // Capacity overflow through slices is explicit and atomic before mutation.
        let small = ProjectionConfig { own_capacity: 50, contact_capacity: 50, ..ProjectionConfig::default() };
        let mut cap = ProjectionStore::new(ctx(), small);
        let mut b2 = ProjectionBatch::new();
        b2.queue_own(1, 1, true, (1..=100i64).map(|i| own_row(i, 100))).unwrap();
        assert_eq!(b2.apply_slice(&mut cap, 100, 10),
            Err(ProjectionError::CapacityExceeded(CollectionKind::OwnRoster)));
        assert_eq!(cap.own_len(), 0);
        let mut b3 = ProjectionBatch::new();
        b3.queue_contacts(1, 1, true, (1..=100i64).map(|i| contact(1_000 + i, 200, 2))).unwrap();
        assert_eq!(b3.apply_slice(&mut cap, 100, 10),
            Err(ProjectionError::CapacityExceeded(CollectionKind::ContactPool)));
        assert_eq!(cap.contact_len(), 0);
        // Partial contact batch never claims Complete or hides absent visible rows.
        let mut part = ProjectionStore::new(ctx(), ProjectionConfig::default());
        part.observe_visible_complete(1, 1, &[contact(1, 200, 2)]).unwrap();
        let mut pb = ProjectionBatch::new();
        pb.queue_contacts(2, 1, false, (2..=20i64).map(|i| contact(i, 200, 2))).unwrap();
        let mut slices = 0usize;
        while !pb.is_done() {
            slices += 1;
            let r = pb.apply_slice(&mut part, 5, 10).unwrap();
            assert!(!r.contacts_complete);
            assert!(matches!(part.visible_coverage(), Coverage::Partial { .. }));
        }
        assert_eq!(slices, 4, "19 rows at 5 units/frame");
        assert_eq!(part.visible_len(), 20, "existing visible row not hidden by partial");
    }

    #[test]
    fn deterministic_replay_is_identical() {
        fn run() -> Vec<String> {
            let mut s = ProjectionStore::new(ctx(), ProjectionConfig::default());
            let mut log = Vec::new();
            let own: Vec<_> = (1..=40i64).map(|i| own_row(i, 100 + i % 4)).collect();
            let r = s.apply_own_census(1, &own).unwrap();
            log.push(format!("own {r:?}"));
            let contacts: Vec<_> = (1..=40i64).map(|i| contact(1000 + i, 200 + i % 3, 2)).collect();
            let r = s.observe_visible_complete(2, 1, &contacts).unwrap();
            log.push(format!("contacts {r:?}"));
            for k in s.own_keys() { log.push(format!("own {k:?} {:?}", s.row_by_key(k).map(|r| (r.ty, r.version, r.dirty)))); }
            for k in s.visible_keys() { log.push(format!("vis {k:?}")); }
            log.push(format!("dirty {:?}", s.take_dirty(30)));
            let keep: Vec<_> = (1..=20i64).map(|i| contact(1000 + i, 200 + i % 3, 2)).collect();
            let r = s.observe_visible_complete(3, 2, &keep).unwrap();
            log.push(format!("hide {r:?}"));
            log.push(format!("stats {:?}", s.stats()));
            log.push(format!("mem {:?}", s.memory_report()));
            log
        }
        assert_eq!(run(), run());
    }
}
