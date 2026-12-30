//! Ported from legacy/vera20k/src/sim/strategy/assist/ore.rs.
//! GPL-3.0-only; stock is reachable observed ore stages, not credits.
const DENSITY_PER_HARVESTER: u32 = 55;
/// Bays unload serially. Beyond three trucks per bay the cost of another one
/// usually buys more useful army instead. The density survey may request a
/// second bay if the map has enough reachable ore to keep it busy.
pub const HARVESTERS_PER_BAY: usize = 3;

/// The desired economic capacity for the ore the house can actually work.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Targets {
    pub harvesters: usize,
    pub refineries: usize,
}

/// Produce an ore-bound target, allowing for longer collection trips without
/// assuming that a rich-looking map can support an infinite number of trucks.
/// `stock` is the sum of the native growth stages + 1 on reachable ore tiles.
/// It is not a currency value: mods can change the value of ore/gems.
pub fn targets(stock: u32, mean_distance: u32, refineries: usize) -> Targets {
    if stock == 0 {
        // The first refinery is an opening prerequisite, not an expansion.
        return Targets { harvesters: 0, refineries: 1 };
    }
    let basic = stock.saturating_add(DENSITY_PER_HARVESTER - 1) / DENSITY_PER_HARVESTER;
    let demand = if mean_distance > 24 {
        basic.saturating_add((basic + 1) / 2)
    } else if mean_distance > 12 {
        basic.saturating_add((basic + 2) / 3)
    } else {
        basic
    };
    let demand = usize::try_from(demand).unwrap_or(usize::MAX);
    let refineries_wanted=demand.div_ceil(HARVESTERS_PER_BAY).max(1);
    Targets {
        harvesters: demand.min(refineries.max(1).saturating_mul(HARVESTERS_PER_BAY)),
        refineries: refineries_wanted,
    }
}


use std::collections::BTreeMap;
fn cell_distance(a:(u16,u16),b:(u16,u16))->i32 {i32::from(a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)))}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Patch {
    pub cell: (u16, u16),
    pub stock: u32,
}

/// Derive patches from the honest ore memory in one O(n log n) pass. A patch's
/// representative is an actual seen ore cell, so native Harvest receives a
/// valid ore destination (not an arbitrary bucket centre).
pub fn ore_patches(known: &BTreeMap<(u16, u16), u8>) -> Vec<Patch> {
    let mut buckets: BTreeMap<(u16, u16), Patch> = BTreeMap::new();
    for (&cell, &stage) in known {
        let bucket = (cell.0 / 8, cell.1 / 8);
        let entry = buckets.entry(bucket).or_insert(Patch { cell, stock: 0 });
        entry.stock = entry.stock.saturating_add(u32::from(stage) + 1);
        // Keep a stable, real ore cell close to the centre of the bucket.
        let centre = (u32::from(bucket.0) * 8 + 4, u32::from(bucket.1) * 8 + 4);
        let distance = |at: (u16, u16)| {
            u32::from(at.0).abs_diff(centre.0) + u32::from(at.1).abs_diff(centre.1)
        };
        if distance(cell) < distance(entry.cell) {
            entry.cell = cell;
        }
    }
    buckets.into_values().collect()
}

/// Rank the economy of an expedition instead of choosing the nearest single
/// mineral tile. Remoteness is a cost, richness a benefit; actual reachability
/// and current observed threats are hard gates supplied by the caller.
/// The score is a policy heuristic, never an invented native ore value.
pub fn best_patch(
    from: (u16, u16), patches: &[Patch],
    max_trip: i32,
    mut available: impl FnMut((u16, u16)) -> bool,
) -> Option<(u16, u16)> {
    patches.iter().copied()
        .filter(|patch| cell_distance(from, patch.cell) <= max_trip
            && available(patch.cell))
        .max_by_key(|patch| {
            let distance = cell_distance(from, patch.cell);
            (i64::from(patch.stock.min(512)) * 12 - i64::from(distance) * 2,
                std::cmp::Reverse(distance), std::cmp::Reverse(patch.cell))
        })
        .map(|patch| patch.cell)
}


#[cfg(test)]
mod ap022_round05_tests {
    use super::*;
    #[test]
    fn native_stock_and_haul_drive_capacity_with_bay_cap() {
        assert_eq!(targets(0, 30, 2).harvesters, 0);
        assert_eq!(targets(110, 4, 2).harvesters, 2);
        assert_eq!(targets(110, 24, 2).harvesters, 3);
        assert_eq!(targets(110, 30, 2).harvesters, 3);
        assert_eq!(targets(550, 30, 1).harvesters, HARVESTERS_PER_BAY);
    }
}

/// Current-sight observation supplied by the StandardPlayer adapter.
/// A zero is a successfully observed non-mineral tile; no row means unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OreObservation {
    pub xy: (u16, u16),
    pub units: u16,
}

#[derive(Clone, Copy, Debug)]
struct Sighting { units: u16, at: u64 }

/// AP022 last-seen ore memory, bounded for the WASM callback budget.
/// This is a planning hint, never a current stock, reachability or order proof.
#[derive(Default)]
pub struct OreMemory {
    cells: BTreeMap<(u16,u16), Sighting>,
    last: Option<u64>,
}
impl OreMemory {
    const LIMIT: usize = 4096;
    const TERM: u64 = 1800;

    pub fn observe(&mut self, now: u64, rows: &[OreObservation]) {
        if self.last.is_some_and(|t| now <= t) { return; }
        self.last = Some(now);
        self.cells.retain(|_, v| now.saturating_sub(v.at) < Self::TERM);
        // A contradictory duplicate is not an observation; never pick one
        // based on the adapter's iteration order.
        let mut batch = BTreeMap::<(u16,u16), Option<u16>>::new();
        for row in rows.iter().take(512) {
            if row.units > 256 { continue; }
            batch.entry(row.xy).and_modify(|v| {
                if *v != Some(row.units) { *v = None; }
            }).or_insert(Some(row.units));
        }
        for (xy, units) in batch {
            match units {
                Some(0) => { self.cells.remove(&xy); }
                Some(units) => { self.cells.insert(xy, Sighting { units, at: now }); }
                None => {}
            }
        }
        if self.cells.len() > Self::LIMIT {
            let mut age: Vec<_> = self.cells.iter().map(|(&xy,v)| (v.at,xy)).collect();
            age.sort_unstable();
            for (_,xy) in age.into_iter().take(self.cells.len()-Self::LIMIT) {
                self.cells.remove(&xy);
            }
        }
    }

    /// Stable local candidates; the adapter must re-read all chosen cells.
    pub fn nearby(&self, now: u64, centre: (u16,u16), radius: i32, limit: usize)
        -> Vec<(u16,u16)>
    {
        let mut rows: Vec<_> = self.cells.iter()
            .filter(|(xy,v)| now >= v.at && now-v.at < Self::TERM
                && cell_distance(centre, **xy) <= radius)
            .map(|(&xy,v)| (cell_distance(centre,xy),std::cmp::Reverse(v.units),xy))
            .collect();
        rows.sort_unstable();
        rows.into_iter().take(limit).map(|(_,_,xy)|xy).collect()
    }

    /// Rotate through remembered cells even if they remain hidden.
    pub fn refresh(&self, now: u64, limit: usize) -> Vec<(u16,u16)> {
        let rows: Vec<_> = self.cells.iter().filter(|(_,v)| now>=v.at && now-v.at<Self::TERM)
            .map(|(&xy,_)|xy).collect();
        if rows.is_empty() || limit==0 { return vec![]; }
        let start = ((now/15) % rows.len() as u64) as usize;
        rows.iter().cycle().skip(start).take(limit.min(rows.len())).copied().collect()
    }
}

#[cfg(test)]
mod round06_memory_tests {
    use super::*;
    fn row(x:u16,units:u16)->OreObservation { OreObservation{xy:(x,1),units} }
    #[test]
    fn missing_is_unknown_zero_is_observed_and_conflicts_are_ignored() {
        let mut m=OreMemory::default();
        m.observe(1,&[row(1,6),row(2,8)]);
        m.observe(16,&[]);
        assert_eq!(m.nearby(16,(1,1),24,8),vec![(1,1),(2,1)]);
        m.observe(31,&[row(1,0),row(2,0),row(2,9)]);
        assert_eq!(m.nearby(31,(1,1),24,8),vec![(2,1)]);
        m.observe(20,&[row(2,0)]);
        assert_eq!(m.nearby(32,(1,1),24,8),vec![(2,1)]);
        assert!(m.nearby(1801,(1,1),24,8).is_empty());
    }
    #[test]
    fn refresh_and_local_queries_are_bounded() {
        let mut m=OreMemory::default();
        m.observe(1,&(0..100).map(|x|row(x,1)).collect::<Vec<_>>());
        assert_eq!(m.refresh(15,8).len(),8);
        assert_ne!(m.refresh(15,8),m.refresh(30,8));
        assert_eq!(m.nearby(15,(0,1),3,8).len(),4);
    }
}
