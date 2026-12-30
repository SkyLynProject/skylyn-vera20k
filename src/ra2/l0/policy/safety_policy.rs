//! Additional route and recovery review from legacy assist/safety.rs.
//! Reuse the previously migrated geometry, and never treat an empty or
//! incomplete route as positive native reachability.
use crate::core::{Fact, Tick};
use crate::ra2::l0::site_risk::{Cell, Envelope, cell_distance, crosses_mobile_range,
    path_enters_control_box, safe_leg};

pub const MAX_ROUTE_POINTS: usize = 4096;
pub const MAX_ENVELOPES: usize = 2048;
pub const MAX_FOOTPRINT_CELLS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Review { ClearOfKnownThreats, Threat, Unknown, WorkLimit }

/// A stationary post and every consecutive segment must be reviewed; a
/// straight endpoint check cannot certify an actual detour. Clear means
/// clear of projected threats, never guaranteed native safety.
pub fn review_capture_route(now: Tick, observed_at: Tick, from: Cell, to: Cell,
    route: &[Cell], reachable: &Fact<bool>, complete: &Fact<bool>,
    present_fire: &Fact<bool>, hard: &[Envelope], mobile: &[Envelope]) -> Review {
    if now != observed_at || reachable.known() != Some(&true)
        || complete.known() != Some(&true) || present_fire.known().is_none() {
        return Review::Unknown;
    }
    if route.len() > MAX_ROUTE_POINTS || hard.len().saturating_add(mobile.len()) > MAX_ENVELOPES {
        return Review::WorkLimit;
    }
    if hard.iter().chain(mobile).any(|g| g.reach < 0) { return Review::Unknown; }
    if route.last().copied().unwrap_or(from) != to { return Review::Unknown; }
    if present_fire.known() == Some(&true) { return Review::Threat; }
    let clear = |a, b| safe_leg(hard, a, b, false)
        && mobile.iter().all(|g| !crosses_mobile_range(a, b, g.at, g.reach));
    if !clear(from, from) { return Review::Threat; }
    let mut last = from;
    for &next in route {
        if !clear(last, next) { return Review::Threat; }
        last = next;
    }
    Review::ClearOfKnownThreats
}

/// A fixed hostile contact is retired by positive ownership or a complete
/// current survey, not by elapsed time, partial fog, or absence of an ID.
pub fn footprint_surveyed(at: Cell, size: Cell, needs_sensor: bool,
    mut visible: impl FnMut(Cell) -> Fact<bool>,
    mut sensor: impl FnMut(Cell) -> Fact<bool>) -> bool {
    let (w, h) = (size.0.max(1), size.1.max(1));
    if usize::from(w).saturating_mul(usize::from(h)) > MAX_FOOTPRINT_CELLS { return false; }
    for dy in 0..h {
        for dx in 0..w {
            let Some(p) = at.0.checked_add(dx).zip(at.1.checked_add(dy)) else { return false; };
            if visible(p).known() != Some(&true)
                || (needs_sensor && sensor(p).known() != Some(&true)) { return false; }
        }
    }
    true
}
pub fn retain_fixed_contact(owned: &Fact<bool>, seen: &Fact<bool>, surveyed: bool) -> bool {
    owned.known() != Some(&true) && (seen.known() != Some(&false) || !surveyed)
}

pub fn exposure(guns: &[Envelope], at: Cell) -> (usize, u64) {
    guns.iter().fold((0usize, 0u64), |(count, depth), gun| {
        let d = cell_distance(gun.at, at);
        if d <= gun.reach {
            (count.saturating_add(1), depth.saturating_add((i64::from(gun.reach) - i64::from(d) + 1) as u64))
        } else { (count, depth) }
    })
}
pub fn escape_reduces(guns: &[Envelope], from: Cell, to: Cell) -> bool {
    guns.len() <= MAX_ENVELOPES && guns.iter().all(|g| g.reach >= 0)
        && exposure(guns, to) < exposure(guns, from)
        && guns.iter().all(|gun| cell_distance(gun.at, from) <= gun.reach
            || !path_enters_control_box(from, to, gun.at, gun.reach))
}
/// A bounded collateral sidestep inside an already evaluated assault
/// envelope may not deepen exposure or enter a new envelope.
pub fn lateral_leg(guns: &[Envelope], from: Cell, to: Cell) -> bool {
    guns.len() <= MAX_ENVELOPES && guns.iter().all(|gun| {
        if gun.reach < 0 { return false; }
        let start = cell_distance(gun.at, from);
        if start > gun.reach { !path_enters_control_box(from, to, gun.at, gun.reach) }
        else { cell_distance(gun.at, to) >= start
            && (start == 0 || !path_enters_control_box(from, to, gun.at, start - 1)) }
    })
}
pub fn recovery_thresholds(hero: bool, elite: bool) -> (u16, u16) {
    if hero { (750, 850) } else if elite { (550, 700) } else { (300, 600) }
}
pub fn counter_finish_window(hp: i32, output90_milli: u64, horizon: Tick) -> bool {
    hp > 0 && horizon > 0
        && u128::from(output90_milli) * u128::from(horizon) >= (hp as u128) * 90_000
}

/// Native `safety.rs::covered` L389–391: any projected envelope covers cell.
pub fn covered(guns: &[Envelope], cell: Cell) -> bool {
    guns.iter().any(|g| cell_distance(g.at, cell) <= g.reach)
}
/// Native `safety.rs::route_prefix_safe` L1706–1714: consecutive self-steps
/// are skipped; each real segment must pass `safe_leg(..., escape=false)`.
pub fn route_prefix_safe(guns: &[Envelope], from: Cell, route: &[Cell], escape: bool) -> bool {
    let mut last = from;
    for &next in route {
        if next == last { continue; }
        if !safe_leg(guns, last, next, escape) { return false; }
        last = next;
    }
    true
}
/// Native `safety.rs::standoff_post_safe` L1556–1563: the post and its
/// currently observed route must stay outside the target, other controllers
/// and batteries. No finish forecast is required; only real envelopes/route.
pub fn standoff_post_safe(at: Cell, route: &[Cell], target: Envelope,
    others: &[Envelope], batteries: &[Envelope]) -> bool {
    for guns in [std::slice::from_ref(&target), others, batteries] {
        if covered(guns, at) || !route_prefix_safe(guns, at, route, false) { return false; }
    }
    true
}
/// Native `safety.rs::Director::control_response_after` /
/// `recent_control_response` L1781–1783: bounded actor-specific response
/// window, strictly `now < until` (the boundary tick is already expired).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ControlResponses { after: std::collections::BTreeMap<u64, u64> }
impl ControlResponses {
    pub fn mark_control_response(&mut self, id: u64, until: u64) {
        self.after.insert(id, until);
    }
    pub fn recent_control_response(&self, id: u64, now: u64) -> bool {
        self.after.get(&id).is_some_and(|end| now < *end)
    }
    pub fn forget(&mut self, id: u64) { self.after.remove(&id); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Fact;

    #[test]
    fn ranked_recovery_thresholds_match_native_hero_elite_normal() {
        assert_eq!(recovery_thresholds(false, false), (300, 600));
        assert_eq!(recovery_thresholds(false, true), (550, 700));
        assert_eq!(recovery_thresholds(true, false), (750, 850));
        assert_eq!(recovery_thresholds(true, true), (750, 850));
    }

    #[test]
    fn counter_finish_window_requires_positive_output_and_horizon() {
        assert!(!counter_finish_window(1000, 1000, 30));
        assert!(!counter_finish_window(100, 0, 90));
        assert!(!counter_finish_window(100, 99_999, 90));
        assert!(counter_finish_window(100, 100_000, 90));
        assert!(!counter_finish_window(100, 100_000, 45));
        assert!(counter_finish_window(100, 200_000, 45));
        assert!(!counter_finish_window(0, 200_000, 90));
    }

    #[test]
    fn exposure_escape_and_lateral_leg_keep_the_escape_geometry() {
        let guns = [Envelope { at: (25, 22), reach: 7 }];
        // (25,20) is covered at distance 2; moving to (25,27) exits the envelope.
        assert_eq!(exposure(&guns, (25, 20)), (1, 6));
        assert!(escape_reduces(&guns, (25, 20), (25, 27)));
        assert!(!escape_reduces(&guns, (25, 20), (25, 20)));
        assert!(!escape_reduces(&[Envelope { at: (25, 22), reach: -1 }], (25, 20), (25, 27)));
        // A lateral step must not deepen exposure or enter a new envelope.
        assert!(lateral_leg(&[Envelope { at: (25, 22), reach: 2 }], (25, 18), (26, 18)));
        assert!(!lateral_leg(&[Envelope { at: (25, 22), reach: 2 }], (25, 18), (25, 21)));
        assert!(lateral_leg(&[Envelope { at: (25, 22), reach: 2 }], (25, 20), (25, 19)));
        assert!(!lateral_leg(&[Envelope { at: (25, 22), reach: 2 }], (25, 20), (25, 22)));
        assert!(!lateral_leg(&[Envelope { at: (25, 22), reach: -1 }], (25, 18), (26, 18)));
    }

    #[test]
    fn capture_route_needs_current_complete_evidence_and_every_leg_clear() {
        // Envelope is at (6,6) radius 2, so the straight y=2 route clears it.
        let hard = [Envelope { at: (6, 6), reach: 2 }];
        let now = 100;
        let review = |route: &[crate::ra2::l0::site_risk::Cell], fire: Fact<bool>| {
            review_capture_route(now, now, (0, 2), (12, 2), route, &Fact::Known(true),
                &Fact::Known(true), &fire, &hard, &[])
        };
        let clear_route = [(2u16, 2u16), (4, 2), (8, 2), (10, 2), (12, 2)];
        assert_eq!(review(&clear_route, Fact::Known(false)), Review::ClearOfKnownThreats);
        // A route crossing the fixed envelope in an interior segment is a threat.
        let blocking = [Envelope { at: (6, 2), reach: 2 }];
        let blocked_route = [(2, 2), (4, 2), (6, 2), (8, 2), (12, 2)];
        assert_eq!(review_capture_route(now, now, (0, 2), (12, 2), &blocked_route,
            &Fact::Known(true), &Fact::Known(true), &Fact::Known(false), &blocking, &[]), Review::Threat);
        assert_eq!(review(&clear_route, Fact::Known(true)), Review::Threat);
        // Stale, unreachable, incomplete or unknown present-fire never clears.
        assert_eq!(review_capture_route(now, now - 1, (0, 2), (12, 2), &clear_route,
            &Fact::Known(true), &Fact::Known(true), &Fact::Known(false), &hard, &[]), Review::Unknown);
        assert_eq!(review_capture_route(now, now, (0, 2), (12, 2), &clear_route,
            &Fact::Unknown, &Fact::Known(true), &Fact::Known(false), &hard, &[]), Review::Unknown);
        // Endpoint must be the route's end; an empty route only proves from == to.
        assert_eq!(review(&[(2, 2)], Fact::Known(false)), Review::Unknown);
        assert_eq!(review_capture_route(now, now, (0, 2), (0, 2), &[], &Fact::Known(true),
            &Fact::Known(true), &Fact::Known(false), &[], &[]), Review::ClearOfKnownThreats);
    }

    #[test]
    fn fixed_contact_retirement_requires_full_footprint_and_sensor_survey() {
        let visible_cell = |c: crate::ra2::l0::site_risk::Cell| Fact::Known(c.0 < 4 && c.1 < 2);
        let sensor_cell = |c: crate::ra2::l0::site_risk::Cell| Fact::Known(c.0 == 0);
        assert!(footprint_surveyed((0, 0), (4, 2), false, visible_cell, sensor_cell));
        assert!(!footprint_surveyed((0, 0), (4, 2), true, visible_cell, sensor_cell));
        assert!(!footprint_surveyed((1, 0), (4, 2), false, visible_cell, sensor_cell));
        // Owned or positively seen contacts are retained; only a complete
        // survey of an unowned unseen fixed contact retires it.
        assert!(retain_fixed_contact(&Fact::Known(false), &Fact::Known(true), true));
        assert!(!retain_fixed_contact(&Fact::Known(false), &Fact::Known(false), true));
        assert!(retain_fixed_contact(&Fact::Known(false), &Fact::Known(false), false));
        assert!(!retain_fixed_contact(&Fact::Known(true), &Fact::Known(false), true));
        assert!(!retain_fixed_contact(&Fact::Unknown, &Fact::Known(false), true));
        assert!(retain_fixed_contact(&Fact::Known(false), &Fact::Unknown, true));
    }
}
