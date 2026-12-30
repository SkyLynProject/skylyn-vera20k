//! Squad selection, target regrouping and local AA reserve, ported from
//! native `assist/squads.rs` (V49 garrison/fist/harass split, partial
//! selection at 128..=65536 rows, stable duplicate-row take/fill, AA reserve
//! from the whole eligible list, and the rolling membership audit digest).
//!
//! Pure L0 projection: it consumes an already-built census and never issues a
//! task or command. The caller owns action and Host census construction.
use std::collections::{BTreeMap, BTreeSet};
use super::doctrine_policy::{theater_garrison, theater_profile, TheaterProfile};

/// How often membership is rebuilt, in frames (twenty seconds).
pub const REGROUP_FRAMES: u64 = 300;
/// How long a team keeps its target, in frames (two minutes).
pub const TARGET_LOCK_FRAMES: u64 = 1_800;
/// Ceiling on how many units a raid on the base may call home.
pub const DEFEND_MAX: usize = 12;
/// Native `squads.rs::PEACETIME_GARRISON` (also in doctrine_policy).
pub const PEACETIME_GARRISON: usize = 7;
/// Native `advance.rs::THREAT_RADIUS` (18 cells).
pub const HOME_THREAT_CELLS: i32 = 18;
/// How large the army has to be before the fist can take a base.
pub const ARMY_TO_ATTACK: usize = 10;
pub const HARASS_MIN: usize = 2;
pub const HARASS_MAX: usize = 4;
const RANK_MIN_ROWS: usize = 128;
const RANK_MAX_ROWS: usize = 65_536;
const RANK_DIGEST_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const RANK_DIGEST_PRIME: u64 = 0x0000_0100_0000_01b3;

pub type Cell = (u16, u16);

#[inline]
pub fn squared_distance(a: Cell, b: Cell) -> i64 {
    let dx = i64::from(a.0) - i64::from(b.0);
    let dy = i64::from(a.1) - i64::from(b.1);
    dx * dx + dy * dy
}

pub fn within_home_ring(cell: Cell, home: Cell) -> bool {
    squared_distance(cell, home) <= 24 * 24
}

/// Native partial-selection threshold: only opt-in mode Some(true),
/// 128..=65536 candidate rows, and a prefix no larger than a quarter of rows.
pub fn partial_rank(mode: Option<bool>, n: usize, want: usize) -> bool {
    mode == Some(true) && (RANK_MIN_ROWS..=RANK_MAX_ROWS).contains(&n)
        && want > 0 && want <= n / 4
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot { Building, Infantry, Vehicle, Aircraft, Ship }

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Traits {
    pub combat: bool,
    pub scout: bool,
    pub spawned: bool,
    pub irreplaceable: bool,
    pub yard_maker: bool,
    pub harvester: bool,
    pub aircraft: bool,
    pub armed: bool,
}

/// One house object as the squad layer sees it. Use `Unit::new`/`vehicle`
/// helpers or mutate public fields (`slot`, `traits`, ...) after creation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unit {
    pub entity_id: u64,
    pub type_id: i64,
    pub cell: Cell,
    pub points: i32,
    pub in_service: bool,
    pub orderable: bool,
    pub hand: bool,
    pub slot: Slot,
    pub traits: Traits,
}
impl Unit {
    pub fn new(entity_id: u64, cell: Cell) -> Self {
        Self { entity_id, type_id: 0, cell, points: 100, in_service: false,
            orderable: true, hand: false, slot: Slot::Infantry,
            traits: Traits { combat: true, armed: true, ..Traits::default() } }
    }
    pub fn vehicle(entity_id: u64, cell: Cell) -> Self {
        Self { slot: Slot::Vehicle, ..Self::new(entity_id, cell) }
    }
    pub fn controllable(&self) -> bool {
        self.orderable && !self.hand && !self.traits.spawned
    }
    pub fn in_service(&self) -> bool { self.in_service }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TypeFacts { pub infantry: bool, pub speed: i32 }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnemyEntity {
    pub entity_id: u64,
    pub type_id: i64,
    pub cell: Cell,
}
impl EnemyEntity {
    pub fn new(entity_id: u64, cell: Cell) -> Self {
        Self { entity_id, type_id: 0, cell }
    }
}

/// House assets for one frame, as consumed by squad regrouping. Host
/// projection must fill these from current-frame facts; missing fields stay
/// conservatively unavailable and never imply a unit/presence.
#[derive(Debug, Clone, Default)]
pub struct Census {
    pub types: BTreeMap<i64, TypeFacts>,
    pub units: Vec<Unit>,
    pub base_cell: Option<Cell>,
    pub yards: usize,
    pub refineries: usize,
    pub enemy_houses: usize,
    pub mobile_aa: BTreeSet<u64>,
    pub elites: BTreeSet<u64>,
    pub detached: BTreeSet<u64>,
    pub unavailable: BTreeSet<u64>,
    pub borrowed_defenders: BTreeSet<u64>,
    pub enemies: Vec<EnemyEntity>,
}
impl Census {
    pub fn facts(&self, type_id: i64) -> Option<TypeFacts> {
        self.types.get(&type_id).copied()
    }
    pub fn available(&self, unit: &Unit) -> bool {
        unit.traits.combat && unit.controllable() && !unit.in_service()
            && unit.points > 0 && !unit.traits.yard_maker && !unit.traits.harvester
            && !self.unavailable.contains(&unit.entity_id)
    }
    pub fn main_available(&self, unit: &Unit) -> bool {
        self.available(unit) && !self.detached.contains(&unit.entity_id)
            && !unit.traits.irreplaceable && unit.slot != Slot::Ship
    }
    pub fn available_fighters(&self) -> usize {
        self.units.iter().filter(|u| self.available(u)).count()
    }
    pub fn enemies_near(&self, cell: Cell, radius: i32) -> usize {
        let reach = i64::from(radius).saturating_mul(i64::from(radius));
        self.enemies.iter().filter(|enemy| squared_distance(enemy.cell, cell) <= reach).count()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role { Defend, Scout, Harass, Attack }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SquadState { Muster, Ready }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Squad {
    pub role: Role,
    pub members: BTreeSet<u64>,
    pub target: Option<u64>,
    pub lock_until: u64,
    pub want: usize,
    pub state: SquadState,
}
impl Squad {
    pub fn locked(&self, tick: u64) -> bool {
        self.target.is_some() && tick < self.lock_until
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SelectionWork {
    pub partial: bool,
    pub candidate_rows: u64,
    pub rank_evals: u64,
    pub prefix_sorted: u64,
    pub tail_sorted: u64,
    pub tail_fallback: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionAudit {
    pub regroups: u64,
    pub defend_lists: u64,
    pub harass_lists: u64,
    pub partial_lists: u64,
    pub full_lists: u64,
    pub candidate_rows: u64,
    pub rank_evals: u64,
    pub prefix_sorted: u64,
    pub tail_sorted: u64,
    pub tail_fallbacks: u64,
    pub member_rows: u64,
    pub membership_digest: u64,
}
impl Default for SelectionAudit {
    fn default() -> Self {
        Self { regroups: 0, defend_lists: 0, harass_lists: 0, partial_lists: 0,
            full_lists: 0, candidate_rows: 0, rank_evals: 0, prefix_sorted: 0,
            tail_sorted: 0, tail_fallbacks: 0, member_rows: 0,
            membership_digest: RANK_DIGEST_OFFSET }
    }
}
impl SelectionAudit {
    fn selection(&mut self, defend: bool, w: SelectionWork) {
        if defend { self.defend_lists = self.defend_lists.saturating_add(1); }
        else { self.harass_lists = self.harass_lists.saturating_add(1); }
        if w.partial { self.partial_lists = self.partial_lists.saturating_add(1); }
        else { self.full_lists = self.full_lists.saturating_add(1); }
        self.candidate_rows = self.candidate_rows.saturating_add(w.candidate_rows);
        self.rank_evals = self.rank_evals.saturating_add(w.rank_evals);
        self.prefix_sorted = self.prefix_sorted.saturating_add(w.prefix_sorted);
        self.tail_sorted = self.tail_sorted.saturating_add(w.tail_sorted);
        self.tail_fallbacks = self.tail_fallbacks.saturating_add(u64::from(w.tail_fallback));
    }
    fn fold(&mut self, value: u64) {
        for byte in value.to_le_bytes() {
            self.membership_digest = (self.membership_digest ^ u64::from(byte))
                .wrapping_mul(RANK_DIGEST_PRIME);
        }
    }
    fn regroup(&mut self, tick: u64, squads: &[Squad]) {
        self.regroups = self.regroups.saturating_add(1);
        self.fold(tick);
        self.fold(squads.len() as u64);
        for squad in squads {
            self.fold(match squad.role { Role::Defend => 0, Role::Scout => 1,
                Role::Harass => 2, Role::Attack => 3 });
            self.fold(squad.want as u64);
            self.fold(u64::from(squad.state == SquadState::Ready));
            self.fold(u64::from(squad.target.is_some()));
            self.fold(squad.target.unwrap_or(0));
            self.fold(squad.lock_until);
            self.fold(squad.members.len() as u64);
            self.member_rows = self.member_rows.saturating_add(squad.members.len() as u64);
            for &actor in &squad.members { self.fold(actor); }
        }
    }
}

type Ranked<'a, K> = (K, usize, &'a Unit, bool);

fn rank_prefix<K: Ord + Copy>(rows: &mut [Ranked<'_, K>], want: usize) {
    let key = |r: &Ranked<'_, K>| (r.0, r.1);
    if want < rows.len() {
        rows.select_nth_unstable_by_key(want, key);
    }
    rows[..want].sort_unstable_by_key(key);
}

/// AA reserve is selected from the entire eligible list first, then the
/// ordinary rank prefix fills the remaining unique-member quota. If duplicate
/// actor IDs exhaust that prefix, finish from the ordered tail. The tail never
/// runs merely because an AA member is far down the ordinary ranking.
pub fn defend_members<'a, K: Ord + Copy>(
    mut nearest: Vec<&'a Unit>,
    want: usize,
    aa_want: usize,
    mut rank: impl FnMut(&Unit) -> K,
    eligible_aa: impl Fn(&Unit) -> bool,
    mode: Option<bool>,
) -> (BTreeSet<u64>, SelectionWork) {
    let n = nearest.len();
    let mut work = SelectionWork { candidate_rows: n as u64, ..Default::default() };
    if !partial_rank(mode, n, want) {
        if mode.is_none() {
            nearest.sort_by_key(|unit| rank(*unit));
        } else {
            nearest.sort_by_key(|unit| {
                work.rank_evals = work.rank_evals.saturating_add(1);
                rank(*unit)
            });
        }
        work.prefix_sorted = n as u64;
        let mut members: BTreeSet<u64> = nearest.iter().copied()
            .filter(|u| eligible_aa(u)).take(aa_want)
            .map(|u| u.entity_id).collect();
        for unit in nearest {
            if members.len() >= want { break; }
            members.insert(unit.entity_id);
        }
        return (members, work);
    }
    work.partial = true;
    work.rank_evals = n as u64;
    let mut rows: Vec<_> = nearest.into_iter().enumerate()
        .map(|(ordinal, unit)| (rank(unit), ordinal, unit, aa_want > 0 && eligible_aa(unit)))
        .collect();
    let mut members = BTreeSet::new();
    let mut previous = None;
    // At most two AA rows in production. Compare ordinals, not actor IDs:
    // the old AA take() counted rows before deduplicating them.
    for _ in 0..aa_want {
        let best = rows.iter().filter(|r| r.3 && previous.is_none_or(|p| (r.0, r.1) > p))
            .min_by_key(|r| (r.0, r.1));
        let Some(best) = best else { break; };
        previous = Some((best.0, best.1));
        members.insert(best.2.entity_id);
    }
    let prefix = want.min(n);
    rank_prefix(&mut rows, prefix);
    work.prefix_sorted = prefix as u64;
    for row in &rows[..prefix] {
        if members.len() >= want { break; }
        members.insert(row.2.entity_id);
    }
    if members.len() < want && prefix < n {
        work.tail_fallback = true;
        work.tail_sorted = (n - prefix) as u64;
        rows[prefix..].sort_unstable_by_key(|r| (r.0, r.1));
        for row in &rows[prefix..] {
            if members.len() >= want { break; }
            members.insert(row.2.entity_id);
        }
    }
    (members, work)
}

pub fn harass_members<'a, K: Ord + Copy>(
    mut nearest: Vec<&'a Unit>,
    want: usize,
    mut rank: impl FnMut(&Unit) -> K,
    mode: Option<bool>,
) -> (BTreeSet<u64>, SelectionWork) {
    let n = nearest.len();
    let mut work = SelectionWork { candidate_rows: n as u64, ..Default::default() };
    if !partial_rank(mode, n, want) {
        if mode.is_none() {
            nearest.sort_by_key(|unit| rank(*unit));
        } else {
            nearest.sort_by_key(|unit| {
                work.rank_evals = work.rank_evals.saturating_add(1);
                rank(*unit)
            });
        }
        work.prefix_sorted = n as u64;
        return (nearest.into_iter().take(want).map(|u| u.entity_id).collect(), work);
    }
    work.partial = true;
    work.rank_evals = n as u64;
    let mut rows: Vec<_> = nearest.into_iter().enumerate()
        .map(|(ordinal, unit)| (rank(unit), ordinal, unit, false)).collect();
    let prefix = want.min(n);
    rank_prefix(&mut rows, prefix);
    work.prefix_sorted = prefix as u64;
    (rows.into_iter().take(prefix).map(|r| r.2.entity_id).collect(), work)
}

/// Every team, and when the membership was last rebuilt.
#[derive(Debug, Default)]
pub struct Squads {
    squads: Vec<Squad>,
    formed_at: Option<u64>,
    answered_raid: Option<u64>,
    pub selection_audit: SelectionAudit,
}

impl Squads {
    pub fn new() -> Self { Self::default() }
    /// Ownership/relocation boundary: remove this actor, keep other members
    /// and their current target.
    pub fn release_actor(&mut self, id: u64) {
        for squad in &mut self.squads { squad.members.remove(&id); }
    }
    pub fn members(&self) -> BTreeSet<u64> {
        self.squads.iter().flat_map(|squad| squad.members.iter().copied()).collect()
    }
    pub fn regroup(&mut self, tick: u64, census: &Census) {
        self.regroup_focused(tick, census, false);
    }
    pub fn regroup_focused(&mut self, tick: u64, census: &Census, multiple_houses: bool) {
        let profile = theater_profile(false, census.enemy_houses);
        self.regroup_profile(tick, census, multiple_houses, profile);
    }
    pub fn regroup_profile(&mut self, tick: u64, census: &Census,
        multiple_houses: bool, profile: TheaterProfile) {
        self.regroup_profile_with_mode(tick, census, multiple_houses, profile, None);
    }
    /// Native `regroup_profile_with_mode`: `mode = Some(false)` forces the full
    /// stable sort reference, `Some(true)` enables partial selection where
    /// eligible, and `None` keeps the legacy full sort without audit updates.
    pub fn regroup_profile_with_mode(&mut self, tick: u64, census: &Census,
        multiple_houses: bool, profile: TheaterProfile, mode: Option<bool>) {
        let raid = home_threat(census);
        let new_raid = raid.map(|(target, _)| target)
            .filter(|target| Some(*target) != self.answered_raid);
        let interval = if new_raid.is_some() { 0 } else { REGROUP_FRAMES };
        if self.formed_at.is_some_and(|at| tick.saturating_sub(at) < interval) {
            return;
        }
        self.answered_raid = raid.map(|(target, _)| target);
        let held = self.squads.iter().find(|squad| squad.role == Role::Defend)
            .filter(|squad| squad.locked(tick)).and_then(|squad| squad.target);
        let old_defend = self.squad(Role::Defend)
            .map(|squad| squad.members.clone()).unwrap_or_default();
        let old_harass = self.squad(Role::Harass)
            .map(|squad| squad.members.clone()).unwrap_or_default();
        self.formed_at = Some(tick);
        self.squads.clear();

        let mut taken: BTreeSet<u64> = BTreeSet::new();
        let available = census.units.iter().filter(|unit| census.available(unit)
            && !census.detached.contains(&unit.entity_id)).count();
        let scouts: BTreeSet<u64> = census.units.iter().filter(|unit|
            unit.traits.scout && census.available(unit)
                && !census.elites.contains(&unit.entity_id)
                && !census.detached.contains(&unit.entity_id))
            .map(|unit| unit.entity_id).collect();
        let scout_want = scouts.len();
        taken.extend(scouts.iter().copied());
        self.squads.push(Squad { role: Role::Scout, members: scouts, target: None,
            lock_until: tick.saturating_add(TARGET_LOCK_FRAMES), want: scout_want,
            state: SquadState::Ready });

        let raid = raid.map(|(id, _)| id).or(held);
        let anchor = raid.and_then(|id| census.enemies.iter()
            .find(|enemy| enemy.entity_id == id).map(|enemy| enemy.cell))
            .or(census.base_cell);
        let raiders = census.base_cell.map_or(0, |home|
            census.enemies_near(home, HOME_THREAT_CELLS));
        let want = if raiders > 0 {
            raiders.max(DEFEND_MAX).min((available / 2).max(1)).min(available)
        } else if census.base_cell.is_some() {
            theater_garrison(available.saturating_sub(scout_want),
                census.yards.saturating_add(census.refineries), profile)
        } else { 0 };
        let borrowed: BTreeSet<_> = old_defend.intersection(&census.borrowed_defenders)
            .copied().collect();
        if want > 0 || !borrowed.is_empty() {
            let nearest: Vec<&Unit> = census.units.iter().filter(|unit| {
                census.available(unit)
                    && !census.detached.contains(&unit.entity_id)
                    && !taken.contains(&unit.entity_id)
                    && (raiders > 0 || census.base_cell.is_some_and(|home|
                        within_home_ring(unit.cell, home)))
            }).collect();
            let rank = |unit: &Unit| {
                let infantry = census.facts(unit.type_id)
                    .is_some_and(|facts| facts.infantry);
                let distance = anchor.map_or(0, |cell| squared_distance(unit.cell, cell));
                (raid.is_none() && distance > 14 * 14,
                 raid.is_none() && !old_defend.contains(&unit.entity_id),
                 !infantry, distance, unit.entity_id)
            };
            let aa_want = if want >= 4 { 2 } else { usize::from(want >= 2) };
            let (mut members, work) = defend_members(nearest, want, aa_want, rank,
                |u| census.mobile_aa.contains(&u.entity_id)
                    && census.base_cell.is_some_and(|home| within_home_ring(u.cell, home)),
                mode);
            if mode.is_some() { self.selection_audit.selection(true, work); }
            let ready = members.len();
            members.extend(borrowed.iter().copied());
            taken.extend(members.iter().copied());
            let state = if ready >= want { SquadState::Ready } else { SquadState::Muster };
            self.squads.push(Squad { role: Role::Defend, members, target: raid,
                lock_until: tick.saturating_add(TARGET_LOCK_FRAMES), want, state });
        }

        let main_total = census.units.iter().filter(|u| census.main_available(u)).count();
        let main_taken = census.units.iter().filter(|u| census.main_available(u)
            && taken.contains(&u.entity_id)).count();
        let harass_count = if multiple_houses || raiders > 0 { 0 }
            else { harass_allocation(main_total, main_taken) };
        if harass_count >= HARASS_MIN {
            let nearest: Vec<&Unit> = census.units.iter().filter(|unit| {
                census.main_available(unit)
                    && matches!(unit.slot, Slot::Vehicle | Slot::Infantry)
                    && !taken.contains(&unit.entity_id)
            }).collect();
            let enemy = enemy_anchor(census);
            let rank = |unit: &Unit| {
                (census.elites.contains(&unit.entity_id),
                 !old_harass.contains(&unit.entity_id),
                 unit.slot != Slot::Vehicle,
                 std::cmp::Reverse(census.facts(unit.type_id).map_or(0, |ty| ty.speed)),
                 squared_distance(unit.cell, enemy),
                 unit.entity_id)
            };
            let (members, work) = harass_members(nearest, harass_count, rank, mode);
            if mode.is_some() { self.selection_audit.selection(false, work); }
            taken.extend(members.iter().copied());
            let state = if members.len() >= harass_count {
                SquadState::Ready
            } else { SquadState::Muster };
            self.squads.push(Squad { role: Role::Harass, members, target: None,
                lock_until: tick.saturating_add(TARGET_LOCK_FRAMES), want: harass_count, state });
        }

        let attack: BTreeSet<u64> = census.units.iter()
            .filter(|unit| census.available(unit)).map(|unit| unit.entity_id)
            .filter(|id| !taken.contains(id)).collect();
        let state = if census.units.iter().filter(|u| attack.contains(&u.entity_id)
            && census.main_available(u)).count() >= ARMY_TO_ATTACK {
            SquadState::Ready
        } else { SquadState::Muster };
        self.squads.push(Squad { role: Role::Attack, members: attack, target: None,
            lock_until: tick, want: ARMY_TO_ATTACK, state });
        if mode.is_some() { self.selection_audit.regroup(tick, &self.squads); }
    }

    pub fn report_selection(&self, tick: u64) {
        let a = &self.selection_audit;
        let _ = tick;
        let _ = a;
    }

    /// Restore an unassigned actor to Attack but never override another role.
    pub fn restore_attack_member(&mut self, actor: u64) -> bool {
        if self.squads.iter().any(|s| s.role != Role::Attack && s.members.contains(&actor)) {
            return false;
        }
        let Some(team) = self.squads.iter_mut().find(|s| s.role == Role::Attack) else {
            return false;
        };
        team.members.insert(actor);
        true
    }
    pub fn all(&self) -> &[Squad] { &self.squads }
    pub fn squad(&self, role: Role) -> Option<&Squad> {
        self.squads.iter().find(|squad| squad.role == role)
    }
}

fn harass_allocation(fighters: usize, garrison_and_scouts: usize) -> usize {
    let surplus = fighters.saturating_sub(garrison_and_scouts.saturating_add(ARMY_TO_ATTACK));
    if surplus < HARASS_MIN { 0 } else { surplus.min(HARASS_MAX) }
}
fn enemy_anchor(census: &Census) -> Cell {
    census.enemies.first().map_or_else(|| census.base_cell.unwrap_or((0, 0)), |enemy| enemy.cell)
}
fn home_threat(census: &Census) -> Option<(u64, Cell)> {
    let base = census.base_cell?;
    census.enemies.iter()
        .filter(|enemy| squared_distance(enemy.cell, base)
            <= i64::from(HOME_THREAT_CELLS) * i64::from(HOME_THREAT_CELLS))
        .min_by_key(|enemy| (squared_distance(enemy.cell, base), enemy.entity_id))
        .map(|enemy| (enemy.entity_id, enemy.cell))
}

#[cfg(test)]
mod squad_policy_tests {
    use super::*;
    use super::super::doctrine_policy::TheaterProfile::Duel;

    fn unit(entity_id: u64, cell: Cell) -> Unit { Unit::new(entity_id, cell) }

    #[test]
    fn recovered_attack_member_may_return_but_never_steal_another_role() {
        let mut squads = Squads::default();
        for (role, members) in [(Role::Attack, BTreeSet::from([1u64])),
            (Role::Defend, BTreeSet::from([2u64]))] {
            squads.squads.push(Squad { role, members, target: None, lock_until: 0,
                want: 2, state: SquadState::Ready });
        }
        assert!(squads.restore_attack_member(3));
        assert!(squads.restore_attack_member(3));
        assert!(!squads.restore_attack_member(2));
        assert_eq!(squads.squad(Role::Attack).unwrap().members, BTreeSet::from([1, 3]));
        assert_eq!(squads.squad(Role::Defend).unwrap().members, BTreeSet::from([2]));
        squads.release_actor(3);
        assert!(!squads.squad(Role::Attack).unwrap().members.contains(&3));
    }

    #[test]
    fn squad_selection_bounds_and_local_aa_distance() {
        assert!(!partial_rank(None, 200, 4));
        assert!(!partial_rank(Some(false), 200, 4));
        assert!(!partial_rank(Some(true), 127, 4));
        assert!(partial_rank(Some(true), 128, 32));
        assert!(!partial_rank(Some(true), 128, 33));
        assert!(!partial_rank(Some(true), 65537, 4));
        assert!(!partial_rank(Some(true), 128, 0));
        assert!(within_home_ring((24, 0), (0, 0)));
        assert!(within_home_ring((0, 0), (0, 0)));
        assert!(!within_home_ring((24, 1), (0, 0)));
        assert!(!within_home_ring((65535, 65535), (0, 0)));
        let units: Vec<_> = (0..128).map(|id| unit(id, (id as u16, 0))).collect();
        let rank = |u: &Unit| (u.cell.0, u.entity_id);
        let (a, _) = harass_members(units.iter().collect(), 64, rank, Some(false));
        let (b, w) = harass_members(units.iter().collect(), 64, rank, Some(true));
        assert_eq!(a, b);
        assert!(!w.partial);
        assert_eq!(w.prefix_sorted, 128);
    }

    #[test]
    fn squad_selection_duplicate_rows_preserve_stable_take_and_fill() {
        let mut units: Vec<_> = (0..12).map(|_| unit(1, (0, 0))).collect();
        units.extend((2..=150).map(|id| unit(id, (id as u16, 1))));
        let rank = |u: &Unit| (u.cell.0, u.entity_id);
        let aa = |u: &Unit| u.cell.1 == 1 && u.entity_id >= 140;
        let (full, _) = defend_members(units.iter().collect(), 5, 2, rank, aa, Some(false));
        let (part, w) = defend_members(units.iter().collect(), 5, 2, rank, aa, Some(true));
        assert_eq!(part, full);
        assert_eq!(part, BTreeSet::from([1, 2, 3, 140, 141]));
        assert!(w.partial && w.tail_fallback);
        assert_eq!(w.prefix_sorted, 5);
        assert_eq!(w.tail_sorted, (units.len() - 5) as u64);
        assert_eq!(w.rank_evals, units.len() as u64);
        let (full, _) = harass_members(units.iter().collect(), 4, rank, Some(false));
        let (part, w) = harass_members(units.iter().collect(), 4, rank, Some(true));
        assert_eq!(part, full);
        assert_eq!(part, BTreeSet::from([1]));
        assert!(w.partial && !w.tail_fallback);
    }

    #[test]
    fn squad_selection_matches_full_regroup_and_aa_reserve() {
        let mut census = Census::default();
        census.base_cell = Some((100, 100));
        census.yards = 1;
        census.refineries = 1;
        for actor in 1..=512u64 {
            let mut u = unit(actor, (100 + (actor % 17) as u16, 100 + (actor % 13) as u16));
            if actor % 7 == 0 { u.slot = Slot::Vehicle; }
            if actor % 43 == 0 { u.traits.scout = true; }
            census.units.push(u);
        }
        census.mobile_aa.extend([511, 512]);
        census.elites.extend([11, 12, 13]);
        census.detached.insert(500);
        census.unavailable.extend([1, 2]);
        census.enemies.push(EnemyEntity::new(9999, (200, 200)));
        let mut off = Squads::new();
        let mut on = Squads::new();
        let equal = |off: &Squads, on: &Squads| {
            assert_eq!(off.all().len(), on.all().len());
            for (a, b) in off.all().iter().zip(on.all()) {
                assert_eq!((a.role, &a.members, a.target, a.lock_until, a.want, a.state),
                    (b.role, &b.members, b.target, b.lock_until, b.want, b.state));
            }
            assert_eq!(off.selection_audit.membership_digest, on.selection_audit.membership_digest);
        };
        off.regroup_profile_with_mode(0, &census, false, Duel, Some(false));
        on.regroup_profile_with_mode(0, &census, false, Duel, Some(true));
        equal(&off, &on);
        assert!(on.squad(Role::Defend).unwrap().members.contains(&511));
        assert!(on.squad(Role::Defend).unwrap().members.contains(&512));
        assert_eq!(on.selection_audit.partial_lists, 2);
        let borrowed = *off.squad(Role::Defend).unwrap().members.iter().next().unwrap();
        census.borrowed_defenders.insert(borrowed);
        census.unavailable.insert(borrowed);
        off.regroup_profile_with_mode(300, &census, false, Duel, Some(false));
        on.regroup_profile_with_mode(300, &census, false, Duel, Some(true));
        equal(&off, &on);
        // Borrowed defenders retain membership but are excluded from Attack.
        assert!(on.squad(Role::Defend).unwrap().members.contains(&borrowed));
        assert!(!on.squad(Role::Attack).unwrap().members.contains(&borrowed));
        census.enemies.push(EnemyEntity::new(10000, (101, 101)));
        off.regroup_profile_with_mode(301, &census, true, Duel, Some(false));
        on.regroup_profile_with_mode(301, &census, true, Duel, Some(true));
        equal(&off, &on);
        assert_eq!(on.selection_audit.regroups, 3);
        assert_eq!(off.selection_audit.partial_lists, 0);
        assert_eq!(on.selection_audit.member_rows, off.selection_audit.member_rows);
    }
}
