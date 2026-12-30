use super::*;
use vera20k_sdk::Layer;
use skylyn::ra2::{
    l0::{
        plan_policy::BuildPlanItem as Item,
        special_buildings::{Buildability, HarvesterCandidate, harvester},
    },
    runtime::service::{District, Field, OreEvidence},
};
pub(super) fn vehicle(me: House) -> Option<Line> {
    read_line(
        me,
        Prop::Factory_Vehicle_Type,
        Prop::Factory_Vehicle_Queued,
        Prop::Factory_Vehicle_Ready,
    )
}
pub(super) fn read_line(me: House, product: Prop, queued: Prop, ready: Prop) -> Option<Line> {
    read_factory_line(me, product, queued, ready)
}
pub(super) fn naval(me: House) -> Option<Line> {
    read_line(me, Prop::Factory_Naval_Type, Prop::Factory_Naval_Queued, Prop::Factory_Naval_Ready)
}
pub(super) fn aircraft(me: House) -> Option<Line> {
    read_line(me, Prop::Factory_Aircraft_Type, Prop::Factory_Aircraft_Queued, Prop::Factory_Aircraft_Ready)
}
pub(super) fn defense(me:House)->Option<Line> {
    read_line(me,Prop::Factory_Defense_Type,Prop::Factory_Defense_Queued,Prop::Factory_Defense_Ready)
}
pub(super) fn auxiliary(me: House) -> AuxiliaryLines {
    AuxiliaryLines {
        defense: defense(me).unwrap_or(Line::Contested),
        naval: naval(me).unwrap_or(Line::Contested),
        aircraft: aircraft(me).unwrap_or(Line::Contested),
    }
}
pub(super) fn observe_ore(c:Cell)->Option<skylyn::ra2::l0::ore::OreObservation>{
    if !AUTONOMOUS || !native_mineral_view_available(){return None;}
    let units=u16::try_from(client::get(c,mineral_prop()).ok()?).ok()?;
    (units<=256).then_some(skylyn::ra2::l0::ore::OreObservation{xy:xy(c),units})
}
fn xy(c: Cell) -> (u16, u16) {
    (c.x(), c.y())
}
/// Positive own-only evidence that a unit has acknowledged a repair bay or
/// entered repair service. Err/Unsupported is unknown and falls through to
/// the existing rule so ordinary/unsupported hosts are never rejected.
fn in_repair_state(repairing:Result<bool,Status>,bay:Result<Option<Techno>,Status>)->bool{
    matches!(repairing,Ok(true))||matches!(bay,Ok(Some(_)))
}
pub(super) fn in_repair(u:Techno)->bool{
    in_repair_state(crate::adapter_facts::repairing(u),
        crate::adapter_facts::repair_bay(u))
}
/// Positive own-only risk evidence: an attached parasite or a two-sided own
/// tank-bunker installation. Err/Unsupported (legacy Copilot/old Host) is
/// Unknown and never treated as false or as authorization.
fn risk_state(parasite:Result<bool,Status>,bunker:Result<Option<Techno>,Status>)->bool{
    matches!(parasite,Ok(true))||matches!(bunker,Ok(Some(_)))
}
fn risk_blocked(u:Techno)->bool{
    risk_state(crate::adapter_facts::has_parasite(u),
        crate::adapter_facts::own_tank_bunker(u))
}
fn controlled_by_foreign_state(fact:Result<bool,Status>)->bool{matches!(fact,Ok(true))}
fn foreign_controlled(u:Techno)->bool{
    controlled_by_foreign_state(crate::adapter_facts::controlled_by_foreign(u))
}
/// Positive own-only repair-bay availability combined with a currently
/// damaged own Vehicle. Err/Unsupported/Gone and healthy/unknown-health
/// actors fall through to the prior gates; this never names a bay or claims
/// CanLoad success.
fn damaged_repair_health(health_percent:Option<i64>)->bool{
    health_percent.is_some_and(|hp|(1..100).contains(&hp))
}
fn repair_bay_available_state(available:Result<bool,Status>,health_percent:Option<i64>)->bool{
    matches!(available,Ok(true))&&damaged_repair_health(health_percent)
}
/// Prop 363: some own available repair bay answers CanLoad Roger for this
/// own grounded actor. Still no bay identity and the real Enter receiver owns
/// docking; only positive Ok(true) is evidence.
fn repair_bay_visit_available_state(visit:Result<bool,Status>,health_percent:Option<i64>)->bool{
    matches!(visit,Ok(true))&&damaged_repair_health(health_percent)
}
/// Only an own grounded damaged Vehicle may defer ordinary service/combat:
/// the new accessible-bay witness (visit) is combined with the prior
/// existence-only repair_bay_available gate; false/Err/healthy/unknown keep
/// the old gate unchanged (foreign/non-vehicle/airborne never qualify).
fn repair_bay_visit_actor(category:i64,layer:i64,on_map:i64,
    available:Result<bool,Status>,visit:Result<bool,Status>,health_percent:Option<i64>)->bool{
    category==Category::Vehicle as i64
        &&(layer==Layer::Ground as i64||layer==Layer::Surface as i64)
        &&on_map==1
        &&(repair_bay_visit_available_state(visit,health_percent)
            ||repair_bay_available_state(available,health_percent))
}
fn awaiting_repair_bay(u:Techno)->bool{
    let Ok(ty)=client::get(u,Prop::Type) else{return false;};
    let Ok(layer)=client::get(u,Prop::Layer) else{return false;};
    let Ok(on_map)=client::get(u,Prop::OnMap) else{return false;};
    let Ok(category)=client::get(TypeRef(ty),Prop::Category) else{return false;};
    repair_bay_visit_actor(category,layer,on_map,
        crate::adapter_facts::repair_bay_available(u),
        crate::adapter_facts::repair_bay_visit_available(u),
        client::get(u,Prop::HealthPercent).ok())
}
pub(super) fn empty(u: Techno) -> bool {
    !in_repair(u) && !risk_blocked(u) && !foreign_controlled(u) && !awaiting_repair_bay(u)
        && idle(u) && client::get(u, Prop::Storage) == Ok(0) && client::get(u, Prop::Deployed) == Ok(0)
}
pub(super) fn zone(ty: TypeRef) -> Option<Prop> {
    let mut buf = [0; 128];
    let name = client::name_of(NameKind::TechnoType, ty.id(), &mut buf).ok()?;
    match rule(name, "MovementZone")?.to_ascii_lowercase().as_str() {
        "crusher" => Some(Prop::Zone_Crusher),
        "normal" => Some(Prop::Zone_Normal),
        "destroyer" => Some(Prop::Zone_Destroyer),
        _ => None,
    }
}
pub(super) fn reachable(from: Cell, to: Cell, zone: Prop) -> bool {
    if !native_mineral_view_available() { return false; }
    client::get(to, mineral_prop()).is_ok_and(|x| x > 0)
        && client::get(to, Prop::Obstructed) == Ok(0)
        && client::get(from, Prop::BridgeDeck) == Ok(0)
        && client::get(to, Prop::BridgeDeck) == Ok(0)
        && client::get(from, zone).is_ok_and(|z| z > 0 && client::get(to, zone) == Ok(z))
}
pub(super) fn legal(u: Techno, t: TypeRef, c: Cell) -> bool {
    empty(u)
        && zone(t).is_some_and(|z| {
            client::get(u, Prop::Cell).is_ok_and(|from| reachable(Cell(from), c, z))
        })
}
/// One bounded visible ore query per requested survey. Use a known miner's
/// movement zone and a live bay. StandardPlayer measures actual native
/// stage + 1; the client path retains its one-unit positive-cell proxy.
/// Even a completed visible query is not an exhaustive map stock survey.
pub(super) fn ore_evidence(me: House, assets: &[Asset], now: u64,
    observations:&mut Vec<skylyn::ra2::l0::ore::OreObservation>) -> Option<OreEvidence> {
    if !native_mineral_view_available() { return None; }
    let mut bays: Vec<_> = assets.iter().filter(|a| a.ready && a.role == Role::Building(Item::Refinery)).collect();
    bays.sort_unstable_by_key(|a| a.id);
    if bays.is_empty(){return None;}
    let distance = |a:Cell,b:Cell|skylyn::ra2::l0::site_risk::cell_distance(xy(a),xy(b));
    // Each survey samples one serviced region; rotating the preferred bay
    // avoids permanently surveying only the first miner's base.
    let start=((now/300)%bays.len() as u64) as usize;
    let (bay,miner)=bays.iter().cycle().skip(start).take(bays.len()).find_map(|&bay|{
        let miner=assets.iter().filter(|a|a.role==Role::Truck
                &&!in_repair(Techno(a.id.native))&&!risk_blocked(Techno(a.id.native))
                &&!awaiting_repair_bay(Techno(a.id.native)))
            .min_by_key(|a|(distance(Cell(a.cell.0),Cell(bay.cell.0)),a.id))?;
        (distance(Cell(miner.cell.0),Cell(bay.cell.0))<=24).then_some((bay,miner))
    })?;
    let from = Cell(miner.cell.0);
    let z = zone(TypeRef(miner.ty))?;
    let zone_id = client::get(from, z).ok()?;
    if zone_id <= 0 || client::get(from, Prop::BridgeDeck) != Ok(0) { return None; }
    // The miner is a witness for this region, not for every other bay.
    let raw = pages::<256>(Find::cells().near(Cell(bay.cell.0), 24*256)
        .seen_by(me).where_prop(mineral_prop(), Op::Gt, 0), 1);
    if raw.incomplete.is_some_and(|r| r != Incomplete::PageLimit) { return None; }
    let mut complete = raw.incomplete.is_none() && bays.len() == 1;
    let mut lower_stock = 0u32;
    let mut haul = 0u64;
    let mut seen = std::collections::BTreeSet::new();
    for h in raw.handles {
        if !seen.insert(h) { continue; }
        if client::budget_left() < 220_000 { complete = false; break; }
        let c = Cell(h);
        let (Ok(value), Ok(blocked), Ok(deck), Ok(zone)) = (client::get(c, mineral_prop()),
            client::get(c, Prop::Obstructed), client::get(c, Prop::BridgeDeck), client::get(c, z))
        else { complete = false; continue; };
        if AUTONOMOUS {
            if let Ok(units)=u16::try_from(value) {
                if units<=256 && observations.len()<488 {observations.push(skylyn::ra2::l0::ore::OreObservation{xy:xy(c),units});}
            }
        }
        if value <= 0 || blocked != 0 || deck != 0 || zone != zone_id { continue; }
        let d = distance(c,Cell(bay.cell.0));
        if d <= 24 {
            // Never interpret the client currency value as growth stages.
            let amount = if AUTONOMOUS {
                let Ok(amount) = u32::try_from(value) else { complete = false; continue; };
                if amount > 256 { complete = false; continue; }
                amount
            } else { 1 };
            lower_stock = lower_stock.saturating_add(amount);
            haul = haul.saturating_add(u64::from(amount) * d as u64);
        }
    }
    Some(OreEvidence { at: now, bays: bays.iter().map(|a| a.id).collect(), lower_stock,
        mean_distance: haul.checked_div(u64::from(lower_stock)).unwrap_or(0) as u32, complete })
}
fn bay_waiting(assets: &[Asset]) -> Option<usize> {
    let mut returning = BTreeMap::<i64, usize>::new();
    for miner in assets.iter().filter(|a| a.role == Role::Truck) {
        if client::budget_left() < MIN_BUDGET * 2 { return None; }
        let unit = Techno(miner.id.native);
        if in_repair(unit)||risk_blocked(unit)||foreign_controlled(unit)||awaiting_repair_bay(unit) { continue; }
        let cargo = client::get(unit, Prop::Storage).ok()?;
        if cargo < 0 { return None; }
        if cargo == 0 { continue; }
        let dest = client::get(unit, Prop::Destination).ok()?;
        if let Some(bay) = assets.iter().find(|a| a.ready
            && a.role == Role::Building(Item::Refinery) && a.id.native == dest)
        {
            if skylyn::ra2::l0::site_risk::cell_distance(
                xy(Cell(bay.cell.0)), xy(Cell(miner.cell.0))) <= 7
            {
                *returning.entry(dest).or_default() += 1;
            }
        }
    }
    Some(returning.values().map(|n| n.saturating_sub(1)).sum())
}
pub(super) fn district(
    me: House,
    assets: &[Asset],
    auth: &Authority,
    cash: i64,
    plan_economy: bool,
    shared_truck_quote: bool,
    stalled:&[ActorId],
    memory:&skylyn::ra2::l0::ore::OreMemory,
    now:u64,
    observations:&mut Vec<skylyn::ra2::l0::ore::OreObservation>,
) -> Option<District> {
    let vehicle = vehicle(me)?;
    let mut d = District {
        vehicle,
        truck: None,
        roster: None,
        fields: BTreeMap::new(),
        working: vec![],
        ore: None,
        bay_waiting: None,
    };
    let bays: Vec<_> = assets
        .iter()
        .filter(|a| a.role == Role::Building(Item::Refinery) && a.ready)
        .map(|a| xy(Cell(a.cell.0)))
        .collect();
    if bays.is_empty() {
        return Some(d);
    }
    let trucks: Vec<_> = assets.iter().filter(|a| a.role == Role::Truck).collect();
    if plan_economy && !shared_truck_quote
        && (trucks.is_empty() || AUTONOMOUS && trucks.len() < bays.len().saturating_mul(3) && cash >= 2500)
        && vehicle == Line::Empty
        && assets.iter().any(|a| {
            a.role == Role::Building(Item::Weapons)
                && a.ready
                && auth.permits(a.id, Domain::Production)
        })
    {
        let mut choices = vec![];
        for raw in collect(
            Find::types(TypeRef::any(NameKind::TechnoType))
                .seen_by(me)
                .where_prop(Prop::Buildable, Op::Eq, 1)
                .where_prop(Prop::Category, Op::Eq, Category::Vehicle as i64),
        )
        .unwrap_or_default()
        {
            if client::budget_left() < MIN_BUDGET {
                return None;
            }
            let t = TypeRef(raw);
            if classify(t)? == Role::Truck
                && purchase_cost(t).is_ok_and(|c| c > 0 && c <= cash)
            {
                choices.push(HarvesterCandidate {
                    type_id: raw,
                    is_vehicle: true,
                    resource_gatherer: true,
                    buildability: Buildability::Yes,
                    house_owns: true,
                    producer_available: true,
                });
            }
        }
        d.truck = harvester(&choices).and_then(|ty| {
            purchase_cost(TypeRef(ty))
                .ok()
                .map(|cost| (ty, cost))
        });
    }
    // Legacy miner_queue counts excess *loaded* miners with the same own
    // resource destination within seven cells. Destination is a tagged
    // native reference: only exact own live refinery handles qualify.
    // A cell reference or a different object is not a bay.
    if AUTONOMOUS {
        d.bay_waiting = bay_waiting(assets);
    }
    let mut traffic = BTreeMap::new();
    for m in &trucks {
        let u = Techno(m.id.native);
        if in_repair(u)||risk_blocked(u)||foreign_controlled(u)||awaiting_repair_bay(u) { continue; }
        if client::get(u, Prop::Mission) == Ok(Mission::Harvest as i64) {
            d.working.push(m.id);
            if let Ok(dest) = client::get(u, Prop::Destination) {
                *traffic.entry(dest).or_insert(0usize) += 1
            }
        }
    }
    // Keep native mining missions, production, cargo and bay accounting.
    // Only the optional explicit mineral-target chooser is quarantined.
    if !plan_economy || !native_mineral_view_available() {
        return Some(d);
    }
    for m in trucks {
        if in_repair(Techno(m.id.native))||risk_blocked(Techno(m.id.native))
            ||foreign_controlled(Techno(m.id.native))
            ||awaiting_repair_bay(Techno(m.id.native))
            || (!m.ready&&!stalled.contains(&m.id)) || !auth.permits(m.id, Domain::Forces) {
            continue;
        }
        if client::budget_left() < MIN_BUDGET * 2 {
            break;
        }
        let Some(z) = zone(TypeRef(m.ty)) else {
            continue;
        };
        let from = Cell(m.cell.0);
        let mut q = Find::cells()
            .near(from, 24 * 256)
            .seen_by(me)
            .where_prop(mineral_prop(), Op::Gt, 0);
        let mut page = [0; 24];
        let mut fields = vec![];
        let mut candidates=std::collections::BTreeSet::new();
        if let Ok((n,_))=read_page(&mut q,&mut page,0) {
            candidates.extend(page.get(..n)?.iter().copied());
        }
        if AUTONOMOUS {
            for (x,y) in memory.nearby(now,xy(from),24,24) {
                candidates.insert(Cell::at(x,y).0);
            }
        }
        for raw in candidates {
            if client::budget_left() < MIN_BUDGET * 2 {
                break;
            }
            let c = Cell(raw);
            if raw==NO_HANDLE {continue;}
            if AUTONOMOUS {
                if let Some(row)=observe_ore(c) {
                    if observations.len()<480 {observations.push(row);}
                    if row.units==0 {continue;}
                }else{continue;}
            }
            if !reachable(from, c, z) {
                continue;
            }
            let haul = bays
                .iter()
                .map(|&b| skylyn::ra2::l0::site_risk::cell_distance(xy(c), b))
                .min()?;
            if haul <= 24 {
                fields.push(Field {
                    cell: CellKey(raw),
                    xy: xy(c),
                    haul,
                    workers: traffic.get(&raw).copied().unwrap_or(0),
                })
            }
        }
        if !fields.is_empty() {
            d.fields.insert(m.id, (xy(from), fields));
        }
    }
    Some(d)
}

#[cfg(test)]
mod h2_service_tests{
    use super::*;
    #[test]
    fn repair_evidence_is_positive_own_only(){
        assert!(in_repair_state(Ok(true),Ok(None)));
        assert!(in_repair_state(Ok(false),Ok(Some(Techno(7)))));
        assert!(!in_repair_state(Ok(false),Ok(None)));
        assert!(!in_repair_state(Err(Status::Unsupported),Err(Status::NotFound)));
        assert!(!in_repair_state(Err(Status::Refused),Ok(None)));
    }
    #[test]
    fn parasite_and_tank_bunker_risk_evidence_is_positive_only(){
        assert!(risk_state(Ok(true),Ok(None)));
        assert!(risk_state(Ok(false),Ok(Some(Techno(9)))));
        assert!(!risk_state(Ok(false),Ok(None)));
        assert!(!risk_state(Err(Status::Unsupported),Err(Status::Gone)));
    }
    #[test]
    fn repair_bay_available_is_positive_only_for_damaged_known_actor(){
        assert!(repair_bay_available_state(Ok(true),Some(50)));
        assert!(!repair_bay_available_state(Ok(false),Some(50)));
        assert!(!repair_bay_available_state(Ok(true),Some(100)));
        assert!(!repair_bay_available_state(Ok(true),Some(0)));
        assert!(!repair_bay_available_state(Ok(true),None));
        assert!(!repair_bay_available_state(Err(Status::Unsupported),Some(50)));
        assert!(!repair_bay_available_state(Err(Status::Gone),Some(50)));
    }
    #[test]
    fn foreign_controlled_state_is_positive_only_for_own_current_control(){
        assert!(controlled_by_foreign_state(Ok(true)));
        assert!(!controlled_by_foreign_state(Ok(false)));
        assert!(!controlled_by_foreign_state(Err(Status::Unsupported)));
        assert!(!controlled_by_foreign_state(Err(Status::Gone)));
        assert!(!controlled_by_foreign_state(Err(Status::Refused)));
    }
    #[test]
    fn repair_bay_visit_requires_own_grounded_damaged_vehicle_and_positive_visit(){
        let (v,g,s)=(Category::Vehicle as i64,Layer::Ground as i64,Layer::Surface as i64);
        let air=Layer::Air as i64;let infantry=Category::Infantry as i64;
        // Accessible visit fact alone (ground/surface own vehicle, damaged) defers.
        assert!(repair_bay_visit_actor(v,g,1,Ok(false),Ok(true),Some(50)));
        assert!(repair_bay_visit_actor(v,s,1,Ok(false),Ok(true),Some(50)));
        // Existing existence-only gate remains when visit is false/Err/unknown.
        assert!(repair_bay_visit_actor(v,g,1,Ok(true),Ok(false),Some(50)));
        assert!(repair_bay_visit_actor(v,g,1,Ok(true),Err(Status::Unsupported),Some(50)));
        // No positive fact -> prior gates; healthy/zero/unknown health never defer.
        assert!(!repair_bay_visit_actor(v,g,1,Ok(false),Ok(false),Some(50)));
        assert!(!repair_bay_visit_actor(v,g,1,Err(Status::Gone),Err(Status::Unsupported),Some(50)));
        assert!(!repair_bay_visit_actor(v,g,1,Ok(true),Ok(true),Some(100)));
        assert!(!repair_bay_visit_actor(v,g,1,Ok(true),Ok(true),Some(0)));
        assert!(!repair_bay_visit_actor(v,g,1,Ok(true),Ok(true),None));
        // Own grounded Vehicle only; airborne/non-vehicle/off-map excluded.
        assert!(!repair_bay_visit_actor(v,air,1,Ok(true),Ok(true),Some(50)));
        assert!(!repair_bay_visit_actor(infantry,g,1,Ok(true),Ok(true),Some(50)));
        assert!(!repair_bay_visit_actor(v,g,0,Ok(true),Ok(true),Some(50)));
    }
}
