//! Local security and stalled-front evidence migrated from Legacy
//! `assist/convergence.rs`. Only currently visible, host-projected contacts
//! participate; this module never manufactures a target or kill.

pub type Cell = (u16, u16);

pub const REVIEW_FRAMES: u64 = 1_080;
pub const RETRY_FRAMES: u64 = 1_200;
pub const REVIEW_RADIUS: i32 = 12;
pub const SAMPLE_GAP_LIMIT: u64 = 180;
pub const OBSERVATION_PERIOD: u64 = 90;

pub fn cell_distance(a: Cell, b: Cell) -> i32 {
    i32::from(a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalEnemyFacts {
    pub entity: u64,
    pub cell: Cell,
    pub is_building: bool,
    pub spawned: bool,
    pub engineer: bool,
    pub agent: bool,
    pub weapon_range_cells: i32,
    pub mind_control_reach: bool,
}

/// Passive miners and spawned auxiliaries do not create a local emergency.
pub fn mobile_threat(enemy: LocalEnemyFacts) -> bool {
    !enemy.is_building && !enemy.spawned
        && (enemy.engineer || enemy.agent || enemy.weapon_range_cells > 0
            || enemy.mind_control_reach)
}

#[derive(Clone, Copy, Debug)]
pub struct IncomeSites<'a> {
    pub refineries: &'a [Cell],
    pub harvesters: &'a [Cell],
    pub yards: &'a [Cell],
}

pub fn near_income(sites: IncomeSites<'_>, cell: Cell) -> bool {
    sites.refineries.iter().any(|site| cell_distance(*site, cell) <= 12)
        || sites.harvesters.iter().any(|site| cell_distance(*site, cell) <= 10)
}

/// Rank a local contact from one formation anchor. Asset threats may recall a
/// force within 24 cells; other contacts must be within 12 cells.
pub fn local_rank(
    sites: IncomeSites<'_>,
    anchor: Cell,
    enemy: LocalEnemyFacts,
) -> Option<(bool, i32, u64)> {
    let asset = near_income(sites, enemy.cell)
        || sites.yards.iter().any(|site| cell_distance(*site, enemy.cell) <= 14);
    let distance = cell_distance(anchor, enemy.cell);
    (distance <= if asset { 24 } else { 12 })
        .then_some((!asset, distance, enemy.entity))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrontSample {
    pub lane: u64,
    pub target: u64,
    pub cell: Cell,
    pub since: u64,
    pub best_hp: i32,
    pub last: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrontReview {
    pub sample: Option<FrontSample>,
    pub deferred: Option<(u64, Cell, u64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrontReviewEvent {
    None,
    Sampling,
    Deferred { lane: u64, cell: Cell, until: u64 },
}

impl FrontReview {
    fn sample_progress(
        &mut self,
        now: u64,
        lane: u64,
        target: u64,
        cell: Cell,
        hp: i32,
    ) -> FrontReviewEvent {
        if self.sample.is_none_or(|sample| sample.target != target || sample.lane != lane
            || now.saturating_sub(sample.last) > SAMPLE_GAP_LIMIT)
        {
            self.sample = Some(FrontSample {
                lane, target, cell, since: now, best_hp: hp, last: now,
            });
            return FrontReviewEvent::Sampling;
        }
        let Some(sample) = &mut self.sample else { return FrontReviewEvent::None; };
        sample.last = now;
        let meaningful_damage = (sample.best_hp / 20).clamp(10, 50);
        if hp <= sample.best_hp.saturating_sub(meaningful_damage) {
            sample.best_hp = hp;
            sample.since = now;
        }
        if now.saturating_sub(sample.since) < REVIEW_FRAMES {
            return FrontReviewEvent::Sampling;
        }
        let until = now.saturating_add(RETRY_FRAMES);
        self.deferred = Some((lane, sample.cell, until));
        let deferred_cell = sample.cell;
        self.sample = None;
        FrontReviewEvent::Deferred { lane, cell: deferred_cell, until }
    }

    pub fn pause(&mut self) { self.sample = None; }

    pub fn defer_failed_charge(&mut self, now: u64, lane: u64, cell: Cell) {
        self.sample = None;
        self.deferred = Some((lane, cell, now.saturating_add(RETRY_FRAMES)));
    }

    /// Observe one front at the 90-frame cadence. Visibility and building type
    /// must be established before the host supplies health.
    pub fn observe(
        &mut self,
        now: u64,
        lane: u64,
        target: u64,
        cell: Cell,
        visible_building_hp: Option<i32>,
    ) -> FrontReviewEvent {
        if self.sample.is_some_and(|sample| sample.target != target || sample.lane != lane) {
            self.pause();
        }
        if now % OBSERVATION_PERIOD != 0 { return FrontReviewEvent::None; }
        let Some(hp) = visible_building_hp.filter(|_| target != 0) else {
            self.pause();
            return FrontReviewEvent::None;
        };
        self.sample_progress(now, lane, target, cell, hp)
    }

    pub fn deferred(&self, now: u64) -> Option<(u64, Cell)> {
        self.deferred.filter(|(_, _, until)| now < *until)
            .map(|(lane, cell, _)| (lane, cell))
    }
}

impl FrontReview {
    /// Same sampling as `observe`, for a host whose current tactical frame
    /// does not exist on every global `now % 90 == 0` tick. The caller
    /// gates one sample per OBSERVATION_PERIOD of available current frames.
    pub fn observe_due(&mut self, now: u64, lane: u64, target: u64, cell: Cell,
        visible_building_hp: Option<i32>) -> FrontReviewEvent {
        if self.sample.is_some_and(|sample| sample.target != target || sample.lane != lane) {
            self.pause();
        }
        let Some(hp) = visible_building_hp.filter(|_| target != 0) else {
            self.pause();
            return FrontReviewEvent::None;
        };
        self.sample_progress(now, lane, target, cell, hp)
    }
}

/// Deprioritize the blocked gun line while retaining an all-candidate fallback.
pub fn outside_deferred(
    enemy: LocalEnemyFacts,
    deferred: Option<(u64, Cell)>,
) -> bool {
    deferred.is_some_and(|(id, cell)| enemy.entity != id
        && cell_distance(enemy.cell, cell) > REVIEW_RADIUS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_requires_continuous_observed_no_progress_and_expires() {
        let mut r = FrontReview::default();
        for t in (0..REVIEW_FRAMES).step_by(OBSERVATION_PERIOD as usize) {
            assert!(!matches!(r.observe(t, 1, 2, (4, 4), Some(500)), FrontReviewEvent::Deferred { .. }));
        }
        assert!(matches!(r.observe(REVIEW_FRAMES, 1, 2, (4, 4), Some(500)),
            FrontReviewEvent::Deferred { lane: 1, cell: (4, 4), until } if until == REVIEW_FRAMES + RETRY_FRAMES));
        assert_eq!(r.deferred(REVIEW_FRAMES + RETRY_FRAMES - 1), Some((1, (4, 4))));
        assert_eq!(r.deferred(REVIEW_FRAMES + RETRY_FRAMES), None);
    }

    #[test]
    fn meaningful_damage_and_partial_sight_reset_the_review_clock() {
        let mut r = FrontReview::default();
        let mut t = 0;
        while t <= REVIEW_FRAMES + 720 {
            let hp = if t < 900 { Some(500) } else { Some(450) };
            assert!(!matches!(r.observe(t, 1, 2, (4, 4), hp), FrontReviewEvent::Deferred { .. }));
            t += OBSERVATION_PERIOD;
        }
        assert_eq!(r.deferred(1800), None);
        // An observation gap longer than SAMPLE_GAP_LIMIT starts a new sample.
        r.pause();
        assert!(!matches!(r.observe(4000, 1, 2, (4, 4), Some(500)), FrontReviewEvent::Deferred { .. }));
        assert!(!matches!(r.observe(6000, 1, 2, (4, 4), Some(500)), FrontReviewEvent::Deferred { .. }));
        // Missing visibility pauses without manufacturing a kill or progress.
        let mut missing = FrontReview::default();
        missing.observe(90, 1, 2, (4, 4), None);
        assert!(missing.sample.is_none());
        // Only a building target with positive HP can advance the sample.
        missing.observe(180, 1, 0, (4, 4), Some(500));
        assert!(missing.sample.is_none());
    }

    #[test]
    fn failed_charge_deferral_is_bounded_and_blocked_line_is_deprioritized() {
        let mut r = FrontReview::default();
        r.defer_failed_charge(100, 7, (12, 14));
        assert_eq!(r.deferred(100), Some((7, (12, 14))));
        assert_eq!(r.deferred(100 + RETRY_FRAMES), None);
        let blocked = |entity, cell| LocalEnemyFacts {
            entity, cell, is_building: true, spawned: false, engineer: false,
            agent: false, weapon_range_cells: 12, mind_control_reach: false,
        };
        let deferred = Some((7, (12, 14)));
        assert!(!outside_deferred(blocked(7, (40, 40)), deferred));
        assert!(!outside_deferred(blocked(99, (12, 26)), deferred));
        assert!(outside_deferred(blocked(99, (12, 27)), deferred));
        // All-candidate fallback: outside_deferred only describes ordering.
        assert!(!outside_deferred(blocked(1, (12, 14)), None));
    }

    #[test]
    fn local_rank_prefers_near_income_assets_and_rejects_passive_miners() {
        let refineries = [(10u16, 10u16)];
        let harvesters = [(30u16, 30u16)];
        let yards = [(50u16, 50u16)];
        let sites = IncomeSites { refineries: &refineries, harvesters: &harvesters, yards: &yards };
        let enemy = |cell| LocalEnemyFacts {
            entity: 9, cell, is_building: false, spawned: false, engineer: false,
            agent: false, weapon_range_cells: 6, mind_control_reach: false,
        };
        let near = local_rank(sites, (10, 10), enemy((20, 10)));
        let mone = local_rank(sites, (10, 10), enemy((35, 10)));
        assert_eq!(near, Some((false, 10, 9)));
        assert_eq!(mone, None);
        assert_eq!(local_rank(sites, (10, 10), enemy((13, 10))), Some((false, 3, 9)));
        // Away from any income site only a contact within 12 cells ranks, and
        // it sorts after an asset threat because `asset` is compared negated.
        assert_eq!(local_rank(sites, (100, 100), enemy((105, 100))), Some((true, 5, 9)));
        assert_eq!(local_rank(sites, (100, 100), enemy((113, 100))), None);
        assert!(!mobile_threat(LocalEnemyFacts { is_building: true, ..enemy((10, 10)) }));
        assert!(!mobile_threat(LocalEnemyFacts { weapon_range_cells: 0, ..enemy((10, 10)) }));
        assert!(mobile_threat(LocalEnemyFacts { weapon_range_cells: 6, ..enemy((10, 10)) }));
    }

    #[test]
    fn due_sampling_works_when_available_frames_miss_multiples_of_ninety() {
        let mut r = FrontReview::default();
        assert!(!matches!(r.observe_due(15, 1, 2, (4, 4), Some(500)), FrontReviewEvent::Deferred { .. }));
        assert!(!matches!(r.observe_due(105, 1, 2, (4, 4), Some(500)), FrontReviewEvent::Deferred { .. }));
        let mut last = FrontReviewEvent::None;
        for t in (195..=15 + REVIEW_FRAMES).step_by(OBSERVATION_PERIOD as usize) {
            last = r.observe_due(t, 1, 2, (4, 4), Some(500));
            if t < 15 + REVIEW_FRAMES {
                assert!(!matches!(last, FrontReviewEvent::Deferred { .. }), "tick {t}");
            }
        }
        assert!(matches!(last, FrontReviewEvent::Deferred { cell: (4, 4), .. }));
        assert_eq!(r.deferred(15 + REVIEW_FRAMES + RETRY_FRAMES - 1), Some((1, (4, 4))));
        assert_eq!(r.deferred(15 + REVIEW_FRAMES + RETRY_FRAMES), None);
    }
}
