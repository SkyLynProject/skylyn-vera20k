//! F4 HOOK-4: explicit intelligence-field -> strategic-board mapping and
//! recon candidate ranking. This is a pure reading of a legal `Snapshot`
//! (Field/RegionGraph); it owns no world access and never promotes an
//! unknown/partial graph or an unexplored cell to safety or reachability.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use crate::ra2::l0::intelligence_policy::{
    self as intel, CHANNELS, Field, Snapshot, TileKnowledge as FieldKnowledge,
};
use crate::ra2::l0::recon_policy::{self, Purpose};
use crate::ra2::l0::strategic_board_policy::{
    self as board, BoardReview, RegionChannels, RegionPolicy, RegionSummary, RegionTile,
    ShoreCandidate, StrategicBoard, TileKnowledge as BoardKnowledge, WaitFacts,
};

pub type Cell = board::Cell;

/// Explicit 1:1 knowledge mapping; Unknown is never collapsed or dropped.
pub const fn map_tile_knowledge(knowledge: FieldKnowledge) -> BoardKnowledge {
    match knowledge {
        FieldKnowledge::Unknown => BoardKnowledge::Unknown,
        FieldKnowledge::Explored => BoardKnowledge::Explored,
        FieldKnowledge::Visible => BoardKnowledge::Visible,
    }
}

/// Map every intelligence channel 1:1 into the strategic-board channel record
/// (including SURFACE, preserved though the native policy ignores it).
pub fn map_channels(channels: &[u32; CHANNELS]) -> RegionChannels {
    RegionChannels {
        own_asset: channels[intel::OWN_ASSET],
        control: channels[intel::CONTROL],
        unresolved: channels[intel::UNRESOLVED],
        ground: channels[intel::GROUND],
        air: channels[intel::AIR],
        surface: channels[intel::SURFACE],
        hostile_asset: channels[intel::HOSTILE_ASSET],
        friendly: channels[intel::FRIENDLY],
    }
}

/// Map every coarse field tile (including Unknown centers) to `RegionTile`.
/// `ore` is caller-supplied board evidence; a missing entry is zero, never a
/// fabricated ore observation. Tiles are emitted in the field's row-major
/// order so the mapping is deterministic and 1:1 (no tile is filtered out).
pub fn map_field_tiles(field: &Field, ore: &BTreeMap<Cell, u32>) -> Vec<RegionTile> {
    let layout = field.layout;
    let mut tiles = Vec::with_capacity(layout.tile_count());
    for y in 0..layout.height {
        for x in 0..layout.width {
            let cell = layout.center(x, y);
            let knowledge = field
                .knowledge_at(cell)
                .map_or(BoardKnowledge::Unknown, map_tile_knowledge);
            let channels = field.at(cell).map_or_else(RegionChannels::default, map_channels);
            tiles.push(RegionTile {
                cell,
                channels,
                knowledge,
                ore: ore.get(&cell).copied().unwrap_or(0),
            });
        }
    }
    tiles
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardStatus {
    /// Both reachability domains were witnessed and no uncertainty flag was
    /// present in the Snapshot. Only in this state can a Bypass label survive.
    Complete,
    /// Some graph domain/coverage fact is partial (e.g. ground unknown while
    /// water is witnessed, probe budget exhausted, truncated field/weapons,
    /// or unknown source state); no Bypass/safe label is emitted.
    Partial,
    /// No reachability domain is witnessed (`RegionGraph::is_unknown`); the
    /// board is advisory only and no Bypass/safe label is emitted.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoardCoverage {
    pub status: BoardStatus,
    pub partial: bool,
    pub graph_unknown: bool,
    pub ground_witnessed: bool,
    pub ground_unknown: bool,
    pub water_witnessed: bool,
    pub water_unknown: bool,
    pub budget_exhausted: bool,
    pub truncated: bool,
    pub unknown_weapon_slots: usize,
    pub unknown_sources: usize,
    pub unknown_tiles: usize,
    pub explored_tiles: usize,
    pub visible_tiles: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntelBoardView {
    pub tick: u64,
    /// Explicit 1:1 Field tile mapping (knowledge/channels preserved).
    pub tiles: Vec<RegionTile>,
    /// Conservative strategic classification: raw `classify_regions`, except
    /// when coverage is partial/unknown, where Bypass is downgraded to Scout.
    pub summary: RegionSummary,
    pub coverage: BoardCoverage,
}

impl IntelBoardView {
    /// No snapshot means no board view (caller must treat as Unknown, not as
    /// an empty safe board).
    pub fn from_snapshot(snapshot: &Snapshot) -> Self {
        let ore = BTreeMap::new();
        Self::from_snapshot_with_ore(snapshot, &ore)
    }

    pub fn from_snapshot_with_ore(snapshot: &Snapshot, ore: &BTreeMap<Cell, u32>) -> Self {
        let tiles = map_field_tiles(&snapshot.field, ore);
        let raw = board::classify_regions(&tiles);
        let graph = &snapshot.graph;
        let unknown_tiles = tiles
            .iter()
            .filter(|tile| tile.knowledge == BoardKnowledge::Unknown)
            .count();
        let explored_tiles = tiles
            .iter()
            .filter(|tile| tile.knowledge == BoardKnowledge::Explored)
            .count();
        let visible_tiles = tiles
            .iter()
            .filter(|tile| tile.knowledge == BoardKnowledge::Visible)
            .count();
        let graph_unknown = graph.is_unknown();
        let partial = graph_unknown
            || graph.ground_unknown
            || graph.water_unknown
            || graph.budget_exhausted
            || snapshot.truncated
            || snapshot.unknown_weapon_slots > 0
            || snapshot.unknown_sources > 0;
        let status = if graph_unknown {
            BoardStatus::Unknown
        } else if partial {
            BoardStatus::Partial
        } else {
            BoardStatus::Complete
        };
        let summary = if status == BoardStatus::Complete {
            raw
        } else {
            board::downgrade_uncertain(raw)
        };
        Self {
            tick: snapshot.field.tick,
            tiles,
            summary,
            coverage: BoardCoverage {
                status,
                partial,
                graph_unknown,
                ground_witnessed: graph.ground_witnessed,
                ground_unknown: graph.ground_unknown,
                water_witnessed: graph.water_witnessed,
                water_unknown: graph.water_unknown,
                budget_exhausted: graph.budget_exhausted,
                truncated: snapshot.truncated,
                unknown_weapon_slots: snapshot.unknown_weapon_slots,
                unknown_sources: snapshot.unknown_sources,
                unknown_tiles,
                explored_tiles,
                visible_tiles,
            },
        }
    }

    /// Raw `classify_regions` of the 1:1 mapped tiles (diagnostic/audit).
    pub fn classified(&self) -> RegionSummary {
        board::classify_regions(&self.tiles)
    }

    pub fn policy_at(&self, cell: Cell) -> Option<RegionPolicy> {
        self.summary.regions.get(&cell).map(|region| region.policy)
    }

    /// Ranked frontier candidates from this view's 1:1 mapped tiles.
    pub fn recon_candidates(
        &self,
        origin: Cell,
        occupied: &BTreeSet<Cell>,
        blocked: &BTreeSet<Cell>,
        limit: usize,
    ) -> Vec<ReconCandidate> {
        recon_candidates_for_view(self, origin, occupied, blocked, limit)
    }

    /// Feed the conservative summary + partial flag into the strategic board.
    /// No snapshot -> caller must not call this; use `review_summary(... false)`
    /// or keep the previous/Unknown board state instead.
    pub fn review_into(
        &self,
        board: &mut StrategicBoard,
        now: u64,
        wait: WaitFacts,
        shore_candidates: &[ShoreCandidate],
    ) -> BoardReview {
        board.review_summary(
            now,
            true,
            self.summary.clone(),
            self.coverage.partial || self.coverage.graph_unknown,
            wait,
            shore_candidates,
        )
    }
}

/// Recon ranking tier: Unknown is strictly preferred over Explored; Visible
/// tiles are never candidates (current sight is not re-scouted).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReconTier {
    Unknown,
    Explored,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReconCandidate {
    pub destination: Cell,
    pub purpose: Purpose,
    pub utility: i32,
    /// Unknown = never seen (primary frontier); Explored = memory only and
    /// never treated as currently visible. Visible tiles are excluded.
    pub knowledge: FieldKnowledge,
    pub tier: ReconTier,
}

impl ReconCandidate {
    pub fn policy_candidate(self) -> recon_policy::Candidate {
        recon_policy::Candidate {
            destination: self.destination,
            purpose: self.purpose,
            utility: self.utility,
        }
    }

    /// Explored memory is not current visibility; Visible never appears in
    /// candidates, so this must always be false for a returned candidate.
    pub fn is_visible_now(&self) -> bool {
        self.knowledge == FieldKnowledge::Visible
    }
}

fn cell_distance(a: Cell, b: Cell) -> i32 {
    i32::from(a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)))
}

fn rank_candidates(
    rows: impl Iterator<Item = (Cell, FieldKnowledge)>,
    origin: Cell,
    occupied: &BTreeSet<Cell>,
    blocked: &BTreeSet<Cell>,
    limit: usize,
) -> Vec<ReconCandidate> {
    if limit == 0 {
        return Vec::new();
    }
    let mut candidates = Vec::new();
    for (cell, knowledge) in rows {
        let (tier, base) = match knowledge {
            FieldKnowledge::Unknown => (ReconTier::Unknown, 1_800),
            FieldKnowledge::Explored => (ReconTier::Explored, 500),
            FieldKnowledge::Visible => continue,
        };
        let distance = cell_distance(origin, cell);
        if distance < 3 || blocked.contains(&cell) || !recon_policy::separated(cell, occupied) {
            continue;
        }
        let utility = base - distance.saturating_mul(2);
        candidates.push(ReconCandidate {
            destination: cell,
            purpose: Purpose::Frontier,
            utility,
            knowledge,
            tier,
        });
    }
    candidates.sort_by_key(|candidate| {
        (candidate.tier, Reverse(candidate.utility), Reverse(candidate.destination))
    });
    candidates.truncate(limit);
    candidates
}

/// Pure candidate ranker over a legal `Field`: Unknown tile centres always
/// rank ahead of Explored memory; Visible tiles are skipped. It reads no
/// hidden world and claims no route safety; callers still apply movement/
/// waypoint admission (`recon_policy::eligible_waypoint`, Director dispatch).
pub fn recon_candidates(
    field: &Field,
    origin: Cell,
    occupied: &BTreeSet<Cell>,
    blocked: &BTreeSet<Cell>,
    limit: usize,
) -> Vec<ReconCandidate> {
    let layout = field.layout;
    let mut rows = Vec::with_capacity(layout.tile_count());
    for y in 0..layout.height {
        for x in 0..layout.width {
            let cell = layout.center(x, y);
            let knowledge = field.knowledge_at(cell).unwrap_or(FieldKnowledge::Unknown);
            rows.push((cell, knowledge));
        }
    }
    rank_candidates(rows.into_iter(), origin, occupied, blocked, limit)
}

fn unmap_board_knowledge(knowledge: BoardKnowledge) -> FieldKnowledge {
    match knowledge {
        BoardKnowledge::Unknown => FieldKnowledge::Unknown,
        BoardKnowledge::Explored => FieldKnowledge::Explored,
        BoardKnowledge::Visible => FieldKnowledge::Visible,
    }
}

/// Same ranking over an `IntelBoardView`'s explicit 1:1 tiles.
pub fn recon_candidates_for_view(
    view: &IntelBoardView,
    origin: Cell,
    occupied: &BTreeSet<Cell>,
    blocked: &BTreeSet<Cell>,
    limit: usize,
) -> Vec<ReconCandidate> {
    rank_candidates(
        view.tiles
            .iter()
            .map(|tile| (tile.cell, unmap_board_knowledge(tile.knowledge))),
        origin,
        occupied,
        blocked,
        limit,
    )
}

/// Best recon-policy-compatible frontier candidate, if any. The caller owns
/// movement legality/safety admission and duplicate-site dispatch rules.
pub fn recon_frontier_candidate(
    field: &Field,
    origin: Cell,
    occupied: &BTreeSet<Cell>,
    blocked: &BTreeSet<Cell>,
) -> Option<recon_policy::Candidate> {
    recon_candidates(field, origin, occupied, blocked, 1)
        .into_iter()
        .next()
        .map(ReconCandidate::policy_candidate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ra2::l0::intelligence_policy::{
        build_field, ComplexWeaponModes, HostileSource, KnownIntelWitness, Layout, ObservedWeapon,
        OwnSource, ProjectileFacts, WeaponEffect,
    };

    fn snapshot(extent: Cell, visible: &[Cell], explored: &[Cell], zone_grid: bool) -> Snapshot {
        let mut witness = KnownIntelWitness::with_budget(100);
        witness.zone_grid = zone_grid;
        for &cell in visible {
            witness.observe_visible(cell);
        }
        for &cell in explored {
            witness.observe_explored(cell);
        }
        build_field(300, extent, &[], &[], &witness).expect("field")
    }

    #[test]
    fn field_tiles_map_knowledge_and_all_channels_one_to_one() {
        let extent = (24, 16);
        let layout = Layout::new(extent).expect("layout");
        let mut witness = KnownIntelWitness::with_budget(100);
        witness.zone_grid = false;
        witness.observe_visible((4, 4));
        witness.observe_explored((12, 4));
        let own = [OwnSource {
            cell: (4, 4),
            building: true,
        }];
        let weapons = [
            Some(ObservedWeapon {
                range_cells: 2,
                effect: WeaponEffect::Direct,
                projectile: Some(ProjectileFacts {
                    anti_ground: true,
                    anti_air: true,
                }),
            }),
            Some(ObservedWeapon {
                range_cells: 1,
                effect: WeaponEffect::MindControl,
                projectile: None,
            }),
            Some(ObservedWeapon {
                range_cells: 1,
                effect: WeaponEffect::Other,
                projectile: None,
            }),
        ];
        let hostile = [HostileSource {
            cell: (4, 4),
            type_known: true,
            building: true,
            operational: true,
            gunner: false,
            weapon_record_count: 3,
            occupied_reach: Some(0),
            occupied_unknown: false,
            operational_unknown: false,
            complex_modes: ComplexWeaponModes::default(),
            weapons: &weapons,
        }];
        let snapshot = build_field(300, extent, &own, &hostile, &witness).expect("field");
        let mut ore = BTreeMap::new();
        ore.insert((4, 4), 7u32);
        let view = IntelBoardView::from_snapshot_with_ore(&snapshot, &ore);
        assert_eq!(view.tiles.len(), layout.tile_count());
        assert_eq!(view.coverage.visible_tiles, 1);
        assert_eq!(view.coverage.explored_tiles, 1);
        assert_eq!(view.coverage.unknown_tiles, layout.tile_count() - 2);
        let tile = |cell: Cell| {
            view.tiles
                .iter()
                .find(|tile| tile.cell == cell)
                .copied()
                .expect("mapped tile")
        };
        assert_eq!(tile((4, 4)).knowledge, BoardKnowledge::Visible);
        assert_eq!(tile((12, 4)).knowledge, BoardKnowledge::Explored);
        assert_eq!(tile((20, 4)).knowledge, BoardKnowledge::Unknown);
        assert_eq!(tile((4, 12)).knowledge, BoardKnowledge::Unknown);
        let channels = snapshot.field.at((4, 4)).expect("field tile");
        for (cell, knowledge) in [
            ((4, 4), BoardKnowledge::Visible),
            ((12, 4), BoardKnowledge::Explored),
            ((20, 4), BoardKnowledge::Unknown),
        ] {
            let mapped = tile(cell);
            assert_eq!(mapped.knowledge, knowledge);
        }
        let mapped = tile((4, 4));
        assert_eq!(mapped.channels.own_asset, channels[intel::OWN_ASSET]);
        assert_eq!(mapped.channels.friendly, channels[intel::FRIENDLY]);
        assert_eq!(mapped.channels.hostile_asset, channels[intel::HOSTILE_ASSET]);
        assert_eq!(mapped.channels.control, channels[intel::CONTROL]);
        assert_eq!(mapped.channels.unresolved, channels[intel::UNRESOLVED]);
        assert_eq!(mapped.channels.ground, channels[intel::GROUND]);
        assert_eq!(mapped.channels.air, channels[intel::AIR]);
        assert_eq!(mapped.channels.surface, channels[intel::SURFACE]);
        assert!(mapped.channels.own_asset > 0);
        assert!(mapped.channels.friendly > 0);
        assert!(mapped.channels.hostile_asset > 0);
        assert!(mapped.channels.control > 0);
        assert!(mapped.channels.unresolved > 0);
        assert!(mapped.channels.ground > 0);
        assert!(mapped.channels.air > 0);
        assert!(mapped.channels.surface > 0);
        assert_eq!(mapped.ore, 7);
        assert_eq!(tile((12, 4)).ore, 0);
        // Graph unknown (zone_grid=false): status/coverage Unknown and no Bypass.
        assert_eq!(view.coverage.status, BoardStatus::Unknown);
        assert!(view.coverage.partial && view.coverage.graph_unknown);
        assert!(!view.coverage.ground_witnessed && !view.coverage.water_witnessed);
        let raw = view.classified();
        assert_eq!(raw.regions.get(&(12, 4)).map(|r| r.policy), Some(RegionPolicy::Bypass));
        assert!(!view.summary.regions.values().any(|r| r.policy == RegionPolicy::Bypass));
        assert_eq!(view.summary.regions.get(&(12, 4)).map(|r| r.policy), Some(RegionPolicy::Scout));
        assert_eq!(view.summary.regions.get(&(20, 4)).map(|r| r.policy), Some(RegionPolicy::Scout));
        for knowledge in [FieldKnowledge::Unknown, FieldKnowledge::Explored, FieldKnowledge::Visible] {
            assert_eq!(unmap_board_knowledge(map_tile_knowledge(knowledge)), knowledge);
        }
    }

    #[test]
    fn partial_or_unknown_graph_never_produces_safe_bypass_or_complete_review() {
        // Water is unwitnessed while ground is witnessed: Partial, no Bypass.
        let extent = (16, 8);
        let mut witness = KnownIntelWitness::with_budget(100);
        for x in 4..=12 {
            witness.witness_ground_cell((x, 4));
        }
        witness.witness_ground_link((4, 4), (12, 4));
        let partial_snapshot = build_field(300, extent, &[], &[], &witness).expect("field");
        let partial = IntelBoardView::from_snapshot(&partial_snapshot);
        assert_eq!(partial.coverage.status, BoardStatus::Partial);
        assert!(partial.coverage.partial);
        assert!(partial.coverage.ground_witnessed);
        assert!(partial.coverage.water_unknown);
        assert!(!partial.coverage.water_witnessed);
        assert_eq!(partial.classified().regions.get(&(4, 4)).map(|r| r.policy), Some(RegionPolicy::Bypass));
        assert!(!partial.summary.regions.values().any(|r| r.policy == RegionPolicy::Bypass));
        assert_eq!(partial.summary.regions.get(&(4, 4)).map(|r| r.policy), Some(RegionPolicy::Scout));
        let mut board = StrategicBoard::default();
        let review = partial.review_into(&mut board, 300, WaitFacts::default(), &[]);
        assert!(review.reviewed && review.partial);
        assert!(board.partial);
        assert!(!board.regions.values().any(|r| r.policy == RegionPolicy::Bypass));
        assert_eq!(review.counts[RegionPolicy::Scout as usize], 2);

        // Both domains witnessed, no partial flags: Complete; Bypass may stay.
        let mut witness = KnownIntelWitness::with_budget(100);
        for x in 4..=12 {
            witness.witness_ground_cell((x, 4));
            witness.witness_water_cell((x, 4));
        }
        witness.witness_ground_link((4, 4), (12, 4));
        witness.witness_water_link((4, 4), (12, 4));
        let complete_snapshot = build_field(300, extent, &[], &[], &witness).expect("field");
        let complete = IntelBoardView::from_snapshot(&complete_snapshot);
        assert_eq!(complete.coverage.status, BoardStatus::Complete);
        assert!(!complete.coverage.partial);
        assert_eq!(complete.summary.regions.get(&(4, 4)).map(|r| r.policy), Some(RegionPolicy::Bypass));
        let mut board = StrategicBoard::default();
        let review = complete.review_into(&mut board, 300, WaitFacts::default(), &[]);
        assert!(review.reviewed && !review.partial && !board.partial);
        assert!(board.regions.values().any(|r| r.policy == RegionPolicy::Bypass));
    }

    #[test]
    fn budget_exhaustion_and_truncation_are_propagated_as_partial_unknown() {
        // Probe budget exhausted -> budget_exhausted -> Partial, no Bypass.
        let extent = (16, 8);
        let mut witness = KnownIntelWitness::with_budget(2);
        for x in 4..=12 {
            witness.witness_ground_cell((x, 4));
        }
        witness.witness_ground_link((4, 4), (12, 4));
        let snapshot = build_field(300, extent, &[], &[], &witness).expect("field");
        let view = IntelBoardView::from_snapshot(&snapshot);
        assert_eq!(view.coverage.status, BoardStatus::Partial);
        assert!(view.coverage.partial && view.coverage.budget_exhausted);
        assert!(!view.summary.regions.values().any(|r| r.policy == RegionPolicy::Bypass));

        // Truncated snapshot / unknown source state -> Partial/Unknown and no Bypass.
        let mut witness = KnownIntelWitness::unavailable();
        witness.observe_visible((4, 4));
        witness.observe_explored((12, 4));
        let empty: [Option<ObservedWeapon>; 0] = [];
        let hostile = [HostileSource {
            cell: (4, 4),
            type_known: true,
            building: false,
            operational: true,
            gunner: false,
            weapon_record_count: 1,
            occupied_reach: None,
            occupied_unknown: false,
            operational_unknown: false,
            complex_modes: ComplexWeaponModes::default(),
            weapons: &empty,
        }];
        let snapshot = build_field(300, (24, 16), &[], &hostile, &witness).expect("field");
        assert!(snapshot.truncated && snapshot.unknown_weapon_slots >= 1);
        let view = IntelBoardView::from_snapshot(&snapshot);
        assert_eq!(view.coverage.status, BoardStatus::Unknown);
        assert!(view.coverage.partial && view.coverage.truncated);
        assert!(view.coverage.graph_unknown);
        assert_eq!(view.coverage.unknown_weapon_slots, snapshot.unknown_weapon_slots);
        assert!(!view.summary.regions.values().any(|r| r.policy == RegionPolicy::Bypass));
        assert_eq!(view.coverage.unknown_tiles, 4);
        assert_eq!(view.coverage.explored_tiles, 1);
        assert_eq!(view.coverage.visible_tiles, 1);
    }

    #[test]
    fn recon_candidates_prefer_unknown_skip_visible_and_respect_claims() {
        let extent = (32, 16);
        let snapshot = snapshot(extent, &[(28, 4)], &[(12, 4)], false);
        let origin = (4, 4);
        let empty = BTreeSet::new();
        let blocked = BTreeSet::from([(20, 4)]);
        let candidates = recon_candidates(&snapshot.field, origin, &empty, &blocked, 16);
        assert!(!candidates.is_empty());
        assert!(candidates.iter().all(|c| c.destination != origin));
        assert!(!candidates.iter().any(|c| c.destination == (28, 4)));
        assert!(candidates.iter().all(|c| c.destination != (20, 4)));
        assert!(candidates.iter().all(|c| c.knowledge != FieldKnowledge::Visible));
        assert!(candidates.iter().all(|c| !c.is_visible_now()));
        assert!(candidates.iter().all(|c| c.purpose == Purpose::Frontier));
        assert_eq!(candidates[0].tier, ReconTier::Unknown);
        let mut saw_explored = false;
        for candidate in &candidates {
            if candidate.tier == ReconTier::Explored {
                saw_explored = true;
            } else {
                assert!(!saw_explored, "Unknown candidates must rank before Explored");
            }
        }
        let explored = candidates
            .iter()
            .find(|c| c.destination == (12, 4))
            .expect("explored memory is a lower-priority candidate");
        assert_eq!(explored.knowledge, FieldKnowledge::Explored);
        assert_eq!(explored.tier, ReconTier::Explored);
        assert!(!explored.is_visible_now());
        assert!(candidates
            .iter()
            .filter(|c| c.tier == ReconTier::Unknown)
            .all(|c| c.utility > explored.utility));
        // Policy-compatible conversion.
        let policy = candidates[0].policy_candidate();
        assert_eq!(policy.destination, candidates[0].destination);
        assert_eq!(policy.purpose, Purpose::Frontier);
        assert_eq!(policy.utility, candidates[0].utility);
        // Existing occupied claims exclude nearby/all duplicate cells.
        let occupied = BTreeSet::from([(28, 12)]);
        let constrained = recon_candidates(&snapshot.field, origin, &occupied, &empty, 16);
        assert!(constrained.iter().all(|c| recon_policy::separated(c.destination, &occupied)));
        assert!(!constrained.iter().any(|c| c.destination == (28, 12)));
        // The board-view tile path yields the same ordering/destinations.
        let view = IntelBoardView::from_snapshot(&snapshot);
        let via_view = recon_candidates_for_view(&view, origin, &empty, &blocked, 16);
        assert_eq!(
            candidates.iter().map(|c| c.destination).collect::<Vec<_>>(),
            via_view.iter().map(|c| c.destination).collect::<Vec<_>>()
        );
        assert_eq!(
            via_view.iter().map(|c| c.destination).collect::<Vec<_>>(),
            view.recon_candidates(origin, &empty, &blocked, 16)
                .iter().map(|c| c.destination).collect::<Vec<_>>()
        );
        let best = recon_frontier_candidate(&snapshot.field, origin, &empty, &blocked)
            .expect("frontier candidate");
        assert_eq!(best.destination, candidates[0].destination);
        assert_eq!(best.purpose, Purpose::Frontier);
        assert!(recon_candidates(&snapshot.field, origin, &empty, &blocked, 0).is_empty());
    }

    #[test]
    fn shadow_without_snapshot_has_no_board_view_or_recon_candidates() {
        let shadow = crate::ra2::runtime::front::intel::IntelShadow::default();
        assert!(shadow.board_view().is_none());
        let mut board = StrategicBoard::default();
        assert!(shadow
            .review_board(&mut board, 300, WaitFacts::default(), &[])
            .is_none());
        assert!(shadow
            .recon_candidates((4, 4), &BTreeSet::new(), &BTreeSet::new(), 4)
            .is_empty());
        let mut shadow = shadow;
        let witness = KnownIntelWitness::unavailable();
        assert!(shadow.observe(300, (16, 8), &witness, &[], &[]));
        let view = shadow.board_view().expect("view after observe");
        assert_eq!(view.coverage.status, BoardStatus::Unknown);
        assert!(view.coverage.partial);
        assert!(view
            .summary
            .regions
            .values()
            .all(|region| region.policy != RegionPolicy::Bypass));
        let candidates = shadow.recon_candidates((0, 0), &BTreeSet::new(), &BTreeSet::new(), 2);
        assert_eq!(candidates.len(), 2);
        assert!(candidates.iter().all(|c| c.knowledge != FieldKnowledge::Visible));
        let review = shadow
            .review_board(&mut board, 300, WaitFacts::default(), &[])
            .expect("board review after complete observe");
        assert!(review.reviewed && review.partial);
        assert!(board.partial);
        assert!(board
            .regions
            .values()
            .all(|region| region.policy != RegionPolicy::Bypass));
    }
}
