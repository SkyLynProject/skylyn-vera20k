//! AP-014 F4 Host witness projection for the shared StandardPlayer/Copilot
//! host adapter. Only legal seat-visible facts are consumed: observed own
//! objects, own-house Revealed memory, `CellVisible` (403) fresh current
//! sight, `GroundWalkable` (404) on fresh-visible + in-playfield cells, and
//! the existing current-visible contact scan. Hidden world state is never
//! read. Old Host/Unsupported (capability false) stays Unknown. There is no
//! GroundReachBetween ABI yet, so `ground_links` stays empty and ground graph
//! edges remain Unknown. `GroundWalkable` is only per-cell
//! `PathGrid::is_walkable`: it keeps water/bridge-deck cells walkable, while
//! native `can_reach(Normal)` compares `ZoneGrid` zone ids (whose base
//! topology also splits at level gaps/zone classes). A fully visible walkable
//! raster corridor therefore does not prove Normal ground reachability and
//! is never promoted to `ground_links`/`ground_reach`.
//! Revealed memory only fills `explored`; Passable.* is never treated as an
//! exact ground walkability witness.
use super::*;
use skylyn::ra2::l0::intelligence_policy::{
    ComplexWeaponModes, GRAPH_PROBES, HostileSource, KnownIntelWitness, Layout, MAX_SOURCES,
    ObservedWeapon, OwnSource, WeaponEffect,
};
use std::collections::{BTreeMap, BTreeSet};

/// AP-ADV-06 legal Host projection for `avoid_invulnerable_assault`; its
/// module path is `host::intel::invuln_avoid` until Lead/Front relocates it.
#[path = "invuln_avoid.rs"]
pub mod invuln_avoid;

/// F16-SCREEN legal Host projection for persistent screen duty.
#[path = "screen_ops.rs"]
pub mod screen_ops;

pub(super) const FIELD_TICKS: u64 = 300;
const INTEL_QUERY_BUDGET: usize = 6_000;
const INTEL_FLOOR_EXTRA: i32 = 30_000;
const MAX_WEAPON_SLOTS: usize = 64;

/// Native `FIELD_TICKS` cadence at the host's 15-tick polling step.
pub(super) fn due(now: u64) -> bool {
    now % FIELD_TICKS < 15
}

/// Explicit coverage of one projection. `false` never means safe: missing
/// facts remain Unknown with the maps/graph left empty or partial.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct IntelCoverage {
    /// Bounded tile-centre scan completed without a read error.
    pub cells_complete: bool,
    /// Own scan and current-visible contact scan completed.
    pub sources_complete: bool,
    /// A bounded scan/query ceiling or fuel floor stopped work early; missing
    /// cells/contacts stay Unknown and must not be treated as absent.
    pub budget_limited: bool,
    /// `CellVisible` (403) capability responded on at least one probed cell;
    /// false (old Host/Unsupported) leaves Visible empty (`Revealed` is only
    /// memory).
    pub fresh_sight: bool,
    /// At least one exact positive `GroundWalkable` (404) cell witness was
    /// read under fresh-visible + in-playfield. False on old Host/Unsupported
    /// or when every probed visible cell was non-walkable/unknown.
    pub ground_facts: bool,
    /// Host exposes a separate cell-to-cell ground reach witness
    /// (`can_reach(Normal)` equivalent, e.g. same valid Normal zone id).
    /// Currently false (no GroundReachBetween ABI): `ground_links` stays
    /// empty/Unknown even when every raster cell is fresh-visible and
    /// `GroundWalkable Ok(true)`. Walkability is per-cell `PathGrid` state
    /// (water/bridge deck may be walkable) and does not imply Normal zone
    /// connectivity; adjacency/walkability is never promoted to reach.
    pub ground_reach: bool,
    /// Zone-grid availability carried into `KnownIntelWitness::zone_grid`.
    pub zone_grid: bool,
}

impl IntelCoverage {
    /// Scan completeness gate used before replacing a previous shadow
    /// snapshot. Includes fresh_sight so a Host without CellVisible(403)
    /// cannot overwrite a good snapshot with an all-Unknown projection.
    pub(super) fn is_complete(self) -> bool {
        self.cells_complete && self.sources_complete && !self.budget_limited && self.fresh_sight
    }
}

/// One visible hostile row with owned weapon storage so it can outlive the
/// rule reads that produced it and be borrowed as `HostileSource<'_>`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct HostileRow {
    pub cell: (u16, u16),
    pub type_known: bool,
    pub building: bool,
    pub operational: bool,
    pub gunner: bool,
    pub weapon_record_count: usize,
    pub occupied_reach: Option<i32>,
    pub occupied_unknown: bool,
    pub operational_unknown: bool,
    pub complex_modes: ComplexWeaponModes,
    pub weapons: Vec<Option<ObservedWeapon>>,
}

impl HostileRow {
    fn source(&self) -> HostileSource<'_> {
        HostileSource {
            cell: self.cell,
            type_known: self.type_known,
            building: self.building,
            operational: self.operational,
            gunner: self.gunner,
            weapon_record_count: self.weapon_record_count,
            occupied_reach: self.occupied_reach,
            occupied_unknown: self.occupied_unknown,
            operational_unknown: self.operational_unknown,
            complex_modes: self.complex_modes,
            weapons: &self.weapons,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct IntelProjection {
    pub extent: (u16, u16),
    pub witness: KnownIntelWitness,
    pub own: Vec<OwnSource>,
    pub hostile: Vec<HostileRow>,
    pub coverage: IntelCoverage,
}

impl IntelProjection {
    pub(super) fn hostile_sources(&self) -> Vec<HostileSource<'_>> {
        self.hostile.iter().map(HostileRow::source).collect()
    }

    /// True only when the bounded scan completed and fresh CellVisible sight
    /// responded. Host must skip observe when false, preserving the previous
    /// complete snapshot (or leaving None/Unknown on first failure).
    pub(super) fn is_complete(&self) -> bool {
        self.coverage.is_complete()
    }
}

/// Pure, testable facts for one projection. The host scan fills only facts
/// it has positively observed; tests can build this without any host access.
#[derive(Clone, Debug, Default)]
pub(super) struct HostIntelFacts {
    pub extent: (u16, u16),
    pub visible: BTreeSet<(u16, u16)>,
    pub explored: BTreeSet<(u16, u16)>,
    pub known_ground: BTreeSet<(u16, u16)>,
    pub known_water: BTreeSet<(u16, u16)>,
    pub ground_links: BTreeSet<((u16, u16), (u16, u16))>,
    pub water_links: BTreeSet<((u16, u16), (u16, u16))>,
    pub own: Vec<OwnSource>,
    pub hostile: Vec<HostileRow>,
    pub probes_budget: usize,
    pub zone_grid: bool,
    pub coverage: IntelCoverage,
}

/// Project facts into the witness without widening anything: hidden cells
/// are never added by the witness; passable cells/links require current
/// visibility; ground facts are accepted only when `coverage.ground_facts`
/// positively reports an exact host witness; explored memory stays memory.
pub(super) fn project_from_facts(facts: HostIntelFacts) -> Option<IntelProjection> {
    if Layout::new(facts.extent).is_none() {
        return None;
    }
    let visible = facts.visible;
    let explored: BTreeSet<_> = facts.explored.difference(&visible).copied().collect();
    let fresh_sight = facts.coverage.fresh_sight;
    let ground_enabled = facts.coverage.ground_facts && fresh_sight;
    let known_ground: BTreeSet<_> = if ground_enabled {
        facts.known_ground.intersection(&visible).copied().collect()
    } else {
        BTreeSet::new()
    };
    let known_water: BTreeSet<_> = if fresh_sight {
        facts.known_water.intersection(&visible).copied().collect()
    } else {
        BTreeSet::new()
    };
    let ground_links: BTreeSet<_> = if ground_enabled && facts.coverage.ground_reach {
        facts
            .ground_links
            .into_iter()
            .filter_map(|(a, b)| {
                let (a, b) = if a <= b { (a, b) } else { (b, a) };
                (known_ground.contains(&a) && known_ground.contains(&b)).then_some((a, b))
            })
            .collect()
    } else {
        BTreeSet::new()
    };
    let water_links: BTreeSet<_> = if fresh_sight {
        facts
            .water_links
            .into_iter()
            .filter_map(|(a, b)| {
                let (a, b) = if a <= b { (a, b) } else { (b, a) };
                (known_water.contains(&a) && known_water.contains(&b)).then_some((a, b))
            })
            .collect()
    } else {
        BTreeSet::new()
    };
    let mut coverage = facts.coverage;
    coverage.zone_grid = facts.zone_grid;
    let witness = KnownIntelWitness {
        visible,
        explored,
        known_ground,
        known_water,
        ground_links,
        water_links,
        probes_budget: facts.probes_budget.min(GRAPH_PROBES),
        zone_grid: facts.zone_grid,
    };
    Some(IntelProjection {
        extent: facts.extent,
        witness,
        own: facts.own,
        hostile: facts.hostile,
        coverage,
    })
}

fn query_available(queries: &mut usize, floor: i32) -> bool {
    if *queries >= INTEL_QUERY_BUDGET || client::budget_left() < floor {
        return false;
    }
    *queries += 1;
    true
}

/// Map a visible building's UnderConstruction read to (operational, unknown).
/// Read error or a non-positive hp is explicitly unknown, never "not
/// operational" and never silently disarmed.
fn operational_from_read(hp: i64, read: Result<i64, ()>) -> (bool, bool) {
    if hp <= 0 {
        return (false, true);
    }
    match read {
        Ok(0) => (true, false),
        Ok(_) => (false, false),
        Err(_) => (false, true),
    }
}

/// Map a visible building's occupied_reach read to (value, unknown). Foreign
/// own-only refusal is explicit unknown, never assumed zero occupied weapons.
fn occupied_from_read(read: Result<i64, ()>) -> (Option<i32>, bool) {
    match read {
        Ok(v) => match i32::try_from(v.max(0)) {
            Ok(reach) => (Some(reach), false),
            Err(_) => (None, true),
        },
        Err(_) => (None, true),
    }
}

#[derive(Clone, Debug, Default)]
struct TypeIntel {
    type_known: bool,
    gunner: bool,
    complex_modes: ComplexWeaponModes,
    weapons: Vec<Option<ObservedWeapon>>,
    record_count: usize,
    complete: bool,
}

fn no_weapon(w: &str) -> bool {
    w.is_empty() || w.eq_ignore_ascii_case("none") || w.eq_ignore_ascii_case("<none>")
}

fn weapon_names(name: &str, gunner: bool, complete: &mut bool) -> Option<Vec<String>> {
    let turret = match super::aux_production::integer(name, "TurretCount", 0) {
        Some(v) => v,
        None => {
            *complete = false;
            return None;
        }
    };
    let mut out = Vec::new();
    if gunner {
        // Enemy gunner active-slot facts are not exposed. Do not borrow a
        // static slot range: the caller emits only an UNRESOLVED zero-range
        // marker for the unknown occupied weapon instead.
        *complete = false;
        return Some(out);
    }
    if turret > 0 {
        let count = match super::aux_production::integer(name, "WeaponCount", 0) {
            Some(v) if (1..=MAX_WEAPON_SLOTS as i32).contains(&v) => v as usize,
            _ => {
                *complete = false;
                return None;
            }
        };
        for i in 0..count {
            match rule(name, &format!("Weapon{}", i + 1)) {
                Some(w) if !no_weapon(&w) => out.push(w),
                Some(_) => {}
                None => {
                    *complete = false;
                    return None;
                }
            }
        }
    } else {
        for key in ["Primary", "Secondary"] {
            match rule(name, key) {
                Some(w) if !no_weapon(&w) => out.push(w),
                Some(_) => {}
                None => {
                    *complete = false;
                    return None;
                }
            }
        }
    }
    Some(out)
}

fn type_intel(ty: i64, floor: i32) -> TypeIntel {
    let Some(name) = super::aux_production::name(ty) else {
        return TypeIntel::default();
    };
    let mut complete = true;
    let gunner = match super::aux_production::flag(&name, "Gunner", false) {
        Some(v) => v,
        None => {
            complete = false;
            false
        }
    };
    let (open_topped, bunker, deploy_fire, spawns) = {
        let mut mode = |key: &str| match super::aux_production::flag(&name, key, false) {
            Some(v) => v,
            None => {
                complete = false;
                true
            }
        };
        let open_topped = mode("OpenTopped");
        let bunker = mode("Bunker");
        let deploy_fire = mode("DeployFire") || mode("DeployToFire");
        let spawns = match rule(&name, "Spawns") {
            Some(v) => !v.is_empty(),
            None => {
                complete = false;
                true
            }
        };
        (open_topped, bunker, deploy_fire, spawns)
    };
    let complex_modes = ComplexWeaponModes {
        open_topped,
        bunker,
        deploy_fire,
        spawns,
    };
    let names = weapon_names(&name, gunner, &mut complete);
    let weapons_unavailable = names.is_none();
    let record_count = if gunner { 1 } else { names.as_ref().map_or(0, |v| v.len()) };
    let mut weapons = Vec::new();
    if gunner {
        weapons.push(Some(ObservedWeapon {
            range_cells: 0,
            effect: WeaponEffect::Other,
            projectile: None,
        }));
    } else if let Some(names) = names {
        for gun in names.into_iter().take(MAX_WEAPON_SLOTS) {
            if client::budget_left() < floor {
                complete = false;
                weapons.push(None);
                continue;
            }
            let Some(w) = super::aux_production::weapon(&gun) else {
                complete = false;
                weapons.push(None);
                continue;
            };
            match client::get(w, Prop::Range) {
                Ok(raw) => match i32::try_from(raw) {
                    Ok(range) => {
                        let range_cells = range.max(0).saturating_add(255) / 256;
                        weapons.push(Some(ObservedWeapon {
                            range_cells,
                            effect: WeaponEffect::Other,
                            projectile: None,
                        }));
                    }
                    Err(_) => {
                        complete = false;
                        weapons.push(None);
                    }
                },
                Err(_) => {
                    complete = false;
                    weapons.push(None);
                }
            }
        }
    }
    TypeIntel {
        type_known: true,
        gunner,
        complex_modes: if !gunner && weapons_unavailable {
            ComplexWeaponModes {
                open_topped: true,
                bunker: true,
                deploy_fire: true,
                spawns: true,
            }
        } else {
            complex_modes
        },
        weapons,
        record_count,
        complete,
    }
}

/// Build one legal bounded projection. Returns None when the map extent is
/// unavailable / invalid (old Host) or fuel is below the adapter floor: no
/// witness is invented and no hidden state is read.
pub(super) fn project(me: House, f: &HostSnapshot) -> Option<IntelProjection> {
    let extent = crate::adapter_facts::map_extent().ok()?;
    if extent.0 == 0 || extent.1 == 0 {
        return None;
    }
    let layout = Layout::new(extent)?;
    let floor = if AUTONOMOUS {
        FIND_RESERVE.saturating_add(INTEL_FLOOR_EXTRA)
    } else {
        MIN_BUDGET
    };
    if client::budget_left() < floor {
        return None;
    }
    let mut facts = HostIntelFacts {
        extent,
        probes_budget: GRAPH_PROBES,
        ..Default::default()
    };
    let mut queries = 0usize;
    let mut budget_limited = false;
    let mut cells_complete = true;
    let mut sources_complete = true;
    let cell_visible_cap = crate::adapter_facts::cell_visible_available();
    let ground_walkable_cap = cell_visible_cap && crate::adapter_facts::ground_walkable_available();
    let mut saw_cell_visible_result = false;

    // Own sources: every snapshot own handle is an observed own object.
    for &raw in f.own_handles.iter().take(MAX_SOURCES) {
        if !query_available(&mut queries, floor) {
            budget_limited = true;
            sources_complete = false;
            break;
        }
        let unit = Techno(raw);
        let Ok(cell_raw) = client::get(unit, Prop::Cell) else {
            sources_complete = false;
            continue;
        };
        let cell = Cell(cell_raw);
        if cell.0 == NO_HANDLE {
            sources_complete = false;
            continue;
        }
        let at = (cell.x(), cell.y());
        if layout.tile(at).is_none() {
            sources_complete = false;
            continue;
        }
        if !query_available(&mut queries, floor) {
            budget_limited = true;
            sources_complete = false;
            break;
        }
        let building = match client::get(unit, Prop::Category) {
            Ok(category) => category == Category::Building as i64,
            Err(_) => {
                sources_complete = false;
                false
            }
        };
        facts.own.push(OwnSource { cell: at, building });
    }
    if f.own_handles.len() > MAX_SOURCES {
        sources_complete = false;
    }

    // Currently visible enemies: reuse the existing legal visible-only scan.
    match super::front::contacts(me) {
        Some((land, complete, air, sea)) => {
            if !complete {
                sources_complete = false;
            }
            let mut rows: BTreeMap<i64, (i64, i64, (u16, u16), bool)> = BTreeMap::new();
            for c in land {
                rows.insert(c.target, (c.ty, c.hp, c.xy, c.building));
            }
            for c in air {
                rows.insert(c.id, (c.ty, c.hp, c.at.xy, false));
            }
            for c in sea {
                if c.seen == f.now {
                    rows.insert(
                        c.id,
                        (c.ty, i64::try_from(c.hp).unwrap_or(i64::MAX), c.xy, false),
                    );
                }
            }
            let mut cache: BTreeMap<i64, TypeIntel> = BTreeMap::new();
            for (id, (ty, hp, at, building)) in rows {
                if layout.tile(at).is_none() {
                    sources_complete = false;
                    continue;
                }
                if !query_available(&mut queries, floor) {
                    budget_limited = true;
                    sources_complete = false;
                    break;
                }
                let intel = cache
                    .entry(ty)
                    .or_insert_with(|| type_intel(ty, floor));
                if !intel.complete {
                    sources_complete = false;
                }
                let operative = if building {
                    if hp <= 0 {
                        sources_complete = false;
                        (false, true)
                    } else {
                        let read = client::get(Techno(id), Prop::UnderConstruction)
                            .map_err(|_| ());
                        let (operative, unknown) = operational_from_read(hp, read);
                        if unknown {
                            sources_complete = false;
                        }
                        (operative, unknown)
                    }
                } else {
                    (true, false)
                };
                let (operative, operational_unknown) = operative;
                let (occupied_reach, occupied_unknown) = if building {
                    occupied_from_read(
                        crate::adapter_facts::occupied_reach(Techno(id)).map_err(|_| ()),
                    )
                } else {
                    (None, false)
                };
                facts.hostile.push(HostileRow {
                    cell: at,
                    type_known: intel.type_known,
                    building,
                    operational: operative,
                    gunner: intel.gunner,
                    weapon_record_count: intel.record_count,
                    occupied_reach,
                    occupied_unknown,
                    operational_unknown,
                    complex_modes: intel.complex_modes,
                    weapons: intel.weapons.clone(),
                });
            }
        }
        None => {
            sources_complete = false;
        }
    }

    // Tile-centre knowledge: Revealed is own-house memory (Explored);
    // CellVisible (403) is live current seat sight (Visible). Old Host or
    // Unsupported capability leaves Visible empty (fresh_sight=false) and
    // never promotes Revealed memory to Visible.
    'centers: for y in 0..layout.height {
        for x in 0..layout.width {
            let center = layout.center(x, y);
            if !query_available(&mut queries, floor) {
                budget_limited = true;
                cells_complete = false;
                break 'centers;
            }
            let handle = Cell::at(center.0, center.1);
            let mut visible = false;
            if cell_visible_cap {
                if !query_available(&mut queries, floor) {
                    budget_limited = true;
                    cells_complete = false;
                    break 'centers;
                }
                match crate::adapter_facts::cell_visible(handle) {
                    Ok(value) => {
                        saw_cell_visible_result = true;
                        visible = value;
                    }
                    Err(_) => {
                        cells_complete = false;
                    }
                }
            }
            if visible {
                facts.visible.insert(center);
                continue;
            }
            if !query_available(&mut queries, floor) {
                budget_limited = true;
                cells_complete = false;
                break 'centers;
            }
            match client::get(handle, Prop::Revealed) {
                Ok(1) => {
                    facts.explored.insert(center);
                }
                Ok(_) => {}
                Err(_) => {
                    cells_complete = false;
                }
            }
        }
    }

    // Graph cell witnesses on adjacent tile-centre legs whose endpoints are
    // fresh Visible. Every raster cell must be CellVisible Ok(true) and in
    // the playfield. GroundWalkable Ok(true) then fills known_ground; a
    // GroundWalkable error/negative simply omits the cell (Unknown). There is
    // no GroundReachBetween witness, so ground_links stays empty: walkability
    // and adjacency are never promoted to reachability. Even a fully visible
    // walkable raster corridor is insufficient for `can_reach(Normal)`:
    // GroundWalkable is `PathGrid::is_walkable` (water/bridge deck cells are
    // walkable by design), while native reach compares ZoneGrid zone ids and
    // base zone adjacency split at level gaps/zone classes. Water cells also
    // require Passable.Float Ok(1) + BridgeDeck Ok(0); Zone.Water equality
    // (water_connected Ok(true)) supplies the separate water link.
    if cell_visible_cap && !budget_limited {
        let mut known_ground: BTreeSet<(u16, u16)> = BTreeSet::new();
        let mut known_water: BTreeSet<(u16, u16)> = BTreeSet::new();
        let mut water_links: BTreeSet<((u16, u16), (u16, u16))> = BTreeSet::new();
        let mut legs: Vec<((u16, u16), (u16, u16))> = Vec::new();
        for y in 0..layout.height {
            for x in 0..layout.width {
                let a = layout.center(x, y);
                if !facts.visible.contains(&a) {
                    continue;
                }
                for (nx, ny) in [(x + 1, y), (x, y + 1)] {
                    if nx >= layout.width || ny >= layout.height {
                        continue;
                    }
                    let b = layout.center(nx, ny);
                    if facts.visible.contains(&b) {
                        legs.push((a, b));
                    }
                }
            }
        }
        'legs: for (a, b) in legs {
            let steps = a.0.abs_diff(b.0).max(a.1.abs_diff(b.1));
            let mut water_cells = Vec::with_capacity(steps as usize + 1);
            let mut water_ok = true;
            let mut leg_visible = true;
            for step in 0..=steps {
                let cell = (
                    a.0 + if b.0 > a.0 { step } else { 0 },
                    a.1 + if b.1 > a.1 { step } else { 0 },
                );
                if !query_available(&mut queries, floor) {
                    budget_limited = true;
                    cells_complete = false;
                    break 'legs;
                }
                let handle = Cell::at(cell.0, cell.1);
                match crate::adapter_facts::cell_visible(handle) {
                    Ok(true) => {
                        saw_cell_visible_result = true;
                        facts.visible.insert(cell);
                    }
                    Ok(false) => {
                        saw_cell_visible_result = true;
                        leg_visible = false;
                        break;
                    }
                    Err(_) => {
                        cells_complete = false;
                        leg_visible = false;
                        break;
                    }
                }
                if !query_available(&mut queries, floor) {
                    budget_limited = true;
                    cells_complete = false;
                    break 'legs;
                }
                match crate::adapter_facts::is_cell_in_playfield(handle) {
                    Ok(true) => {}
                    Ok(false) => {
                        leg_visible = false;
                        break;
                    }
                    Err(_) => {
                        cells_complete = false;
                        leg_visible = false;
                        break;
                    }
                }
                if ground_walkable_cap {
                    if !query_available(&mut queries, floor) {
                        budget_limited = true;
                        cells_complete = false;
                        break 'legs;
                    }
                    match crate::adapter_facts::ground_walkable(handle) {
                        Ok(true) => {
                            known_ground.insert(cell);
                        }
                        Ok(false) => {}
                        Err(_) => {
                            cells_complete = false;
                        }
                    }
                }
                if water_ok {
                    if !query_available(&mut queries, floor) {
                        budget_limited = true;
                        cells_complete = false;
                        break 'legs;
                    }
                    match client::get(handle, Prop::Passable_Float) {
                        Ok(1) => {}
                        Ok(_) => {
                            water_ok = false;
                        }
                        Err(_) => {
                            cells_complete = false;
                            water_ok = false;
                        }
                    }
                    if water_ok {
                        if !query_available(&mut queries, floor) {
                            budget_limited = true;
                            cells_complete = false;
                            break 'legs;
                        }
                        match client::get(handle, Prop::BridgeDeck) {
                            Ok(0) => water_cells.push(cell),
                            Ok(_) => {
                                water_ok = false;
                            }
                            Err(_) => {
                                cells_complete = false;
                                water_ok = false;
                            }
                        }
                    }
                }
            }
            if leg_visible
                && water_ok
                && crate::adapter_facts::water_connected(
                    Cell::at(a.0, a.1),
                    Cell::at(b.0, b.1),
                ) == Ok(true)
            {
                for cell in water_cells {
                    known_water.insert(cell);
                }
                let pair = if a <= b { (a, b) } else { (b, a) };
                water_links.insert(pair);
            }
        }
        facts.known_ground = known_ground;
        facts.known_water = known_water;
        facts.water_links = water_links;
    }

    let has_ground_grid = crate::adapter_facts::has_ground_grid() == Ok(true);
    let can_reach = crate::adapter_facts::can_reach_by_available();
    let any_graph_cell = !facts.known_ground.is_empty()
        || !facts.known_water.is_empty()
        || !facts.ground_links.is_empty()
        || !facts.water_links.is_empty();
    let zone_grid = any_graph_cell && (has_ground_grid || can_reach || !facts.water_links.is_empty());
    facts.zone_grid = zone_grid;
    facts.coverage = IntelCoverage {
        cells_complete,
        sources_complete,
        budget_limited,
        fresh_sight: cell_visible_cap && saw_cell_visible_result,
        ground_facts: !facts.known_ground.is_empty(),
        ground_reach: false,
        zone_grid,
    };
    project_from_facts(facts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use skylyn::ra2::l0::intelligence_policy::{
        build_field, ComplexWeaponModes, HostileSource, ObservedWeapon, OwnSource, TileKnowledge,
        WeaponEffect, FRIENDLY, GROUND, HOSTILE_ASSET, OWN_ASSET, UNRESOLVED,
    };
    use skylyn::ra2::runtime::front::intel::IntelShadow;

    fn own(cell: (u16, u16), building: bool) -> OwnSource {
        OwnSource { cell, building }
    }

    fn hostile_row(cell: (u16, u16), range: i32) -> HostileRow {
        HostileRow {
            cell,
            type_known: true,
            building: false,
            operational: true,
            gunner: false,
            weapon_record_count: 1,
            occupied_reach: None,
            occupied_unknown: false,
            operational_unknown: false,
            complex_modes: ComplexWeaponModes::default(),
            weapons: vec![Some(ObservedWeapon {
                range_cells: range,
                effect: WeaponEffect::Other,
                projectile: None,
            })],
        }
    }

    #[test]
    fn legal_own_visible_witness_projects_without_leaking_hidden_cells() {
        let mut facts = HostIntelFacts {
            extent: (24, 16),
            probes_budget: 100,
            zone_grid: true,
            ..Default::default()
        };
        facts.visible.insert((4, 4));
        facts.explored.insert((12, 4));
        // A hidden cell listed in a caller-supplied set must not become a
        // ground witness unless it is also currently visible.
        for x in 4..=12 {
            facts.known_ground.insert((x, 4));
        }
        facts.ground_links.insert(((4, 4), (12, 4)));
        facts.coverage = IntelCoverage {
            cells_complete: true,
            sources_complete: true,
            budget_limited: false,
            fresh_sight: true,
            ground_facts: true,
            ground_reach: false,
            zone_grid: true,
        };
        facts.own.push(own((4, 4), true));
        facts.hostile.push(hostile_row((4, 4), 3));
        let projection = project_from_facts(facts).expect("projection");
        assert!(projection.witness.visible.contains(&(4, 4)));
        assert!(projection.witness.explored.contains(&(12, 4)));
        assert!(!projection.witness.explored.contains(&(4, 4)));
        assert!(projection.witness.known_ground.contains(&(4, 4)));
        assert!(!projection.witness.known_ground.contains(&(8, 4)));
        assert!(projection.witness.ground_links.is_empty());
        let hostile = projection.hostile_sources();
        let snapshot = build_field(
            300,
            projection.extent,
            &projection.own,
            &hostile,
            &projection.witness,
        )
        .expect("field");
        let visible_tile = snapshot.field.at((4, 4)).expect("tile");
        assert_eq!(visible_tile[FRIENDLY], 1);
        assert_eq!(visible_tile[OWN_ASSET], 1);
        let unresolved = snapshot.field.at((4, 4)).expect("tile")[UNRESOLVED];
        assert!(unresolved >= 1);
        assert_eq!(snapshot.field.knowledge_at((4, 4)), Some(TileKnowledge::Visible));
        assert_eq!(snapshot.field.knowledge_at((12, 4)), Some(TileKnowledge::Explored));
        assert_eq!(snapshot.field.knowledge_at((20, 4)), Some(TileKnowledge::Unknown));
        assert!(snapshot.field.at((20, 4)).expect("tile").iter().all(|&v| v == 0));
        assert!(snapshot.graph.is_unknown());
        assert!(snapshot.graph.ground_unknown);
        assert_eq!(snapshot.graph.probes, 0);
        assert!(snapshot.graph.ground.is_empty());
    }

    #[test]
    fn revealed_memory_is_never_marked_as_current_visibility() {
        let mut facts = HostIntelFacts {
            extent: (16, 8),
            probes_budget: 100,
            ..Default::default()
        };
        facts.explored.insert((4, 4));
        facts.explored.insert((12, 4));
        facts.coverage = IntelCoverage {
            cells_complete: true,
            sources_complete: true,
            budget_limited: false,
            fresh_sight: false,
            ground_facts: false,
            ground_reach: false,
            zone_grid: false,
        };
        let projection = project_from_facts(facts).expect("projection");
        assert!(projection.witness.visible.is_empty());
        assert!(projection.witness.explored.contains(&(4, 4)));
        assert!(!projection.coverage.fresh_sight);
        assert!(!projection.witness.zone_grid);
        let snapshot = build_field(
            7,
            projection.extent,
            &projection.own,
            &[],
            &projection.witness,
        )
        .expect("field");
        assert_eq!(snapshot.field.knowledge_at((4, 4)), Some(TileKnowledge::Explored));
        assert!(snapshot.graph.is_unknown());
        assert!(snapshot.graph.budget_exhausted);
        assert_eq!(snapshot.graph.probes, 0);
    }

    #[test]
    fn old_host_missing_facts_stays_unknown() {
        assert!(project_from_facts(HostIntelFacts::default()).is_none());
        let facts = HostIntelFacts {
            extent: (16, 8),
            probes_budget: GRAPH_PROBES,
            ..Default::default()
        };
        let projection = project_from_facts(facts).expect("projection");
        assert!(projection.witness.visible.is_empty());
        assert!(projection.witness.explored.is_empty());
        assert!(projection.witness.known_ground.is_empty());
        assert!(projection.witness.known_water.is_empty());
        assert!(!projection.witness.zone_grid);
        assert_eq!(projection.coverage, IntelCoverage::default());
        let snapshot = build_field(
            15,
            projection.extent,
            &projection.own,
            &[],
            &projection.witness,
        )
        .expect("field");
        assert_eq!(snapshot.known_tiles, 0);
        assert_eq!(snapshot.field.knowledge_at((4, 4)), Some(TileKnowledge::Unknown));
        assert!(snapshot.graph.is_unknown());
        assert!(snapshot.graph.budget_exhausted);
        assert_eq!(snapshot.graph.probes, 0);
    }

    #[test]
    fn budget_limited_projection_is_explicit_and_partial() {
        let mut facts = HostIntelFacts {
            extent: (16, 8),
            probes_budget: 2,
            zone_grid: true,
            ..Default::default()
        };
        for x in 4..=12 {
            facts.visible.insert((x, 4));
            facts.known_ground.insert((x, 4));
        }
        facts.ground_links.insert(((4, 4), (12, 4)));
        facts.coverage = IntelCoverage {
            cells_complete: false,
            sources_complete: false,
            budget_limited: true,
            fresh_sight: true,
            ground_facts: true,
            ground_reach: true,
            zone_grid: true,
        };
        let projection = project_from_facts(facts).expect("projection");
        assert!(!projection.is_complete());
        assert!(projection.coverage.budget_limited);
        assert!(!projection.coverage.cells_complete);
        assert_eq!(projection.witness.probes_budget, 2);
        assert_eq!(projection.witness.known_ground.len(), 9);
        let snapshot = build_field(
            30,
            projection.extent,
            &projection.own,
            &[],
            &projection.witness,
        )
        .expect("field");
        assert!(snapshot.graph.witnessed);
        assert!(snapshot.graph.ground_witnessed);
        assert!(!snapshot.graph.ground_unknown);
        assert!(snapshot.graph.budget_exhausted);
        assert_eq!(snapshot.graph.probes, 2);
        assert!(snapshot.graph.ground.is_empty());
        assert!(!snapshot.truncated);
    }

    #[test]
    fn visible_water_leg_projects_a_witnessed_graph_edge() {
        let mut facts = HostIntelFacts {
            extent: (16, 8),
            probes_budget: 100,
            zone_grid: true,
            ..Default::default()
        };
        for x in 4..=12 {
            facts.visible.insert((x, 4));
            facts.known_water.insert((x, 4));
        }
        facts.known_water.insert((14, 4));
        facts.water_links.insert(((4, 4), (12, 4)));
        facts.water_links.insert(((12, 4), (14, 4)));
        facts.coverage = IntelCoverage {
            cells_complete: true,
            sources_complete: true,
            budget_limited: false,
            fresh_sight: true,
            ground_facts: false,
            ground_reach: false,
            zone_grid: true,
        };
        let projection = project_from_facts(facts).expect("projection");
        assert!(!projection.witness.known_water.contains(&(14, 4)));
        assert_eq!(projection.witness.water_links.len(), 1);
        let snapshot = build_field(
            40,
            projection.extent,
            &projection.own,
            &[],
            &projection.witness,
        )
        .expect("field");
        assert_eq!(snapshot.graph.water, vec![(0, 1)]);
        assert!(snapshot.graph.ground.is_empty());
        assert_eq!(snapshot.graph.probes, 9);
        assert!(!snapshot.graph.budget_exhausted);
        assert!(snapshot.graph.water_witnessed);
        assert!(!snapshot.graph.water_unknown);
        assert!(!snapshot.graph.ground_witnessed);
        assert!(snapshot.graph.ground_unknown);
    }

    #[test]
    fn unavailable_hostile_type_only_contributes_unresolved() {
        let mut facts = HostIntelFacts {
            extent: (16, 8),
            probes_budget: 100,
            ..Default::default()
        };
        facts.visible.insert((4, 4));
        facts.hostile.push(HostileRow {
            cell: (4, 4),
            type_known: false,
            building: false,
            operational: false,
            gunner: false,
            weapon_record_count: 0,
            occupied_reach: None,
            occupied_unknown: false,
            operational_unknown: false,
            complex_modes: ComplexWeaponModes::default(),
            weapons: vec![],
        });
        let projection = project_from_facts(facts).expect("projection");
        let hostile: Vec<HostileSource<'_>> = projection.hostile_sources();
        let snapshot = build_field(
            50,
            projection.extent,
            &projection.own,
            &hostile,
            &projection.witness,
        )
        .expect("field");
        let tile = snapshot.field.at((4, 4)).expect("tile");
        assert_eq!(tile[UNRESOLVED], 1);
        assert_eq!(tile[GROUND], 0);
    }

    #[test]
    fn ground_walkable_without_reach_link_never_infers_edge() {
        let mut facts = HostIntelFacts {
            extent: (16, 8),
            probes_budget: 100,
            zone_grid: true,
            ..Default::default()
        };
        for x in 4..=12 {
            facts.visible.insert((x, 4));
            facts.known_ground.insert((x, 4));
        }
        facts.coverage = IntelCoverage {
            cells_complete: true,
            sources_complete: true,
            budget_limited: false,
            fresh_sight: true,
            ground_facts: true,
            ground_reach: false,
            zone_grid: true,
        };
        let projection = project_from_facts(facts).expect("projection");
        assert_eq!(projection.witness.known_ground.len(), 9);
        assert!(projection.witness.ground_links.is_empty());
        assert!(projection.coverage.ground_facts);
        assert!(!projection.coverage.ground_reach);
        let snapshot = build_field(
            60,
            projection.extent,
            &projection.own,
            &[],
            &projection.witness,
        )
        .expect("field");
        assert!(snapshot.graph.is_unknown());
        assert!(snapshot.graph.ground_unknown);
        assert!(snapshot.graph.water_unknown);
        assert!(snapshot.graph.ground.is_empty());
        assert_eq!(snapshot.graph.probes, 0);
        assert!(snapshot.graph.budget_exhausted);
    }

    #[test]
    fn visible_walkable_raster_corridor_is_not_a_normal_ground_reach_witness() {
        let extent = (24, 16);
        let layout = Layout::new(extent).expect("layout");
        let a = layout.center(0, 0);
        let b = layout.center(1, 0);
        let mut facts = HostIntelFacts {
            extent,
            probes_budget: 100,
            zone_grid: true,
            ..Default::default()
        };
        // Every raster cell of the adjacent tile-centre leg is fresh visible
        // and GroundWalkable Ok(true): a complete visible walkable corridor.
        for x in a.0..=b.0 {
            facts.visible.insert((x, a.1));
            facts.known_ground.insert((x, a.1));
        }
        // Even a caller-supplied link is ignored without a separate Host
        // Normal-reach witness (ground_reach=false). GroundWalkable is only
        // PathGrid::is_walkable (water/bridge decks are walkable); native
        // can_reach(Normal) additionally needs equal valid ZoneGrid zone ids,
        // whose topology can split at level gaps/zone classes.
        facts.ground_links.insert((a, b));
        facts.coverage = IntelCoverage {
            cells_complete: true,
            sources_complete: true,
            budget_limited: false,
            fresh_sight: true,
            ground_facts: true,
            ground_reach: false,
            zone_grid: true,
        };
        let projection = project_from_facts(facts).expect("projection");
        assert_eq!(projection.witness.known_ground.len(), usize::from(b.0 - a.0) + 1);
        assert!(projection.witness.ground_links.is_empty());
        assert!(projection.coverage.ground_facts);
        assert!(!projection.coverage.ground_reach);
        let snapshot = build_field(
            66,
            projection.extent,
            &projection.own,
            &[],
            &projection.witness,
        )
        .expect("field");
        assert!(snapshot.graph.is_unknown());
        assert!(snapshot.graph.ground_unknown && snapshot.graph.water_unknown);
        assert!(!snapshot.graph.ground_witnessed && !snapshot.graph.water_witnessed);
        assert!(snapshot.graph.ground.is_empty());
        assert_eq!(snapshot.graph.probes, 0);
        assert!(snapshot.graph.budget_exhausted);
    }

    #[test]
    fn explicit_ground_reach_link_with_visible_walkable_cells_builds_edge() {
        let mut facts = HostIntelFacts {
            extent: (16, 8),
            probes_budget: 100,
            zone_grid: true,
            ..Default::default()
        };
        for x in 4..=12 {
            facts.visible.insert((x, 4));
            facts.known_ground.insert((x, 4));
        }
        facts.ground_links.insert(((4, 4), (12, 4)));
        facts.coverage = IntelCoverage {
            cells_complete: true,
            sources_complete: true,
            budget_limited: false,
            fresh_sight: true,
            ground_facts: true,
            ground_reach: true,
            zone_grid: true,
        };
        let projection = project_from_facts(facts).expect("projection");
        assert_eq!(projection.witness.ground_links.len(), 1);
        let snapshot = build_field(
            61,
            projection.extent,
            &projection.own,
            &[],
            &projection.witness,
        )
        .expect("field");
        assert_eq!(snapshot.graph.ground, vec![(0, 1)]);
        assert!(snapshot.graph.water.is_empty());
        assert_eq!(snapshot.graph.probes, 9);
        assert!(!snapshot.graph.budget_exhausted);
        assert!(snapshot.graph.ground_witnessed);
        assert!(!snapshot.graph.ground_unknown);
        assert!(!snapshot.graph.water_witnessed);
        assert!(snapshot.graph.water_unknown);
    }

    #[test]
    fn ground_walkable_negative_and_hidden_cells_block_edges() {
        // A fresh-visible cell whose GroundWalkable result is false/absent
        // (x=8 omitted from known_ground) blocks the leg even when a link
        // witness exists: walkability never stands in for unknown cells.
        let mut facts = HostIntelFacts {
            extent: (16, 8),
            probes_budget: 100,
            zone_grid: true,
            ..Default::default()
        };
        for x in 4..=12 {
            facts.visible.insert((x, 4));
            if x != 8 {
                facts.known_ground.insert((x, 4));
            }
        }
        facts.ground_links.insert(((4, 4), (12, 4)));
        facts.coverage = IntelCoverage {
            cells_complete: true,
            sources_complete: true,
            budget_limited: false,
            fresh_sight: true,
            ground_facts: true,
            ground_reach: true,
            zone_grid: true,
        };
        let projection = project_from_facts(facts).expect("projection");
        assert_eq!(projection.witness.known_ground.len(), 8);
        assert_eq!(projection.witness.ground_links.len(), 1);
        let snapshot = build_field(
            62,
            projection.extent,
            &projection.own,
            &[],
            &projection.witness,
        )
        .expect("field");
        assert!(snapshot.graph.witnessed);
        assert!(snapshot.graph.ground_witnessed);
        assert!(snapshot.graph.ground.is_empty());

        // A hidden endpoint (not fresh visible) is never admitted into the
        // witness; the link that depends on it is filtered as Unknown.
        let mut hidden = HostIntelFacts {
            extent: (16, 8),
            probes_budget: 100,
            zone_grid: true,
            ..Default::default()
        };
        for x in 4..=12 {
            hidden.known_ground.insert((x, 4));
            if x != 12 {
                hidden.visible.insert((x, 4));
            }
        }
        hidden.ground_links.insert(((4, 4), (12, 4)));
        hidden.coverage = IntelCoverage {
            cells_complete: true,
            sources_complete: true,
            budget_limited: false,
            fresh_sight: true,
            ground_facts: true,
            ground_reach: true,
            zone_grid: true,
        };
        let projection = project_from_facts(hidden).expect("projection");
        assert!(!projection.witness.known_ground.contains(&(12, 4)));
        assert!(projection.witness.ground_links.is_empty());
        let snapshot = build_field(
            63,
            projection.extent,
            &projection.own,
            &[],
            &projection.witness,
        )
        .expect("field");
        assert_eq!(snapshot.field.knowledge_at((12, 4)), Some(TileKnowledge::Unknown));
        assert!(snapshot.graph.is_unknown());
        assert!(snapshot.graph.ground_unknown);
        assert!(snapshot.graph.ground.is_empty());
    }

    #[test]
    fn old_host_unsupported_403_404_clears_ground_and_stays_unknown() {
        let mut facts = HostIntelFacts {
            extent: (16, 8),
            probes_budget: 100,
            zone_grid: true,
            ..Default::default()
        };
        // Caller still has memory/explored data and fabricated-looking cell
        // sets, but fresh sight and exact walkability are unavailable.
        for x in 4..=12 {
            facts.known_ground.insert((x, 4));
            facts.explored.insert((x, 4));
        }
        facts.ground_links.insert(((4, 4), (12, 4)));
        facts.coverage = IntelCoverage {
            cells_complete: true,
            sources_complete: true,
            budget_limited: false,
            fresh_sight: false,
            ground_facts: false,
            ground_reach: false,
            zone_grid: false,
        };
        let projection = project_from_facts(facts).expect("projection");
        assert!(projection.witness.visible.is_empty());
        assert!(projection.witness.known_ground.is_empty());
        assert!(projection.witness.ground_links.is_empty());
        assert!(!projection.coverage.fresh_sight);
        assert!(!projection.coverage.ground_facts);
        assert!(!projection.coverage.ground_reach);
        let snapshot = build_field(
            64,
            projection.extent,
            &projection.own,
            &[],
            &projection.witness,
        )
        .expect("field");
        assert_eq!(snapshot.field.knowledge_at((4, 4)), Some(TileKnowledge::Explored));
        assert!(snapshot.graph.is_unknown());
        assert!(snapshot.graph.ground_unknown);
        assert!(snapshot.graph.water_unknown);
        assert!(snapshot.graph.budget_exhausted);
        assert_eq!(snapshot.graph.probes, 0);
    }

    #[test]
    fn ground_walkable_all_negative_has_no_ground_facts_or_unknown_graph() {
        let mut facts = HostIntelFacts {
            extent: (16, 8),
            probes_budget: 100,
            ..Default::default()
        };
        for x in 4..=12 {
            facts.visible.insert((x, 4));
        }
        facts.coverage = IntelCoverage {
            cells_complete: true,
            sources_complete: true,
            budget_limited: false,
            fresh_sight: true,
            ground_facts: false,
            ground_reach: false,
            zone_grid: false,
        };
        let projection = project_from_facts(facts).expect("projection");
        assert!(projection.witness.visible.contains(&(4, 4)));
        assert!(projection.witness.known_ground.is_empty());
        assert!(!projection.coverage.ground_facts);
        assert!(!projection.coverage.ground_reach);
        let snapshot = build_field(
            65,
            projection.extent,
            &projection.own,
            &[],
            &projection.witness,
        )
        .expect("field");
        assert!(snapshot.field.knowledge_at((4, 4)) == Some(TileKnowledge::Visible));
        assert!(snapshot.graph.is_unknown());
        assert!(snapshot.graph.ground_unknown);
        assert!(snapshot.graph.water_unknown);
        assert!(snapshot.graph.budget_exhausted);
    }

    #[test]
    fn partial_projection_not_complete_and_shadow_gate_keeps_previous_snapshot() {
        let mut facts = HostIntelFacts {
            extent: (16, 8),
            probes_budget: 100,
            zone_grid: true,
            ..Default::default()
        };
        for x in 4..=12 {
            facts.visible.insert((x, 4));
            facts.known_ground.insert((x, 4));
        }
        facts.ground_links.insert(((4, 4), (12, 4)));
        facts.coverage = IntelCoverage {
            cells_complete: true,
            sources_complete: true,
            budget_limited: false,
            fresh_sight: true,
            ground_facts: true,
            ground_reach: true,
            zone_grid: true,
        };
        facts.own.push(own((4, 4), true));
        let complete = project_from_facts(facts).expect("complete projection");
        assert!(complete.is_complete());
        let mut shadow = IntelShadow::default();
        let hostile = complete.hostile_sources();
        assert!(shadow.observe(300, complete.extent, &complete.witness, &complete.own, &hostile));
        assert_eq!(shadow.snapshot().map(|s| s.field.tick), Some(300));

        let mut partial_facts = HostIntelFacts {
            extent: (16, 8),
            probes_budget: 100,
            ..Default::default()
        };
        partial_facts.visible.insert((4, 4));
        partial_facts.coverage = IntelCoverage {
            cells_complete: false,
            sources_complete: true,
            budget_limited: true,
            fresh_sight: true,
            ground_facts: false,
            ground_reach: false,
            zone_grid: false,
        };
        let partial = project_from_facts(partial_facts).expect("partial projection");
        assert!(!partial.is_complete());
        assert!(partial.coverage.budget_limited);
        assert!(!partial.coverage.cells_complete);
        // Host gate: incomplete/partial frames are skipped, preserving the old
        // complete shadow snapshot.
        if partial.is_complete() {
            let hostile = partial.hostile_sources();
            shadow.observe(600, partial.extent, &partial.witness, &partial.own, &hostile);
        }
        assert_eq!(shadow.at(), Some(300));
        let kept = shadow.snapshot().expect("kept complete snapshot");
        assert_eq!(kept.field.tick, 300);
        assert_eq!(kept.field.at((4, 4)).expect("tile")[FRIENDLY], 1);

        // Missing CellVisible capability (old Host) is also not complete.
        let unknown = project_from_facts(HostIntelFacts {
            extent: (16, 8),
            coverage: IntelCoverage {
                cells_complete: true,
                sources_complete: true,
                budget_limited: false,
                fresh_sight: false,
                ground_facts: false,
                ground_reach: false,
                zone_grid: false,
            },
            ..Default::default()
        })
        .expect("unknown projection");
        assert!(!unknown.is_complete());
        assert!(!unknown.coverage.fresh_sight);
    }

    #[test]
    fn hostile_unknown_occupancy_operational_and_none_slots_are_conservative() {
        let mut facts = HostIntelFacts {
            extent: (16, 8),
            probes_budget: 100,
            ..Default::default()
        };
        facts.visible.insert((4, 4));
        facts.hostile.push(HostileRow {
            cell: (4, 4),
            type_known: true,
            building: true,
            operational: false,
            gunner: false,
            weapon_record_count: 2,
            occupied_reach: None,
            occupied_unknown: true,
            operational_unknown: true,
            complex_modes: ComplexWeaponModes::default(),
            weapons: vec![None, None],
        });
        let projection = project_from_facts(facts).expect("projection");
        let hostile = projection.hostile_sources();
        assert!(hostile[0].occupied_unknown);
        assert!(hostile[0].operational_unknown);
        let snapshot = build_field(
            70,
            projection.extent,
            &projection.own,
            &hostile,
            &projection.witness,
        )
        .expect("field");
        let tile = snapshot.field.at((4, 4)).expect("tile");
        assert!(tile[UNRESOLVED] >= 1);
        assert_eq!(tile[HOSTILE_ASSET], 1);
        assert!(snapshot.unknown_sources >= 1);
        assert!(snapshot.unknown_weapon_slots >= 2);
        assert!(snapshot.truncated);
    }

    #[test]
    fn under_construction_error_and_occupied_refusal_are_explicit_unknown() {
        assert_eq!(operational_from_read(100, Err(())), (false, true));
        assert_eq!(operational_from_read(100, Ok(0)), (true, false));
        assert_eq!(operational_from_read(100, Ok(1)), (false, false));
        assert_eq!(operational_from_read(0, Ok(0)), (false, true));
        assert_eq!(occupied_from_read(Err(())), (None, true));
        assert_eq!(occupied_from_read(Ok(7)), (Some(7), false));
    }

}
