//! AP-ADV-06 Host projection for `avoid_invulnerable_assault`.
//!
//! Registered from `host/intel.rs` as `host::intel::invuln_avoid`. Only
//! legal seat facts are read: own objects/props, current visible hostile
//! objects (`seen_by(me)` + OnMap/Visible/Relation), `VisibleEnemyInvulnerable`
//! (376), public rules, legal `KnownGroundMap`/`CanReachBy` through
//! `mobility::known_ground_reach_with_host`, and playfield geometry. Hidden
//! objects, hidden timers/mechanisms, foreign rank/mods and occupant weapons
//! are never read. Unreadable facts stay `Fact::Unknown`.
use super::super::{aux_production, mobility, rule};
use super::super::*;
use skylyn::core::{ActorId, Domain, Fact, Tick};
use skylyn::ra2::runtime::front::intel::invuln_avoid::{
    InvulnAvoidEnemy, InvulnAvoidInput, InvulnAvoidUnit, SAFE_RADIUS, UNIT_RADIUS,
    candidate_cells, chebyshev_distance, enemy_qualifies, squared_distance,
};
use skylyn::ra2::runtime::front::rotation::Post;
use skylyn::ra2::runtime::{Asset, HostSnapshot, Role};
use skylyn::ra2::CellKey;
use vera20k_sdk::{Relation, Status};

const AVOID_FLOOR_EXTRA: i32 = 35_000;
const MAX_OWN_ROWS: usize = 128;
const MAX_ENEMY_ROWS: usize = 64;
/// Foreign rank/range modifiers cannot be read legally; the static envelope
/// carries the same conservative +4-cell margin as host/mobility::danger.
const THREAT_MARGIN: i32 = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ThreatRow {
    pub cell: (u16, u16),
    pub base_defense: Fact<bool>,
    pub reach_cells: Fact<i32>,
    pub dynamic_unknown: bool,
}

fn no_weapon(w: &str) -> bool {
    w.is_empty() || w.eq_ignore_ascii_case("none") || w.eq_ignore_ascii_case("<none>")
}

/// Legal static weapon slots for a type; Err means an unreadable rule or an
/// unknown modded weapon array, which must stay Unknown (never empty).
fn legal_weapon_names(name: &str) -> Result<Vec<String>, ()> {
    let turret = aux_production::integer(name, "TurretCount", 0).ok_or(())?;
    let mut out = Vec::new();
    if turret > 0 {
        let count = aux_production::integer(name, "WeaponCount", 0).ok_or(())?;
        if !(1..=64).contains(&count) {
            return Err(());
        }
        for i in 0..count {
            let weapon = rule(name, &format!("Weapon{}", i + 1)).ok_or(())?;
            if !no_weapon(&weapon) {
                out.push(weapon);
            }
        }
    } else {
        for key in ["Primary", "Secondary"] {
            let weapon = rule(name, key).ok_or(())?;
            if !no_weapon(&weapon) {
                out.push(weapon);
            }
        }
    }
    Ok(out)
}

fn weapon_damage_and_reach(weapon: &str) -> Result<Option<i32>, ()> {
    let w = aux_production::weapon(weapon).ok_or(())?;
    let damage = client::get(w, Prop::Damage).map_err(|_| ())?;
    let range = client::get(w, Prop::Range).map_err(|_| ())?;
    if damage <= 0 || range <= 0 {
        return Ok(None);
    }
    let range = i32::try_from(range).map_err(|_| ())?;
    Ok(Some(range.max(0).saturating_add(255) / 256))
}

/// Rule-derived combat flag: any readable Primary/Secondary/WeaponN slot
/// with Damage>0. Unknown reads stay Unknown and never authorize an order.
fn combat_fact(ty: i64) -> Fact<bool> {
    let Some(name) = aux_production::name(ty) else {
        return Fact::Unknown;
    };
    let Ok(weapons) = legal_weapon_names(&name) else {
        return Fact::Unknown;
    };
    if weapons.is_empty() {
        return Fact::Known(false);
    }
    let mut combat = false;
    for weapon in weapons {
        let Some(w) = aux_production::weapon(&weapon) else {
            return Fact::Unknown;
        };
        match client::get(w, Prop::Damage) {
            Ok(damage) if damage > 0 => combat = true,
            Ok(_) => {}
            Err(_) => return Fact::Unknown,
        }
    }
    Fact::Known(combat)
}

/// `unsafe_post` treats jumpjet/infantry/aircraft as fragile against all
/// visible guns; other units only need protection from enemy base defenses.
fn own_fragile_fact(ty: i64, category: i64) -> Fact<bool> {
    if category == Category::Infantry as i64 || category == Category::Aircraft as i64 {
        return Fact::Known(true);
    }
    let Some(name) = aux_production::name(ty) else {
        return Fact::Unknown;
    };
    match aux_production::flag(&name, "JumpJet", false) {
        Some(v) => Fact::Known(v),
        None => Fact::Unknown,
    }
}

/// Pure status mapping for VisibleEnemyInvulnerable(376): only a positive
/// `Ok(true)` means invulnerable. `Ok(false)` is Vulnerable; HIDDEN/Gone/
/// Unsupported/old Host stays Unknown and never triggers an avoid.
fn invulnerability_fact(fact: Result<bool, Status>) -> Fact<bool> {
    match fact {
        Ok(true) => Fact::Known(true),
        Ok(false) => Fact::Known(false),
        Err(_) => Fact::Unknown,
    }
}

/// Legal own-only evacuation eligibility for occupied/off-map units. A unit
/// inside a tank bunker, transport, passenger slot, parasite, deployed state
/// or off-map is positively not a movable own combat candidate; any unreadable
/// fact stays Unknown (never treated as safe/eligible).
fn occupancy_fact(
    tank_bunker: Result<Option<Techno>, Status>,
    passenger_count: Result<i64, Status>,
    transport: Result<i64, Status>,
    parasite: Result<i64, Status>,
    deployed: Result<i64, Status>,
    on_map: Result<i64, Status>,
) -> Fact<bool> {
    let mut unknown = false;
    match tank_bunker {
        Ok(Some(_)) => return Fact::Known(false),
        Ok(None) => {}
        Err(_) => unknown = true,
    }
    match passenger_count {
        Ok(v) if v > 0 => return Fact::Known(false),
        Ok(_) => {}
        Err(_) => unknown = true,
    }
    for read in [transport, parasite] {
        match read {
            Ok(v) if v != NO_HANDLE && v != 0 => return Fact::Known(false),
            Ok(_) => {}
            Err(_) => unknown = true,
        }
    }
    match deployed {
        Ok(0) => {}
        Ok(_) => return Fact::Known(false),
        Err(_) => unknown = true,
    }
    match on_map {
        Ok(1) => {}
        Ok(_) => return Fact::Known(false),
        Err(_) => unknown = true,
    }
    if unknown { Fact::Unknown } else { Fact::Known(true) }
}

/// Legal visible-hostile filter shared by the scan and pure tests. Own
/// handles, hidden/off-map/dead/ally/neutral objects are excluded.
fn enemy_identity_allowed(
    visible: i64,
    on_map: i64,
    health_percent: i64,
    relation: i64,
    own: bool,
) -> bool {
    !own
        && visible == 1
        && on_map == 1
        && health_percent > 0
        && relation == Relation::Enemy as i64
}

fn type_threat_facts(ty: i64, building: bool) -> (Fact<bool>, Fact<i32>, bool) {
    let Some(name) = aux_production::name(ty) else {
        return (
            if building { Fact::Unknown } else { Fact::Known(false) },
            Fact::Unknown,
            true,
        );
    };
    let base_defense = if building {
        match aux_production::flag(&name, "IsBaseDefense", false) {
            Some(v) => Fact::Known(v),
            None => Fact::Unknown,
        }
    } else {
        Fact::Known(false)
    };
    let mut dynamic_unknown = false;
    for key in ["Gunner", "OpenTopped", "DeployFire", "DeployToFire", "Bunker"] {
        match aux_production::flag(&name, key, false) {
            Some(true) => dynamic_unknown = true,
            Some(false) => {}
            None => dynamic_unknown = true,
        }
    }
    let reach_cells = match legal_weapon_names(&name) {
        Err(()) => Fact::Unknown,
        Ok(weapons) => {
            let mut max = 0i32;
            let mut unknown = false;
            for weapon in weapons {
                match weapon_damage_and_reach(&weapon) {
                    Ok(Some(reach)) => max = max.max(reach),
                    Ok(None) => {}
                    Err(()) => unknown = true,
                }
            }
            if unknown {
                Fact::Unknown
            } else if max > 0 {
                Fact::Known(max.saturating_add(THREAT_MARGIN))
            } else {
                Fact::Known(0)
            }
        }
    };
    (base_defense, reach_cells, dynamic_unknown)
}

fn threat_row(ty: i64, building: bool, cell: (u16, u16)) -> ThreatRow {
    let (base_defense, reach_cells, dynamic_unknown) = type_threat_facts(ty, building);
    ThreatRow {
        cell,
        base_defense,
        reach_cells,
        dynamic_unknown,
    }
}

/// Pure conservative `unsafe_post`: returns `Known(true)` when any currently
/// visible applicable threat covers `post` using native Chebyshev reach+1,
/// `Known(false)` only when every applicable threat is positively clear, and
/// `Unknown` when threat applicability/reach is unreadable. Psychic
/// controller coverage is not inferred here; callers may supply explicit
/// unsafe_post facts for that case (never guessed safe).
fn unsafe_post_fact(own: &InvulnAvoidUnit, post: (u16, u16), threats: &[ThreatRow]) -> Fact<bool> {
    let Some(fragile) = own.fragile.known().copied() else {
        return Fact::Unknown;
    };
    let mut unknown = false;
    for threat in threats {
        let base_defense = threat.base_defense.known().copied();
        let applies = match (fragile, base_defense) {
            (true, _) => true,
            (false, Some(true)) => true,
            (false, Some(false)) => false,
            _ => {
                unknown = true;
                continue;
            }
        };
        if !applies {
            continue;
        }
        if threat.dynamic_unknown {
            unknown = true;
            continue;
        }
        match threat.reach_cells.known() {
            Some(reach) if *reach > 0 => {
                if chebyshev_distance(post, threat.cell) <= *reach + 1 {
                    return Fact::Known(true);
                }
            }
            Some(_) => {}
            None => unknown = true,
        }
    }
    if unknown { Fact::Unknown } else { Fact::Known(false) }
}

fn projection_gate(budget_left: i32, own_pages: u16, stamp_current: bool) -> bool {
    stamp_current
        && own_pages > 0
        && budget_left >= crate::MIN_BUDGET.saturating_add(AVOID_FLOOR_EXTRA)
}

fn primary_base(assets: &[Asset]) -> Option<(u16, u16)> {
    let yard = assets.iter().filter(|a| a.role == Role::Yard).min_by_key(|a| a.id);
    let building = assets
        .iter()
        .filter(|a| matches!(a.role, Role::Building(_)))
        .min_by_key(|a| a.id);
    yard.or(building).map(|a| {
        let c = Cell(a.cell.0);
        (c.x(), c.y())
    })
}

fn cell_key(cell: (u16, u16)) -> CellKey {
    CellKey(Cell::at(cell.0, cell.1).0)
}

fn own_unit_eligible(own: &InvulnAvoidUnit) -> bool {
    own.controllable == Fact::Known(true)
        && own.combat == Fact::Known(true)
        && own.in_service == Fact::Known(false)
        && own.ordered_this_frame == Fact::Known(false)
        && own.committed_garrison == Fact::Known(false)
        && own.authorized == Fact::Known(true)
}

/// Pure Host admission check for a planned FallBack proposal. It binds the
/// exact opaque CellKey to the legal candidate cell map, requires the 12-ray
/// offset, safe/reachable facts and a live triggering visible invulnerable
/// non-building enemy >14 cells from the post.
fn admit_fallback_facts(
    frame: &InvulnAvoidInput,
    actor_native: i64,
    ty: i64,
    post: &Post,
    now: Tick,
) -> bool {
    if frame.at != now || !frame.coverage_complete {
        return false;
    }
    let Some(own) = frame
        .units
        .iter()
        .find(|u| u.actor.native == actor_native && u.ty == ty)
    else {
        return false;
    };
    if !own_unit_eligible(own) {
        return false;
    }
    if frame.cells.get(&post.xy).copied() != Some(post.cell) {
        return false;
    }
    if !candidate_cells(own.cell).contains(&post.xy) {
        return false;
    }
    if !frame
        .reach
        .get(&(own.actor, post.xy))
        .is_some_and(|fact| *fact == Fact::Known(true))
    {
        return false;
    }
    if !frame
        .unsafe_post
        .get(&(own.actor, post.xy))
        .is_some_and(|fact| *fact == Fact::Known(false))
    {
        return false;
    }
    frame.enemies.iter().any(|enemy| {
        enemy_qualifies(enemy)
            && squared_distance(own.cell, enemy.cell) <= UNIT_RADIUS * UNIT_RADIUS
            && squared_distance(post.xy, enemy.cell) > SAFE_RADIUS * SAFE_RADIUS
    })
}

/// Live Host admission for autonomous `Request::FallBack`: rechecks the legal
/// current projection, current own identity/cell, playfield and exact
/// `known_ground_reach_with_host` witness. No hidden state is queried.
pub(crate) fn admit_fallback(
    me: House,
    u: Techno,
    ty: i64,
    post: Post,
    frame: Option<&InvulnAvoidInput>,
    now: Tick,
) -> bool {
    let Some(frame) = frame else {
        return false;
    };
    if u.0 == NO_HANDLE
        || client::budget_left() < crate::MIN_BUDGET.saturating_add(15_000)
        || !admit_fallback_facts(frame, u.0, ty, &post, now)
    {
        return false;
    }
    let Some(own) = frame
        .units
        .iter()
        .find(|own| own.actor.native == u.0 && own.ty == ty)
    else {
        return false;
    };
    let live_occupancy = occupancy_fact(
        crate::adapter_facts::own_tank_bunker(u),
        client::get(u, Prop::PassengerCount),
        client::get(u, Prop::Transport),
        client::get(u, Prop::Parasite),
        client::get(u, Prop::Deployed),
        client::get(u, Prop::OnMap),
    );
    if live_occupancy != Fact::Known(true)
        || client::get(u, Prop::Owner) != Ok(me.0)
        || client::get(u, Prop::Type) != Ok(ty)
        || !client::get(u, Prop::HealthPercent).is_ok_and(|hp| hp > 0)
    {
        return false;
    }
    let Ok(raw) = client::get(u, Prop::Cell) else {
        return false;
    };
    if raw == NO_HANDLE {
        return false;
    }
    let current = Cell(raw);
    if (current.x(), current.y()) != own.cell {
        return false;
    }
    let handle = Cell::at(post.xy.0, post.xy.1);
    if crate::adapter_facts::is_cell_in_playfield(handle) != Ok(true) {
        return false;
    }
    mobility::known_ground_reach_with_host(
        u,
        ty,
        own.cell,
        post.xy,
        crate::MIN_BUDGET.saturating_add(15_000),
    )
    .known()
        == Some(true)
}

/// Live legal projection called after HostSnapshot assembly. Returns None on
/// old/stale/low-budget/incomplete-own gates; otherwise builds the bounded
/// own units, visible enemies, threat safety envelope and per-candidate legal
/// reach facts. Missing reach/safety facts stay absent/Unknown in the input
/// and planner never treats them as safe.
pub(crate) fn project(me: House, f: &HostSnapshot) -> Option<InvulnAvoidInput> {
    // Non-autonomous/manual seats own withdrawal/refusal; never project an
    // opt-in avoid-invulnerable FallBack input for them.
    if !f.autonomous {
        return None;
    }
    let stamp_current = f.stamp.tick == f.now;
    if !projection_gate(client::budget_left(), f.own_pages, stamp_current) {
        return None;
    }
    let mut input = InvulnAvoidInput {
        at: f.now,
        base: primary_base(&f.assets),
        coverage_complete: true,
        ..Default::default()
    };
    let mut own_rows = f.own_types.clone();
    own_rows.sort_by_key(|&(id, ty)| (id, ty));
    if own_rows.len() > MAX_OWN_ROWS {
        input.coverage_complete = false;
    }
    let mut combat_cache = std::collections::BTreeMap::new();
    let mut fragile_cache = std::collections::BTreeMap::new();
    for (id, ty) in own_rows.into_iter().take(MAX_OWN_ROWS) {
        if client::budget_left() < crate::MIN_BUDGET.saturating_add(20_000) {
            input.coverage_complete = false;
            break;
        }
        let u = Techno(id.native);
        let Ok(category) = client::get(u, Prop::Category) else {
            continue;
        };
        if category == Category::Building as i64 || category == Category::Projectile as i64 {
            continue;
        }
        if client::get(u, Prop::Owner) != Ok(me.0) {
            continue;
        }
        let occupancy = occupancy_fact(
            crate::adapter_facts::own_tank_bunker(u),
            client::get(u, Prop::PassengerCount),
            client::get(u, Prop::Transport),
            client::get(u, Prop::Parasite),
            client::get(u, Prop::Deployed),
            client::get(u, Prop::OnMap),
        );
        // Occupied/off-map/unknown evacuation facts never enter the candidate
        // set; Unknown is not promoted to a clear own combat unit.
        if occupancy != Fact::Known(true) {
            continue;
        }
        if client::get(u, Prop::Type) != Ok(ty) {
            continue;
        }
        if !client::get(u, Prop::HealthPercent).is_ok_and(|hp| hp > 0) {
            continue;
        }
        let Ok(raw_cell) = client::get(u, Prop::Cell) else {
            continue;
        };
        if raw_cell == NO_HANDLE {
            continue;
        }
        let current = Cell(raw_cell);
        let cell = (current.x(), current.y());
        let mut control_known = true;
        let mut control = true;
        match crate::adapter_facts::own_hand_control(u) {
            Ok(hand) => {
                control &= !hand.selected && hand.group == -1 && !hand.team_script_member;
            }
            Err(_) => control_known = false,
        }
        match crate::adapter_facts::controlled_by_foreign(u) {
            Ok(foreign) => control &= !foreign,
            Err(_) => control_known = false,
        }
        match client::get(u, Prop::IgnoreOrders) {
            Ok(v) => control &= v == 0,
            Err(_) => control_known = false,
        }
        match crate::adapter_facts::factory_handoff(u) {
            Ok(v) => control &= v.is_none(),
            Err(_) => control_known = false,
        }
        let name = aux_production::name(ty);
        if let Some(name) = name.as_deref() {
            match aux_production::flag(name, "Spawned", false) {
                Some(spawned) => control &= !spawned,
                None => control_known = false,
            }
        } else {
            control_known = false;
        }
        let combat = combat_cache
            .entry(ty)
            .or_insert_with(|| combat_fact(ty))
            .clone();
        let fragile = fragile_cache
            .entry((ty, category))
            .or_insert_with(|| own_fragile_fact(ty, category))
            .clone();
        let mission = client::get(u, Prop::Mission);
        let in_service = match mission {
            Ok(m) => Fact::Known(matches!(
                m,
                v if v == Mission::Capture as i64
                    || v == Mission::Enter as i64
                    || v == Mission::Eaten as i64
                    || v == Mission::Repair as i64
                    || v == Mission::Sabotage as i64
            )),
            Err(_) => Fact::Unknown,
        };
        let committed_garrison = match occupancy {
            Fact::Known(false) => Fact::Known(true),
            Fact::Known(true) if mission.is_ok() => Fact::Known(false),
            _ => Fact::Unknown,
        };
        input.units.push(InvulnAvoidUnit {
            actor: id,
            ty,
            cell,
            controllable: if control_known {
                Fact::Known(control)
            } else {
                Fact::Unknown
            },
            combat,
            in_service,
            // Host at snapshot time has not issued any Runtime order yet;
            // Runtime's planner enforces one pending/active avoid per actor.
            ordered_this_frame: Fact::Known(false),
            committed_garrison,
            authorized: Fact::Known(f.auth.permits(id, Domain::Forces)),
            fragile,
        });
    }
    let query = Find::objects()
        .seen_by(me)
        .where_prop(Prop::OnMap, Op::Eq, 1)
        .where_prop(Prop::Visible, Op::Eq, 1)
        .where_prop(Prop::HealthPercent, Op::Gt, 0)
        .where_prop(Prop::Relation, Op::Eq, Relation::Enemy as i64);
    let scan = pages::<24>(query, 2);
    if scan.incomplete.is_some() {
        input.coverage_complete = false;
    }
    if scan.handles.len() > MAX_ENEMY_ROWS {
        input.coverage_complete = false;
    }
    let mut threats = Vec::new();
    for raw in scan.handles.into_iter().take(MAX_ENEMY_ROWS) {
        if client::budget_left() < crate::MIN_BUDGET.saturating_add(25_000) {
            input.coverage_complete = false;
            break;
        }
        if f.own_handles.contains(&raw) || input.units.iter().any(|u| u.actor.native == raw) {
            continue;
        }
        let e = Techno(raw);
        let (Ok(visible), Ok(on_map), Ok(health_percent), Ok(relation)) = (
            client::get(e, Prop::Visible),
            client::get(e, Prop::OnMap),
            client::get(e, Prop::HealthPercent),
            client::get(e, Prop::Relation),
        ) else {
            input.coverage_complete = false;
            continue;
        };
        if !enemy_identity_allowed(visible, on_map, health_percent, relation, false) {
            continue;
        }
        let Ok(category) = client::get(e, Prop::Category) else {
            input.coverage_complete = false;
            continue;
        };
        let Ok(ty) = client::get(e, Prop::Type) else {
            input.coverage_complete = false;
            continue;
        };
        if ty == NO_HANDLE {
            input.coverage_complete = false;
            continue;
        }
        let Ok(raw_cell) = client::get(e, Prop::Cell) else {
            input.coverage_complete = false;
            continue;
        };
        if raw_cell == NO_HANDLE {
            continue;
        }
        let current = Cell(raw_cell);
        let cell = (current.x(), current.y());
        let building = category == Category::Building as i64;
        let invulnerable =
            invulnerability_fact(crate::adapter_facts::visible_enemy_invulnerable(e));
        input.enemies.push(InvulnAvoidEnemy {
            handle: raw,
            ty,
            cell,
            visible: Fact::Known(true),
            hostile: Fact::Known(true),
            building: Fact::Known(building),
            invulnerable,
        });
        threats.push(threat_row(ty, building, cell));
    }
    for unit in &input.units {
        for cell in candidate_cells(unit.cell) {
            input.cells.entry(cell).or_insert_with(|| cell_key(cell));
        }
    }
    let danger_cells: Vec<(u16, u16)> = input
        .enemies
        .iter()
        .filter(|enemy| enemy_qualifies(enemy))
        .map(|enemy| enemy.cell)
        .collect();
    if danger_cells.is_empty() {
        return Some(input);
    }
    let units = input.units.clone();
    for unit in &units {
        if !own_unit_eligible(unit) {
            continue;
        }
        let near = danger_cells.iter().any(|enemy| {
            squared_distance(unit.cell, *enemy) <= UNIT_RADIUS * UNIT_RADIUS
        });
        if !near {
            continue;
        }
        for cell in candidate_cells(unit.cell) {
            if client::budget_left() < crate::MIN_BUDGET.saturating_add(15_000) {
                break;
            }
            let safe = unsafe_post_fact(unit, cell, &threats);
            input.unsafe_post.insert((unit.actor, cell), safe.clone());
            if safe != Fact::Known(false) {
                continue;
            }
            let handle = Cell::at(cell.0, cell.1);
            if crate::adapter_facts::is_cell_in_playfield(handle) != Ok(true) {
                input.reach.insert((unit.actor, cell), Fact::Known(false));
                continue;
            }
            let reach = mobility::known_ground_reach_with_host(
                Techno(unit.actor.native),
                unit.ty,
                unit.cell,
                cell,
                crate::MIN_BUDGET.saturating_add(15_000),
            );
            input.reach.insert((unit.actor, cell), reach.fact());
        }
    }
    Some(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use skylyn::ra2::runtime::front::intel::invuln_avoid::{
        InvulnAvoidInput, InvulnAvoidPlanner, InvulnAvoidUnit,
    };

    fn known(value: bool) -> Fact<bool> {
        Fact::Known(value)
    }

    fn hunit(native: i64, cell: (u16, u16)) -> InvulnAvoidUnit {
        InvulnAvoidUnit {
            actor: ActorId {
                session: 1,
                native,
                incarnation: 1,
            },
            ty: 70,
            cell,
            controllable: known(true),
            combat: known(true),
            in_service: known(false),
            ordered_this_frame: known(false),
            committed_garrison: known(false),
            authorized: known(true),
            fragile: known(false),
        }
    }

    fn henemy(handle: i64, cell: (u16, u16)) -> InvulnAvoidEnemy {
        InvulnAvoidEnemy {
            handle,
            ty: 80,
            cell,
            visible: known(true),
            hostile: known(true),
            building: known(false),
            invulnerable: known(true),
        }
    }

    fn key(cell: (u16, u16)) -> CellKey {
        CellKey(1 + i64::from(cell.0) + 512 * i64::from(cell.1))
    }

    fn admission_frame(now: Tick) -> InvulnAvoidInput {
        let unit = hunit(7, (30, 30));
        let actor = unit.actor;
        let origin = unit.cell;
        let mut frame = InvulnAvoidInput {
            at: now,
            base: None,
            units: vec![unit],
            enemies: vec![henemy(9, (32, 30))],
            coverage_complete: true,
            ..Default::default()
        };
        for cell in candidate_cells(origin) {
            frame.cells.insert(cell, key(cell));
            frame.reach.insert((actor, cell), known(true));
            frame.unsafe_post.insert((actor, cell), known(false));
        }
        frame
    }

    #[test]
    fn invulnerability_fact_is_positive_only_and_never_unknown_false() {
        assert_eq!(invulnerability_fact(Ok(true)), Fact::Known(true));
        assert_eq!(invulnerability_fact(Ok(false)), Fact::Known(false));
        for err in [
            Status::Unsupported,
            Status::NotFound,
            Status::Gone,
            Status::Refused,
        ] {
            assert_eq!(invulnerability_fact(Err(err)), Fact::Unknown);
        }
    }

    #[test]
    fn occupancy_fact_rejects_bunker_passenger_transport_parasite_deployed_offmap_and_unknown() {
        assert_eq!(
            occupancy_fact(Ok(None), Ok(0), Ok(0), Ok(0), Ok(0), Ok(1)),
            Fact::Known(true)
        );
        assert_eq!(
            occupancy_fact(Ok(Some(Techno(1))), Ok(0), Ok(0), Ok(0), Ok(0), Ok(1)),
            Fact::Known(false)
        );
        assert_eq!(
            occupancy_fact(Ok(None), Ok(1), Ok(0), Ok(0), Ok(0), Ok(1)),
            Fact::Known(false)
        );
        assert_eq!(
            occupancy_fact(Ok(None), Ok(0), Ok(9), Ok(0), Ok(0), Ok(1)),
            Fact::Known(false)
        );
        assert_eq!(
            occupancy_fact(Ok(None), Ok(0), Ok(0), Ok(9), Ok(0), Ok(1)),
            Fact::Known(false)
        );
        assert_eq!(
            occupancy_fact(Ok(None), Ok(0), Ok(0), Ok(0), Ok(1), Ok(1)),
            Fact::Known(false)
        );
        assert_eq!(
            occupancy_fact(Ok(None), Ok(0), Ok(0), Ok(0), Ok(0), Ok(0)),
            Fact::Known(false)
        );
        for bad in [
            occupancy_fact(Err(Status::Unsupported), Ok(0), Ok(0), Ok(0), Ok(0), Ok(1)),
            occupancy_fact(Ok(None), Err(Status::Unsupported), Ok(0), Ok(0), Ok(0), Ok(1)),
            occupancy_fact(Ok(None), Ok(0), Err(Status::Unsupported), Ok(0), Ok(0), Ok(1)),
            occupancy_fact(Ok(None), Ok(0), Ok(0), Err(Status::Unsupported), Ok(0), Ok(1)),
            occupancy_fact(Ok(None), Ok(0), Ok(0), Ok(0), Err(Status::Unsupported), Ok(1)),
            occupancy_fact(Ok(None), Ok(0), Ok(0), Ok(0), Ok(0), Err(Status::Unsupported)),
        ] {
            assert_eq!(bad, Fact::Unknown);
        }
    }

    #[test]
    fn fallback_admission_rejects_occupied_unknown_and_revoked_unit_facts() {
        let frame = admission_frame(100);
        let post = Post {
            cell: key((10, 30)),
            xy: (10, 30),
        };
        for mutate in 0..5usize {
            let mut bad = frame.clone();
            match mutate {
                0 => bad.units[0].committed_garrison = known(true),
                1 => bad.units[0].committed_garrison = Fact::Unknown,
                2 => bad.units[0].controllable = Fact::Unknown,
                3 => bad.units[0].authorized = known(false),
                4 => bad.units[0].in_service = known(true),
                _ => unreachable!(),
            }
            assert!(!admit_fallback_facts(&bad, 7, 70, &post, 100));
        }
    }

    #[test]
    fn legal_visible_enemy_filter_excludes_hidden_offmap_dead_ally_and_own() {
        let enemy = Relation::Enemy as i64;
        assert!(enemy_identity_allowed(1, 1, 100, enemy, false));
        assert!(!enemy_identity_allowed(0, 1, 100, enemy, false));
        assert!(!enemy_identity_allowed(1, 0, 100, enemy, false));
        assert!(!enemy_identity_allowed(1, 1, 0, enemy, false));
        assert!(!enemy_identity_allowed(1, 1, 100, enemy, true));
        assert!(!enemy_identity_allowed(1, 1, 100, Relation::Ally as i64, false));
        assert!(!enemy_identity_allowed(1, 1, 100, Relation::Neutral as i64, false));
    }

    #[test]
    fn unsafe_post_respects_fragility_chebyshev_reach_and_unknown() {
        let mut own = hunit(1, (0, 0));
        let threat = ThreatRow {
            cell: (10, 10),
            base_defense: known(false),
            reach_cells: Fact::Known(8),
            dynamic_unknown: false,
        };
        // Non-fragile vehicle ignores a non-base-defense gun.
        own.fragile = known(false);
        assert_eq!(unsafe_post_fact(&own, (19, 10), &[threat.clone()]), Fact::Known(false));
        // Fragile infantry uses Chebyshev reach+1: 9 is covered, 10 is clear.
        own.fragile = known(true);
        assert_eq!(unsafe_post_fact(&own, (10, 19), &[threat.clone()]), Fact::Known(true));
        assert_eq!(unsafe_post_fact(&own, (10, 20), &[threat.clone()]), Fact::Known(false));
        // Enemy base defense threatens non-fragile vehicles as well.
        own.fragile = known(false);
        let base = ThreatRow {
            base_defense: known(true),
            ..threat.clone()
        };
        assert_eq!(unsafe_post_fact(&own, (10, 19), &[base.clone()]), Fact::Known(true));
        assert_eq!(unsafe_post_fact(&own, (10, 20), &[base.clone()]), Fact::Known(false));
        // Unknown own fragility, base-defense flag, reach or dynamic weapons
        // never prove safe.
        own.fragile = Fact::Unknown;
        assert_eq!(unsafe_post_fact(&own, (10, 20), &[base.clone()]), Fact::Unknown);
        own.fragile = known(false);
        let unknown_base = ThreatRow {
            base_defense: Fact::Unknown,
            ..base.clone()
        };
        assert_eq!(
            unsafe_post_fact(&own, (10, 20), &[unknown_base]),
            Fact::Unknown
        );
        let unknown_reach = ThreatRow {
            reach_cells: Fact::Unknown,
            ..base.clone()
        };
        own.fragile = known(true);
        assert_eq!(
            unsafe_post_fact(&own, (10, 20), &[unknown_reach]),
            Fact::Unknown
        );
        let dynamic = ThreatRow {
            dynamic_unknown: true,
            ..base.clone()
        };
        own.fragile = known(true);
        assert_eq!(unsafe_post_fact(&own, (10, 20), &[dynamic]), Fact::Unknown);
    }

    #[test]
    fn fallback_admission_binds_cell_key_offset_reach_safety_and_enemy() {
        let frame = admission_frame(100);
        let post = Post {
            cell: key((10, 30)),
            xy: (10, 30),
        };
        assert!(admit_fallback_facts(&frame, 7, 70, &post, 100));
        // Wrong opaque CellKey or non-native offset is rejected.
        let bad_key = Post {
            cell: CellKey(999),
            ..post
        };
        assert!(!admit_fallback_facts(&frame, 7, 70, &bad_key, 100));
        let off_ray = Post {
            cell: key((31, 30)),
            xy: (31, 30),
        };
        assert!(!admit_fallback_facts(&frame, 7, 70, &off_ray, 100));
        // Stale frame is never admitted.
        assert!(!admit_fallback_facts(&frame, 7, 70, &post, 101));
        // Unknown reach or unsafe post is rejected.
        let mut unknown_reach = frame.clone();
        unknown_reach
            .reach
            .insert((hunit(7, (30, 30)).actor, (10, 30)), Fact::Unknown);
        assert!(!admit_fallback_facts(&unknown_reach, 7, 70, &post, 100));
        let mut unsafe_post = frame.clone();
        unsafe_post
            .unsafe_post
            .insert((hunit(7, (30, 30)).actor, (10, 30)), known(true));
        assert!(!admit_fallback_facts(&unsafe_post, 7, 70, &post, 100));
        // Hidden/building/unknown-invulnerable enemies cannot justify the move.
        for bad_enemy in [
            InvulnAvoidEnemy {
                visible: Fact::Unknown,
                ..henemy(9, (32, 30))
            },
            InvulnAvoidEnemy {
                building: known(true),
                ..henemy(9, (32, 30))
            },
            InvulnAvoidEnemy {
                invulnerable: Fact::Unknown,
                ..henemy(9, (32, 30))
            },
        ] {
            let mut bad = frame.clone();
            bad.enemies = vec![bad_enemy];
            assert!(!admit_fallback_facts(&bad, 7, 70, &post, 100));
        }
        // Enemy too far to trigger / post not >14 from enemy.
        let mut too_far = frame.clone();
        too_far.enemies = vec![henemy(9, (45, 30))];
        assert!(!admit_fallback_facts(&too_far, 7, 70, &post, 100));
        let mut too_close = frame.clone();
        // unit (30,30), enemy (24,30): post (10,30) is exactly 14 cells away.
        too_close.enemies = vec![henemy(9, (24, 30))];
        assert_eq!(squared_distance((10, 30), (24, 30)), 14 * 14);
        assert!(!admit_fallback_facts(&too_close, 7, 70, &post, 100));
        // Revoked authorization rejects the old proposal.
        let mut revoked = frame.clone();
        revoked.units[0].authorized = known(false);
        assert!(!admit_fallback_facts(&revoked, 7, 70, &post, 100));
    }

    #[test]
    fn projection_gate_requires_current_complete_pages_and_budget() {
        assert!(!projection_gate(crate::MIN_BUDGET + AVOID_FLOOR_EXTRA - 1, 1, true));
        assert!(projection_gate(crate::MIN_BUDGET + AVOID_FLOOR_EXTRA, 1, true));
        assert!(!projection_gate(crate::MIN_BUDGET + AVOID_FLOOR_EXTRA, 0, true));
        assert!(!projection_gate(crate::MIN_BUDGET + AVOID_FLOOR_EXTRA, 1, false));
    }

    #[test]
    fn primary_base_prefers_a_yard_and_falls_back_to_own_building() {
        let aid = |n: i64| ActorId {
            session: 1,
            native: n,
            incarnation: 1,
        };
        let yard = Asset {
            id: aid(5),
            ty: 83,
            role: Role::Yard,
            cell: CellKey(Cell::at(10, 10).0),
            ready: true,
            radar: false,
        };
        let refinery = Asset {
            id: aid(2),
            ty: 36,
            role: Role::Building(skylyn::ra2::l0::plan_policy::BuildPlanItem::Refinery),
            cell: CellKey(Cell::at(4, 4).0),
            ready: true,
            radar: false,
        };
        assert_eq!(primary_base(&[refinery.clone(), yard.clone()]), Some((10, 10)));
        assert_eq!(primary_base(&[refinery]), Some((4, 4)));
        assert_eq!(primary_base(&[]), None);
    }

    #[test]
    fn planner_and_admission_share_unknown_never_safe_contract() {
        let mut frame = admission_frame(100);
        let mut planner = InvulnAvoidPlanner::default();
        let plan = planner.step(100, &frame);
        assert_eq!(plan.proposals.len(), 1);
        let proposal = plan.proposals[0];
        assert_eq!(proposal.destination, (10, 30));
        assert!(admit_fallback_facts(
            &frame,
            7,
            proposal.ty,
            &Post {
                cell: proposal.cell,
                xy: proposal.destination,
            },
            100
        ));
        // Same legal frame with invulnerability unknown: no trigger and no admission.
        frame.enemies[0].invulnerable = Fact::Unknown;
        let mut planner2 = InvulnAvoidPlanner::default();
        assert!(planner2.step(100, &frame).proposals.is_empty());
        assert!(!admit_fallback_facts(
            &frame,
            7,
            proposal.ty,
            &Post {
                cell: proposal.cell,
                xy: proposal.destination,
            },
            100
        ));
    }
}
