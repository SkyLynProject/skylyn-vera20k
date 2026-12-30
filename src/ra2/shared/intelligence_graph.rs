//! AP-014 bridge: witnessed coarse RegionGraph::build. The type lives in
//! l0::intelligence_policy; this additive impl keeps this round inside core/
//! shared scope. Front/Lead may fold the method into intelligence_policy.rs
//! and remove this module's impl (never define both). Only host-witnessed
//! adjacent coarse legs become edges; probes are bounded exactly.

use crate::ra2::l0::intelligence_policy::{Cell, Layout, RegionGraph};

impl RegionGraph {
    pub fn build(
        layout: Layout,
        budget: usize,
        cell_known: impl FnMut(Cell, bool) -> bool,
        connected: impl FnMut(Cell, Cell, bool) -> bool,
    ) -> Self {
        Self::build_with_domains(layout, budget, true, true, cell_known, connected)
    }

    /// Build only the domains that have a legal reachability witness source.
    /// Unwitnessed domains are explicitly unknown and are never represented
    /// as an empty witnessed graph. `RegionGraph::build` remains the
    /// both-domains closure entry used by direct callers/tests.
    pub fn build_with_domains(
        layout: Layout,
        budget: usize,
        ground_available: bool,
        water_available: bool,
        mut cell_known: impl FnMut(Cell, bool) -> bool,
        mut connected: impl FnMut(Cell, Cell, bool) -> bool,
    ) -> Self {
        if !ground_available && !water_available {
            return Self::unknown();
        }
        let mut graph = Self {
            witnessed: true,
            ground_witnessed: ground_available,
            ground_unknown: !ground_available,
            water_witnessed: water_available,
            water_unknown: !water_available,
            ..Self::default()
        };
        'tiles: for y in 0..layout.height {
            for x in 0..layout.width {
                let a = layout.center(x, y);
                for (nx, ny) in [(x + 1, y), (x, y + 1)] {
                    if nx >= layout.width || ny >= layout.height {
                        continue;
                    }
                    let b = layout.center(nx, ny);
                    for water in [false, true] {
                        if (water && !water_available) || (!water && !ground_available) {
                            continue;
                        }
                        let steps = a.0.abs_diff(b.0).max(a.1.abs_diff(b.1));
                        let mut known = true;
                        for step in 0..=steps {
                            if graph.probes >= budget {
                                graph.budget_exhausted = true;
                                break 'tiles;
                            }
                            graph.probes += 1;
                            let cell = (
                                a.0 + if b.0 > a.0 { step } else { 0 },
                                a.1 + if b.1 > a.1 { step } else { 0 },
                            );
                            if !cell_known(cell, water) {
                                known = false;
                                break;
                            }
                        }
                        if known && connected(a, b, water) {
                            let edge = (y * layout.width + x, ny * layout.width + nx);
                            if water {
                                graph.water.push(edge);
                            } else {
                                graph.ground.push(edge);
                            }
                        }
                    }
                }
            }
        }
        graph
    }
}

#[cfg(test)]
mod intelligence_graph_tests {
    use super::*;

    #[test]
    fn graph_requires_witnessed_leg_and_bounded_probes() {
        let layout = Layout::new((16, 8)).expect("layout");
        let g = RegionGraph::build(layout, 100, |p, water| !water && p.0 != 8, |_, _, _| true);
        assert!(g.ground.is_empty() && g.water.is_empty());
        let g = RegionGraph::build(layout, 100, |_, water| !water, |_, _, _| true);
        assert_eq!(g.ground, vec![(0, 1)]);
        let g = RegionGraph::build(layout, 2, |_, _| true, |_, _, _| true);
        assert!(g.witnessed && g.budget_exhausted && g.ground.is_empty() && g.probes == 2);
        assert!(!g.is_unknown());
        assert!(g.ground_witnessed && !g.ground_unknown);
        assert!(g.water_witnessed && !g.water_unknown);
        let unknown = RegionGraph::unknown();
        assert!(unknown.is_unknown() && unknown.budget_exhausted && unknown.probes == 0);
        assert!(unknown.ground_unknown && unknown.water_unknown);
        assert!(!unknown.ground_witnessed && !unknown.water_witnessed);
        assert!(unknown.ground.is_empty() && unknown.water.is_empty());
        // Only a witnessed domain is probed; an unwitnessed domain stays
        // explicitly unknown instead of becoming a witnessed empty graph.
        let g = RegionGraph::build_with_domains(layout, 100, false, true, |_, water| water, |_, _, _| true);
        assert!(g.witnessed && !g.ground_witnessed && g.ground_unknown);
        assert!(g.water_witnessed && !g.water_unknown);
        assert!(g.ground.is_empty());
        assert_eq!(g.probes, 9);
        assert_eq!(g.water, vec![(0, 1)]);
    }
}
