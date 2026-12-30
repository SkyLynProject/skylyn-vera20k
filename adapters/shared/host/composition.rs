//! Optional legal, current direct-fire survey for the active reinforcement
//! policy. No hidden-unit reads, no command writer, and no simulated damage
//! credit for unsupported weapons/modes. Keep expensive work budget-bounded.
use super::*;
/// ABI facts consumed by raw Prop ids (Host-sdk 444/446/448/449). Raw ids keep
/// this shared host module compilable against the legacy Copilot SDK pin; an
/// old Host answers Err(Unsupported), which every gate treats as fallback.
const PROP_OPERATIONAL: Prop = Prop(448);
use super::aux_production::{direct_match, flag, integer, name, weapon};
use skylyn::ra2::{
    composition::{MatchupFrame, MatchupKind, MatchupRow, matchup_quality},
    l0::{combat::WeaponMatch, policy::squads_policy::squared_distance,
        siege_counter::{BatteryCandidate, CounterCandidate,
        choose_counter, desired_count, focus_battery}},
    runtime::reinforce::Roster,
};
use vera20k_sdk::{Layer, Relation};

const MAX_ROWS: usize = 8;
const RESERVE: i32 = FIND_RESERVE + 100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Target { kind: MatchupKind, ty: i64, air: bool, reach: i32 }

thread_local! {
    static QUALITY: std::cell::RefCell<BTreeMap<(i64,Target),(u64,u64)>> = Default::default();
}
pub(super) fn invalidate() { QUALITY.with(|c|c.borrow_mut().clear()); }

fn cached_quality(now:u64,ty:i64,target:Target)->Option<u64> {
    let key=(ty,target);
    if let Some(q)=QUALITY.with(|c| c.borrow().get(&key).filter(|(at,_)|now>=*at && now-*at<360).map(|(_,q)|*q)) {
        return Some(q);
    }
    let q=quality(ty,target)?;
    QUALITY.with(|c| {let mut c=c.borrow_mut();if c.len()<4096||c.contains_key(&key){c.insert(key,(now,q));}});
    Some(q)
}

/// Plain type armament only: active gunner/deploy/occupant modes and custom
/// turret arrays require separate native facts. None never means unarmed.
fn guns(n: &str) -> Option<Vec<String>> {
    if flag(n,"Gunner",false)? || flag(n,"DeployFire",false)?
        || flag(n,"DeployToFire",false)? || integer(n,"TurretCount",0)? > 0 {
        return None;
    }
    Some([rule(n,"Primary")?,rule(n,"Secondary")?].into_iter()
        .filter(|w| !w.is_empty()).collect())
}

/// Enemy/visible-building threat modelling only: own-only `Prop::Online` is
/// intentionally NOT read on foreign objects. A structure under construction
/// (public fact) is not yet a threat; Unknown/Err operational status is treated
/// as a *possible* threat rather than mechanically excluding it. This is not
/// an action permission and does not prove the enemy building is powered.
fn foreign_structure_threat_possible(under_construction: Result<i64, Status>,
    operational: Result<i64, Status>) -> bool {
    if matches!(under_construction, Ok(v) if v != 0) { return false; }
    match operational {
        Ok(0) => false, // visible Operational false may tighten threat retention
        Ok(_) => true,
        Err(_) => true, // old Host/Unsupported/HIDDEN stays possible threat, not mechanical reject
    }
}
fn threat(u: Techno, ty: i64, category: i64, air: bool) -> Option<Target> {
    let n = name(ty)?;
    if flag(&n,"Naval",false)? || flag(&n,"Underwater",false)?
        || flag(&n,"Spawned",false)? || flag(&n,"Suicide",false)?
        || flag(&n,"Harvester",false)? || flag(&n,"ResourceGatherer",false)?
        || flag(&n,"Engineer",false)? || flag(&n,"Infiltrate",false)? { return None; }
    if category == Category::Building as i64
        && !foreign_structure_threat_possible(client::get(u,Prop::UnderConstruction),
            client::get(u,PROP_OPERATIONAL)) { return None; }
    let mut reach = 0i32;
    let mut control = 0i32;
    for gun in guns(&n)? {
        if flag(&gun,"NeverUse",false)? { continue; }
        let w = weapon(&gun)?;
        let range = i32::try_from(client::get(w,Prop::Range).ok()?).ok()?.max(0).saturating_add(255)/256;
        let warhead = rule(&gun,"Warhead")?;
        if warhead.is_empty() { return None; }
        if flag(&warhead,"MindControl",false)? { control = control.max(range); }
        if client::get(w,Prop::Damage).ok()? > 0 || control > 0 { reach = reach.max(range); }
    }
    if reach <= 0 { return None; }
    let kind = if control > 0 { MatchupKind::Controller }
        else if air { MatchupKind::Air }
        else if category == Category::Building as i64 { MatchupKind::Battery }
        else if reach >= 7 { MatchupKind::Standoff }
        else if category == Category::Vehicle as i64 { MatchupKind::Armour }
        else if category == Category::Infantry as i64 { MatchupKind::Infantry }
        else { return None; };
    Some(Target { kind, ty, air, reach: if control > 0 { control } else { reach } })
}

/// Positive direct output across mutually exclusive slots. If an unmodeled
/// slot is the only possible answer, keep coverage/quality unknown.
fn quality(ty: i64, target: Target) -> Option<u64> {
    let n = name(ty)?;
    let immune = flag(&n,"ImmuneToPsionics",false)?;
    let mut best = 0;
    let mut unknown = false;
    for gun in guns(&n)? {
        match direct_match(&gun,target.ty,target.air) {
            Some(WeaponMatch::Direct(f)) => best = best.max(matchup_quality(f,target.kind,target.reach,immune)),
            Some(WeaponMatch::Incompatible) => {},
            _ => unknown = true,
        }
    }
    if best == 0 && unknown { None } else { Some(best) }
}

/// Complete visible subset only. An optional survey may be skipped under
/// budget pressure, but that must not invalidate the mandatory own snapshot.
pub(super) fn survey(me: House, now: u64, assets: &[Asset], roster: &Roster,
    vehicle: Line) -> Option<MatchupFrame> {
    if roster.choices.is_empty() || client::budget_left() < RESERVE { return None; }
    let enemies = pages::<24>(Find::objects().seen_by(me)
        .where_prop(Prop::OnMap,Op::Eq,1).where_prop(Prop::Visible,Op::Eq,1)
        .where_prop(Prop::Relation,Op::Eq,Relation::Enemy as i64)
        .where_prop(Prop::HealthPercent,Op::Gt,0),2).complete().ok()?;
    if enemies.is_empty() {return Some(MatchupFrame{observed_at:now,rows:Vec::new()});}
    let homes = assets.iter().filter(|a| a.role == Role::Yard && a.ready)
        .map(|a| Cell(a.cell.0)).collect::<Vec<_>>();
    // A live own chassis is one availability credit, not its whole
    // theoretical arsenal. Preserve Unknown if an eligibility read fails.
    let mut held = BTreeMap::<i64,usize>::new();
    let mut coverage_known = true;
    let mut positions=Vec::new();
    for &(id,ty,_) in &roster.mobile {
        if client::budget_left() < RESERVE { return None; }
        let u = Techno(id.native);
        let (Ok(hp),Ok(passengers),Ok(deploy))=(client::get(u,Prop::HealthPercent),
            client::get(u,Prop::PassengerCount),client::get(u,Prop::Deployed))
        else {coverage_known=false;continue;};
        // F31: old DisableWeapons is module-only effective_stat; nonzero is a
        // known module block, zero/Err never proves effective enabled
        // (Ares/Phobos disable missing). This availability heuristic is not a
        // fire permission; Front native/Pair checks remain final. Unknown is
        // not treated as a positive block here (avoid false reject).
        let disabled=client::get(u,Prop::DisableWeapons);
        if hp<50 || passengers!=0 || deploy!=0 || engagement::module_disable_blocks(disabled) {continue;}
        let mission=client::get(u,Prop::Mission).ok();
        if mission.is_none(){coverage_known=false;continue;}
        if mission==Some(Mission::Enter as i64){continue;}
        *held.entry(ty).or_default() += 1;
        if let Ok(raw)=client::get(u,Prop::Cell){if raw!=NO_HANDLE{positions.push(Cell(raw));}}
    }
    let mut groups = BTreeMap::<Target,(usize,usize)>::new();
    for &raw in &enemies {
        if client::budget_left() < RESERVE { return None; }
        let u = Techno(raw);
        let ty = client::get(u,Prop::Type).ok()?;
        let category = client::get(u,Prop::Category).ok()?;
        let c = Cell(client::get(u,Prop::Cell).ok()?);
        if c.0 == NO_HANDLE { continue; }
        // Read only the just-observed visible entity. Do not guess airborne
        // from a nominal vehicle/aircraft category, or query hidden targets.
        let air = match client::get(u,Prop::Layer) {
            Ok(v) if v == Layer::Air as i64 => true,
            Ok(v) if v == Layer::Ground as i64 || v == Layer::Surface as i64 => false,
            // Unknown/underground/top layer cannot supply a positive row.
            _ => continue,
        };
        let Some(target) = threat(u,ty,category,air) else { continue; };
        let local = homes.iter().any(|h| squared_distance((h.x(),h.y()),(c.x(),c.y())) <= 44*44)
            || positions.iter().any(|h| squared_distance((h.x(),h.y()),(c.x(),c.y())) <= 16*16);
        let (near,far) = groups.entry(target).or_default();
        if local { *near = near.saturating_add(1).min(32); }
        else { *far = far.saturating_add(1).min(32); }
    }
    let mut groups = groups.into_iter().collect::<Vec<_>>();
    groups.sort_by_key(|(t,(n,f))| (*n == 0,t.kind,std::cmp::Reverse(*n),std::cmp::Reverse(*f),t.ty,t.air,t.reach));
    let mut rows = Vec::new();
    let mut classes = BTreeMap::<MatchupKind,usize>::new();
    let pending = [vehicle,roster.infantry];
    for (target,(near,far)) in groups {
        if rows.len() >= MAX_ROWS { break; }
        let n = classes.entry(target.kind).or_default();
        if *n >= 2 { continue; }
        *n += 1;
        let mut answers = BTreeMap::<i64,Option<u64>>::new();
        let mut ask = |ty: i64| -> Option<u64> {
            if let Some(&q) = answers.get(&ty) { return q; }
            if client::budget_left() < RESERVE { return None; }
            let q = cached_quality(now,ty,target);
            answers.insert(ty,q);
            q
        };
        let mut offered = BTreeMap::new();
        for c in &roster.choices { if let Some(q) = ask(c.ty) { offered.insert(c.ty,q); } }
        let mut coverage = coverage_known.then_some(0usize);
        for (&ty,&count) in &held {
            coverage = coverage.zip(ask(ty)).map(|(v,q)| v.saturating_add(if q > 0 { count } else { 0 }));
        }
        for line in pending {
            if let Line::Busy(ty) | Line::Ready(ty) = line {
                // A paid or queued miner does not fill a combat gap. Only a
                // recognized ground fighter can contribute one pending body.
                if roster.choices.iter().any(|c| c.ty == ty) || roster.native_products.iter().any(|&(t,k)|
                    t == ty && matches!(k,Product::Armor|Product::Infantry)) {
                    coverage = coverage.zip(ask(ty)).map(|(v,q)| v.saturating_add(usize::from(q > 0)));
                } else if !roster.native_products.contains(&(ty,Product::Miner))&&!roster.native_products.contains(&(ty,Product::Maker)) {
                    coverage=None;
                }
            } else if matches!(line,Line::Contested | Line::OpaqueDebt) {coverage=None;}
        }
        if client::budget_left() < RESERVE { return None; }
        rows.push(MatchupRow { kind:target.kind, ty:target.ty,near,far,covered:coverage,quality:offered });
    }
    // W08-1: visible dangerous operational battery -> focus_battery -> viable
    // counter choice via L0 siege_counter (rule-derived only; hidden/unproven
    // weapons/positions never become a battery). The choice is carried on a
    // dedicated Battery marker row (ty=-1, near=desired_count, covered=owned,
    // quality={chosen_type:1}) consumed by runtime/reinforce.rs::plan.
    if client::budget_left() >= RESERVE {
        let mut batteries: Vec<BatteryCandidate> = Vec::new();
        for &raw in enemies.iter().take(16) {
            if client::budget_left() < RESERVE { break; }
            let u = Techno(raw);
            if client::get(u, Prop::Category) != Ok(Category::Building as i64) { continue; }
            let Ok(ty) = client::get(u, Prop::Type) else { continue; };
            let Some(n) = name(ty) else { continue; };
            let Some(gs) = guns(&n) else { continue; };
            let mut reach = 0i32;
            for gun in &gs {
                if flag(gun, "NeverUse", false) != Some(false) { continue; }
                let Some(w) = weapon(gun) else { continue; };
                let dmg = client::get(w, Prop::Damage).ok().unwrap_or(0);
                let r = client::get(w, Prop::Range).ok().unwrap_or(0);
                if dmg > 0 && r > 0 {
                    let cells = i32::try_from(r).unwrap_or(0).saturating_add(255) / 256;
                    reach = reach.max(cells);
                }
            }
            if reach <= 0 { continue; }
            let Ok(raw_cell) = client::get(u, Prop::Cell) else { continue; };
            if raw_cell == NO_HANDLE { continue; }
            let c = Cell(raw_cell);
            // Visible enemy battery: `Online` is own-only/HIDDEN for foreign
            // objects here, so do not mechanically reject every enemy battery.
            // Only exclude a publicly known under-construction structure; an
            // unknown individual power/operational state stays a possible threat.
            let operational = foreign_structure_threat_possible(client::get(u, Prop::UnderConstruction),
                client::get(u, PROP_OPERATIONAL));
            let invulnerable = match crate::adapter_facts::invulnerability_left(u) {
                Ok(left) => left > 0,
                Err(_) => false,
            };
            let capture_prize = flag(&n, "Capturable", false) == Some(true) && gs.is_empty();
            let near_army = positions.iter().any(|p| {
                p.x().abs_diff(c.x()).max(p.y().abs_diff(c.y())) <= 22
            });
            batteries.push(BatteryCandidate { id: raw as u64, cell: (c.x(), c.y()), reach,
                dangerous: true, operational, incident: false, clearance: false,
                near_army, invulnerable, capture_prize });
        }
        let fronts: Vec<(u16,u16)> = homes.iter().map(|c|(c.x(),c.y()))
            .chain(positions.iter().map(|c|(c.x(),c.y()))).take(32).collect();
        if let Some(battery) = focus_battery(&fronts, &batteries) {
            let mut cands: Vec<CounterCandidate> = Vec::new();
            for c in &roster.choices {
                if client::budget_left() < RESERVE { break; }
                let Some(n) = name(c.ty) else { continue; };
                let Some(gs) = guns(&n) else { continue; };
                let mut rmax = 0i32;
                for gun in &gs {
                    if flag(gun, "NeverUse", false) != Some(false) { continue; }
                    let Some(w) = weapon(gun) else { continue; };
                    if client::get(w, Prop::Damage).ok().unwrap_or(0) <= 0 { continue; }
                    let r = client::get(w, Prop::Range).ok().unwrap_or(0);
                    if r > 0 { rmax = rmax.max(i32::try_from(r).unwrap_or(0).saturating_add(255) / 256); }
                }
                if rmax <= 0 { continue; }
                let Ok(sraw)=client::get(TypeRef(c.ty), Prop::Strength) else { continue; };
                let Ok(strength)=i32::try_from(sraw) else { continue; };
                cands.push(CounterCandidate { ty: c.ty, price: c.cost,
                    owned: roster.mobile.iter().filter(|x| x.1 == c.ty).count(),
                    flying: false, vehicle: c.kind == Product::Armor,
                    strength, reach_vs_battery: rmax, air_ok: false, buildable: true });
            }
            if let Some(choice) = choose_counter(&cands, battery.reach) {
                let owned = cands.iter().find(|c| c.ty == choice.ty).map_or(0, |c| c.owned);
                let desired = desired_count(choice.kind, choice.range, battery.nearby_guns.max(1));
                if owned < desired {
                    let mut quality = BTreeMap::new();
                    quality.insert(choice.ty, 1u64);
                    rows.push(MatchupRow { kind: MatchupKind::Battery, ty: -1,
                        near: desired, far: 0, covered: Some(owned), quality });
                }
            }
        }
    }
    Some(MatchupFrame { observed_at: now, rows })
}

#[cfg(test)]
mod round31_operational_tests{
    use super::*;
    #[test]
    fn enemy_building_threat_does_not_use_own_only_online_and_keeps_unknown(){
        assert!(foreign_structure_threat_possible(Ok(0),Ok(1)),"operational true");
        assert!(!foreign_structure_threat_possible(Ok(0),Ok(0)),"visible Operational false tightens threat");
        assert!(!foreign_structure_threat_possible(Ok(1),Ok(1)),"under construction excluded");
        assert!(foreign_structure_threat_possible(Err(Status::Unsupported),Err(Status::Unsupported)),"old/unsupported operational stays possible threat, not mechanical reject");
        assert!(foreign_structure_threat_possible(Err(Status::Gone),Err(Status::Gone)),"hidden operational read does not exclude as threat");
        assert!(foreign_structure_threat_possible(Ok(0),Err(Status::Unsupported)),"unknown Operational stays possible threat");
    }
}