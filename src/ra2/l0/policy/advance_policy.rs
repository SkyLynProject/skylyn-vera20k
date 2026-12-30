//! Bounded advance/recovery advice from legacy assist/advance.rs and
//! advance/fire_support.rs. These states belong to the decision consumer,
//! not a second Task/Team ledger.
use crate::core::{ActorId, Fact, Tick};
use crate::ra2::l0::site_risk::{Cell, cell_distance};
use std::collections::BTreeMap;

pub const ARMOUR_ASSEMBLE_FRAMES: Tick = 900;
pub const FRONT_STALL_FRAMES: Tick = 900;

pub fn armour_wave_missing(close: usize, waiting: Tick) -> bool {
    close < 3 && waiting < ARMOUR_ASSEMBLE_FRAMES
}

/// Median-based anchor rejects an isolated leading unit, preserving the
/// first actual actor if it is within 12 cells of the center.
pub fn central_actor(cells: &[Cell], fallback: Cell) -> Cell {
    let Some(&first) = cells.first() else { return fallback; };
    if cells.len() < 3 { return first; }
    let mut xs: Vec<_> = cells.iter().map(|c| c.0).collect();
    let mut ys: Vec<_> = cells.iter().map(|c| c.1).collect();
    let middle = cells.len() / 2;
    let center = (*xs.select_nth_unstable(middle).1, *ys.select_nth_unstable(middle).1);
    if cell_distance(first, center) <= 12 { first }
    else { cells.iter().copied().min_by_key(|p| cell_distance(*p, center)).unwrap_or(first) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChargeRetry {
    pub target: ActorId,
    pub recorded_at: Tick,
    pub until: Tick,
    pub forget_at: Tick,
    pub reference_hp: u64,
    pub reference_target_hp: u32,
    pub failures: u8,
}
impl ChargeRetry {
    fn live(self, target: ActorId, now: Tick) -> bool {
        self.target == target && self.recorded_at <= now && now < self.forget_at
    }
    /// Caller records a completed review of the previous charge, never its
    /// command submission. Smaller repeated failures cannot lower the bar.
    pub fn failed(previous: Option<Self>, target: ActorId, now: Tick,
        hp: u64, target_hp: u32) -> Option<Self> {
        if hp == 0 || target_hp == 0 { return None; }
        let old = previous.filter(|x| x.live(target, now));
        let failures = old.map_or(1, |x| x.failures.saturating_add(1));
        Some(Self {
            target, recorded_at: now,
            until: now.saturating_add(900 * u64::from(failures.clamp(1, 4))),
            forget_at: now.saturating_add(7200),
            reference_hp: old.map_or(hp, |x| x.reference_hp.max(hp)),
            reference_target_hp: old.map_or(target_hp, |x| x.reference_target_hp.min(target_hp)),
            failures,
        })
    }
    /// Retry by expiry, significant real reinforcements, or observed damage
    /// to the same target. Unknown HP cannot bypass a live cooldown.
    pub fn permits(self, target: ActorId, now: Tick, hp: u64, target_hp: &Fact<u32>) -> bool {
        if hp == 0 { return false; }
        if !self.live(target, now) || now >= self.until { return true; }
        let multiplier = 125 + 25 * u128::from(self.failures.saturating_sub(1).min(2));
        u128::from(hp) * 100 >= u128::from(self.reference_hp) * multiplier
            || target_hp.known().is_some_and(|x| *x > 0
                && u64::from(*x) * 4 <= u64::from(self.reference_target_hp) * 3)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OriginalMember { pub start_hp: u32, pub cost: u32 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberObservation {
    Owned { health: u32 },
    /// Positively no longer ours; not necessarily destroyed.
    NoLongerOwned,
    Unknown,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CohortFeedback {
    pub owned_hp: u64,
    pub removed_members: usize,
    pub unknown_members: usize,
    pub removed_value: u64,
    pub damage_value: u64,
}
/// A detached original member which remains owned is not removal. Missing
/// observations are uncertainty, not death. Values are estimates, not money
/// spent; a repaired member is capped at its original HP.
pub fn cohort_feedback(original: &BTreeMap<ActorId, OriginalMember>,
    observed: &BTreeMap<ActorId, MemberObservation>) -> CohortFeedback {
    let mut result = CohortFeedback::default();
    for (id, start) in original {
        match observed.get(id).copied().unwrap_or(MemberObservation::Unknown) {
            MemberObservation::NoLongerOwned => {
                result.removed_members += 1;
                result.removed_value = result.removed_value.saturating_add(u64::from(start.cost));
            }
            MemberObservation::Owned { health } if health > 0 && start.start_hp > 0 => {
                result.owned_hp = result.owned_hp.saturating_add(u64::from(health.min(start.start_hp)));
                result.damage_value = result.damage_value.saturating_add(
                    u64::from(start.start_hp.saturating_sub(health)) * u64::from(start.cost)
                        / u64::from(start.start_hp));
            }
            _ => result.unknown_members += 1,
        }
    }
    result
}

pub fn rotation_due(health: u16, drop: u16, focused: bool, lethal: bool, exposed: bool) -> bool {
    (focused && (health <= 820 || drop >= 80 || lethal))
        || (exposed && (health <= 600 || drop >= 150))
}
pub fn rotation_recovered(health: u16, safe: &Fact<bool>, service: &Fact<bool>) -> bool {
    (900..=1000).contains(&health) && safe.known() == Some(&true)
        && service.known() == Some(&false)
}
pub fn sidestep_limit(members: usize) -> usize { members.saturating_sub(2).min(2) }
pub fn forecast_fits_deadline(now: Tick, until: Tick, frames: Tick) -> bool {
    now < until && frames <= until - now
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlackoutPhase { Staging, Committed, Withdrawal }
/// Only a positively observed outage commits. Unknown power or lost sight
/// during commitment withdraws; never use remembered power as a live fact.
pub fn blackout_transition(phase: BlackoutPhase, visible: bool,
    operational: &Fact<bool>, elapsed_off: Tick, max_window: Tick) -> BlackoutPhase {
    match phase {
        BlackoutPhase::Staging if visible && operational.known() == Some(&false)
            && elapsed_off < max_window => BlackoutPhase::Committed,
        BlackoutPhase::Committed if !visible || operational.known() != Some(&false)
            || elapsed_off >= max_window => BlackoutPhase::Withdrawal,
        _ => phase,
    }
}
pub fn siege_blackout_wait(start: Tick, now: Tick, live_infiltration: &Fact<bool>) -> bool {
    live_infiltration.known() == Some(&true) && now >= start && now - start < 1500
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrontProgress {
    pub target: ActorId,
    sampled_at: Tick,
    progress_at: Tick,
    best_distance: u32,
    best_hp: u32,
}
impl FrontProgress {
    pub fn new(target: ActorId, now: Tick, distance: u32, hp: u32) -> Self {
        Self { target, sampled_at: now, progress_at: now, best_distance: distance, best_hp: hp }
    }
    /// Do not restart progress from a stale scan, another lifetime, target
    /// healing, or fog. Best-ever HP avoids heal/damage oscillation.
    pub fn observe(&mut self, target: ActorId, now: Tick, distance: u32, health: &Fact<u32>) -> bool {
        if target != self.target || now <= self.sampled_at { return false; }
        let Some(&hp) = health.known() else { return false; };
        if hp == 0 { return false; }
        self.sampled_at = now;
        if distance < self.best_distance || hp < self.best_hp { self.progress_at = now; }
        self.best_distance = self.best_distance.min(distance);
        self.best_hp = self.best_hp.min(hp);
        true
    }
    pub fn stalled(&self, now: Tick) -> bool {
        now >= self.progress_at && now - self.progress_at >= FRONT_STALL_FRAMES
    }
}

/// A support gun needs a different, positively known available combatant
/// physically near the objective, not a remote army roster.
pub fn screen_geometry(gun: Cell, friend: Cell, objective: Cell) -> bool {
    let gun_enemy = cell_distance(gun, objective);
    let friend_enemy = cell_distance(friend, objective);
    friend_enemy <= gun_enemy + 2 && friend_enemy <= 22 && cell_distance(friend, gun) <= 16
}

/// Candidate only: native map bounds, minimum/maximum range and route
/// witnesses are still required before an Actor could choose this rear post.
pub fn rear_post(front: Cell, objective: Cell, depth: i32, shift: i32) -> Option<Cell> {
    let mut dx = (i64::from(front.0) - i64::from(objective.0)).signum();
    let dy = (i64::from(front.1) - i64::from(objective.1)).signum();
    if dx == 0 && dy == 0 { dx = 1; }
    let x = i64::from(front.0) + dx * i64::from(depth) - dy * i64::from(shift);
    let y = i64::from(front.1) + dy * i64::from(depth) + dx * i64::from(shift);
    Some((u16::try_from(x).ok()?, u16::try_from(y).ok()?))
}

pub fn scarce_opening(now: Tick, cash: i32, income: &Fact<i32>,
    known_ore_cells: usize, attack_members: usize, raided: bool) -> bool {
    !raided && (1200..5400).contains(&now) && known_ore_cells < 12
        && income.known().is_some_and(|v| *v <= 450) && cash < 3200 && attack_members < 15
}

// ---------------------------------------------------------------------------
// F16-SCREEN: persistent site/asset screen duty thresholds and pure ordering.
// These are scheduling policy only; Host reach/safety/authority facts remain
// authoritative and are never inferred here.
// ---------------------------------------------------------------------------

/// Screen post ring around a protected site (Chebyshev cells).
pub const SCREEN_POST_MIN_RADIUS: u16 = 2;
pub const SCREEN_POST_MAX_RADIUS: u16 = 10;
/// Visible enemy within this radius of a site makes it threatened.
pub const SCREEN_THREAT_RADIUS: u16 = 16;
/// Response radius around the site for a ready screen Engage target.
pub const SCREEN_RESPONSE_RADIUS: u16 = 16;
/// Host GuardGround quiet dead band: all currently visible enemies > 12.
pub const SCREEN_GUARD_RADIUS: u16 = 12;
/// New screen assignments require at least 600 permille health; below 450
/// an assigned screen is ineligible. Below 600 rotation is attempted when a
/// replacement exists (native adopt_capture_screen floor 450; ordinary screen
/// floor 600).
pub const SCREEN_MIN_HP: u16 = 600;
pub const SCREEN_HARD_MIN_HP: u16 = 450;
pub const SCREEN_MAX_SITES: usize = 2;
pub const SCREEN_MAX_PER_SITE: usize = 2;
pub const SCREEN_MAX_ACTIVE: usize = 4;
pub const SCREEN_MAX_PROPOSALS_PER_FRAME: usize = 4;
pub const SCREEN_TASK_TICKS: Tick = 900;
pub const SCREEN_FAIL_COOLDOWN: Tick = 90;
pub const SCREEN_ROTATE_COOLDOWN: Tick = 60;
pub const SCREEN_ROTATE_TICKS: Tick = 1200;

/// Legacy `screen::choose` post preference: an already-occupied legal post
/// wins, then nearest post, then stable CellKey.
pub fn screen_post_key(current: bool, from: Cell, post: Cell, cell: i64) -> (u8, i32, i64) {
    (u8::from(!current), cell_distance(from, post), cell)
}

/// Assignment preference: nearest to protected site, then higher health,
/// then lower native actor id.
pub fn screen_actor_key(distance: u16, hp: u16, native: i64) -> (u16, std::cmp::Reverse<u16>, i64) {
    (distance, std::cmp::Reverse(hp), native)
}

/// Legacy `screen::choose` post admission: safe and covered must both be
/// positively known; only an already-occupied post may skip reachability.
pub fn screen_post_admissible(
    current: bool,
    reachable: &Fact<bool>,
    safe: &Fact<bool>,
    covered: &Fact<bool>,
) -> bool {
    safe.known() == Some(&true)
        && covered.known() == Some(&true)
        && (current || reachable.known() == Some(&true))
}

pub fn screen_can_assign(hp: u16) -> bool {
    hp >= SCREEN_MIN_HP
}

pub fn screen_rotate_due(age: Tick, hp: u16) -> bool {
    age >= SCREEN_ROTATE_TICKS || hp < SCREEN_MIN_HP
}

pub fn screen_health_lost(hp: u16) -> bool {
    hp < SCREEN_HARD_MIN_HP
}

#[cfg(test)]
mod screen_policy_tests {
    use super::*;

    #[test]
    fn legacy_post_preference_prefers_current_then_distance_then_cell() {
        assert!(screen_post_key(true, (10, 10), (12, 10), 9) < screen_post_key(false, (10, 10), (11, 10), 8));
        assert!(screen_post_key(false, (10, 10), (11, 10), 8) < screen_post_key(false, (10, 10), (12, 10), 9));
        assert!(screen_post_key(false, (10, 10), (11, 10), 8) < screen_post_key(false, (10, 10), (11, 10), 9));
    }

    #[test]
    fn actor_preference_is_distance_health_then_id() {
        assert!(screen_actor_key(3, 600, 9) < screen_actor_key(4, 1000, 1));
        assert!(screen_actor_key(3, 900, 9) < screen_actor_key(3, 800, 1));
        assert!(screen_actor_key(3, 900, 2) < screen_actor_key(3, 900, 3));
    }

    #[test]
    fn post_admission_requires_positive_safe_covered_and_reach_when_moving() {
        use crate::core::Fact::*;
        assert!(screen_post_admissible(false, &Known(true), &Known(true), &Known(true)));
        assert!(screen_post_admissible(true, &Unknown, &Known(true), &Known(true)));
        assert!(!screen_post_admissible(false, &Unknown, &Known(true), &Known(true)));
        assert!(!screen_post_admissible(false, &Known(false), &Known(true), &Known(true)));
        assert!(!screen_post_admissible(false, &Known(true), &Unknown, &Known(true)));
        assert!(!screen_post_admissible(false, &Known(true), &Known(true), &Known(false)));
        assert!(!screen_post_admissible(true, &Known(true), &Unknown, &Known(true)));
    }

    #[test]
    fn health_and_rotation_thresholds_match_policy() {
        assert!(screen_can_assign(600));
        assert!(!screen_can_assign(599));
        assert!(screen_rotate_due(SCREEN_ROTATE_TICKS, 700));
        assert!(!screen_rotate_due(SCREEN_ROTATE_TICKS - 1, 700));
        assert!(screen_rotate_due(10, 599));
        assert!(!screen_rotate_due(10, 600));
        assert!(screen_health_lost(449));
        assert!(!screen_health_lost(450));
    }
}
