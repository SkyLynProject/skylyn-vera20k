//! AP-014 F4 runtime-facing intelligence field shadow.
//!
//! The Host supplies only legally observed cells, passability, reachability
//! links and contacts in `KnownIntelWitness` + sources. This module owns no
//! visibility and never reads the world; it schedules the bounded field /
//! RegionGraph projection at the native FIELD_TICKS cadence. `runtime/front.rs`
//! registers this module; the Host adapter supplies legal inputs.

#[path = "intel_board.rs"]
pub mod intel_board;

/// AP-ADV-06 `avoid_invulnerable_assault` pure planner; registered here so
/// `front.rs` stays untouched (Runtime hook calls `front::intel::invuln_avoid`).
#[path = "invuln_avoid.rs"]
pub mod invuln_avoid;

/// F16-SCREEN persistent site screen duty planner; registered here so Front's
/// active `front.rs` stays untouched (HOOK calls `front::intel::screen_ops`).
#[path = "screen_ops.rs"]
pub mod screen_ops;

use crate::ra2::l0::intelligence_policy::{
    Cell, FIELD_TICKS, HostileSource, KnownIntelWitness, OwnSource, Snapshot, build_field,
};
use crate::ra2::l0::strategic_board_policy::{
    BoardReview, ShoreCandidate, StrategicBoard, WaitFacts,
};
use std::collections::{BTreeMap, BTreeSet};

/// One-shot bounded projection from Host-observed inputs.
pub fn project(
    tick: u64,
    extent: Cell,
    witness: &KnownIntelWitness,
    own: &[OwnSource],
    hostile: &[HostileSource<'_>],
) -> Option<Snapshot> {
    build_field(tick, extent, own, hostile, witness)
}

/// Periodic shadow mirroring the native 300-tick field cadence. The caller
/// must supply a legal witness and already-filtered visible contacts; a tick
/// reset (`tick < previous`) rebuilds immediately.
#[derive(Clone, Debug, Default)]
pub struct IntelShadow {
    at: Option<u64>,
    snapshot: Option<Snapshot>,
}

impl IntelShadow {
    /// Returns true only when a new snapshot was built on this call. A failed
    /// build (`build_field` None) keeps the previous snapshot and `at`, so a
    /// transient bad extent cannot clear a good projection or postpone due.
    pub fn observe(
        &mut self,
        tick: u64,
        extent: Cell,
        witness: &KnownIntelWitness,
        own: &[OwnSource],
        hostile: &[HostileSource<'_>],
    ) -> bool {
        let due = self
            .at
            .is_none_or(|at| tick < at || tick.saturating_sub(at) >= FIELD_TICKS);
        if !due {
            return false;
        }
        let built = project(tick, extent, witness, own, hostile);
        if let Some(snapshot) = built {
            self.snapshot = Some(snapshot);
            self.at = Some(tick);
            true
        } else {
            false
        }
    }

    pub fn at(&self) -> Option<u64> {
        self.at
    }

    pub fn snapshot(&self) -> Option<&Snapshot> {
        self.snapshot.as_ref()
    }

    /// Explicit 1:1 Field -> RegionTile mapping with conservative partial/
    /// unknown propagation. None until a complete snapshot has been observed.
    pub fn board_view(&self) -> Option<intel_board::IntelBoardView> {
        self.snapshot
            .as_ref()
            .map(intel_board::IntelBoardView::from_snapshot)
    }

    pub fn board_view_with_ore(
        &self,
        ore: &BTreeMap<Cell, u32>,
    ) -> Option<intel_board::IntelBoardView> {
        self.snapshot.as_ref().map(|snapshot| {
            intel_board::IntelBoardView::from_snapshot_with_ore(snapshot, ore)
        })
    }

    /// Ranked frontier candidates derived from legal Field knowledge only.
    /// Empty without a snapshot; Visible tiles are excluded, Unknown tiles
    /// rank before Explored memory, and callers still own waypoint safety.
    pub fn recon_candidates(
        &self,
        origin: Cell,
        occupied: &BTreeSet<Cell>,
        blocked: &BTreeSet<Cell>,
        limit: usize,
    ) -> Vec<intel_board::ReconCandidate> {
        self.snapshot.as_ref().map_or_else(Vec::new, |snapshot| {
            intel_board::recon_candidates(&snapshot.field, origin, occupied, blocked, limit)
        })
    }

    /// Real strategic-board consumer entry: None without a snapshot (leave
    /// previous/Unknown board state); otherwise review the conservative
    /// board view, propagating partial/unknown coverage and suppression of
    /// safe Bypass labels.
    pub fn review_board(
        &self,
        board: &mut StrategicBoard,
        now: u64,
        wait: WaitFacts,
        shore: &[ShoreCandidate],
    ) -> Option<BoardReview> {
        self.board_view()
            .map(|view| view.review_into(board, now, wait, shore))
    }

    pub fn clear(&mut self) {
        self.at = None;
        self.snapshot = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadow_rebuilds_on_field_cadence_and_tick_reset() {
        let witness = KnownIntelWitness::unavailable();
        let mut shadow = IntelShadow::default();
        assert!(shadow.observe(300, (16, 8), &witness, &[], &[]));
        assert!(!shadow.observe(301, (16, 8), &witness, &[], &[]));
        assert!(!shadow.observe(599, (16, 8), &witness, &[], &[]));
        assert!(shadow.observe(600, (16, 8), &witness, &[], &[]));
        assert!(shadow.observe(1, (16, 8), &witness, &[], &[]));
        assert_eq!(shadow.at(), Some(1));
        assert!(shadow.snapshot().is_some_and(|s| s.graph.is_unknown()));
        shadow.clear();
        assert!(shadow.snapshot().is_none());
    }

    #[test]
    fn failed_build_preserves_previous_snapshot_and_at() {
        let witness = KnownIntelWitness::unavailable();
        let mut shadow = IntelShadow::default();
        assert!(shadow.observe(300, (16, 8), &witness, &[], &[]));
        assert_eq!(shadow.at(), Some(300));
        assert!(shadow.snapshot().is_some());
        // Invalid extent makes build_field return None: no clear, no at move.
        assert!(!shadow.observe(600, (0, 0), &witness, &[], &[]));
        assert_eq!(shadow.at(), Some(300));
        assert!(shadow.snapshot().is_some_and(|s| s.graph.is_unknown()));
        // The cadence is still measured from the last successful build (300).
        assert!(!shadow.observe(599, (16, 8), &witness, &[], &[]));
        assert!(shadow.observe(600, (16, 8), &witness, &[], &[]));
        assert_eq!(shadow.at(), Some(600));
    }
}
