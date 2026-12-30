//! F16-SCREEN Host legal projection for persistent screen duty.
//!
//! Registered from `host/intel.rs` as `host::intel::screen_ops`. Uses only
//! legal own/visible facts: own building/mobile props, `own_hand_control`,
//! `CellVisible` (403), `GroundWalkable` (404), `CanReachBy` (378) / fused
//! legal known-ground reach, visible hostile scan (`seen_by(me)`),
//! `VisibleEnemyInvulnerable`, `can_hurt_by` / `can_engage_by`, public rules.
//! Hidden enemies, hidden occupants/targets, foreign rank/mods and occupied
//! structure internal weapons are never read. Missing/old facts stay Unknown.
use super::super::{aux_production, mobility, rule};
use super::super::*;
use std::collections::BTreeSet;
use skylyn::core::{ActorId, Domain, Fact, Tick};
use skylyn::ra2::CellKey;
use skylyn::ra2::l0::plan_policy::BuildPlanItem as Item;
use skylyn::ra2::l0::policy::advance_policy::{
    SCREEN_GUARD_RADIUS, SCREEN_HARD_MIN_HP, SCREEN_MAX_ACTIVE, SCREEN_MAX_PER_SITE,
    SCREEN_MAX_SITES, SCREEN_POST_MAX_RADIUS, SCREEN_POST_MIN_RADIUS, SCREEN_RESPONSE_RADIUS,
    SCREEN_THREAT_RADIUS, screen_actor_key, screen_post_key,
};
use skylyn::ra2::runtime::front::Contact;
use skylyn::ra2::runtime::front::intel::screen_ops::{
    ScreenActor, ScreenInput, ScreenMission, ScreenPost, ScreenSite, ScreenSiteKind, ScreenThreat,
    chebyshev,
};
use skylyn::ra2::runtime::front::rotation::Post;
use skylyn::ra2::runtime::front::tactical::Victim;
use skylyn::ra2::runtime::ground_ops as g;
use skylyn::ra2::runtime::{HostSnapshot, Role};
use vera20k_sdk::{Layer, Relation, Status};

const SCREEN_FLOOR_EXTRA: i32 = 60_000;
const MAX_OWN_ROWS: usize = 128;
const MAX_OWN_SITES: usize = 8;
const MAX_OWN_ACTORS: usize = 24;
const MAX_ENEMIES: usize = 32;
const MAX_POST_ACTORS_PER_SITE: usize = 4;
const MAX_POSTS_PER_PAIR: usize = 4;
const MAX_GUEST_REACH: usize = 16;
const MAX_PAIR_QUERIES: usize = 48;
const THREAT_MARGIN: i32 = 4;
const POST_OFFSETS: [(i32, i32); 16] = [
    (0, -4),
    (4, 0),
    (0, 4),
    (-4, 0),
    (-3, -3),
    (3, -3),
    (3, 3),
    (-3, 3),
    (0, -8),
    (8, 0),
    (0, 8),
    (-8, 0),
    (-6, -6),
    (6, -6),
    (6, 6),
    (-6, 6),
];

fn no_weapon(w: &str) -> bool {
    w.is_empty() || w.eq_ignore_ascii_case("none") || w.eq_ignore_ascii_case("<none>")
}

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

fn weapon_reach_and_damage(weapon: &str) -> Result<Option<i32>, ()> {
    let w = aux_production::weapon(weapon).ok_or(())?;
    let damage = client::get(w, Prop::Damage).map_err(|_| ())?;
    let range = client::get(w, Prop::Range).map_err(|_| ())?;
    if damage <= 0 || range <= 0 {
        return Ok(None);
    }
    let range = i32::try_from(range).map_err(|_| ())?;
    Ok(Some(range.max(0).saturating_add(255) / 256))
}

fn combat_fact(ty: i64) -> Fact<bool> {
    let Some(name) = aux_production::name(ty) else {
        return Fact::Unknown;
    };
    let Ok(weapons) = legal_weapon_names(&name) else {
        return Fact::Unknown;
    };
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

/// Rule/ground-category gate for screen-capable own actors. Unknown rule reads
/// stay Unknown; naval/air/harvester-like non-ground types return Known(false).
fn screen_capable_fact(ty: i64) -> Fact<bool> {
    if super::super::front::ground(TypeRef(ty)).is_none() {
        return Fact::Known(false);
    }
    combat_fact(ty)
}

/// Conservative legal static threat reach for post safety: max positive
/// Primary/Secondary/WeaponN Damage>0 range + 4 cells. Dynamic/occupied
/// weapon modes (Gunner/OpenTopped/DeployFire/DeployToFire/Bunker) stay
/// Unknown rather than assuming zero or borrowing static slots.
fn threat_reach_fact(ty: i64) -> Fact<i32> {
    let Some(name) = aux_production::name(ty) else {
        return Fact::Unknown;
    };
    for key in ["Gunner", "OpenTopped", "DeployFire", "DeployToFire", "Bunker"] {
        match aux_production::flag(&name, key, false) {
            Some(false) => {}
            _ => return Fact::Unknown,
        }
    }
    let Ok(weapons) = legal_weapon_names(&name) else {
        return Fact::Unknown;
    };
    let mut max = 0i32;
    for weapon in weapons {
        match weapon_reach_and_damage(&weapon) {
            Ok(Some(reach)) => max = max.max(reach),
            Ok(None) => {}
            Err(()) => return Fact::Unknown,
        }
    }
    if max > 0 {
        Fact::Known(max.saturating_add(THREAT_MARGIN))
    } else {
        Fact::Known(0)
    }
}

fn invulnerability_fact(fact: Result<bool, Status>) -> Fact<bool> {
    match fact {
        Ok(true) => Fact::Known(true),
        Ok(false) => Fact::Known(false),
        Err(_) => Fact::Unknown,
    }
}

/// Positive-only pair fact: unavailable/error stays Unknown, never false.
fn pair_fact(available: bool, read: Result<bool, Status>) -> Fact<bool> {
    if !available {
        return Fact::Unknown;
    }
    match read {
        Ok(true) => Fact::Known(true),
        Ok(false) => Fact::Known(false),
        Err(_) => Fact::Unknown,
    }
}

fn projection_gate(
    budget_left: i32,
    own_pages: u16,
    stamp_current: bool,
    cell_visible_available: bool,
    ground_walkable_available: bool,
) -> bool {
    stamp_current
        && own_pages > 0
        && cell_visible_available
        && ground_walkable_available
        && budget_left >= crate::MIN_BUDGET.saturating_add(SCREEN_FLOOR_EXTRA)
}

fn site_kind(role: Option<Role>, in_base: bool) -> ScreenSiteKind {
    if in_base {
        return ScreenSiteKind::Core;
    }
    match role {
        Some(Role::Yard) => ScreenSiteKind::Core,
        Some(Role::Building(Item::Tech)) => ScreenSiteKind::Captured,
        Some(Role::Other) => ScreenSiteKind::Captured,
        Some(Role::Building(Item::Refinery))
        | Some(Role::Building(Item::Barracks))
        | Some(Role::Building(Item::Weapons))
        | Some(Role::Building(Item::Power)) => ScreenSiteKind::Key,
        _ => ScreenSiteKind::Other,
    }
}

fn candidate_post_points(site_xy: (u16, u16)) -> Vec<(u16, u16)> {
    let mut out = Vec::new();
    for (dx, dy) in POST_OFFSETS {
        let (Ok(x), Ok(y)) = (
            u16::try_from(i32::from(site_xy.0) + dx),
            u16::try_from(i32::from(site_xy.1) + dy),
        ) else {
            continue;
        };
        let d = chebyshev((x, y), site_xy);
        if (SCREEN_POST_MIN_RADIUS..=SCREEN_POST_MAX_RADIUS).contains(&d) && !out.contains(&(x, y)) {
            out.push((x, y));
        }
    }
    out
}

fn post_safe_fact(post: (u16, u16), threats: &[((u16, u16), Fact<i32>)]) -> Fact<bool> {
    let mut unknown = false;
    for &(xy, ref reach) in threats {
        match reach.known() {
            Some(r) if *r > 0 => {
                let r = u16::try_from(*r).unwrap_or(u16::MAX);
                if chebyshev(post, xy) <= r.saturating_add(1) {
                    return Fact::Known(false);
                }
            }
            Some(_) => {}
            None => unknown = true,
        }
    }
    if unknown { Fact::Unknown } else { Fact::Known(true) }
}

fn site_threatened_fact(site_xy: (u16, u16), threat_xys: &[(u16, u16)]) -> Fact<bool> {
    Fact::Known(
        threat_xys
            .iter()
            .any(|xy| chebyshev(*xy, site_xy) <= SCREEN_THREAT_RADIUS),
    )
}

fn mission_from_raw(raw: i64) -> ScreenMission {
    if raw == Mission::Guard as i64 || raw == Mission::AreaGuard as i64 {
        ScreenMission::Guard
    } else if raw == Mission::Sleep as i64 || raw == 255 {
        ScreenMission::Sleep
    } else if raw == Mission::Move as i64 {
        ScreenMission::Move
    } else if raw == Mission::AttackMove as i64 {
        ScreenMission::AttackMove
    } else if raw == Mission::Attack as i64 {
        ScreenMission::Attack
    } else if raw == Mission::Unload as i64 {
        ScreenMission::Transition
    } else {
        ScreenMission::Other
    }
}

fn own_control_fact(u: Techno, ty: i64) -> (Fact<bool>, Option<bool>, Option<bool>) {
    let mut ok = true;
    let mut known = true;
    match crate::adapter_facts::own_hand_control(u) {
        Ok(hand) => {
            ok &= !hand.selected && hand.group == -1 && !hand.team_script_member;
        }
        Err(_) => known = false,
    }
    match crate::adapter_facts::controlled_by_foreign(u) {
        Ok(foreign) => ok &= !foreign,
        Err(_) => known = false,
    }
    match crate::adapter_facts::factory_handoff(u) {
        Ok(handoff) => ok &= handoff.is_none(),
        Err(_) => known = false,
    }
    for read in [
        client::get(u, Prop::IgnoreOrders),
        client::get(u, Prop::PassengerCount),
        client::get(u, Prop::OnBridge),
    ] {
        match read {
            Ok(v) => ok &= v == 0,
            Err(_) => known = false,
        }
    }
    for read in [
        client::get(u, Prop::Transport),
        client::get(u, Prop::Parasite),
    ] {
        match read {
            Ok(v) => ok &= v == NO_HANDLE || v == 0,
            Err(_) => known = false,
        }
    }
    match client::get(u, Prop::Layer) {
        Ok(v) => ok &= v == Layer::Ground as i64 || v == Layer::Surface as i64,
        Err(_) => known = false,
    }
    if let Some(name) = aux_production::name(ty) {
        match aux_production::flag(&name, "Spawned", false) {
            Some(spawned) => ok &= !spawned,
            None => known = false,
        }
    } else {
        known = false;
    }
    let deployed = client::get(u, Prop::Deployed).ok().and_then(|v| match v {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    });
    let moving = client::get(u, Prop::Moving).ok().and_then(|v| match v {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    });
    if deployed == Some(true) || moving == Some(true) {
        ok = false;
    }
    if deployed.is_none() || moving.is_none() {
        known = false;
    }
    (if known { Fact::Known(ok) } else { Fact::Unknown }, deployed, moving)
}

fn eligible_actor(actor: &ScreenActor) -> bool {
    actor.authorized.known() == Some(&true)
        && actor.controllable.known() == Some(&true)
        && actor.combat.known() == Some(&true)
        && actor.can_screen.known() == Some(&true)
        && actor.in_service.known() == Some(&false)
        && actor.hp > 0
}

fn site_valid(site: &ScreenSite) -> bool {
    site.owned.known() == Some(&true) && site.active.known() == Some(&true) && site.hp > 0
}

fn post_admissible_for(actor: &ScreenActor, post: &ScreenPost) -> bool {
    let current = post.cell == actor.cell;
    (post.xy == actor.xy || !current)
        && post.safe.known() == Some(&true)
        && post.covered.known() == Some(&true)
        && (current || post.reachable.known() == Some(&true))
}

fn actor_at_post(frame: &ScreenInput, actor: &ScreenActor) -> bool {
    frame
        .posts
        .iter()
        .filter(|((a, site_id), _)| {
            *a == actor.id
                && frame
                    .sites
                    .iter()
                    .any(|site| site.id == *site_id && site_valid(site))
        })
        .any(|(_, posts)| {
            posts.iter().any(|post| {
                post.cell == actor.cell
                    && post.safe.known() == Some(&true)
                    && post.covered.known() == Some(&true)
            })
        })
}

fn admit_move_facts(
    frame: &ScreenInput,
    actor_native: i64,
    ty: i64,
    post: &Post,
    now: Tick,
) -> bool {
    if !frame.complete || frame.at != now {
        return false;
    }
    let Some(actor) = frame
        .actors
        .iter()
        .find(|actor| actor.id.native == actor_native && actor.ty == ty)
    else {
        return false;
    };
    if !eligible_actor(actor) || post.cell == actor.cell {
        return false;
    }
    frame.posts.iter().any(|((actor_id, site_id), posts)| {
        *actor_id == actor.id
            && frame.sites.iter().any(|site| site.id == *site_id && site_valid(site))
            && posts.iter().any(|candidate| {
                candidate.cell == post.cell
                    && candidate.xy == post.xy
                    && candidate.safe.known() == Some(&true)
                    && candidate.covered.known() == Some(&true)
                    && candidate.reachable.known() == Some(&true)
            })
    })
}

fn admit_guard_facts(
    frame: &ScreenInput,
    actor_native: i64,
    ty: i64,
    at: CellKey,
    target: i64,
    destination: i64,
    now: Tick,
) -> bool {
    if !frame.complete || frame.at != now || target != 0 || destination != 0 {
        return false;
    }
    let Some(actor) = frame
        .actors
        .iter()
        .find(|actor| actor.id.native == actor_native && actor.ty == ty)
    else {
        return false;
    };
    eligible_actor(actor)
        && actor.cell == at
        && actor.guardable.known() == Some(&true)
        && actor.quiet.known() == Some(&true)
        && actor.mission.guardable_mission()
        && !actor.mission.is_guard()
        && actor.target.known() == Some(&0)
        && actor.destination.known() == Some(&0)
        && actor_at_post(frame, actor)
}

fn admit_engage_facts(
    frame: &ScreenInput,
    actor_native: i64,
    ty: i64,
    at: CellKey,
    victim: &Victim,
    now: Tick,
) -> bool {
    if !frame.complete || frame.at != now {
        return false;
    }
    let Some(actor) = frame
        .actors
        .iter()
        .find(|actor| actor.id.native == actor_native && actor.ty == ty)
    else {
        return false;
    };
    if !eligible_actor(actor) || actor.cell != at {
        return false;
    }
    let target = victim.contact.target;
    let Some(threat) = frame.threats.iter().find(|threat| threat.victim == *victim) else {
        return false;
    };
    if threat.visible.known() != Some(&true)
        || threat.hostile.known() != Some(&true)
        || threat.invulnerable.known() != Some(&false)
        || !frame
            .can_hurt
            .get(&(actor.id, target))
            .is_some_and(|fact| fact.known() == Some(&true))
        || !frame
            .engageable
            .get(&(actor.id, target))
            .is_some_and(|fact| fact.known() == Some(&true))
    {
        return false;
    }
    frame.posts.iter().any(|((actor_id, site_id), posts)| {
        *actor_id == actor.id
            && frame.sites.iter().any(|site| {
                site.id == *site_id
                    && site_valid(site)
                    && site.id.native != target
                    && chebyshev(victim.contact.xy, site.at.xy) <= SCREEN_RESPONSE_RADIUS
            })
            && posts.iter().any(|post| {
                post.cell == actor.cell
                    && post.safe.known() == Some(&true)
                    && post.covered.known() == Some(&true)
            })
    })
}

fn reachable_fact(
    actor: &ScreenActor,
    post_xy: (u16, u16),
    floor: i32,
    guest_remaining: &mut usize,
    complete: &mut bool,
) -> Fact<bool> {
    if post_xy == actor.xy {
        return Fact::Known(true);
    }
    if let Some(value) = mobility::host_can_reach_by(Techno(actor.id.native), post_xy, floor) {
        return Fact::Known(value);
    }
    if !take_guest_reach(guest_remaining, client::budget_left() >= floor, complete) {
        return Fact::Unknown;
    }
    mobility::known_ground_reach_with_host(
        Techno(actor.id.native),
        actor.ty,
        actor.xy,
        post_xy,
        floor,
    )
    .fact()
}

/// Live legal projection called after HostSnapshot assembly. Returns None on
/// stale/low-budget/old-Host (CellVisible/GroundWalkable unavailable) gates;
/// otherwise bounded sites/actors/visible enemies/posts/pair facts.
pub(crate) fn project(me: House, f: &HostSnapshot) -> Option<ScreenInput> {
    let stamp_current = f.stamp.tick == f.now;
    if !projection_gate(
        client::budget_left(),
        f.own_pages,
        stamp_current,
        crate::adapter_facts::cell_visible_available(),
        crate::adapter_facts::ground_walkable_available(),
    ) {
        return None;
    }
    let mut input = ScreenInput {
        at: f.now,
        complete: true,
        ..Default::default()
    };
    let mut own_rows = f.own_types.clone();
    own_rows.sort_by_key(|&(id, ty)| (id, ty));
    let own_count = capped_len(own_rows.len(), MAX_OWN_ROWS, &mut input.complete);
    let mut combat_cache: BTreeMap<i64, Fact<bool>> = BTreeMap::new();
    for (id, ty) in own_rows.iter().copied().take(own_count) {
        if client::budget_left() < crate::MIN_BUDGET.saturating_add(30_000) {
            input.complete = false;
            break;
        }
        let u = Techno(id.native);
        let Ok(category) = client::get(u, Prop::Category) else {
            continue;
        };
        if category == Category::Building as i64 {
            if client::get(u, Prop::Owner) != Ok(me.0)
                || client::get(u, Prop::OnMap) != Ok(1)
                || client::get(u, Prop::Type) != Ok(ty)
            {
                continue;
            }
            let Ok(raw_cell) = client::get(u, Prop::Cell) else {
                continue;
            };
            if raw_cell == NO_HANDLE {
                continue;
            }
            let Ok(health_percent) = client::get(u, Prop::HealthPercent) else {
                continue;
            };
            let hp = u16::try_from(health_percent.max(0)).unwrap_or(0).min(100) * 10;
            if hp == 0 {
                continue;
            }
            let c = Cell(raw_cell);
            let xy = (c.x(), c.y());
            let in_base = f
                .front
                .as_ref()
                .is_some_and(|front| front.bases.contains(&xy));
            let kind = site_kind(super::super::classify(TypeRef(ty)), in_base);
            if kind == ScreenSiteKind::Other {
                continue;
            }
            // Only a valid screen-site candidate consumes a site slot; a
            // dropped candidate marks the projection incomplete instead of
            // letting the planner release or reassign from partial coverage.
            if !has_cap_room(input.sites.len(), MAX_OWN_SITES, &mut input.complete) {
                continue;
            }
            let active = match client::get(u, Prop::UnderConstruction) {
                Ok(0) => Fact::Known(true),
                Ok(_) => Fact::Known(false),
                Err(_) => Fact::Unknown,
            };
            input.sites.push(ScreenSite {
                id,
                ty,
                at: Post { cell: CellKey(raw_cell), xy },
                hp,
                kind,
                owned: Fact::Known(true),
                active,
                threatened: Fact::Unknown,
            });
            continue;
        }
        if category != Category::Infantry as i64 && category != Category::Vehicle as i64 {
            continue;
        }
        if client::get(u, Prop::Owner) != Ok(me.0)
            || client::get(u, Prop::OnMap) != Ok(1)
            || client::get(u, Prop::Type) != Ok(ty)
        {
            continue;
        }
        let Ok(health_percent) = client::get(u, Prop::HealthPercent) else {
            continue;
        };
        let hp = u16::try_from(health_percent.max(0)).unwrap_or(0).min(100) * 10;
        if hp == 0 {
            continue;
        }
        let Ok(raw_cell) = client::get(u, Prop::Cell) else {
            continue;
        };
        if raw_cell == NO_HANDLE {
            continue;
        }
        // Only a live own actor candidate consumes an actor slot; dropping
        // any candidate marks the projection incomplete.
        if !has_cap_room(input.actors.len(), MAX_OWN_ACTORS, &mut input.complete) {
            continue;
        }
        let c = Cell(raw_cell);
        let control = own_control_fact(u, ty);
        let (controllable, deployed, moving) = control;
        let mission = match client::get(u, Prop::Mission) {
            Ok(raw) => mission_from_raw(raw),
            Err(_) => ScreenMission::Unknown,
        };
        let in_service = match client::get(u, Prop::Mission) {
            Ok(raw) => Fact::Known(matches!(raw,x if x==Mission::Capture as i64
                ||x==Mission::Enter as i64||x==Mission::Eaten as i64
                ||x==Mission::Repair as i64||x==Mission::Sabotage as i64)),
            Err(_) => Fact::Unknown,
        };
        let target = match client::get(u, Prop::Target) {
            Ok(v) => Fact::Known(if v == NO_HANDLE { 0 } else { v }),
            Err(_) => Fact::Unknown,
        };
        let destination = match client::get(u, Prop::Destination) {
            Ok(v) => Fact::Known(if v == NO_HANDLE { 0 } else { v }),
            Err(_) => Fact::Unknown,
        };
        let guardable = if controllable.known() == Some(&true)
            && mission.guardable_mission()
            && deployed == Some(false)
            && moving == Some(false)
        {
            Fact::Known(true)
        } else if controllable.known() == Some(&false)
            || deployed == Some(true)
            || moving == Some(true)
            || (mission != ScreenMission::Unknown && !mission.guardable_mission())
        {
            Fact::Known(false)
        } else {
            Fact::Unknown
        };
        let combat = combat_cache
            .entry(ty)
            .or_insert_with(|| screen_capable_fact(ty))
            .clone();
        input.actors.push(ScreenActor {
            id,
            ty,
            cell: CellKey(raw_cell),
            xy: (c.x(), c.y()),
            hp,
            controllable,
            combat: combat.clone(),
            can_screen: combat,
            authorized: Fact::Known(f.auth.permits(id, Domain::Forces)),
            in_service,
            guardable,
            quiet: Fact::Unknown,
            mission,
            target,
            destination,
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
        input.complete = false;
    }
    let enemy_count = capped_len(scan.handles.len(), MAX_ENEMIES, &mut input.complete);
    let mut threat_rows: Vec<((u16, u16), Fact<i32>)> = Vec::new();
    let mut threat_cache: BTreeMap<i64, Fact<i32>> = BTreeMap::new();
    for raw in scan.handles.into_iter().take(enemy_count) {
        if client::budget_left() < crate::MIN_BUDGET.saturating_add(25_000) {
            input.complete = false;
            break;
        }
        if f.own_handles.contains(&raw) || input.actors.iter().any(|a| a.id.native == raw) {
            continue;
        }
        let e = Techno(raw);
        let (Ok(visible), Ok(on_map), Ok(health_percent), Ok(relation)) = (
            client::get(e, Prop::Visible),
            client::get(e, Prop::OnMap),
            client::get(e, Prop::HealthPercent),
            client::get(e, Prop::Relation),
        ) else {
            input.complete = false;
            continue;
        };
        if visible != 1
            || on_map != 1
            || health_percent <= 0
            || relation != Relation::Enemy as i64
        {
            continue;
        }
        let Ok(category) = client::get(e, Prop::Category) else {
            input.complete = false;
            continue;
        };
        let Ok(ty) = client::get(e, Prop::Type) else {
            input.complete = false;
            continue;
        };
        if ty == NO_HANDLE {
            input.complete = false;
            continue;
        }
        let Ok(raw_cell) = client::get(e, Prop::Cell) else {
            input.complete = false;
            continue;
        };
        if raw_cell == NO_HANDLE {
            input.complete = false;
            continue;
        }
        let Ok(hp) = client::get(e, Prop::Health) else {
            input.complete = false;
            continue;
        };
        if hp <= 0 {
            continue;
        }
        let c = Cell(raw_cell);
        let xy = (c.x(), c.y());
        let invulnerable =
            invulnerability_fact(crate::adapter_facts::visible_enemy_invulnerable(e));
        let building = category == Category::Building as i64;
        let contact = Contact {
            target: raw,
            ty,
            hp,
            cell: CellKey(raw_cell),
            xy,
            building,
        };
        input.threats.push(ScreenThreat {
            victim: Victim { contact, ty },
            visible: Fact::Known(true),
            hostile: Fact::Known(true),
            invulnerable,
        });
        let reach = threat_cache
            .entry(ty)
            .or_insert_with(|| threat_reach_fact(ty)).clone();
        threat_rows.push((xy, reach));
    }
    let threat_xys: Vec<(u16, u16)> = threat_rows.iter().map(|(xy, _)| *xy).collect();
    for site in &mut input.sites {
        site.threatened = if input.complete {
            site_threatened_fact(site.at.xy, &threat_xys)
        } else {
            Fact::Unknown
        };
    }
    for actor in &mut input.actors {
        actor.quiet = if input.complete {
            Fact::Known(
                !threat_xys
                    .iter()
                    .any(|xy| chebyshev(*xy, actor.xy) <= SCREEN_GUARD_RADIUS),
            )
        } else {
            Fact::Unknown
        };
    }
    let can_hurt_available = crate::adapter_facts::can_hurt_by_available();
    let engage_available = crate::adapter_facts::can_engage_by_available();
    let floor = crate::MIN_BUDGET.saturating_add(25_000);
    if can_hurt_available || engage_available {
        let mut queries = 0usize;
        'pairs: for actor in &input.actors {
            if actor.controllable.known() != Some(&true)
                || actor.can_screen.known() != Some(&true)
            {
                continue;
            }
            let u = Techno(actor.id.native);
            for threat in &input.threats {
                if chebyshev(actor.xy, threat.victim.contact.xy)
                    > SCREEN_RESPONSE_RADIUS + SCREEN_POST_MAX_RADIUS + 2
                {
                    continue;
                }
                if !take_pair_query(
                    &mut queries,
                    MAX_PAIR_QUERIES,
                    client::budget_left() >= floor,
                    &mut input.complete,
                ) {
                    break 'pairs;
                }
                let target = Techno(threat.victim.contact.target);
                let can_hurt = pair_fact(
                    can_hurt_available,
                    if can_hurt_available {
                        crate::adapter_facts::can_hurt_by(u, target)
                    } else {
                        Err(Status::Unsupported)
                    },
                );
                input
                    .can_hurt
                    .insert((actor.id, threat.victim.contact.target), can_hurt);
                let engage = pair_fact(
                    engage_available,
                    if engage_available {
                        crate::adapter_facts::can_engage_by(u, target)
                    } else {
                        Err(Status::Unsupported)
                    },
                );
                input
                    .engageable
                    .insert((actor.id, threat.victim.contact.target), engage);
            }
        }
    }
    input.sites.sort_by_key(|site| {
        let threatened = match site.threatened.known() {
            Some(true) => 0,
            Some(false) => 2,
            None => 1,
        };
        (site.kind.priority(), threatened, site.hp, site.id, site.ty)
    });
    let site_cells: BTreeSet<CellKey> = input.sites.iter().map(|site| site.at.cell).collect();
    let actor_cells: BTreeSet<CellKey> = input.actors.iter().map(|actor| actor.cell).collect();
    let occupied_xy: BTreeSet<(u16, u16)> = input
        .sites
        .iter()
        .map(|site| site.at.xy)
        .chain(input.actors.iter().map(|actor| actor.xy))
        .collect();
    let mut guest_remaining = MAX_GUEST_REACH;
    let sites_snapshot = input.sites.clone();
    for site in &sites_snapshot {
        if client::budget_left() < floor {
            input.complete = false;
            break;
        }
        let mut candidates: BTreeMap<(u16, u16), Post> = BTreeMap::new();
        for xy in candidate_post_points(site.at.xy) {
            if client::budget_left() < floor {
                input.complete = false;
                break;
            }
            if occupied_xy.contains(&xy) && xy != site.at.xy {
                continue;
            }
            let handle = Cell::at(xy.0, xy.1);
            if crate::adapter_facts::is_cell_in_playfield(handle) != Ok(true) {
                continue;
            }
            if crate::adapter_facts::cell_visible(handle) != Ok(true)
                || crate::adapter_facts::ground_walkable(handle) != Ok(true)
            {
                continue;
            }
            let post = Post { cell: CellKey(handle.0), xy };
            if !site_cells.contains(&post.cell) {
                candidates.insert(xy, post);
            }
        }
        let mut actors: Vec<&ScreenActor> = input
            .actors
            .iter()
            .filter(|actor| {
                actor.authorized.known() == Some(&true)
                    && actor.controllable.known() == Some(&true)
                    && actor.combat.known() == Some(&true)
                    && actor.can_screen.known() == Some(&true)
                    && actor.in_service.known() == Some(&false)
                    && actor.hp >= SCREEN_HARD_MIN_HP
                    && chebyshev(actor.xy, site.at.xy) <= SCREEN_POST_MAX_RADIUS + 12
            })
            .collect();
        actors.sort_by_key(|actor| {
            let key = screen_actor_key(
                chebyshev(actor.xy, site.at.xy),
                actor.hp,
                actor.id.native,
            );
            (key.0, key.1, key.2, actor.id)
        });
        let actor_count = capped_len(actors.len(), MAX_POST_ACTORS_PER_SITE, &mut input.complete);
        for actor in actors.into_iter().take(actor_count) {
            if client::budget_left() < floor {
                input.complete = false;
                break;
            }
            let mut options = candidates.clone();
            let current = Post { cell: actor.cell, xy: actor.xy };
            let current_ring = chebyshev(actor.xy, site.at.xy);
            if (SCREEN_POST_MIN_RADIUS..=SCREEN_POST_MAX_RADIUS).contains(&current_ring)
                && !site_cells.contains(&current.cell)
                && !actor_cells
                    .iter()
                    .any(|cell| *cell == actor.cell && actor.cell != current.cell)
            {
                let handle = Cell::at(actor.xy.0, actor.xy.1);
                if crate::adapter_facts::is_cell_in_playfield(handle) == Ok(true)
                    && crate::adapter_facts::cell_visible(handle) == Ok(true)
                    && crate::adapter_facts::ground_walkable(handle) == Ok(true)
                {
                    options.insert(actor.xy, current);
                }
            }
            let mut ordered: Vec<Post> = options.into_values().collect();
            ordered.sort_by_key(|post| {
                screen_post_key(
                    post.cell == actor.cell,
                    actor.xy,
                    post.xy,
                    post.cell.0,
                )
            });
            let ordered_count = capped_len(ordered.len(), MAX_POSTS_PER_PAIR, &mut input.complete);
            ordered.truncate(ordered_count);
            let mut posts = Vec::new();
            for post in ordered {
                let occupied = (post.cell != actor.cell
                    && occupied_xy.contains(&post.xy))
                    || (post.xy != actor.xy
                        && actor_cells.contains(&post.cell));
                if occupied {
                    continue;
                }
                let reachable = reachable_fact(
                    actor,
                    post.xy,
                    floor,
                    &mut guest_remaining,
                    &mut input.complete,
                );
                let safe = post_safe_fact(post.xy, &threat_rows);
                posts.push(ScreenPost {
                    cell: post.cell,
                    xy: post.xy,
                    reachable,
                    safe,
                    covered: Fact::Known(true),
                });
            }
            if !posts.is_empty() {
                input.posts.insert((actor.id, site.id), posts);
            }
        }
    }
    Some(input)
}

fn intent_matches(mission: ScreenMission, intent: g::Intent) -> bool {
    matches!(
        (mission, intent),
        (ScreenMission::Guard, g::Intent::Guard)
            | (ScreenMission::Sleep, g::Intent::Sleep)
            | (ScreenMission::Move, g::Intent::Move)
            | (ScreenMission::AttackMove, g::Intent::AttackMove)
            | (ScreenMission::Attack, g::Intent::Attack)
            | (ScreenMission::Transition, g::Intent::Transition)
            | (ScreenMission::Other, g::Intent::Other)
    )
}

/// Live admission for the screen move mapped onto existing `Order::FallBack`:
/// exact projected post/site, fresh own cell, visible/walkable destination,
/// and current legal ground reach. No hidden state is queried.
pub(crate) fn admit_move(
    me: House,
    u: Techno,
    ty: i64,
    post: Post,
    frame: Option<&ScreenInput>,
    now: Tick,
) -> bool {
    let Some(frame) = frame else {
        return false;
    };
    if u.0 == NO_HANDLE
        || client::budget_left() < crate::MIN_BUDGET.saturating_add(15_000)
        || !admit_move_facts(frame, u.0, ty, &post, now)
    {
        return false;
    }
    let Some(actor) = frame
        .actors
        .iter()
        .find(|actor| actor.id.native == u.0 && actor.ty == ty)
    else {
        return false;
    };
    if client::get(u, Prop::Owner) != Ok(me.0)
        || client::get(u, Prop::OnMap) != Ok(1)
        || client::get(u, Prop::Type) != Ok(ty)
        || !client::get(u, Prop::HealthPercent).is_ok_and(|hp| hp > 0)
    {
        return false;
    }
    let Ok(raw) = client::get(u, Prop::Cell) else {
        return false;
    };
    if raw == NO_HANDLE || CellKey(raw) != actor.cell {
        return false;
    }
    let handle = Cell::at(post.xy.0, post.xy.1);
    if handle.0 != post.cell.0
        || crate::adapter_facts::is_cell_in_playfield(handle) != Ok(true)
        || crate::adapter_facts::cell_visible(handle) != Ok(true)
        || crate::adapter_facts::ground_walkable(handle) != Ok(true)
    {
        return false;
    }
    mobility::known_ground_reach_with_host(
        u,
        ty,
        actor.xy,
        post.xy,
        crate::MIN_BUDGET.saturating_add(20_000),
    )
    .known()
        == Some(true)
}

/// Live admission for the quiet screen hold mapped onto existing
/// `Order::GuardGround`. Rechecks current own identity/cell/mission/target/
/// destination, non-deployed/non-passenger state, quiet projected scene and
/// legal covered post. Missing facts reject conservatively.
pub(crate) fn admit_guard(
    me: House,
    u: Techno,
    ty: i64,
    at: CellKey,
    before: g::Intent,
    target: i64,
    destination: i64,
    frame: Option<&ScreenInput>,
    now: Tick,
) -> bool {
    let Some(frame) = frame else {
        return false;
    };
    if u.0 == NO_HANDLE
        || client::budget_left() < crate::MIN_BUDGET.saturating_add(15_000)
        || !admit_guard_facts(frame, u.0, ty, at, target, destination, now)
    {
        return false;
    }
    let Some(actor) = frame
        .actors
        .iter()
        .find(|actor| actor.id.native == u.0 && actor.ty == ty)
    else {
        return false;
    };
    if client::get(u, Prop::Owner) != Ok(me.0)
        || client::get(u, Prop::OnMap) != Ok(1)
        || client::get(u, Prop::Type) != Ok(ty)
        || !client::get(u, Prop::HealthPercent).is_ok_and(|hp| hp > 0)
        || client::get(u, Prop::Cell) != Ok(at.0)
        || client::get(u, Prop::Deployed) != Ok(0)
        || client::get(u, Prop::Moving) != Ok(0)
        || client::get(u, Prop::IgnoreOrders) != Ok(0)
        || client::get(u, Prop::PassengerCount) != Ok(0)
        || client::get(u, Prop::Transport) != Ok(NO_HANDLE)
        || client::get(u, Prop::Parasite) != Ok(NO_HANDLE)
        || client::get(u, Prop::OnBridge) != Ok(0)
        || client::get(u, Prop::Target) != Ok(target)
        || client::get(u, Prop::Destination) != Ok(destination)
    {
        return false;
    }
    let Ok(mission_raw) = client::get(u, Prop::Mission) else {
        return false;
    };
    if !intent_matches(mission_from_raw(mission_raw), before) {
        return false;
    }
    actor_at_post(frame, actor)
}

/// Live admission for screen threat response mapped onto existing
/// `Order::Engage`: exact visible target, non-invulnerable positive fact,
/// current can_hurt_by/can_engage_by positive readings and actor at a legal
/// post for a live protected site.
pub(crate) fn admit_engage(
    me: House,
    u: Techno,
    ty: i64,
    at: CellKey,
    victim: Victim,
    frame: Option<&ScreenInput>,
    now: Tick,
) -> bool {
    let Some(frame) = frame else {
        return false;
    };
    if u.0 == NO_HANDLE
        || client::budget_left() < crate::MIN_BUDGET.saturating_add(15_000)
        || !admit_engage_facts(frame, u.0, ty, at, &victim, now)
    {
        return false;
    }
    if client::get(u, Prop::Owner) != Ok(me.0)
        || client::get(u, Prop::OnMap) != Ok(1)
        || client::get(u, Prop::Type) != Ok(ty)
        || !client::get(u, Prop::HealthPercent).is_ok_and(|hp| hp > 0)
        || client::get(u, Prop::Cell) != Ok(at.0)
    {
        return false;
    }
    let target = Techno(victim.contact.target);
    if client::get(target, Prop::Visible) != Ok(1)
        || client::get(target, Prop::OnMap) != Ok(1)
        || client::get(target, Prop::Relation) != Ok(Relation::Enemy as i64)
        || client::get(target, Prop::Type) != Ok(victim.ty)
        || client::get(target, Prop::Cell) != Ok(victim.contact.cell.0)
        || !client::get(target, Prop::Health).is_ok_and(|hp| hp > 0)
        || crate::adapter_facts::visible_enemy_invulnerable(target) != Ok(false)
        || crate::adapter_facts::can_hurt_by(u, target) != Ok(true)
        || crate::adapter_facts::can_engage_by(u, target) != Ok(true)
    {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use skylyn::core::TaskId;
    use skylyn::ra2::runtime::front::intel::screen_ops::{ScreenPlanner, ScreenRuntimeView};

    fn aid(native: i64) -> ActorId {
        ActorId { session: 1, native, incarnation: 1 }
    }
    fn known(value: bool) -> Fact<bool> { Fact::Known(value) }
    fn p(x: u16, y: u16) -> Post {
        Post { cell: CellKey(1 + i64::from(x) + 512 * i64::from(y)), xy: (x, y) }
    }
    fn actor(native: i64, xy: (u16, u16)) -> ScreenActor {
        ScreenActor {
            id: aid(native),
            ty: 70,
            cell: p(xy.0, xy.1).cell,
            xy,
            hp: 1000,
            controllable: known(true),
            combat: known(true),
            can_screen: known(true),
            authorized: known(true),
            in_service: known(false),
            guardable: known(true),
            quiet: known(true),
            mission: ScreenMission::Sleep,
            target: Fact::Known(0),
            destination: Fact::Known(0),
        }
    }
    fn site(kind: ScreenSiteKind) -> ScreenSite {
        ScreenSite {
            id: aid(4),
            ty: 36,
            at: p(20, 20),
            hp: 1000,
            kind,
            owned: known(true),
            active: known(true),
            threatened: known(false),
        }
    }
    fn post(xy: (u16, u16)) -> ScreenPost {
        ScreenPost {
            cell: p(xy.0, xy.1).cell,
            xy,
            reachable: known(true),
            safe: known(true),
            covered: known(true),
        }
    }
    fn threat(handle: i64, xy: (u16, u16)) -> ScreenThreat {
        let cell = p(xy.0, xy.1).cell;
        ScreenThreat {
            victim: Victim {
                contact: Contact { target: handle, ty: 80, hp: 500, cell, xy, building: false },
                ty: 80,
            },
            visible: known(true),
            hostile: known(true),
            invulnerable: known(false),
        }
    }
    fn frame(now: Tick, actor: ScreenActor, post_xy: (u16, u16)) -> ScreenInput {
        let mut input = ScreenInput {
            at: now,
            complete: true,
            sites: vec![site(ScreenSiteKind::Core)],
            actors: vec![actor],
            threats: vec![],
            ..Default::default()
        };
        input.posts.insert((aid(1), aid(4)), vec![post(post_xy)]);
        input
    }

    #[test]
    fn projection_gate_requires_old_host_capabilities_budget_pages_and_stamp() {
        let floor = crate::MIN_BUDGET + SCREEN_FLOOR_EXTRA;
        assert!(projection_gate(floor, 1, true, true, true));
        assert!(!projection_gate(floor - 1, 1, true, true, true));
        assert!(!projection_gate(floor, 0, true, true, true));
        assert!(!projection_gate(floor, 1, false, true, true));
        assert!(!projection_gate(floor, 1, true, false, true));
        assert!(!projection_gate(floor, 1, true, true, false));
    }

    #[test]
    fn site_kind_maps_core_captured_key_and_other() {
        assert_eq!(site_kind(Some(Role::Yard), false), ScreenSiteKind::Core);
        assert_eq!(site_kind(None, true), ScreenSiteKind::Core);
        assert_eq!(site_kind(Some(Role::Building(Item::Tech)), false), ScreenSiteKind::Captured);
        assert_eq!(site_kind(Some(Role::Other), false), ScreenSiteKind::Captured);
        for item in [Item::Barracks, Item::Refinery, Item::Weapons, Item::Power] {
            assert_eq!(site_kind(Some(Role::Building(item)), false), ScreenSiteKind::Key);
        }
        assert_eq!(site_kind(Some(Role::Truck), false), ScreenSiteKind::Other);
    }

    #[test]
    fn candidate_post_points_are_bounded_unique_screen_ring_cells() {
        let points = candidate_post_points((20, 20));
        assert!(!points.is_empty());
        let mut unique = points.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), points.len());
        for xy in &points {
            let d = chebyshev(*xy, (20, 20));
            assert!((SCREEN_POST_MIN_RADIUS..=SCREEN_POST_MAX_RADIUS).contains(&d));
        }
        assert!(points.contains(&(20, 16)));
        assert!(points.contains(&(14, 14)));
    }

    #[test]
    fn post_safe_fact_uses_conservative_reach_and_never_unknown_safe() {
        let threat = (10u16, 10u16);
        assert_eq!(post_safe_fact((10, 19), &[(threat, Fact::Known(8))]), Fact::Known(false));
        assert_eq!(post_safe_fact((10, 20), &[(threat, Fact::Known(8))]), Fact::Known(true));
        assert_eq!(post_safe_fact((30, 30), &[(threat, Fact::Unknown)]), Fact::Unknown);
        assert_eq!(post_safe_fact((30, 30), &[]), Fact::Known(true));
        assert_eq!(post_safe_fact((10, 10), &[(threat, Fact::Known(0))]), Fact::Known(true));
    }

    #[test]
    fn pair_and_invulnerability_facts_are_positive_only_never_unknown_false() {
        assert_eq!(pair_fact(true, Ok(true)), Fact::Known(true));
        assert_eq!(pair_fact(true, Ok(false)), Fact::Known(false));
        assert_eq!(pair_fact(false, Ok(true)), Fact::Unknown);
        assert_eq!(pair_fact(true, Err(Status::Unsupported)), Fact::Unknown);
        assert_eq!(invulnerability_fact(Ok(true)), Fact::Known(true));
        assert_eq!(invulnerability_fact(Ok(false)), Fact::Known(false));
        assert_eq!(invulnerability_fact(Err(Status::Gone)), Fact::Unknown);
    }

    #[test]
    fn move_admission_requires_live_post_reach_safety_and_authorization() {
        let ok = frame(100, actor(1, (30, 30)), (18, 20));
        let target = p(18, 20);
        assert!(admit_move_facts(&ok, 1, 70, &target, 100));
        assert!(!admit_move_facts(&ok, 1, 70, &target, 101));
        let mut bad = ok.clone();
        bad.posts.get_mut(&(aid(1), aid(4))).unwrap()[0].reachable = Fact::Unknown;
        assert!(!admit_move_facts(&bad, 1, 70, &target, 100));
        let mut bad = ok.clone();
        bad.posts.get_mut(&(aid(1), aid(4))).unwrap()[0].safe = known(false);
        assert!(!admit_move_facts(&bad, 1, 70, &target, 100));
        let mut bad = ok.clone();
        bad.actors[0].authorized = known(false);
        assert!(!admit_move_facts(&bad, 1, 70, &target, 100));
        let mut bad = ok.clone();
        bad.sites.clear();
        assert!(!admit_move_facts(&bad, 1, 70, &target, 100));
        let at_post = frame(100, actor(1, (18, 20)), (18, 20));
        assert!(!admit_move_facts(&at_post, 1, 70, &target, 100));
    }

    #[test]
    fn guard_and_engage_admission_reject_unknown_unsafe_and_misplaced_facts() {
        let ok = frame(100, actor(1, (18, 20)), (18, 20));
        assert!(admit_guard_facts(&ok, 1, 70, p(18, 20).cell, 0, 0, 100));
        let mut bad = ok.clone();
        bad.actors[0].quiet = Fact::Unknown;
        assert!(!admit_guard_facts(&bad, 1, 70, p(18, 20).cell, 0, 0, 100));
        let mut bad = ok.clone();
        bad.actors[0].guardable = Fact::Unknown;
        assert!(!admit_guard_facts(&bad, 1, 70, p(18, 20).cell, 0, 0, 100));
        let mut bad = ok.clone();
        bad.actors[0].mission = ScreenMission::Guard;
        assert!(!admit_guard_facts(&bad, 1, 70, p(18, 20).cell, 0, 0, 100));
        let mut bad = ok.clone();
        bad.actors[0].target = Fact::Known(55);
        assert!(!admit_guard_facts(&bad, 1, 70, p(18, 20).cell, 0, 0, 100));
        let mut engaged = ok.clone();
        engaged.threats = vec![threat(90, (22, 20))];
        engaged.can_hurt.insert((aid(1), 90), known(true));
        engaged.engageable.insert((aid(1), 90), known(true));
        let victim = engaged.threats[0].victim;
        assert!(admit_engage_facts(&engaged, 1, 70, p(18, 20).cell, &victim, 100));
        for mutate in 0..6usize {
            let mut bad = engaged.clone();
            match mutate {
                0 => bad.threats[0].visible = Fact::Unknown,
                1 => bad.threats[0].invulnerable = Fact::Unknown,
                2 => bad.threats[0].invulnerable = known(true),
                3 => { bad.can_hurt.insert((aid(1), 90), Fact::Unknown); }
                4 => { bad.engageable.insert((aid(1), 90), known(false)); }
                5 => bad.actors[0] = actor(1, (30, 30)),
                6 => bad.sites.clear(),
                _ => unreachable!(),
            }
            assert!(!admit_engage_facts(&bad, 1, 70, p(18, 20).cell, &victim, 100));
        }
        assert!(!admit_engage_facts(&engaged, 1, 70, p(18, 20).cell, &victim, 101));
    }

    #[test]
    fn projection_caps_and_budget_shortfall_flip_complete() {
        // Own rows / enemies / per-site actors / per-pair posts use
        // capped_len; exceeding any cap must mark the projection incomplete.
        for cap in [
            MAX_OWN_ROWS,
            MAX_ENEMIES,
            MAX_POST_ACTORS_PER_SITE,
            MAX_POSTS_PER_PAIR,
        ] {
            let mut complete = true;
            assert_eq!(capped_len(cap, cap, &mut complete), cap);
            assert!(complete);
            assert_eq!(capped_len(cap + 1, cap, &mut complete), cap);
            assert!(!complete);
        }

        // Site and actor pushes require free capacity; the dropped candidate
        // flips complete.
        let mut complete = true;
        for len in 0..MAX_OWN_SITES {
            assert!(has_cap_room(len, MAX_OWN_SITES, &mut complete));
        }
        assert!(complete);
        assert!(!has_cap_room(MAX_OWN_SITES, MAX_OWN_SITES, &mut complete));
        assert!(!complete);
        let mut complete = true;
        for len in 0..MAX_OWN_ACTORS {
            assert!(has_cap_room(len, MAX_OWN_ACTORS, &mut complete));
        }
        assert!(complete);
        assert!(!has_cap_room(MAX_OWN_ACTORS, MAX_OWN_ACTORS, &mut complete));
        assert!(!complete);

        // Pair-query cap: exactly MAX_PAIR_QUERIES are allowed; the next
        // eligible pair or a budget-floor shortfall flips complete.
        let mut complete = true;
        let mut used = 0usize;
        for _ in 0..MAX_PAIR_QUERIES {
            assert!(take_pair_query(
                &mut used,
                MAX_PAIR_QUERIES,
                true,
                &mut complete
            ));
        }
        assert!(complete);
        assert!(!take_pair_query(
            &mut used,
            MAX_PAIR_QUERIES,
            true,
            &mut complete
        ));
        assert!(!complete);
        let mut complete = true;
        let mut used = 0usize;
        assert!(!take_pair_query(
            &mut used,
            MAX_PAIR_QUERIES,
            false,
            &mut complete
        ));
        assert!(!complete);
        assert_eq!(used, 0);

        // Guest reach cap: every guest probe consumes one slot; the next
        // request or a budget-floor shortfall keeps Unknown and flips complete.
        let mut complete = true;
        let mut remaining = MAX_GUEST_REACH;
        for _ in 0..MAX_GUEST_REACH {
            assert!(take_guest_reach(&mut remaining, true, &mut complete));
        }
        assert!(complete);
        assert!(!take_guest_reach(&mut remaining, true, &mut complete));
        assert!(!complete);
        assert_eq!(remaining, 0);
        let mut complete = true;
        let mut remaining = 1;
        assert!(!take_guest_reach(&mut remaining, false, &mut complete));
        assert!(!complete);
        assert_eq!(remaining, 1);
    }

    #[test]
    fn incomplete_projection_suppresses_release_and_new_engage_while_keeping_entry() {
        let mut planner = ScreenPlanner::default();
        let base = frame(100, actor(1, (18, 20)), (18, 20));
        let first = planner.step(100, &base, &ScreenRuntimeView::default());
        assert_eq!(first.proposals.len(), 1);
        assert!(first.releases.is_empty());
        assert!(planner.on_submitted(aid(1), TaskId(7), 100));
        assert_eq!(planner.entry_count(), 1);
        assert!(planner.assignment(aid(1)).is_some());

        // A cap/truncation-marked Host projection may omit existing sites,
        // actors or holders. complete=false must suppress ActorLost/SiteLost
        // releases and speculative Move/Guard/Engage while preserving entries.
        let mut truncated = ScreenInput {
            at: 101,
            complete: false,
            threats: vec![threat(90, (22, 20))],
            ..Default::default()
        };
        truncated.can_hurt.insert((aid(1), 90), known(true));
        truncated.engageable.insert((aid(1), 90), known(true));
        let plan = planner.step(101, &truncated, &ScreenRuntimeView::default());
        assert!(plan.proposals.is_empty());
        assert!(plan.releases.is_empty());
        assert_eq!(planner.entry_count(), 1);
        assert!(planner.assignment(aid(1)).is_some());
        assert!(planner.pending_command(aid(1)).is_none());

        // Even a complete-shaped frame carrying positive pair facts cannot
        // issue a new Engage when Host marks the projection incomplete.
        let mut full = frame(101, actor(1, (18, 20)), (18, 20));
        full.threats.push(threat(90, (22, 20)));
        full.can_hurt.insert((aid(1), 90), known(true));
        full.engageable.insert((aid(1), 90), known(true));
        full.complete = false;
        let mut fresh = ScreenPlanner::default();
        let plan = fresh.step(101, &full, &ScreenRuntimeView::default());
        assert!(plan.proposals.is_empty());
        assert!(plan.releases.is_empty());
        assert_eq!(fresh.entry_count(), 0);
    }
}

/// Never return more than `cap` items; any dropped tail marks the Host
/// projection incomplete so the planner fails closed instead of releasing
/// from partial coverage.
fn capped_len(len: usize, cap: usize, complete: &mut bool) -> usize {
    if len > cap {
        *complete = false;
        cap
    } else {
        len
    }
}

/// Reserve capacity for one more projected site/actor; a full bounded vector
/// marks the projection incomplete instead of silently dropping the candidate.
fn has_cap_room(len: usize, cap: usize, complete: &mut bool) -> bool {
    if len >= cap {
        *complete = false;
        false
    } else {
        true
    }
}

/// Consume one bounded pair-query slot. Hitting the pair cap or the budget
/// floor marks the projection incomplete and stops further pair queries.
fn take_pair_query(
    used: &mut usize,
    cap: usize,
    budget_ok: bool,
    complete: &mut bool,
) -> bool {
    if *used >= cap || !budget_ok {
        *complete = false;
        false
    } else {
        *used += 1;
        true
    }
}

/// Consume one bounded guest reach probe. Cap exhaustion or a budget-floor
/// shortfall leaves reachability Unknown and marks the projection incomplete.
fn take_guest_reach(remaining: &mut usize, budget_ok: bool, complete: &mut bool) -> bool {
    if *remaining == 0 || !budget_ok {
        *complete = false;
        false
    } else {
        *remaining -= 1;
        true
    }
}
