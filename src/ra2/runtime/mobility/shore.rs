//! DR-12H-07 legal water/shore post projection shared by Host and planners.
//!
//! Host fills this record only from its own active afloat actor viewpoint,
//! public static Water Zone facts and currently known visible water cells.
//! Unknown/Unsupported/unscanned cells leave `front_connected=None` and
//! never become a negative connectivity or a safe post. Visible enemy
//! safety is a separate positive witness (`safe_posts` + `hazards_checked`).
use crate::core::ActorId;
use crate::ra2::runtime::front::rotation::Post;
use std::collections::BTreeSet;

/// Native long-shore water-post radii (`assist/naval.rs`/`advanced.rs`):
/// diagonal offsets use `d = r*2/3` for r>12. At most 10*8 - 1 = 79 cells.
pub const SHORE_POST_RADII: [i32; 10] = [1, 2, 4, 6, 8, 10, 12, 16, 20, 24];

pub fn shore_post_candidates(front: (u16, u16)) -> Vec<(u16, u16)> {
    let mut seen = BTreeSet::new();
    for r in SHORE_POST_RADII {
        let d = if r > 12 { r * 2 / 3 } else { r };
        for (dx, dy) in [(r, 0), (-r, 0), (0, r), (0, -r), (d, d), (-d, d), (d, -d), (-d, -d)] {
            let (Ok(x), Ok(y)) = (u16::try_from(i32::from(front.0) + dx),
                u16::try_from(i32::from(front.1) + dy)) else { continue; };
            if (x, y) != front { seen.insert((x, y)); }
        }
    }
    seen.into_iter().collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShorePostProjection {
    pub actor: ActorId,
    pub front: Post,
    /// Public static Water zone id of the viewpoint actor's current cell.
    pub water_zone: Option<i64>,
    /// `Some(true)` only when Host ShoreReachBy or a positive known-water
    /// same-zone post proves connectivity; `None` means Unknown (never fake
    /// Some(false) from Unsupported/unscanned/fog).
    pub front_connected: Option<bool>,
    /// Known currently visible open-water post cells in the actor's static
    /// Water zone (bounded native offsets around `front`).
    pub posts: Vec<Post>,
    /// `posts` outside every current visible threat envelope. Empty when
    /// hazards are unknown or every known post is unsafe.
    pub safe_posts: Vec<Post>,
    pub hazards_checked: bool,
    /// False when budget/page/unknown water cells prevented a complete local
    /// candidate survey; false is Unknown, not disconnected/unsafe-safe.
    pub complete: bool,
}
impl ShorePostProjection {
    /// Positive safe-shore witness: connected front + hazard review + at
    /// least one known safe post. Unknown/Unsupported/unscanned never match.
    pub fn safe_positive(&self) -> bool {
        self.front_connected == Some(true) && self.hazards_checked && !self.safe_posts.is_empty()
    }
    /// Production positive witness: requires a complete local survey too.
    /// Incomplete/budget/old-Host/unsupported/unknown surveys are never
    /// promoted to a safe shore post or a fake disconnected answer.
    pub fn legal_positive(&self) -> bool { self.complete && self.safe_positive() }
    pub fn safe_post(&self) -> Option<Post> {
        if !self.legal_positive() { return None; }
        self.safe_posts.first().copied()
    }
    /// Nearest positively-safe shore post within `max_cells` (Chebyshev) of
    /// `from`; used by landing/ferry/ReturnMove planners. Unknown/unsafe or
    /// an unchecked hazard review returns None, never a speculative post.
    pub fn safe_post_within(&self, from: Post, max_cells: u16) -> Option<Post> {
        if !self.legal_positive() { return None; }
        self.safe_posts.iter().copied()
            .filter(|p| p.xy.0.abs_diff(from.xy.0).max(p.xy.1.abs_diff(from.xy.1)) <= max_cells
                && p.cell != from.cell)
            .min_by_key(|p| (p.xy.0.abs_diff(from.xy.0).max(p.xy.1.abs_diff(from.xy.1)), p.cell.0))
    }
}
/// Host/planner gate for a shore projection: Unknown/Old Host/unsupported/
/// incomplete survey preserves legacy behavior; a complete hazard-checked
/// survey with no positive safe post is a known refusal (Unsafe); only a
/// complete positive safe-post survey is Safe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShoreApproach { Safe(Post), Unsafe, Unknown }
pub fn shore_approach(p: &ShorePostProjection) -> ShoreApproach {
    if !p.complete || !p.hazards_checked { return ShoreApproach::Unknown; }
    match p.front_connected {
        Some(true) if !p.safe_posts.is_empty() => p.safe_post().map_or(ShoreApproach::Unknown, ShoreApproach::Safe),
        // Explicit Host false or a complete known survey with no positive safe
        // post is a refusal. None (old Host/Unsupported/unscanned/Unknown) stays
        // Unknown so legacy risk_clear fallback remains available.
        Some(true) | Some(false) => ShoreApproach::Unsafe,
        None => ShoreApproach::Unknown,
    }
}
/// Shortest safe shore post strictly closer to `anchor` within one legal
/// ferry/landing step (Chebyshev 1..=max_cells). Unknown/unsafe projections
/// return None; no speculative or farther post is fabricated.
pub fn safe_approach_post(p: &ShorePostProjection, from: Post, anchor: Post, max_cells: u16) -> Option<Post> {
    let ShoreApproach::Safe(_) = shore_approach(p) else { return None; };
    let here = from.xy.0.abs_diff(anchor.xy.0).max(from.xy.1.abs_diff(anchor.xy.1));
    p.safe_posts.iter().copied().filter(|candidate| {
        let step = candidate.xy.0.abs_diff(from.xy.0).max(candidate.xy.1.abs_diff(from.xy.1));
        let target = candidate.xy.0.abs_diff(anchor.xy.0).max(candidate.xy.1.abs_diff(anchor.xy.1));
        (1..=max_cells).contains(&step) && target < here && candidate.cell != from.cell
    }).min_by_key(|candidate| {
        (candidate.xy.0.abs_diff(from.xy.0).max(candidate.xy.1.abs_diff(from.xy.1)), candidate.cell.0)
    })
}
/// Once-only landing/ferry landing ledger: bounded attempts, explicit failure
/// retry cooldown, one successful landing, and one cargo consumption. Late
/// or duplicate success/failure callbacks can never consume twice or reopen a
/// completed landing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OnceLanding {
    pub attempts: u8,
    pub max_attempts: u8,
    pub retry_frames: u64,
    pub last_failure: Option<u64>,
    pub landed: bool,
    pub consumed: bool,
    pub in_flight: bool,
}
impl OnceLanding {
    pub fn new(max_attempts: u8, retry_frames: u64) -> Self {
        Self { attempts: 0, max_attempts: max_attempts.max(1), retry_frames,
            last_failure: None, landed: false, consumed: false, in_flight: false }
    }
    pub fn retry_due(&self, now: u64) -> bool {
        !self.landed && !self.consumed && !self.in_flight && self.attempts < self.max_attempts
            && self.last_failure.is_none_or(|at| now >= at.saturating_add(self.retry_frames))
    }
    pub fn begin(&mut self, now: u64) -> bool {
        if !self.retry_due(now) { return false; }
        self.attempts = self.attempts.saturating_add(1);
        self.in_flight = true;
        true
    }
    pub fn failed(&mut self, now: u64) {
        if !self.landed && !self.consumed {
            self.last_failure = Some(now);
            self.in_flight = false;
        }
    }
    pub fn succeeded(&mut self) -> bool {
        if self.landed || self.consumed || !self.in_flight { return false; }
        self.landed = true;
        self.in_flight = false;
        true
    }
    pub fn consume(&mut self) -> bool {
        if !self.landed || self.consumed { return false; }
        self.consumed = true;
        true
    }
}

#[cfg(test)]
mod shore_post_tests {
    use super::*;
    fn actor(n: i64) -> ActorId { ActorId { session: 1, native: n, incarnation: 1 } }
    fn post(x: u16, y: u16) -> Post { Post { cell: crate::ra2::CellKey(1 + i64::from(x) + 512 * i64::from(y)), xy: (x, y) } }
    #[test]
    fn native_long_shore_offsets_are_bounded_and_include_long_ring() {
        let candidates = shore_post_candidates((100, 100));
        assert!(candidates.len() <= 79);
        assert!(candidates.len() >= 75);
        assert!(candidates.contains(&(101, 100)));
        assert!(candidates.contains(&(104, 100)));
        assert!(candidates.contains(&(120, 100)));
        assert!(candidates.contains(&(124, 100)));
        assert!(candidates.contains(&(116, 100)));
        assert!(!candidates.contains(&(100, 100)));
        // Near map border only in-range cells are produced; no hidden wrap.
        let edge = shore_post_candidates((0, 0));
        assert!(edge.iter().all(|&(x, y)| x < 25 && y < 25));
        assert!(edge.contains(&(1, 0)));
    }
    #[test]
    fn unknown_unsupported_or_unchecked_hazards_are_never_safe_shore() {
        let base = ShorePostProjection {
            actor: actor(7), front: post(20, 20), water_zone: Some(4),
            front_connected: None, posts: vec![post(21, 20)], safe_posts: vec![post(21, 20)],
            hazards_checked: true, complete: false,
        };
        // Unsupported/old-host/unscanned/fog: no positive connection -> not safe.
        assert!(!base.safe_positive());
        let connected = ShorePostProjection { front_connected: Some(true), complete: true, ..base.clone() };
        assert!(connected.safe_positive());
        let hazards_unknown = ShorePostProjection { hazards_checked: false, ..connected.clone() };
        assert!(!hazards_unknown.safe_positive());
        let unsafe_posts = ShorePostProjection { safe_posts: vec![], ..connected.clone() };
        assert!(!unsafe_posts.safe_positive());
        assert_eq!(unsafe_posts.safe_post(), None);
        let no_posts = ShorePostProjection { posts: vec![], safe_posts: vec![], ..connected };
        assert!(!no_posts.safe_positive());
    }
    #[test]
    fn safe_landing_ferry_post_requires_positive_safe_projection_and_range() {
        let front = post(20, 20);
        let base = ShorePostProjection {
            actor: actor(7), front, water_zone: Some(4),
            front_connected: Some(true), posts: vec![post(21, 20), post(23, 20)],
            safe_posts: vec![post(21, 20), post(23, 20)], hazards_checked: true, complete: true,
        };
        assert_eq!(base.safe_post_within(front, 2), Some(post(21, 20)));
        assert_eq!(base.safe_post_within(post(22, 20), 1), Some(post(21, 20)));
        assert_eq!(base.safe_post_within(front, 0), None);
        // Unknown connectivity or unchecked hazards never yields a landing post.
        let unknown = ShorePostProjection { front_connected: None, ..base.clone() };
        assert_eq!(unknown.safe_post_within(front, 24), None);
        let unchecked = ShorePostProjection { hazards_checked: false, ..base.clone() };
        assert_eq!(unchecked.safe_post_within(front, 24), None);
        let unsafe_only = ShorePostProjection { safe_posts: vec![], ..base };
        assert_eq!(unsafe_only.safe_post_within(front, 24), None);
    }
    #[test]
    fn incomplete_budget_old_host_and_unknown_never_become_legal_safe_or_disconnected(){
        let front=post(20,20);
        let base=ShorePostProjection{actor:actor(7),front,water_zone:Some(4),
            front_connected:Some(true),posts:vec![post(21,20),post(22,20)],
            safe_posts:vec![post(21,20)],hazards_checked:true,complete:true};
        assert!(base.legal_positive());
        assert_eq!(shore_approach(&base),ShoreApproach::Safe(post(21,20)));
        // Budget/page incomplete survey: Unknown, keeps legacy behavior;
        // never reported as Safe or as a proven no-safe-post/disconnected negative.
        let budget=ShorePostProjection{complete:false,..base.clone()};
        assert!(!budget.legal_positive());
        assert_eq!(shore_approach(&budget),ShoreApproach::Unknown);
        assert_eq!(budget.safe_post_within(front,24),None);
        // Old Host/unsupported/Unknown: front connectivity stays None (never Some(false));
        // complete+None is Unknown (not a proven Unsafe refusal), so legacy fallback stays.
        let old_host=ShorePostProjection{front_connected:None,..base.clone()};
        assert_eq!(old_host.front_connected,None);
        assert!(!old_host.legal_positive());
        assert_eq!(old_host.safe_post(),None);
        assert_eq!(shore_approach(&old_host),ShoreApproach::Unknown);
        // Only explicit Host Some(false) (or complete Some(true) with no safe post)
        // is Unsafe; budget/incomplete remains Unknown even with safe_posts present.
        assert_eq!(shore_approach(&ShorePostProjection{front_connected:Some(false),..base.clone()}),ShoreApproach::Unsafe);
        assert_eq!(budget.safe_post(),None);
        // Unchecked hazards (visible threats not projected): Unknown, not unsafe/safe.
        let no_hazards=ShorePostProjection{hazards_checked:false,safe_posts:vec![],..base.clone()};
        assert_eq!(shore_approach(&no_hazards),ShoreApproach::Unknown);
        assert_eq!(no_hazards.safe_post_within(front,24),None);
        // Known visible threats cover every post: Unsafe (complete survey).
        let unsafe_posts=ShorePostProjection{safe_posts:vec![],..base};
        assert_eq!(shore_approach(&unsafe_posts),ShoreApproach::Unsafe);
        assert!(!unsafe_posts.legal_positive());
    }
    #[test]
    fn safe_approach_post_requires_complete_safe_post_within_one_legal_step(){
        let front=post(20,20);
        let from=post(12,20);
        let base=ShorePostProjection{actor:actor(7),front,water_zone:Some(4),
            front_connected:Some(true),posts:vec![post(16,20),post(21,20)],
            safe_posts:vec![post(16,20),post(21,20)],hazards_checked:true,complete:true};
        assert_eq!(safe_approach_post(&base,from,front,4),Some(post(16,20)));
        assert_eq!(safe_approach_post(&base,front,front,4),None);
        assert_eq!(safe_approach_post(&base,post(13,20),front,2),None,"post must be within one legal step and closer");
        let unknown=ShorePostProjection{complete:false,..base.clone()};
        assert_eq!(safe_approach_post(&unknown,post(19,20),front,4),None);
        let unsafe_posts=ShorePostProjection{safe_posts:vec![],..base};
        assert_eq!(safe_approach_post(&unsafe_posts,post(19,20),front,4),None);
    }
    #[test]
    fn once_landing_retries_failed_attempts_and_consumes_cargo_at_most_once(){
        let mut landing=OnceLanding::new(3,180);
        assert!(landing.begin(10));
        landing.failed(10);
        assert!(!landing.begin(11),"failure retry cooldown holds");
        assert!(landing.begin(190),"retry allowed after 180 frames");
        landing.failed(190);
        assert!(landing.begin(370));
        landing.failed(370);
        assert!(!landing.retry_due(1000),"bounded attempts exhausted");
        assert!(!landing.begin(1000));
        assert!(!landing.succeeded(),"failed attempts never count as a landing");
        // A fresh successful landing can only be recorded and consumed once.
        let mut landed=OnceLanding::new(3,180);
        assert!(landed.begin(10));
        assert!(landed.succeeded());
        assert!(!landed.succeeded(),"duplicate landing callback rejected");
        assert!(landed.consume());
        assert!(!landed.consume(),"duplicate cargo consumption rejected");
        landed.failed(20);
        assert!(!landed.retry_due(1000),"completed landing never reopens");
        assert!(!landed.begin(1000));
        assert!(!landed.succeeded());
    }
}
