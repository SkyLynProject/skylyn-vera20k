//! Core batch3 assist wait state machines: blackout no-work window, grid
//! commissioning wait/receipt scope, and research appointment (non-renewing
//! same type). Pure models only; they do not build, command or own leases.

use crate::core::Tick;

pub const BLACKOUT_WORK_LIMIT: Tick = 180;
pub const GRID_SETTLE_LIMIT: Tick = 180;
pub const RESEARCH_WAIT_LIMIT: Tick = 900;
pub const RESEARCH_RETRY_LIMIT: Tick = 900;

/// Mutable native blackout no-work timer. Work resets the timer and is never
/// expired; absent work starts it at the first observed tick and expires at
/// the exact 180-frame boundary.
pub fn blackout_work_expired(since: &mut Option<Tick>, now: Tick, work: bool) -> bool {
    if work {
        *since = None;
        return false;
    }
    now.saturating_sub(*since.get_or_insert(now)) >= BLACKOUT_WORK_LIMIT
}

/// Grid waiting is receipt/window scoped: a standing generator still inside
/// its commissioning window (now < until) keeps the wait while either under
/// construction or output has not exceeded the pre-placement baseline.
pub fn grid_still_settling(now: Tick, until: Tick, standing: bool,
    constructing: bool, before: i32, output: i32) -> bool
{
    standing && now < until && (constructing || output <= before)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoreBuildItem {
    Refinery,
    Barracks,
    Weapons,
    Tech,
}
impl CoreBuildItem {
    pub fn is_first_core_base(self) -> bool {
        matches!(self, Self::Refinery | Self::Barracks | Self::Weapons)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CoreCounts {
    pub refineries: usize,
    pub barracks_cores: usize,
    pub factory_cores: usize,
}
impl CoreCounts {
    /// Native first_core: only Refinery/Barracks/Weapons can consume the first
    /// commissioning window, each only while its count is still zero.
    pub fn first_core(&self, item: CoreBuildItem) -> bool {
        match item {
            CoreBuildItem::Refinery => self.refineries == 0,
            CoreBuildItem::Barracks => self.barracks_cores == 0,
            CoreBuildItem::Weapons => self.factory_cores == 0,
            CoreBuildItem::Tech => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridSettle {
    pub standing: bool,
    pub plant_power: i32,
    pub plant_strength: i32,
    pub entity_health: i32,
    pub before: i32,
    pub until: Tick,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GridWaitFacts {
    pub grid: Option<GridSettle>,
    pub power_output: i32,
    pub power_balance: i32,
    pub blackout_active: bool,
    pub planned_drain: i32,
}

/// Native grid_can_wait_for_core: only a first essential core item may use the
/// commissioned future capacity of a standing generator while no brownout is
/// active and the current balance is non-negative. Does not change the power
/// meter or native CanBuild; never guesses an unbuilt/missing plant.
pub fn grid_can_wait_for_core(facts: &GridWaitFacts, counts: &CoreCounts,
    item: CoreBuildItem, target_power: i32) -> bool
{
    if !counts.first_core(item) || facts.blackout_active || facts.power_balance < 0 {
        return false;
    }
    let Some(job) = facts.grid.filter(|job| job.standing) else { return false; };
    let strength = job.plant_strength.max(1);
    let capacity = i64::from(job.plant_power.max(0))
        * i64::from(job.entity_health.min(strength)) / i64::from(strength);
    let future = i64::from(job.before).saturating_add(capacity)
        .max(i64::from(facts.power_output));
    let draw = i64::from(facts.planned_drain)
        .saturating_add(i64::from(target_power.saturating_neg().max(0)));
    future >= draw
}

/// Native settling_core selection order: Refinery, then Barracks, then
/// Weapons; caller supersedes the candidate power closure with permission and
/// native availability facts (None = not permitted/unavailable).
pub fn settling_core<F>(facts: &GridWaitFacts, counts: &CoreCounts,
    mut candidate_power: F) -> Option<CoreBuildItem>
where F: FnMut(CoreBuildItem) -> Option<i32>
{
    for item in [CoreBuildItem::Refinery, CoreBuildItem::Barracks, CoreBuildItem::Weapons] {
        if !counts.first_core(item) { continue; }
        let Some(target_power) = candidate_power(item) else { continue; };
        if grid_can_wait_for_core(facts, counts, item, target_power) {
            return Some(item);
        }
    }
    None
}

/// Register a research wait appointment. Repeating the same type (even much
/// later while still pending) must not renew its expiry; a different type
/// replaces the appointment with a fresh bounded window.
pub fn note_research_wait(wait: &mut Option<(u64, Tick)>, id: u64, now: Tick) {
    if wait.is_none_or(|(old, _)| old != id) {
        *wait = Some((id, now.saturating_add(RESEARCH_WAIT_LIMIT)));
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResearchWaitBook {
    pub wait: Option<(u64, Tick)>,
}
impl ResearchWaitBook {
    pub fn new() -> Self { Self { wait: None } }
    pub fn current(&self) -> Option<(u64, Tick)> { self.wait }
    pub fn note(&mut self, id: u64, now: Tick) {
        note_research_wait(&mut self.wait, id, now);
    }
    pub fn clear(&mut self) { self.wait = None; }
    pub fn active_id(&self, now: Tick) -> Option<u64> {
        self.wait.filter(|(_, until)| now < *until).map(|(id, _)| id)
    }
    pub fn expired(&self, now: Tick) -> bool {
        self.wait.is_some_and(|(_, until)| now >= until)
    }
}

#[cfg(test)]
mod assist_state_tests {
    use super::*;

    #[test]
    fn blackout_unavailable_work_has_a_finite_window() {
        let mut since = None;
        assert!(!blackout_work_expired(&mut since, 100, false));
        assert!(!blackout_work_expired(&mut since, 279, false));
        assert!(blackout_work_expired(&mut since, 280, false));
        assert!(!blackout_work_expired(&mut since, 281, true));
        assert_eq!(since, None);
        assert!(!blackout_work_expired(&mut since, 1000, false));
    }

    #[test]
    fn grid_wait_is_bounded_and_receipt_scoped() {
        assert!(grid_still_settling(515, 694, true, true, 0, 0));
        assert!(grid_still_settling(516, 694, true, false, 0, 0));
        assert!(!grid_still_settling(517, 694, false, false, 0, 0));
        assert!(!grid_still_settling(600, 694, true, false, 0, 200));
        assert!(!grid_still_settling(694, 694, true, true, 0, 0));
    }

    #[test]
    fn first_core_can_use_commissioning_window() {
        let counts = CoreCounts {
            refineries: 0,
            barracks_cores: 1,
            factory_cores: 1,
        };
        let job = GridSettle {
            standing: true,
            plant_power: 200,
            plant_strength: 750,
            entity_health: 750,
            before: 0,
            until: 280,
        };
        let facts = GridWaitFacts {
            grid: Some(job),
            power_output: 0,
            power_balance: 0,
            blackout_active: false,
            planned_drain: 0,
        };
        // Refinery is a first essential core consumer fitting future capacity.
        assert!(grid_can_wait_for_core(&facts, &counts, CoreBuildItem::Refinery, -100));
        // Tech is never a first-core waiting item.
        assert!(!grid_can_wait_for_core(&facts, &counts, CoreBuildItem::Tech, -200));
        // Selection order chooses Refinery when both it and later items exist.
        let chosen = settling_core(&facts, &counts, |item| match item {
            CoreBuildItem::Refinery => Some(-100),
            CoreBuildItem::Barracks => Some(-50),
            CoreBuildItem::Weapons => Some(-75),
            CoreBuildItem::Tech => Some(-200),
        });
        assert_eq!(chosen, Some(CoreBuildItem::Refinery));
        // Insufficient commissioned capacity rejects; next permitted core item
        // may still be selected when Refinery is unavailable.
        let weak_job = GridSettle { plant_power: 50, ..job };
        let weak = GridWaitFacts { grid: Some(weak_job), ..facts };
        assert!(!grid_can_wait_for_core(&weak, &counts, CoreBuildItem::Refinery, -100));
        let counts_all_zero = CoreCounts::default();
        let chosen = settling_core(&facts, &counts_all_zero, |item| match item {
            CoreBuildItem::Refinery => None,
            CoreBuildItem::Barracks => Some(-50),
            _ => None,
        });
        assert_eq!(chosen, Some(CoreBuildItem::Barracks));
        // Brownout / negative balance / missing standing plant deny.
        let mut dark = facts;
        dark.blackout_active = true;
        assert!(!grid_can_wait_for_core(&dark, &counts, CoreBuildItem::Refinery, -100));
        let mut negative = facts;
        negative.power_balance = -1;
        assert!(!grid_can_wait_for_core(&negative, &counts, CoreBuildItem::Refinery, -100));
        let no_plant = GridWaitFacts { grid: None, ..facts };
        assert!(!grid_can_wait_for_core(&no_plant, &counts, CoreBuildItem::Refinery, -100));
    }

    #[test]
    fn research_appointment_does_not_renew_same_type() {
        let mut wait = None;
        note_research_wait(&mut wait, 22, 100);
        note_research_wait(&mut wait, 22, 800);
        assert_eq!(wait, Some((22, 100 + RESEARCH_WAIT_LIMIT)));
        note_research_wait(&mut wait, 23, 850);
        assert_eq!(wait, Some((23, 850 + RESEARCH_WAIT_LIMIT)));
        let mut book = ResearchWaitBook::new();
        book.note(22, 100);
        book.note(22, 800);
        assert_eq!(book.current(), Some((22, 1000)));
        assert_eq!(book.active_id(999), Some(22));
        assert!(book.expired(1000));
        book.note(23, 850);
        assert_eq!(book.active_id(1749), Some(23));
        assert!(book.expired(1750));
        book.clear();
        assert!(book.current().is_none());
    }
}
