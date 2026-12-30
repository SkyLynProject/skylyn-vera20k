//! AP-ADV-06 `avoid_invulnerable_assault` pure planning state machine.
//!
//! Native reference: `sim/strategy/assist/advanced.rs:93-146`. This module is
//! deliberately pure: no world, client, timer, mechanism or hidden-state
//! access. A Host projection supplies legal own/base/enemy/ground reach and
//! post-safety facts through `InvulnAvoidInput`; Runtime collects bounded
//! `Order::FallBack` proposals through W15 and settles every outcome below.
//! Unknown facts never make an enemy a trigger and never make a post safe.

use std::collections::{BTreeMap, BTreeSet};

use crate::core::{ActorId, Fact, TaskId, Tick};
use crate::ra2::{
    CellKey,
    runtime::mobility::reach::{KnownGroundMap, reach_known_ground},
};

pub type Point = (u16, u16);

/// Native advanced.rs thresholds and the 12 offsets (8 rays + 4 far
/// cardinal rays): `(-20,0),(20,0),(0,-20),(0,20)`, four diagonals at 16,
/// and four cardinal rays at 24.
pub const BASE_RADIUS: i64 = 36;
pub const UNIT_RADIUS: i64 = 12;
pub const SAFE_RADIUS: i64 = 14;
pub const MAX_AVOID_ORDERS: usize = 8;
/// Native tracked kind `Avoid` term (tracked.rs:180).
pub const AVOID_TERM_TICKS: Tick = 30;
/// Native refused-command retry window (tracked.rs REFUSED_FRAMES).
pub const AVOID_RETRY_TICKS: Tick = 30;
pub const AVOID_OFFSETS: [(i32, i32); 12] = [
    (-20, 0),
    (20, 0),
    (0, -20),
    (0, 20),
    (-16, -16),
    (-16, 16),
    (16, -16),
    (16, 16),
    (-24, 0),
    (24, 0),
    (0, -24),
    (0, 24),
];

/// Comparisons only; this is not a reach metric (native uses squared
/// Euclidean distance for the 36/12/14 checks and candidate ranking).
pub fn squared_distance(a: Point, b: Point) -> i64 {
    let dx = i64::from(a.0) - i64::from(b.0);
    let dy = i64::from(a.1) - i64::from(b.1);
    dx * dx + dy * dy
}

/// Native `threats::distance`, used only by `unsafe_post` reach checks.
pub fn chebyshev_distance(a: Point, b: Point) -> i32 {
    i32::from(a.0.abs_diff(b.0)).max(i32::from(a.1.abs_diff(b.1)))
}

pub fn offset_cell(cell: Point, (dx, dy): (i32, i32)) -> Option<Point> {
    let x = u16::try_from(i32::from(cell.0) + dx).ok()?;
    let y = u16::try_from(i32::from(cell.1) + dy).ok()?;
    Some((x, y))
}

/// All in-bounds cells on the 12 native offsets from `cell`, in native order.
pub fn candidate_cells(cell: Point) -> Vec<Point> {
    AVOID_OFFSETS
        .iter()
        .filter_map(|&offset| offset_cell(cell, offset))
        .collect()
}

/// One own unit fact row. Every gate is a `Fact` so an unreadable Host fact
/// stays Unknown and is excluded rather than guessed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvulnAvoidUnit {
    pub actor: ActorId,
    pub ty: i64,
    pub cell: Point,
    pub controllable: Fact<bool>,
    pub combat: Fact<bool>,
    pub in_service: Fact<bool>,
    pub ordered_this_frame: Fact<bool>,
    pub committed_garrison: Fact<bool>,
    pub authorized: Fact<bool>,
    /// `ours.jumpjet || category is Infantry/Aircraft`, needed by the
    /// native `unsafe_post` rule for which enemy weapons are dangerous.
    pub fragile: Fact<bool>,
}

/// One currently visible hostile fact row. Hidden enemies must never be
/// supplied by Host; the explicit flags also keep unknown/building rows
/// non-triggering in pure tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvulnAvoidEnemy {
    pub handle: i64,
    pub ty: i64,
    pub cell: Point,
    pub visible: Fact<bool>,
    pub hostile: Fact<bool>,
    pub building: Fact<bool>,
    pub invulnerable: Fact<bool>,
}

/// Legal projection for one current frame. `reach` and `unsafe_post` are
/// keyed by actor and destination cell; `ground_maps` is the optional legal
/// `KnownGroundMap` fallback used when no fused Host reach witness was
/// supplied. `cells` binds each legal destination to its opaque native
/// `CellKey` (Runtime never fabricates a native cell encoding).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InvulnAvoidInput {
    pub at: Tick,
    pub base: Option<Point>,
    pub units: Vec<InvulnAvoidUnit>,
    pub enemies: Vec<InvulnAvoidEnemy>,
    pub ground_maps: BTreeMap<ActorId, KnownGroundMap>,
    pub reach: BTreeMap<(ActorId, Point), Fact<bool>>,
    /// Native `unsafe_post` predicate: `Known(true)` is unsafe,
    /// `Known(false)` is safe, Unknown is never safe.
    pub unsafe_post: BTreeMap<(ActorId, Point), Fact<bool>>,
    pub cells: BTreeMap<Point, CellKey>,
    pub coverage_complete: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvulnAvoidProposal {
    pub actor: ActorId,
    pub ty: i64,
    pub enemy: i64,
    pub destination: Point,
    pub cell: CellKey,
    /// Previous Avoid task owned by this actor, when a term/arrival expired
    /// and a new leg is proposed. The Runtime hook must still verify the
    /// task is live and held by this actor before placing it in `replace`.
    pub replace: Option<TaskId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvulnAvoidReleaseReason {
    Expired,
    Arrived,
    AuthorityRevoked,
    ActorLost,
    PendingLost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvulnAvoidRelease {
    pub actor: ActorId,
    pub task: Option<TaskId>,
    /// True only when the caller must cancel a still-live L2 task
    /// (authority revoked or actor lost).
    pub cancel: bool,
    pub reason: InvulnAvoidReleaseReason,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InvulnAvoidPlan {
    pub proposals: Vec<InvulnAvoidProposal>,
    pub releases: Vec<InvulnAvoidRelease>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvulnAvoidDecision {
    Submitted(TaskId),
    Dropped,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    Pending {
        destination: Point,
        enemy: i64,
        at: Tick,
        replace: Option<TaskId>,
    },
    Active {
        destination: Point,
        enemy: i64,
        task: TaskId,
        until: Tick,
    },
}

#[derive(Clone, Debug, Default)]
pub struct InvulnAvoidPlanner {
    entries: BTreeMap<ActorId, Entry>,
    last_tasks: BTreeMap<ActorId, TaskId>,
    cooldowns: BTreeMap<ActorId, Tick>,
    frame_tick: Option<Tick>,
    issued_this_frame: BTreeSet<ActorId>,
    last_tick: Option<Tick>,
}

pub fn enemy_qualifies(enemy: &InvulnAvoidEnemy) -> bool {
    enemy.visible == Fact::Known(true)
        && enemy.hostile == Fact::Known(true)
        && enemy.building == Fact::Known(false)
        && enemy.invulnerable == Fact::Known(true)
}

pub fn base_danger(base: Option<Point>, enemy: Point) -> bool {
    base.is_some_and(|home| squared_distance(home, enemy) <= BASE_RADIUS * BASE_RADIUS)
}

pub fn unit_danger(units: &[InvulnAvoidUnit], enemy: Point) -> bool {
    units.iter().any(|unit| {
        unit.combat == Fact::Known(true)
            && squared_distance(unit.cell, enemy) <= UNIT_RADIUS * UNIT_RADIUS
    })
}

/// Independent native danger-filter reasons for diagnostics/tests.
pub fn danger_reasons(input: &InvulnAvoidInput, enemy: &InvulnAvoidEnemy) -> (bool, bool) {
    (
        base_danger(input.base, enemy.cell),
        unit_danger(&input.units, enemy.cell),
    )
}

fn unit_can_receive(unit: &InvulnAvoidUnit) -> bool {
    unit.controllable == Fact::Known(true)
        && unit.combat == Fact::Known(true)
        && unit.in_service == Fact::Known(false)
        && unit.ordered_this_frame == Fact::Known(false)
        && unit.committed_garrison == Fact::Known(false)
        && unit.authorized == Fact::Known(true)
}

/// Same eligibility/danger predicate as `step` for one unit: used by Runtime
/// to distinguish a dangerous actor whose shared escape budget is exhausted
/// (must Hold, never fall through to ordinary orders) from an irrelevant unit.
pub fn avoid_danger_for(input: &InvulnAvoidInput, unit: &InvulnAvoidUnit) -> bool {
    if !unit_can_receive(unit) { return false; }
    input.enemies.iter().filter(|enemy| enemy_qualifies(enemy)).any(|enemy| {
        (base_danger(input.base, enemy.cell) || unit_danger(&input.units, enemy.cell))
            && squared_distance(unit.cell, enemy.cell) <= UNIT_RADIUS * UNIT_RADIUS
    })
}

fn reach_for(input: &InvulnAvoidInput, unit: &InvulnAvoidUnit, cell: Point) -> Fact<bool> {
    if let Some(fact) = input.reach.get(&(unit.actor, cell)) {
        return fact.clone();
    }
    if let Some(map) = input.ground_maps.get(&unit.actor) {
        return reach_known_ground(map, unit.cell, cell).fact();
    }
    Fact::Unknown
}

impl InvulnAvoidPlanner {
    pub fn step(&mut self, now: Tick, input: &InvulnAvoidInput) -> InvulnAvoidPlan {
        self.step_blocked(now, input, &BTreeSet::new())
    }

    /// `step` with actors whose new escapes are blocked by the shared finite
    /// budget. Existing Active entries still settle normally; blocked actors
    /// are never handed a fresh Pending proposal.
    pub fn step_blocked(&mut self, now: Tick, input: &InvulnAvoidInput,
        blocked: &BTreeSet<ActorId>) -> InvulnAvoidPlan {
        let mut plan = InvulnAvoidPlan::default();
        if input.at != now || !input.coverage_complete {
            return plan;
        }
        if self.last_tick.is_some_and(|prior| now < prior) {
            return plan;
        }
        self.last_tick = Some(now);
        if self.frame_tick != Some(now) {
            self.frame_tick = Some(now);
            self.issued_this_frame.clear();
        }
        let index: BTreeMap<ActorId, &InvulnAvoidUnit> =
            input.units.iter().map(|unit| (unit.actor, unit)).collect();
        self.sync(now, &index, &mut plan);
        let mut issued = self.issued_this_frame.len();
        if issued >= MAX_AVOID_ORDERS {
            return plan;
        }
        let mut units: Vec<&InvulnAvoidUnit> = input.units.iter().collect();
        units.sort_by_key(|unit| (unit.actor, unit.ty));
        let mut enemies: Vec<&InvulnAvoidEnemy> = input
            .enemies
            .iter()
            .filter(|enemy| enemy_qualifies(enemy))
            .collect();
        enemies.sort_by_key(|enemy| (enemy.handle, enemy.cell, enemy.ty));
        enemies.retain(|enemy| {
            base_danger(input.base, enemy.cell) || unit_danger(&input.units, enemy.cell)
        });
        'outer: for enemy in enemies {
            for unit in &units {
                if issued >= MAX_AVOID_ORDERS {
                    break 'outer;
                }
                if self.entries.contains_key(&unit.actor)
                    || self.cooldowns.contains_key(&unit.actor)
                    || blocked.contains(&unit.actor)
                    || !unit_can_receive(unit)
                {
                    continue;
                }
                if squared_distance(unit.cell, enemy.cell) > UNIT_RADIUS * UNIT_RADIUS {
                    continue;
                }
                let mut best: Option<((i64, Point), Point, CellKey)> = None;
                for &offset in &AVOID_OFFSETS {
                    let Some(cell) = offset_cell(unit.cell, offset) else {
                        continue;
                    };
                    if squared_distance(cell, enemy.cell) <= SAFE_RADIUS * SAFE_RADIUS {
                        continue;
                    }
                    if !input
                        .unsafe_post
                        .get(&(unit.actor, cell))
                        .is_some_and(|fact| *fact == Fact::Known(false))
                    {
                        continue;
                    }
                    if reach_for(input, unit, cell) != Fact::Known(true) {
                        continue;
                    }
                    let Some(&cell_key) = input.cells.get(&cell) else {
                        continue;
                    };
                    let key = (squared_distance(unit.cell, cell), cell);
                    if best
                        .as_ref()
                        .is_none_or(|(best_key, _, _)| key < *best_key)
                    {
                        best = Some((key, cell, cell_key));
                    }
                }
                let Some((_, destination, cell)) = best else {
                    continue;
                };
                let replace = self.last_tasks.remove(&unit.actor);
                self.entries.insert(
                    unit.actor,
                    Entry::Pending {
                        destination,
                        enemy: enemy.handle,
                        at: now,
                        replace,
                    },
                );
                self.issued_this_frame.insert(unit.actor);
                issued += 1;
                plan.proposals.push(InvulnAvoidProposal {
                    actor: unit.actor,
                    ty: unit.ty,
                    enemy: enemy.handle,
                    destination,
                    cell,
                    replace,
                });
            }
        }
        plan
    }

    fn sync(
        &mut self,
        now: Tick,
        index: &BTreeMap<ActorId, &InvulnAvoidUnit>,
        plan: &mut InvulnAvoidPlan,
    ) {
        let mut releases: Vec<(InvulnAvoidRelease, Option<TaskId>, bool)> = Vec::new();
        for (&actor, entry) in &self.entries {
            match *entry {
                Entry::Pending {
                    enemy: _,
                    destination: _,
                    at,
                    replace,
                } => {
                    let unit = index.get(&actor).copied();
                    if unit.is_none() {
                        releases.push((
                            InvulnAvoidRelease {
                                actor,
                                task: None,
                                cancel: false,
                                reason: InvulnAvoidReleaseReason::ActorLost,
                            },
                            replace,
                            false,
                        ));
                    } else if unit.is_some_and(|u| u.authorized != Fact::Known(true)) {
                        releases.push((
                            InvulnAvoidRelease {
                                actor,
                                task: None,
                                cancel: false,
                                reason: InvulnAvoidReleaseReason::AuthorityRevoked,
                            },
                            replace,
                            false,
                        ));
                    } else if at != now {
                        releases.push((
                            InvulnAvoidRelease {
                                actor,
                                task: None,
                                cancel: false,
                                reason: InvulnAvoidReleaseReason::PendingLost,
                            },
                            replace,
                            true,
                        ));
                    }
                }
                Entry::Active {
                    destination,
                    enemy: _,
                    task,
                    until,
                } => {
                    let unit = index.get(&actor).copied();
                    if unit.is_none() {
                        releases.push((
                            InvulnAvoidRelease {
                                actor,
                                task: Some(task),
                                cancel: true,
                                reason: InvulnAvoidReleaseReason::ActorLost,
                            },
                            None,
                            false,
                        ));
                    } else if unit.is_some_and(|u| u.authorized != Fact::Known(true)) {
                        releases.push((
                            InvulnAvoidRelease {
                                actor,
                                task: Some(task),
                                cancel: true,
                                reason: InvulnAvoidReleaseReason::AuthorityRevoked,
                            },
                            None,
                            false,
                        ));
                    } else if now >= until {
                        releases.push((
                            InvulnAvoidRelease {
                                actor,
                                task: Some(task),
                                cancel: false,
                                reason: InvulnAvoidReleaseReason::Expired,
                            },
                            Some(task),
                            false,
                        ));
                    } else if unit.is_some_and(|u| u.cell == destination) {
                        releases.push((
                            InvulnAvoidRelease {
                                actor,
                                task: Some(task),
                                cancel: false,
                                reason: InvulnAvoidReleaseReason::Arrived,
                            },
                            Some(task),
                            false,
                        ));
                    }
                }
            }
        }
        for (release, restore, cool) in releases {
            self.entries.remove(&release.actor);
            if release.cancel {
                self.last_tasks.remove(&release.actor);
            }
            if let Some(task) = restore {
                self.last_tasks.insert(release.actor, task);
            }
            if cool {
                self.cooldowns
                    .insert(release.actor, now.saturating_add(AVOID_RETRY_TICKS));
            }
            plan.releases.push(release);
        }
        let authorized: BTreeSet<ActorId> = index
            .iter()
            .filter(|(_, unit)| unit.authorized == Fact::Known(true))
            .map(|(&actor, _)| actor)
            .collect();
        self.last_tasks.retain(|actor, _| authorized.contains(actor));
        self.cooldowns.retain(|_, until| now < *until);
    }

    pub fn on_submitted(&mut self, actor: ActorId, task: TaskId, now: Tick) {
        let Some(entry) = self.entries.get(&actor).copied() else {
            return;
        };
        if let Entry::Pending {
            destination, enemy, ..
        } = entry
        {
            self.entries.insert(
                actor,
                Entry::Active {
                    destination,
                    enemy,
                    task,
                    until: now.saturating_add(AVOID_TERM_TICKS),
                },
            );
            self.issued_this_frame.insert(actor);
        }
    }

    /// Failed/refused/denied/rejected outcome: release the pending claim,
    /// restore any replaced old task for a future replace set, and apply the
    /// native refused-command cooldown.
    pub fn on_failed(&mut self, actor: ActorId, now: Tick) {
        match self.entries.remove(&actor) {
            Some(Entry::Pending {
                replace: Some(old), ..
            }) => {
                self.last_tasks.insert(actor, old);
            }
            Some(Entry::Active { .. }) => {
                self.last_tasks.remove(&actor);
            }
            _ => {}
        }
        self.cooldowns
            .insert(actor, now.saturating_add(AVOID_RETRY_TICKS));
    }

    /// W15 did not select this proposal; release it without a cooldown so the
    /// next frame may re-plan, and preserve a prior task for replace.
    pub fn on_dropped(&mut self, actor: ActorId) {
        match self.entries.remove(&actor) {
            Some(Entry::Pending {
                replace: Some(old), ..
            }) => {
                self.last_tasks.insert(actor, old);
            }
            Some(Entry::Active { task, .. }) => {
                self.last_tasks.insert(actor, task);
            }
            _ => {}
        }
    }

    pub fn on_outcome(&mut self, actor: ActorId, now: Tick, decision: InvulnAvoidDecision) {
        match decision {
            InvulnAvoidDecision::Submitted(task) => self.on_submitted(actor, task, now),
            InvulnAvoidDecision::Dropped => self.on_dropped(actor),
            InvulnAvoidDecision::Failed => self.on_failed(actor, now),
        }
    }

    pub fn active(&self, actor: ActorId) -> Option<(Point, TaskId)> {
        match self.entries.get(&actor) {
            Some(Entry::Active {
                destination, task, ..
            }) => Some((*destination, *task)),
            _ => None,
        }
    }

    pub fn pending(&self, actor: ActorId) -> Option<(Point, i64)> {
        match self.entries.get(&actor) {
            Some(Entry::Pending {
                destination, enemy, ..
            }) => Some((*destination, *enemy)),
            _ => None,
        }
    }

    pub fn cooldown_until(&self, actor: ActorId) -> Option<Tick> {
        self.cooldowns.get(&actor).copied()
    }

    pub fn tracked_len(&self) -> usize {
        self.entries.len() + self.cooldowns.len()
    }

    /// Old task ids retained for an atomic replacement or post-expiry
    /// observation. The Runtime hook settles terminal/arrived entries and
    /// forgets them here so a released task is never kept as a stale replace.
    pub fn last_tasks(&self) -> Vec<(ActorId, TaskId)> {
        self.last_tasks.iter().map(|(&actor, &task)| (actor, task)).collect()
    }

    pub fn forget_last_task(&mut self, actor: ActorId, task: TaskId) {
        if self.last_tasks.get(&actor).copied() == Some(task) {
            self.last_tasks.remove(&actor);
        }
    }

    /// Old task being replaced by the current Pending proposal, if any.
    /// Used to reject a delayed receipt for that retired task.
    pub fn pending_replace(&self, actor: ActorId) -> Option<TaskId> {
        match self.entries.get(&actor) {
            Some(Entry::Pending { replace, .. }) => *replace,
            _ => None,
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ra2::runtime::mobility::reach::KnownCell;

    fn actor(native: i64) -> ActorId {
        ActorId {
            session: 1,
            native,
            incarnation: 1,
        }
    }

    fn known(value: bool) -> Fact<bool> {
        Fact::Known(value)
    }

    fn unit(native: i64, cell: Point) -> InvulnAvoidUnit {
        InvulnAvoidUnit {
            actor: actor(native),
            ty: 70,
            cell,
            controllable: known(true),
            combat: known(true),
            in_service: known(false),
            ordered_this_frame: known(false),
            committed_garrison: known(false),
            authorized: known(true),
            fragile: known(false),
        }
    }

    fn enemy(handle: i64, cell: Point) -> InvulnAvoidEnemy {
        InvulnAvoidEnemy {
            handle,
            ty: 80,
            cell,
            visible: known(true),
            hostile: known(true),
            building: known(false),
            invulnerable: known(true),
        }
    }

    fn key(cell: Point) -> CellKey {
        CellKey(1 + i64::from(cell.0) + 512 * i64::from(cell.1))
    }

    fn prepare(mut input: InvulnAvoidInput) -> InvulnAvoidInput {
        let units = input.units.clone();
        for unit in &units {
            for cell in candidate_cells(unit.cell) {
                input.cells.insert(cell, key(cell));
                input.reach.insert((unit.actor, cell), known(true));
                input.unsafe_post.insert((unit.actor, cell), known(false));
            }
        }
        input.coverage_complete = true;
        input
    }

    fn frame(
        now: Tick,
        base: Option<Point>,
        units: Vec<InvulnAvoidUnit>,
        enemies: Vec<InvulnAvoidEnemy>,
    ) -> InvulnAvoidInput {
        prepare(InvulnAvoidInput {
            at: now,
            base,
            units,
            enemies,
            ..Default::default()
        })
    }

    #[test]
    fn no_invulnerable_nonbuilding_visible_enemy_never_triggers() {
        let good = frame(100, Some((20, 20)), vec![unit(1, (30, 30))], vec![enemy(1, (32, 30))]);
        let mut good_planner = InvulnAvoidPlanner::default();
        assert_eq!(good_planner.step(100, &good).proposals.len(), 1,
            "positive control: visible invulnerable nonbuilding enemy triggers");
        let variants = [
            InvulnAvoidEnemy {
                invulnerable: known(false),
                ..enemy(2, (32, 30))
            },
            InvulnAvoidEnemy {
                invulnerable: Fact::Unknown,
                ..enemy(3, (32, 30))
            },
            InvulnAvoidEnemy {
                building: known(true),
                ..enemy(4, (32, 30))
            },
            InvulnAvoidEnemy {
                building: Fact::Unknown,
                ..enemy(5, (32, 30))
            },
            InvulnAvoidEnemy {
                visible: known(false),
                ..enemy(6, (32, 30))
            },
            InvulnAvoidEnemy {
                visible: Fact::Unknown,
                ..enemy(7, (32, 30))
            },
            InvulnAvoidEnemy {
                hostile: known(false),
                ..enemy(8, (32, 30))
            },
        ];
        for bad in variants {
            let label = format!("{bad:?}");
            let mut planner = InvulnAvoidPlanner::default();
            let input = frame(100, Some((20, 20)), vec![unit(1, (30, 30))], vec![bad]);
            let plan = planner.step(100, &input);
            assert!(plan.proposals.is_empty(), "bad enemy {label}");
            assert_eq!(planner.tracked_len(), 0);
        }
        let empty = frame(100, Some((20, 20)), vec![unit(1, (30, 30))], vec![]);
        let mut planner = InvulnAvoidPlanner::default();
        assert!(planner.step(100, &empty).proposals.is_empty());
    }

    #[test]
    fn base_36_and_unit_12_thresholds_are_exact_and_conservative() {
        assert!(base_danger(Some((10, 10)), (46, 10)));
        assert!(!base_danger(Some((10, 10)), (47, 10)));
        assert!(!base_danger(None, (10, 10)));
        assert!(unit_danger(&[unit(1, (10, 10))], (22, 10)));
        assert!(!unit_danger(&[unit(1, (10, 10))], (23, 10)));
        let mut noncombat = unit(1, (10, 10));
        noncombat.combat = known(false);
        assert!(!unit_danger(&[noncombat], (12, 10)));
        let mut unknown = unit(1, (10, 10));
        unknown.combat = Fact::Unknown;
        assert!(!unit_danger(&[unknown], (12, 10)));
        // Enemy within 36 of base + combat unit exactly 12 cells away.
        let mut planner = InvulnAvoidPlanner::default();
        let input = frame(100, Some((10, 10)), vec![unit(1, (30, 30))], vec![enemy(9, (32, 30))]);
        let plan = planner.step(100, &input);
        assert_eq!(plan.proposals.len(), 1);
        assert_eq!(plan.proposals[0].actor, actor(1));
        // Unit at 13 cells from enemy (base still near enemy): no order.
        let far_unit = frame(101, Some((10, 10)), vec![unit(1, (45, 30))], vec![enemy(9, (32, 30))]);
        assert!(planner.step(101, &far_unit).proposals.is_empty());
        // No base fact, unit within 12 still triggers via the unit branch.
        let unit_only = frame(102, None, vec![unit(1, (30, 30))], vec![enemy(9, (32, 30))]);
        let mut planner2 = InvulnAvoidPlanner::default();
        assert_eq!(planner2.step(102, &unit_only).proposals.len(), 1);
        // Base within 36, but only a non-combat unit near the enemy: no order.
        let mut noncombat = unit(1, (30, 30));
        noncombat.combat = known(false);
        let noncombat_frame = frame(103, Some((10, 10)), vec![noncombat], vec![enemy(9, (32, 30))]);
        let mut planner3 = InvulnAvoidPlanner::default();
        assert!(planner3.step(103, &noncombat_frame).proposals.is_empty());
    }

    #[test]
    fn all_12_native_offsets_are_considered_and_nearest_safe_wins() {
        let cells = candidate_cells((30, 30));
        assert_eq!(cells.len(), 12);
        assert_eq!(cells[0], (10, 30));
        assert_eq!(cells[4], (14, 14));
        assert_eq!(cells[8], (6, 30));
        assert_eq!(cells[11], (30, 54));
        let mut chosen = Vec::new();
        for (idx, cell) in cells.iter().copied().enumerate() {
            let mut input = frame(100, None, vec![unit(1, (30, 30))], vec![enemy(9, (32, 30))]);
            for candidate in &cells {
                input
                    .unsafe_post
                    .insert((actor(1), *candidate), known(true));
            }
            input.unsafe_post.insert((actor(1), cell), known(false));
            let mut planner = InvulnAvoidPlanner::default();
            let plan = planner.step(100, &input);
            assert_eq!(plan.proposals.len(), 1, "offset idx {idx} cell {cell:?}");
            assert_eq!(plan.proposals[0].destination, cell);
            assert_eq!(plan.proposals[0].cell, key(cell));
            chosen.push(cell);
        }
        assert_eq!(chosen, cells);
        // With every offset safe, nearest from unit + lexicographic cell wins.
        let input = frame(100, None, vec![unit(1, (30, 30))], vec![enemy(9, (32, 30))]);
        let mut planner = InvulnAvoidPlanner::default();
        let plan = planner.step(100, &input);
        assert_eq!(plan.proposals[0].destination, (10, 30));
    }

    #[test]
    fn safe_distance_is_strictly_greater_than_14_cells() {
        // unit (20,20), enemy (26,20): offset (+20,0) lands at (40,20),
        // exactly 14 cells from the enemy and must be excluded.
        let mut input = frame(100, None, vec![unit(1, (20, 20))], vec![enemy(9, (26, 20))]);
        for candidate in candidate_cells((20, 20)) {
            input
                .unsafe_post
                .insert((actor(1), candidate), known(true));
        }
        input.unsafe_post.insert((actor(1), (40, 20)), known(false));
        assert_eq!(squared_distance((40, 20), (26, 20)), 14 * 14);
        let mut planner = InvulnAvoidPlanner::default();
        assert!(planner.step(100, &input).proposals.is_empty());
        // Allowing a >14 alternate post yields that legal post, not the 14 one.
        input.unsafe_post.insert((actor(1), (0, 20)), known(false));
        let mut planner = InvulnAvoidPlanner::default();
        let plan = planner.step(100, &input);
        assert_eq!(plan.proposals.len(), 1);
        assert_eq!(plan.proposals[0].destination, (0, 20));
    }

    #[test]
    fn danger_and_unreachable_and_unknown_posts_are_skipped() {
        let mut input = frame(100, None, vec![unit(1, (30, 30))], vec![enemy(9, (32, 30))]);
        let actor1 = actor(1);
        input.reach.insert((actor1, (10, 30)), known(false));
        input.unsafe_post.insert((actor1, (30, 10)), known(true));
        input
            .unsafe_post
            .insert((actor1, (30, 50)), Fact::Unknown);
        input.reach.insert((actor1, (50, 30)), Fact::Unknown);
        let mut planner = InvulnAvoidPlanner::default();
        let plan = planner.step(100, &input);
        assert_eq!(plan.proposals.len(), 1);
        assert_eq!(plan.proposals[0].destination, (14, 14));
        // All-Unknown or unsafe post facts never invent a safe move.
        let mut none = frame(101, None, vec![unit(1, (30, 30))], vec![enemy(9, (32, 30))]);
        for candidate in candidate_cells((30, 30)) {
            none.reach.insert((actor1, candidate), Fact::Unknown);
            none.unsafe_post.insert((actor1, candidate), Fact::Unknown);
        }
        let mut planner2 = InvulnAvoidPlanner::default();
        assert!(planner2.step(101, &none).proposals.is_empty());
    }

    #[test]
    fn legal_known_ground_map_is_used_and_unknown_map_never_proves_safe() {
        // Empty reach map + all-Unknown KnownGroundMap stays Unknown.
        let mut input = frame(100, None, vec![unit(1, (30, 30))], vec![enemy(9, (32, 30))]);
        input.reach.clear();
        input
            .ground_maps
            .insert(actor(1), KnownGroundMap::new((64, 64)));
        let mut planner = InvulnAvoidPlanner::default();
        assert!(planner.step(100, &input).proposals.is_empty());
        // A fully positively-known map proves reach; planner chooses the
        // nearest native offset.
        let mut map = KnownGroundMap::new((64, 64));
        for y in 0..64 {
            for x in 0..64 {
                map.mark((x, y), KnownCell::Passable);
            }
        }
        input.ground_maps.insert(actor(1), map);
        let mut planner2 = InvulnAvoidPlanner::default();
        let plan = planner2.step(100, &input);
        assert_eq!(plan.proposals.len(), 1);
        assert_eq!(plan.proposals[0].destination, (10, 30));
    }

    #[test]
    fn at_most_eight_per_frame_and_never_duplicates_an_actor() {
        let units: Vec<_> = (1..=10).map(|id| unit(id, (30, 30))).collect();
        let mut input = frame(100, None, units, vec![enemy(9, (32, 30))]);
        let mut planner = InvulnAvoidPlanner::default();
        let first = planner.step(100, &input);
        assert_eq!(first.proposals.len(), 8);
        let first_actors: BTreeSet<ActorId> = first.proposals.iter().map(|p| p.actor).collect();
        assert_eq!(first_actors.len(), 8);
        for id in 1..=8 {
            assert!(first_actors.contains(&actor(id)));
        }
        // Same frame: hard cap 8 already reached; no duplicate proposals.
        let again = planner.step(100, &input);
        assert!(again.proposals.is_empty());
        for proposal in &first.proposals {
            planner.on_submitted(proposal.actor, TaskId(100 + proposal.actor.native as u64), 100);
        }
        // Next frame: active eight stay owned; the remaining two may be offered.
        input.at = 101;
        let next = planner.step(101, &input);
        assert_eq!(next.proposals.len(), 2);
        assert_eq!(
            next.proposals.iter().map(|p| p.actor).collect::<Vec<_>>(),
            vec![actor(9), actor(10)]
        );
        input.at = 102;
        let second = planner.step(102, &input);
        assert!(second.proposals.is_empty());
        let all_unique: BTreeSet<ActorId> = first
            .proposals
            .iter()
            .chain(next.proposals.iter())
            .map(|p| p.actor)
            .collect();
        assert_eq!(all_unique.len(), 10);
    }

    #[test]
    fn unknown_or_ineligible_unit_flags_never_issue_an_order() {
        let mut variants = Vec::new();
        for mutate in [
            0usize, 1, 2, 3, 4, 5, 6, 7,
        ] {
            let mut u = unit(1, (30, 30));
            match mutate {
                0 => u.controllable = Fact::Unknown,
                1 => u.combat = Fact::Unknown,
                2 => u.in_service = Fact::Unknown,
                3 => u.in_service = known(true),
                4 => u.ordered_this_frame = known(true),
                5 => u.ordered_this_frame = Fact::Unknown,
                6 => u.committed_garrison = known(true),
                7 => u.authorized = Fact::Unknown,
                _ => unreachable!(),
            }
            variants.push(u);
        }
        for u in variants {
            let label = format!("{u:?}");
            let input = frame(100, Some((20, 20)), vec![u], vec![enemy(9, (32, 30))]);
            let mut planner = InvulnAvoidPlanner::default();
            assert!(planner.step(100, &input).proposals.is_empty(), "unit {label}");
        }
    }

    #[test]
    fn active_blocks_duplicates_and_expiry_offers_replace() {
        let input = frame(100, None, vec![unit(1, (30, 30))], vec![enemy(9, (32, 30))]);
        let mut planner = InvulnAvoidPlanner::default();
        let first = planner.step(100, &input);
        assert_eq!(first.proposals.len(), 1);
        let target = first.proposals[0].destination;
        planner.on_submitted(actor(1), TaskId(77), 100);
        assert_eq!(planner.active(actor(1)), Some((target, TaskId(77))));
        // While the 30-tick Avoid intent is live, no duplicate order is offered.
        let mut next = frame(101, None, vec![unit(1, (30, 30))], vec![enemy(9, (32, 30))]);
        next.at = 101;
        assert!(planner.step(101, &next).proposals.is_empty());
        // Term expires at 130; the unit is still exposed, so a new leg is offered
        // with the old task marked for replace.
        let mut expiry = frame(130, None, vec![unit(1, (30, 30))], vec![enemy(9, (32, 30))]);
        expiry.at = 130;
        let plan = planner.step(130, &expiry);
        assert_eq!(plan.releases.len(), 1);
        assert_eq!(plan.releases[0].reason, InvulnAvoidReleaseReason::Expired);
        assert!(!plan.releases[0].cancel);
        assert_eq!(plan.releases[0].task, Some(TaskId(77)));
        assert_eq!(plan.proposals.len(), 1);
        assert_eq!(plan.proposals[0].replace, Some(TaskId(77)));
    }

    #[test]
    fn arrival_releases_without_cancel_and_does_not_reissue_for_same_enemy() {
        let input = frame(100, None, vec![unit(1, (30, 30))], vec![enemy(9, (32, 30))]);
        let mut planner = InvulnAvoidPlanner::default();
        let proposal = planner.step(100, &input).proposals[0];
        planner.on_submitted(actor(1), TaskId(5), 100);
        let moved = frame(
            101,
            None,
            vec![unit(1, proposal.destination)],
            vec![enemy(9, (32, 30))],
        );
        let plan = planner.step(101, &moved);
        assert!(plan.proposals.is_empty());
        assert_eq!(plan.releases.len(), 1);
        assert_eq!(plan.releases[0].reason, InvulnAvoidReleaseReason::Arrived);
        assert_eq!(plan.releases[0].task, Some(TaskId(5)));
        assert!(!plan.releases[0].cancel);
        assert!(planner.active(actor(1)).is_none());
    }

    #[test]
    fn failure_cooldown_and_drop_and_outcome_mapping() {
        let input = frame(100, None, vec![unit(1, (30, 30))], vec![enemy(9, (32, 30))]);
        let mut planner = InvulnAvoidPlanner::default();
        assert_eq!(planner.step(100, &input).proposals.len(), 1);
        planner.on_outcome(actor(1), 100, InvulnAvoidDecision::Failed);
        assert_eq!(planner.cooldown_until(actor(1)), Some(130));
        let mut tick = frame(101, None, vec![unit(1, (30, 30))], vec![enemy(9, (32, 30))]);
        tick.at = 101;
        assert!(planner.step(101, &tick).proposals.is_empty());
        let mut due = frame(130, None, vec![unit(1, (30, 30))], vec![enemy(9, (32, 30))]);
        due.at = 130;
        assert_eq!(planner.step(130, &due).proposals.len(), 1);
        // Dropped (W15 contention) has no cooldown; next frame may re-plan.
        let mut p2 = InvulnAvoidPlanner::default();
        assert_eq!(p2.step(100, &input).proposals.len(), 1);
        p2.on_outcome(actor(1), 100, InvulnAvoidDecision::Dropped);
        assert_eq!(p2.cooldown_until(actor(1)), None);
        let mut next = frame(101, None, vec![unit(1, (30, 30))], vec![enemy(9, (32, 30))]);
        next.at = 101;
        let plan = p2.step(101, &next);
        assert_eq!(plan.proposals.len(), 1);
        p2.on_outcome(actor(1), 101, InvulnAvoidDecision::Submitted(TaskId(8)));
        assert_eq!(p2.active(actor(1)).map(|(_, task)| task), Some(TaskId(8)));
    }

    #[test]
    fn authority_revocation_and_actor_loss_release_and_cancel_active_tasks() {
        let input = frame(100, None, vec![unit(1, (30, 30))], vec![enemy(9, (32, 30))]);
        let mut planner = InvulnAvoidPlanner::default();
        assert_eq!(planner.step(100, &input).proposals.len(), 1);
        planner.on_submitted(actor(1), TaskId(55), 100);
        let mut revoked_unit = unit(1, (30, 30));
        revoked_unit.authorized = known(false);
        let revoked = frame(101, None, vec![revoked_unit], vec![enemy(9, (32, 30))]);
        let plan = planner.step(101, &revoked);
        assert!(plan.proposals.is_empty());
        assert_eq!(plan.releases.len(), 1);
        assert_eq!(plan.releases[0].reason, InvulnAvoidReleaseReason::AuthorityRevoked);
        assert_eq!(plan.releases[0].task, Some(TaskId(55)));
        assert!(plan.releases[0].cancel);
        assert!(planner.active(actor(1)).is_none());
        // Lost actor releases its active task with cancel too.
        let mut planner2 = InvulnAvoidPlanner::default();
        assert_eq!(planner2.step(100, &input).proposals.len(), 1);
        planner2.on_submitted(actor(1), TaskId(56), 100);
        let lost = frame(101, None, vec![], vec![enemy(9, (32, 30))]);
        let plan = planner2.step(101, &lost);
        assert_eq!(plan.releases.len(), 1);
        assert_eq!(plan.releases[0].reason, InvulnAvoidReleaseReason::ActorLost);
        assert_eq!(plan.releases[0].task, Some(TaskId(56)));
        assert!(plan.releases[0].cancel);
        assert!(planner2.active(actor(1)).is_none());
    }

    #[test]
    fn stale_tick_incomplete_coverage_and_stale_pending_never_issue() {
        let mut input = frame(100, None, vec![unit(1, (30, 30))], vec![enemy(9, (32, 30))]);
        let mut planner = InvulnAvoidPlanner::default();
        assert!(planner.step(101, &input).proposals.is_empty());
        input.coverage_complete = false;
        assert!(planner.step(100, &input).proposals.is_empty());
        assert_eq!(planner.tracked_len(), 0);
        input.coverage_complete = true;
        let first = planner.step(100, &input);
        assert_eq!(first.proposals.len(), 1);
        // A pending proposal from an old frame with no callback fails closed:
        // it is released with the refused-command cooldown, never duplicated.
        let mut next = frame(101, None, vec![unit(1, (30, 30))], vec![enemy(9, (32, 30))]);
        next.at = 101;
        let plan = planner.step(101, &next);
        assert!(plan.proposals.is_empty());
        assert_eq!(plan.releases.len(), 1);
        assert_eq!(plan.releases[0].reason, InvulnAvoidReleaseReason::PendingLost);
        assert_eq!(planner.cooldown_until(actor(1)), Some(131));
    }
}
