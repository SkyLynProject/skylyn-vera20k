//! Portable parts of legacy assist/threats.rs, kite.rs and dodge.rs.
//! All distances are RA2 grid cells; only the adapter's current lawful
//! per-actor observations supply threats and admissible native posts.
//! GPL-3.0-only, inherited from the implementation repository.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Threat {
    pub entity_id: u64,
    pub cell: (u16, u16),
    pub reach: i32,
    pub points: i32,
}
fn distance(a: (u16,u16), b: (u16,u16)) -> i32 {
    i32::from(a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)))
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exposure { pub covered: i32, pub nearest: i32 }
impl Exposure {
    fn rank(self) -> (i32,i32) { (self.covered, -self.nearest) }
}
pub fn gun_exposure(cell: (u16,u16), threats: &[Threat]) -> Exposure {
    let mut covered = 0i32;
    let mut nearest = i32::MAX;
    for t in threats {
        let d = distance(cell,t.cell);
        if t.reach < 0 || d > t.reach { continue; }
        covered = covered.saturating_add(1);
        nearest = nearest.min(d);
    }
    Exposure { covered, nearest }
}
const STEPS: [(i32,i32);8] = [(0,-1),(-1,0),(1,0),(0,1),(-1,-1),(1,-1),(-1,1),(1,1)];
/// Original exposure-first, own-target-distance-second ranking and tie order.
pub fn step_out_where(cell: (u16,u16), threats: &[Threat], target: Option<(u16,u16)>,
    mut admissible: impl FnMut((u16,u16))->bool) -> Option<(u16,u16)>
{
    let here = gun_exposure(cell, threats);
    if here.covered == 0 { return None; }
    let mut best: Option<((u16,u16), Exposure, i32)> = None;
    for (dx,dy) in STEPS {
        let (Ok(x),Ok(y)) = (u16::try_from(i32::from(cell.0)+dx),u16::try_from(i32::from(cell.1)+dy)) else { continue; };
        if !admissible((x,y)) { continue; }
        let exposure = gun_exposure((x,y),threats);
        let reach = target.map_or(0, |t| distance((x,y),t));
        if best.is_none_or(|(_,e,r)| (exposure.rank(),reach)<(e.rank(),r)) { best=Some(((x,y),exposure,reach)); }
    }
    best.filter(|(_,e,_)| e.rank()<here.rank()).map(|(cell,_,_)|cell)
}

pub const REACTION_FRAMES: u32 = 2;
const MAX_STEP_CELLS: i32 = 4;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shell {
    pub impact: (i32,i32),
    pub frames: u32,
    pub damage: i32,
    pub spread: i32,
}
/// Chebyshev spread test retained from legacy dodge; wide arithmetic avoids
/// overflow on malformed or modded coordinates.
pub fn shell_exposure(cell: (i32,i32), t: &Shell) -> i32 {
    if t.damage <= 0 || t.spread < 0 { return 0; }
    let d = i64::from(cell.0.abs_diff(t.impact.0).max(cell.1.abs_diff(t.impact.1)));
    (i64::from(t.spread)+1-d).clamp(0,i64::from(i32::MAX)) as i32
}
pub fn exposure_to_all(cell: (i32,i32), threats: &[Shell]) -> i32 {
    threats.iter().fold(0i32, |sum,t| sum.saturating_add(shell_exposure(cell,t)))
}
/// Legacy radius and ranking, with the caller supplying native reachability
/// and timing. An out-of-bounds cell is never passed to the predicate.
pub fn escape_cell_where(cell: (u16,u16), threats: &[Shell], extent: (u16,u16),
    mut allowed: impl FnMut((u16,u16))->bool) -> Option<(u16,u16)>
{
    if cell.0>=extent.0 || cell.1>=extent.1 { return None; }
    let here=(i32::from(cell.0),i32::from(cell.1));
    let current=exposure_to_all(here,threats);
    if current==0 { return None; }
    let radius=threats.iter().map(|t|t.spread.saturating_add(1)).max().unwrap_or(1).clamp(1,MAX_STEP_CELLS);
    let mut best:Option<((u16,u16),i32,i32)>=None;
    for dy in -radius..=radius { for dx in -radius..=radius {
        if dx==0 && dy==0 { continue; }
        let (Ok(x),Ok(y))=(u16::try_from(here.0+dx),u16::try_from(here.1+dy)) else { continue; };
        if x>=extent.0 || y>=extent.1 { continue; }
        let exposure=exposure_to_all((i32::from(x),i32::from(y)),threats);
        let distance=dx.abs().max(dy.abs());
        if exposure<current && best.is_none_or(|(_,e,d)|(exposure,distance)<(e,d)) && allowed((x,y)) {
            best=Some(((x,y),exposure,distance));
        }
    }}
    best.map(|(cell,_,_)|cell)
}
/// Legacy timing arithmetic: 256 leptons/cell. A speed estimate alone is
/// never proof of a traversable route; execution also needs a verified post.
pub fn can_clear(cells:u32, leptons_per_frame:i32, frames:u32, reaction_frames:u32)->bool {
    if cells==0 || leptons_per_frame<=0 { return false; }
    let walk=(u64::from(cells)*256).div_ceil(leptons_per_frame as u64);
    walk.saturating_add(u64::from(reaction_frames))<=u64::from(frames)
}

/// Lawful facts about one currently visible projectile. `None` is Unknown
/// (fog, unsupported property or incomplete reading), never zero, harmless,
/// zero damage, or a safe landing cell. `current` and `impact` are world
/// cell coordinates; an impact is only present when the host could legally
/// read `ImpactCell` (the aimed cell is itself in current sight).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectileThreat {
    pub id: i64,
    pub current: (u16, u16),
    pub impact: Option<(u16, u16)>,
    pub homing: Option<bool>,
    pub spread: Option<u16>,
    pub frames: Option<u32>,
    pub damage: Option<i32>,
}
/// Local relevance bound for a visible projectile whose landing/impact is
/// Unknown. It is an observation radius, not a damage radius; nothing inside
/// it is inferred to be hit and nothing outside it is claimed safe.
pub const PROJECTILE_WATCH_CELLS: u16 = 10;

/// Result of reviewing one actor against the current visible projectiles.
/// A move is only produced for a known, non-homing landing cell and a post
/// that the caller proved reachable; `partial`, `unknown`, `guided` and
/// `timing_unknown` remain explicit rather than being collapsed into safety.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProjectilePlan {
    pub move_to: Option<(u16, u16)>,
    pub covered: bool,
    pub unknown: bool,
    pub partial: bool,
    pub guided: bool,
    pub timing_unknown: bool,
    pub timely: Option<bool>,
    pub deadline: Option<u32>,
    pub exposure_now: i32,
    pub exposure_after: i32,
}
fn cheb_u16(a: (u16, u16), b: (u16, u16)) -> u16 {
    a.0.abs_diff(b.0).max(a.1.abs_diff(b.1))
}
/// Review a ground actor at `origin` against the currently visible projectile
/// facts. `posts` are host-vetted immediately reachable cells (route tested by
/// the adapter); `speed` is the rule-derived leptons/frame, `None`/0 when the
/// rule or a movable actor is not proved. `extent` bounds the search grid.
/// Pure geometry: no host reads, no hidden state, no order submission.
pub fn projectile_plan(origin: (u16, u16), speed: Option<i32>,
    threats: &[ProjectileThreat], posts: &[(u16, u16)], extent: (u16, u16))
    -> ProjectilePlan
{
    let mut plan = ProjectilePlan::default();
    if origin.0 >= extent.0 || origin.1 >= extent.1 { plan.unknown = true; return plan; }
    let mut shells: Vec<Shell> = Vec::new();
    let mut nearest_known: Option<u32> = None;
    // Unknown landing/homing centers are not safe merely because the origin
    // is outside the watch radius; candidate posts are checked against them.
    let mut unknown_centers: Vec<(u16, u16)> = Vec::new();
    for t in threats {

        // A positive rule damage of zero is known harmless; missing damage
        // is Unknown and therefore treated as potentially harmful.
        if t.damage.is_some_and(|d| d <= 0) { continue; }
        let radius = t.spread.unwrap_or(0);
        let impact_cover = t.impact.is_some_and(|imp| cheb_u16(origin, imp) <= radius);
        let near = cheb_u16(origin, t.current) <= PROJECTILE_WATCH_CELLS
            || t.impact.is_some_and(|imp| cheb_u16(origin, imp) <= radius.max(1).saturating_add(4));
        if t.homing == Some(true) {
            // A step does not make a guided ground shot miss; keep it apart
            // from step-dodge evidence while still flagging a covering hit.
            if impact_cover || cheb_u16(origin, t.current) <= PROJECTILE_WATCH_CELLS {
                plan.guided = true;
                if impact_cover { plan.covered = true; }
            }
            continue;
        }
        if t.homing.is_none() {
            // Cannot prove frozen aim (Homing unreadable): never assume it
            // can be sidestepped, and never claim the local sky is clear.
            unknown_centers.push(t.current);
            if near { plan.unknown = true; }
            continue;
        }

        let Some(imp) = t.impact else {
            // Visible projectile aimed into fog (or unsupported ImpactCell):
            // the landing cell is Unknown. It may block speculative actions
            // near the actor, but no landing cell is invented.
            unknown_centers.push(t.current);
            if cheb_u16(origin, t.current) <= PROJECTILE_WATCH_CELLS { plan.unknown = true; }
            continue;

        };
        let cover = cheb_u16(origin, imp) <= radius;
        // P1: spread/damage must be fully known for any non-harmless visible
        // projectile before any move_to is considered; unknown blast facts
        // are never localized away from the origin's watch radius.
        if t.spread.is_none() || t.damage.is_none() { plan.partial = true; }

        if cover && t.frames.is_none() { plan.timing_unknown = true; }
        if cover {
            plan.covered = true;
            if let Some(frames) = t.frames {
                nearest_known = Some(nearest_known.map_or(frames, |old| old.min(frames)));
            }
        }
        // Every known-impact non-homing bullet participates in overlapping
        // exposure at the origin and at candidate posts. Unknown radius only
        // proves its exact impact cell; missing damage is not assumed benign.
        shells.push(Shell {
            impact: (i32::from(imp.0), i32::from(imp.1)),
            frames: t.frames.unwrap_or(0),
            damage: t.damage.unwrap_or(1),
            spread: i32::from(radius),
        });
    }
    let here = (i32::from(origin.0), i32::from(origin.1));
    plan.exposure_now = exposure_to_all(here, &shells);
    plan.deadline = nearest_known;
    // P1 safety: unknown blast radius/damage or unknown arrival time must
    // not produce a speculative move. Only fully known facts (non-partial and
    // known timing) may select an escape post; Unknown stays in place.
    if !plan.covered || plan.unknown || plan.partial || plan.timing_unknown || plan.guided {
        return plan;
    }
    let Some(target) = escape_cell_where(origin, &shells, extent, |cell| {
        cell != origin
            && posts.contains(&cell)
            && unknown_centers.iter().all(|&u| cheb_u16(cell, u) > PROJECTILE_WATCH_CELLS)
            && exposure_to_all((i32::from(cell.0), i32::from(cell.1)), &shells) == 0

    }) else { return plan; };
    let after = exposure_to_all((i32::from(target.0), i32::from(target.1)), &shells);
    if after != 0 { return plan; }
    // Timing is provable only with both a known arrival deadline and a
    // positive rule speed. A known late route is never ordered; unknown
    // arrival is Unknown and remains in place (never a speculative step).
    match (speed.filter(|&s| s > 0), nearest_known) {
        (None, _) => { plan.timing_unknown = true; return plan; }
        (Some(_), None) => { plan.timing_unknown = true; plan.timely = None; return plan; }
        (Some(lpf), Some(deadline)) => {
            let cells = u32::from(cheb_u16(origin, target));
            let timely = can_clear(cells, lpf, deadline, REACTION_FRAMES);
            plan.timely = Some(timely);
            if !timely { return plan; }
        }
    }
    plan.move_to = Some(target);
    plan.exposure_after = after;
    plan
}

/// Static/building risk from currently visible projectile facts. Buildings
/// cannot step-dodge: a known covering impact is a risk (partial when the
/// blast radius/damage is Unknown); a near projectile with Unknown impact is
/// Unknown and never a safe cell. Guided landing cells still cover a static
/// target because a building cannot leave them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StructurePlan {
    pub covered: bool,
    pub unknown: bool,
    pub partial: bool,
    pub known_hits: u16,
    pub unknown_near: u16,
}
pub fn structure_plan(at: (u16, u16), threats: &[ProjectileThreat]) -> StructurePlan {
    let mut plan = StructurePlan::default();
    for t in threats {
        if t.damage.is_some_and(|d| d <= 0) { continue; }
        let radius = t.spread.unwrap_or(0);
        let Some(imp) = t.impact else {
            if cheb_u16(at, t.current) <= PROJECTILE_WATCH_CELLS {
                plan.unknown = true;
                plan.unknown_near = plan.unknown_near.saturating_add(1);
            }
            continue;
        };
        let d = cheb_u16(at, imp);
        if d <= radius {
            plan.covered = true;
            plan.known_hits = plan.known_hits.saturating_add(1);
            if t.spread.is_none() || t.damage.is_none() { plan.partial = true; }
        } else if (t.spread.is_none() || t.damage.is_none()) && d <= radius.max(1).saturating_add(4) {
            plan.partial = true;
        }
    }
    plan
}
#[cfg(test)]
mod projectile_tests {
    use super::*;

    fn threat(id: i64, current: (u16, u16), impact: Option<(u16, u16)>) -> ProjectileThreat {
        ProjectileThreat { id, current, impact, homing: Some(false), spread: Some(0),
            frames: Some(20), damage: Some(100) }
    }
    #[test]
    fn static_structure_risk_counts_overlap_and_marks_missing_blast_or_damage_unknown() {
        let a = threat(1, (12, 10), Some((10, 10)));
        let mut b = threat(2, (11, 10), Some((10, 10)));
        b.spread = None; b.damage = None;
        let plan = structure_plan((10, 10), &[a, b]);
        assert!(plan.covered && plan.partial);
        assert_eq!(plan.known_hits, 2);
        assert!(!plan.unknown);
        // Known harmless shot never creates building risk.
        let mut zero = threat(3, (10, 10), Some((10, 10)));
        zero.damage = Some(0);
        assert_eq!(structure_plan((10, 10), &[zero]), StructurePlan::default());
    }
    #[test]
    fn static_structure_risk_keeps_fog_aim_unknown_and_known_spread_coverage() {
        let fog = ProjectileThreat { impact: None, ..threat(1, (10, 10), None) };
        let plan = structure_plan((10, 10), &[fog]);
        assert!(plan.unknown && !plan.covered && plan.unknown_near == 1);
        let far = ProjectileThreat { impact: None, ..threat(2, (30, 30), None) };
        assert!(!structure_plan((10, 10), &[far]).unknown);
        let mut wide = threat(3, (8, 8), Some((8, 11)));
        wide.spread = Some(2);
        let plan = structure_plan((10, 13), &[wide]);
        assert!(plan.covered && !plan.partial);
    }
    #[test]
    fn guided_shot_still_covers_a_static_building() {
        let mut t = threat(1, (10, 9), Some((10, 10)));
        t.homing = Some(true);
        let plan = structure_plan((10, 10), &[t]);
        assert!(plan.covered && plan.known_hits == 1);
    }
    #[test]
    fn known_shell_escapes_to_zero_exposure_when_the_route_is_timely() {
        let t = threat(1, (14, 10), Some((10, 10)));
        let posts = [(11, 10), (12, 10)];
        let plan = projectile_plan((10, 10), Some(25), &[t], &posts, (64, 64));
        assert!(plan.covered);
        assert_eq!(plan.timely, Some(true));
        assert_eq!(plan.exposure_now, 1);
        assert_eq!(plan.exposure_after, 0);
        assert!(matches!(plan.move_to, Some(c) if c == (11, 10) || c == (12, 10)));
    }
    #[test]
    fn known_deadline_that_cannot_be_met_produces_no_wasted_move() {
        let mut t = threat(1, (10, 10), Some((10, 10)));
        t.frames = Some(3);
        let plan = projectile_plan((10, 10), Some(4), &[t], &[(11, 10)], (64, 64));
        assert!(plan.covered);
        assert_eq!(plan.timely, Some(false));
        assert_eq!(plan.move_to, None);
        assert_eq!(plan.exposure_after, 0);
    }
    #[test]
    fn missing_impact_or_homing_stays_unknown_and_never_fabricates_a_step() {
        let fog = ProjectileThreat { impact: None, ..threat(1, (9, 10), None) };
        let plan = projectile_plan((10, 10), Some(25), &[fog], &[(11, 10)], (64, 64));
        assert!(plan.unknown && !plan.covered && plan.move_to.is_none());
        let unknown_homing = ProjectileThreat { homing: None, ..threat(2, (9, 10), Some((10, 10))) };
        let plan = projectile_plan((10, 10), Some(25), &[unknown_homing], &[(11, 10)], (64, 64));
        assert!(plan.unknown && !plan.covered && plan.move_to.is_none());
    }
    #[test]
    fn ground_guided_shot_is_not_treated_as_a_step_dodge() {
        let mut t = threat(1, (10, 9), Some((10, 10)));
        t.homing = Some(true);
        let plan = projectile_plan((10, 10), Some(25), &[t], &[(11, 10)], (64, 64));
        assert!(plan.guided && plan.covered);
        assert!(plan.move_to.is_none());
    }
    #[test]
    fn overlapping_shells_rank_the_post_with_less_total_exposure() {
        let a = ProjectileThreat { spread: Some(1), ..threat(1, (12, 10), Some((10, 10))) };
        let b = ProjectileThreat { spread: Some(0), ..threat(2, (12, 11), Some((11, 10))) };
        let posts = [(11, 10), (9, 10), (10, 9), (8, 10)];
        let plan = projectile_plan((10, 10), Some(100), &[a, b], &posts, (64, 64));
        assert!(plan.covered);
        assert_eq!(plan.timely, Some(true));
        assert_eq!(plan.exposure_after, 0);
        // (9,10)/(10,9) are still inside the spread-1 blast; only distance
        // two (8,10) clears every known overlap.
        assert_eq!(plan.move_to, Some((8, 10)));
    }
    #[test]
    fn unknown_spread_evades_direct_impact_but_marks_blast_extent_unknown() {
        let mut t = threat(1, (10, 10), Some((10, 10)));
        t.spread = None;
        let plan = projectile_plan((10, 10), Some(25), &[t], &[(11, 10)], (64, 64));
        assert!(plan.covered && plan.partial);
        assert_eq!(plan.move_to, None, "unknown blast extent must not move speculatively");
    }
    #[test]
    fn unknown_damage_is_not_treated_as_harmless_and_known_zero_is() {
        let mut unknown = threat(1, (10, 10), Some((10, 10)));
        unknown.damage = None;
        let plan = projectile_plan((10, 10), Some(25), &[unknown], &[(11, 10)], (64, 64));
        assert!(plan.covered && plan.partial && plan.move_to.is_none());
        let mut zero = threat(2, (10, 10), Some((10, 10)));
        zero.damage = Some(0);
        let plan = projectile_plan((10, 10), Some(25), &[zero], &[(11, 10)], (64, 64));
        assert!(!plan.covered && !plan.partial && plan.move_to.is_none());
    }
    #[test]
    fn missing_deadline_is_reported_unknown_and_has_no_timing_claim() {
        let mut t = threat(1, (10, 10), Some((10, 10)));
        t.frames = None;
        let plan = projectile_plan((10, 10), Some(25), &[t], &[(11, 10)], (64, 64));
        assert!(plan.covered && plan.timing_unknown);
        assert_eq!(plan.timely, None);
        assert_eq!(plan.move_to, None, "unknown arrival time must not move speculatively");
    }
    #[test]
    fn a_clear_cell_and_an_immobile_actor_ask_for_no_step() {
        let t = threat(1, (30, 30), Some((30, 30)));
        let plan = projectile_plan((10, 10), Some(25), &[t], &[(11, 10)], (64, 64));
        assert!(!plan.covered && plan.move_to.is_none());
        let near = threat(2, (11, 10), Some((10, 10)));
        let plan = projectile_plan((10, 10), Some(0), &[near], &[(11, 10)], (64, 64));
        assert!(plan.covered);
        assert!(plan.move_to.is_none() && plan.timing_unknown);
    }
    #[test]
    fn escape_post_near_an_unknown_impact_shot_is_never_selected(){
        // The covering known shell triggers evacuation; the far fog-aimed
        // bullet is outside the origin's watch radius but close to the only
        // candidate post. That post is Unknown, not safe.
        let cover = threat(1, (12, 10), Some((10, 10)));
        let fog = ProjectileThreat { impact: None, ..threat(2, (22, 10), None) };
        let plan = projectile_plan((10, 10), Some(100), &[cover, fog], &[(20, 10)], (64, 64));
        assert!(plan.covered);
        assert_eq!(plan.move_to, None);
    }
}
