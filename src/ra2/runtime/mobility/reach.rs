//! DR-12H-04 legal Guest-equivalent ground reachability/path helper.
//!
//! A cell is Passable/Blocked only when it was positively derived from the
//! current legal world projection (public playfield bounds and own-house
//! Revealed plus in-sight terrain/obstruction facts). Every unprojected,
//! hidden, out-of-sight or unsupported cell stays Unknown. The search never
//! uses a hidden-object query and never treats missing knowledge as blocked:
//! a failed search returns Unreachable only when the entire reachable
//! component is closed by known Blocked cells/bounds, otherwise Unknown.
use crate::core::Fact;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

pub type ReachCell = (u16, u16);
pub const MAX_KNOWN_MAP_CELLS: usize = 256 * 256;
pub const MAX_REACH_EXPANSIONS: usize = 4_096;
const NEIGHBORS: [(i32, i32, i32); 8] = [
    (-1, 0, 10), (1, 0, 10), (0, -1, 10), (0, 1, 10),
    (-1, -1, 14), (1, -1, 14), (-1, 1, 14), (1, 1, 14),
];

/// Knowledge state of one cell in the legal ground projection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KnownCell {
    /// Not legally established yet (hidden, out of sight, missing grid/budget).
    Unknown,
    /// Positively known walkable ground for this actor.
    Passable,
    /// Positively known blocked terrain/obstacle/playfield exclusion.
    Blocked,
}
impl KnownCell {
    pub fn known_passable(self) -> Option<bool> {
        match self { Self::Passable => Some(true), Self::Blocked => Some(false), Self::Unknown => None }
    }
}

/// Sparse known-ground map over the declared public extent. Any in-bounds
/// cell absent from `cells` is Unknown; out-of-bounds is known outside the
/// declared map/playfield boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownGroundMap {
    pub extent: (u16, u16),
    pub cells: BTreeMap<ReachCell, KnownCell>,
}
impl KnownGroundMap {
    pub fn new(extent: (u16, u16)) -> Self {
        Self { extent, cells: BTreeMap::new() }
    }
    pub fn in_bounds(&self, cell: ReachCell) -> bool {
        usize::from(cell.0) < usize::from(self.extent.0)
            && usize::from(cell.1) < usize::from(self.extent.1)
    }
    pub fn mark(&mut self, cell: ReachCell, state: KnownCell) {
        if self.in_bounds(cell) { self.cells.insert(cell, state); }
    }
    pub fn mark_known(&mut self, cell: ReachCell, passable: bool) {
        self.mark(cell, if passable { KnownCell::Passable } else { KnownCell::Blocked });
    }
    pub fn cell(&self, cell: ReachCell) -> Option<KnownCell> {
        if !self.in_bounds(cell) { return None; }
        Some(self.cells.get(&cell).copied().unwrap_or(KnownCell::Unknown))
    }
}

/// Why a legal reachability answer is explicitly Unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReachUnknown {
    InvalidExtent,
    StartUnknown,
    EndUnknown,
    /// No known path exists yet, but a reachable known cell touches an
    /// unknown in-bounds cell (or an unknown diagonal corner), so a hidden
    /// route through unknown ground cannot be ruled out.
    UnknownFrontier,
    SearchLimit,
    /// No legal ground grid/world projection or unsupported movement kind.
    UnsupportedWorld,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReachResult {
    Reachable { path: Vec<ReachCell> },
    /// Proven no path using only known cells: the whole reachable component
    /// is closed by known Blocked cells or the declared map boundary.
    Unreachable,
    Unknown(ReachUnknown),
}
impl ReachResult {
    pub fn known(&self) -> Option<bool> {
        match self { Self::Reachable { .. } => Some(true), Self::Unreachable => Some(false), Self::Unknown(_) => None }
    }
    pub fn path(&self) -> Option<&[ReachCell]> {
        match self { Self::Reachable { path } => Some(path), _ => None }
    }
    pub fn fact(&self) -> Fact<bool> {
        match self {
            Self::Reachable { .. } => Fact::Known(true),
            Self::Unreachable => Fact::Known(false),
            Self::Unknown(_) => Fact::Unknown,
        }
    }
}

fn diagonal_cost(a: ReachCell, b: ReachCell) -> i32 {
    let dx = i32::from(a.0.abs_diff(b.0));
    let dy = i32::from(a.1.abs_diff(b.1));
    dx.max(dy).saturating_mul(10).saturating_add(dx.min(dy).saturating_mul(4))
}

/// Bounded A* over positively-known Passable cells only. It never expands
/// through Unknown cells; unknown neighbours are tracked as a frontier so a
/// missing path is reported as Unknown rather than fabricated Unreachable.
pub fn reach_known_ground(map: &KnownGroundMap, from: ReachCell, to: ReachCell) -> ReachResult {
    let width = usize::from(map.extent.0);
    let height = usize::from(map.extent.1);
    let Some(area) = width.checked_mul(height) else { return ReachResult::Unknown(ReachUnknown::InvalidExtent); };
    if width == 0 || height == 0 || area > MAX_KNOWN_MAP_CELLS {
        return ReachResult::Unknown(ReachUnknown::InvalidExtent);
    }
    if !map.in_bounds(from) || !map.in_bounds(to) { return ReachResult::Unreachable; }
    match map.cell(from) {
        Some(KnownCell::Passable) => {},
        Some(KnownCell::Blocked) => return ReachResult::Unreachable,
        _ => return ReachResult::Unknown(ReachUnknown::StartUnknown),
    }
    match map.cell(to) {
        Some(KnownCell::Passable) => {},
        Some(KnownCell::Blocked) => return ReachResult::Unreachable,
        _ => return ReachResult::Unknown(ReachUnknown::EndUnknown),
    }
    if from == to { return ReachResult::Reachable { path: vec![from] }; }
    let index = |cell: ReachCell| usize::from(cell.1) * width + usize::from(cell.0);
    let start = index(from);
    let goal = index(to);
    let mut score = vec![i32::MAX; area];
    let mut parent = vec![usize::MAX; area];
    let mut queue = BinaryHeap::new();
    score[start] = 0;
    queue.push((Reverse(diagonal_cost(from, to)), Reverse(0i32), Reverse(start)));
    let mut expanded = 0usize;
    let mut unknown_frontier = false;
    while let Some((_, Reverse(cost), Reverse(current))) = queue.pop() {
        if cost != score[current] { continue; }
        if current == goal {
            let mut cells = Vec::new();
            let mut at = current;
            loop {
                cells.push(((at % width) as u16, (at / width) as u16));
                if at == start { break; }
                at = parent[at];
                if at == usize::MAX { return ReachResult::Unknown(ReachUnknown::UnknownFrontier); }
            }
            cells.reverse();
            return ReachResult::Reachable { path: cells };
        }
        expanded += 1;
        if expanded >= MAX_REACH_EXPANSIONS {
            return ReachResult::Unknown(ReachUnknown::SearchLimit);
        }
        let x = (current % width) as i32;
        let y = (current / width) as i32;
        for (dx, dy, move_cost) in NEIGHBORS {
            let nx = x + dx;
            let ny = y + dy;
            if nx < 0 || ny < 0 || nx >= width as i32 || ny >= height as i32 { continue; }
            let next = (nx as u16, ny as u16);
            match map.cell(next) {
                Some(KnownCell::Passable) => {},
                Some(KnownCell::Blocked) => continue,
                _ => { unknown_frontier = true; continue; }
            }
            if dx != 0 && dy != 0 {
                let side1 = ((x + dx) as u16, y as u16);
                let side2 = (x as u16, (y + dy) as u16);
                let mut corner_blocked = false;
                for side in [side1, side2] {
                    match map.cell(side) {
                        Some(KnownCell::Passable) => {},
                        Some(KnownCell::Blocked) => { corner_blocked = true; break; }
                        _ => { unknown_frontier = true; corner_blocked = true; break; }
                    }
                }
                if corner_blocked { continue; }
            }
            let n = index(next);
            let candidate = cost.saturating_add(move_cost);
            if candidate >= score[n] { continue; }
            score[n] = candidate;
            parent[n] = current;
            queue.push((Reverse(candidate.saturating_add(diagonal_cost(next, to))),
                Reverse(candidate), Reverse(n)));
        }
    }
    if unknown_frontier { ReachResult::Unknown(ReachUnknown::UnknownFrontier) } else { ReachResult::Unreachable }
}

/// Short native-followable waypoint from a positively reachable path only.
pub fn next_post(result: &ReachResult) -> Option<ReachCell> {
    result.path().and_then(crate::ra2::l0::navigation::next_post)
}

/// Fuse Host static-ZoneGrid `CanReachBy` with the legal Guest derivation.
/// Host 1=Reachable, 0=Unreachable; None (Unsupported/Err/unscanned/fog) is
/// Unknown and falls back to `guest`. Host-only Reachable has an empty local
/// path (no fabricated route): consumers must use it as a connectivity fact
/// and obtain a route from the Guest path when present. When Host is Unknown
/// and Guest is Unknown (including an unknown frontier/bounded window), the
/// fused answer stays Unknown; never Unreachable.
pub fn fuse_host_reach(host: Option<bool>, guest: ReachResult) -> ReachResult {
    match host {
        Some(true) => match guest {
            ReachResult::Reachable { path } => ReachResult::Reachable { path },
            _ => ReachResult::Reachable { path: Vec::new() },
        },
        Some(false) => ReachResult::Unreachable,
        None => guest,
    }
}

#[cfg(test)]
mod legal_reach_tests {
    use super::*;

    fn all_known(extent: (u16, u16), blocked: &[ReachCell]) -> KnownGroundMap {
        let mut map = KnownGroundMap::new(extent);
        for y in 0..extent.1 { for x in 0..extent.0 {
            map.mark_known((x, y), !blocked.contains(&(x, y)));
        }}
        map
    }

    #[test]
    fn open_known_ground_returns_a_deterministic_known_path() {
        let map = all_known((6, 5), &[]);
        let answer = reach_known_ground(&map, (0, 0), (3, 2));
        let path = answer.path().expect("known open path");
        assert_eq!(path.first(), Some(&(0, 0)));
        assert_eq!(path.last(), Some(&(3, 2)));
        assert!(path.windows(2).all(|p| p[0].0.abs_diff(p[1].0).max(p[0].1.abs_diff(p[1].1)) == 1));
        assert_eq!(answer.known(), Some(true));
        assert_eq!(answer.fact(), Fact::Known(true));
    }

    #[test]
    fn fully_known_blocked_wall_is_proven_unreachable() {
        let wall: Vec<_> = (0..5).map(|y| (2, y)).collect();
        let map = all_known((5, 5), &wall);
        assert_eq!(reach_known_ground(&map, (0, 0), (4, 0)), ReachResult::Unreachable);
        assert_eq!(reach_known_ground(&all_known((5, 5), &[]), (0, 0), (2, 0)).known(), Some(true));
        let blocked_end = all_known((4, 4), &[(3, 0)]);
        assert_eq!(reach_known_ground(&blocked_end, (0, 0), (3, 0)), ReachResult::Unreachable);
    }

    #[test]
    fn unknown_frontier_is_never_reported_as_unreachable() {
        let mut map = all_known((4, 4), &[(1, 0),(1, 1),(1, 2),(1, 3)]);
        // Remove one mapped cell from knowledge: it stays Unknown, adjacent
        // to the known reachable component, so the wall is not proven closed.
        map.cells.remove(&(1, 1));
        assert_eq!(reach_known_ground(&map, (0, 0), (3, 0)),
            ReachResult::Unknown(ReachUnknown::UnknownFrontier));
        // Unknown endpoints are explicit Unknown, not false.
        let open = all_known((3, 3), &[]);
        let mut missing = open.clone(); missing.cells.remove(&(0, 0));
        assert_eq!(reach_known_ground(&missing, (0, 0), (2, 2)),
            ReachResult::Unknown(ReachUnknown::StartUnknown));
        let mut missing_end = open.clone(); missing_end.cells.remove(&(2, 2));
        assert_eq!(reach_known_ground(&missing_end, (0, 0), (2, 2)),
            ReachResult::Unknown(ReachUnknown::EndUnknown));
    }

    #[test]
    fn diagonal_corner_requires_both_known_passable_sides() {
        let map = all_known((2, 2), &[(1, 0), (0, 1)]);
        assert_eq!(reach_known_ground(&map, (0, 0), (1, 1)), ReachResult::Unreachable);
        let mut partial = all_known((2, 2), &[(1, 0), (0, 1)]);
        partial.cells.remove(&(1, 0));
        assert_eq!(reach_known_ground(&partial, (0, 0), (1, 1)),
            ReachResult::Unknown(ReachUnknown::UnknownFrontier));
    }

    #[test]
    fn invalid_or_huge_extent_and_out_of_bounds_are_explicit() {
        assert_eq!(reach_known_ground(&KnownGroundMap::new((0, 5)), (0, 0), (0, 0)),
            ReachResult::Unknown(ReachUnknown::InvalidExtent));
        let huge = KnownGroundMap::new((600, 600));
        assert_eq!(reach_known_ground(&huge, (0, 0), (1, 1)),
            ReachResult::Unknown(ReachUnknown::InvalidExtent));
        let map = all_known((3, 3), &[]);
        assert_eq!(reach_known_ground(&map, (0, 0), (3, 0)), ReachResult::Unreachable);
    }

    #[test]
    fn bounded_search_limit_is_unknown_not_unreachable() {
        let mut map = all_known((70, 70), &[]);
        // Close a large known region off from the passable goal at (69,0);
        // exhausting the bounded expansion budget must report SearchLimit.
        for y in 0..70 { map.mark_known((68, y), false); }
        map.mark_known((69, 0), true);
        assert_eq!(reach_known_ground(&map, (0, 0), (69, 0)),
            ReachResult::Unknown(ReachUnknown::SearchLimit));
    }
    #[test]
    fn host_zone_fusion_true_false_and_unsupported_fallback() {
        use crate::ra2::runtime::mobility::reach::fuse_host_reach;
        // Host 1 -> Reachable even when the local Guest projection is unknown;
        // no path is fabricated for a Host-only static answer.
        assert_eq!(fuse_host_reach(Some(true), ReachResult::Unknown(ReachUnknown::UnknownFrontier)),
            ReachResult::Reachable { path: Vec::new() });
        assert_eq!(next_post(&ReachResult::Reachable { path: Vec::new() }), None);
        let path = vec![(0,0),(1,0),(2,0)];
        assert_eq!(fuse_host_reach(Some(true), ReachResult::Reachable { path: path.clone() }),
            ReachResult::Reachable { path: path.clone() });
        // Host 0 -> Unreachable static ZoneGrid answer, independent of guest.
        assert_eq!(fuse_host_reach(Some(false), ReachResult::Unknown(ReachUnknown::StartUnknown)),
            ReachResult::Unreachable);
        // Old Host Unsupported/Err/unscanned/fog -> None -> legal Guest fallback.
        assert_eq!(fuse_host_reach(None, ReachResult::Reachable { path: path.clone() }),
            ReachResult::Reachable { path });
        assert_eq!(fuse_host_reach(None, ReachResult::Unreachable), ReachResult::Unreachable);
        // Both unknown (or bounded scan uncovered / water/unsupported zone) stays Unknown.
        assert_eq!(fuse_host_reach(None, ReachResult::Unknown(ReachUnknown::UnknownFrontier)),
            ReachResult::Unknown(ReachUnknown::UnknownFrontier));
        assert_eq!(fuse_host_reach(None, ReachResult::Unknown(ReachUnknown::UnsupportedWorld)),
            ReachResult::Unknown(ReachUnknown::UnsupportedWorld));
        assert_eq!(fuse_host_reach(None, ReachResult::Unknown(ReachUnknown::EndUnknown)).known(), None);
    }
}
