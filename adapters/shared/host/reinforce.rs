//! Visible mobile roster and currently buildable ground forces.
use super::*;
use skylyn::ra2::{
    l0::roles::{ObjectKind, RuleUnit, army},
    runtime::reinforce::{Candidate, Product, Roster},
};
pub(super) fn infantry(me: House) -> Option<Line> {
    service::read_line(
        me,
        Prop::Factory_Infantry_Type,
        Prop::Factory_Infantry_Queued,
        Prop::Factory_Infantry_Ready,
    )
}
pub(super) fn profile(t: TypeRef) -> Option<(Product, i64)> {
    profile_fact(t).flatten()
}
/// Outer None is unreadable; Some(None) is a known excluded ordinary type.
/// Never cache a transient query failure as a permanent non-member.
pub(super) fn profile_fact(t: TypeRef) -> Option<Option<(Product, i64)>> {
    if let Some(v) = ARMY.with(|c| c.borrow().get(&t.0).copied()) {
        return Some(v);
    }
    let v = resolve_profile(t)?;
    ARMY.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() < 1024 {
            c.insert(t.0, v);
        }
    });
    Some(v)
}
fn resolve_profile(t: TypeRef) -> Option<Option<(Product, i64)>> {
    let kind = match client::get(t, Prop::Category).ok()? {
        x if x == Category::Infantry as i64 => Product::Infantry,
        x if x == Category::Vehicle as i64 => Product::Armor,
        _ => return Some(None),
    };
    if kind==Product::Armor&&matches!(classify(t),Some(Role::Maker(_))){return Some(None);}
    let mut buf = [0; 128];
    let name = client::name_of(NameKind::TechnoType, t.id(), &mut buf).ok()?;
    let flag = |k| match rule(name, k)?.to_ascii_lowercase().as_str() {
        "yes" | "true" | "1" => Some(true),
        "no" | "false" | "0" | "" => Some(false),
        _ => None,
    };
    if flag("Naval")?
        || flag("Suicide")?
        || flag("Spawned")?
        || flag("C4")?
        || !rule(name, "Enslaves")?.is_empty()
        || !rule(name, "DeploysInto")?.is_empty()
    {
        return Some(None);
    }
    let keys:&[&str]=if AUTONOMOUS {&["Primary","Secondary"]} else {&["Primary"]};
    let mut range=0;
    for &key in keys {
        let weapon=rule(name,key)?;
        if weapon.is_empty(){continue;}
        let w=TypeRef::new(NameKind::Weapon,client::lookup(NameKind::Weapon,&weapon).ok()?);
        let r=client::get(w,Prop::Range).ok()?;
        let damage=client::get(w,Prop::Damage).ok()?;
        let rof=client::get(w,Prop::ROF).ok()?;
        if r>0&&damage>0&&rof>0{range=range.max(r);}
    }
    if range==0{return Some(None);}
    let u = RuleUnit {
        kind: Fact::Known(if kind == Product::Infantry {
            ObjectKind::Infantry
        } else {
            ObjectKind::Vehicle
        }),
        armed: Fact::Known(true),
        engineer: Fact::Known(flag("Engineer")?),
        infiltrate: Fact::Known(flag("Infiltrate")?),
        harvester: Fact::Known(flag("Harvester")?),
        gatherer: Fact::Known(flag("ResourceGatherer")?),
        passengers: Fact::Known(client::get(t, Prop::Passengers).ok()?.try_into().ok()?),
        open_topped: Fact::Known(flag("OpenTopped")?),
        spawned: Fact::Known(false),
        yard_maker: Fact::Known(false),
        naval: Fact::Known(false),
        factory: Fact::Unknown,
        power: Fact::Unknown,
        resource_destination: Fact::Unknown,
    };
    match army(&u){
        Fact::Known(true)=>Some(Some((kind,range))),
        Fact::Known(false)=>Some(None),
        Fact::Unknown|Fact::Stale(_)=>None,
    }
}
/// Return the first affordable legal harvester quote from the *same* native
/// vehicle scan used for reinforcement. The old separate scan remains for
/// Copilot and last-miner recovery, which can run without a roster.
thread_local! {
    static MOB_STATE: std::cell::RefCell<BTreeMap<i64,(u64,skylyn::ra2::l0::mobilization_policy::MobilizationState)>>=Default::default();
}
/// Rule-derived LineVehicleFacts for one buildable Vehicle type. Any
/// unreadable/unknown field returns None (candidate omitted conservatively).
fn line_vehicle_facts(ty:i64)->Option<skylyn::ra2::l0::mobilization_policy::LineVehicleFacts>{
    use skylyn::ra2::l0::mobilization_policy::LineVehicleFacts;
    let n=aux_production::name(ty)?;
    let cat=client::get(TypeRef(ty),Prop::Category).ok()?;
    let w=rule(&n,"Primary")?;
    if w.is_empty(){return None;}
    let wh=rule(&w,"Warhead")?;
    if wh.is_empty(){return None;}
    let special=["MindControl","Temporal","IsLocomotor","Parasite","IvanBomb","BombDisarm"]
        .iter().any(|k|aux_production::flag(&wh,k,false).unwrap_or(true));
    let projectile=rule(&w,"Projectile")?;
    if projectile.is_empty(){return None;}
    let raw=rule(&wh,"Verses")?;
    let vals:Vec<_>=raw.split(',').collect();
    if vals.len()!=11{return None;}
    let mult=|i:usize| vals.get(i)?.trim().strip_suffix('%')?.trim().parse::<f64>().ok().map(|v|v/100.0);
    let medium_multiplier=mult(4)?;
    let heavy_multiplier=mult(5)?;
    let wt=aux_production::weapon(&w)?;
    let damage=i32::try_from(client::get(wt,Prop::Damage).ok()?).ok()?;
    let burst=client::get(wt,Prop::Burst).ok().and_then(|v|i32::try_from(v).ok()).unwrap_or(1);
    let rate_of_fire=i32::try_from(client::get(wt,Prop::ROF).ok()?).ok()?;
    let strength=i32::try_from(client::get(TypeRef(ty),Prop::Strength).ok()?).ok()?;
    let speed=client::get(TypeRef(ty),Prop::Speed).ok().and_then(|v|i32::try_from(v).ok()).unwrap_or(0);
    let movement_zone=rule(&n,"MovementZone")?;
    Some(LineVehicleFacts{
        is_vehicle:cat==Category::Vehicle as i64,
        naval:aux_production::flag(&n,"Naval",false)?,
        balloon_hover:aux_production::flag(&n,"BalloonHover",false)?,
        jumpjet:aux_production::flag(&n,"JumpJet",false)?,
        flies:movement_zone.eq_ignore_ascii_case("Fly"),
        gunner:aux_production::flag(&n,"Gunner",false)?,
        strength,speed,
        resource_gatherer:aux_production::flag(&n,"ResourceGatherer",false)?,
        spawned:aux_production::flag(&n,"Spawned",false)?,
        combat_unit:true,line_duty:true,primary_weapon_exists:true,
        never_use:aux_production::flag(&w,"NeverUse",false)?,
        suicide:aux_production::flag(&n,"Suicide",false)?,
        spawner:aux_production::flag(&w,"Spawner",false)?,
        area_fire:aux_production::flag(&w,"AreaFire",false)?,
        damage,
        projectile_anti_ground:aux_production::flag(&projectile,"AG",true)?,
        warhead_known:true,special_warhead:special,
        medium_multiplier,heavy_multiplier,burst,rate_of_fire,
    })
}
fn mobilization_candidates(me:House)->Vec<skylyn::ra2::l0::mobilization_policy::MobilizationCandidate>{
    use skylyn::ra2::l0::mobilization_policy::{line_quality,MobilizationCandidate};
    let mut out=Vec::new();
    if client::budget_left()<MIN_BUDGET+80_000{return out;}
    let Some(types)=pages::<24>(Find::types(TypeRef::any(NameKind::TechnoType))
        .seen_by(me).where_prop(Prop::Buildable,Op::Eq,1)
        .where_prop(Prop::Category,Op::Eq,Category::Vehicle as i64),2).complete().ok() else{return out;};
    for ty in types.into_iter().take(16){
        if client::budget_left()<MIN_BUDGET+35_000{break;}
        let Some(cost)=purchase_cost(TypeRef(ty)).ok().and_then(|c|i32::try_from(c).ok()) else{continue;};
        if cost<=0{continue;}
        let Some(f)=line_vehicle_facts(ty) else{continue;};
        let quality=line_quality(f);
        if quality>0&&f.strength>0{
            out.push(MobilizationCandidate{type_id:ty,cost,quality,strength:f.strength,
                native_available:true});
        }
    }
    out
}
/// W06-4 Host projection of mobilization state + rule-derived line vehicle
/// candidates. Samples at native SAMPLE_PERIOD cadence; default
/// ENFORCE_OPENING_WAVE=false makes the policy inactive/completed (no purchase
/// change), while the state machine and real candidate facts are wired.
pub(super) fn mobilization_frame(me:House,assets:&[Asset],now:u64)
    -> Option<skylyn::ra2::runtime::economy_ops::MobilizationFrame>
{
    use skylyn::ra2::l0::mobilization_policy::{observe_mobilization,
        MobilizationObservation,MobilizationState};
    if now%skylyn::ra2::l0::mobilization_policy::SAMPLE_PERIOD!=0{return None;}
    if client::budget_left()<FIND_RESERVE.saturating_add(120_000){return None;}
    let candidates=mobilization_candidates(me);
    let yards=assets.iter().filter(|a|a.role==Role::Yard&&a.ready).count();
    let operational_ground_factory=assets.iter().any(|a|a.ready
        &&a.role==Role::Building(skylyn::ra2::l0::plan_policy::BuildPlanItem::Weapons));
    // Ready vehicle count/points are intentionally 0 until a legal Host
    // projection exists; with the feature disabled this is unused, and with
    // it enabled the policy still cannot mark completion without proof.
    let observation=MobilizationObservation{now,
        enforce_opening_wave:skylyn::ra2::l0::mobilization_policy::ENFORCE_OPENING_WAVE,
        production_enabled:true,yards,ready_vehicle_count:0,ready_vehicle_points:0,
        operational_ground_factory,candidates:&candidates};
    let state=MOB_STATE.with(|cell|{
        let mut map=cell.borrow_mut();
        let prev=map.get(&me.0).filter(|(at,_)|now>=*at).map_or_else(MobilizationState::default,|(_,s)|*s);
        let next=observe_mobilization(prev,observation);
        map.insert(me.0,(now,next));next
    });
    Some(skylyn::ra2::runtime::economy_ops::MobilizationFrame{state,candidates})
}
/// Only affirmative factory-handoff ownership excludes a unit from the
/// available roster; Err/Unsupported (Copilot/old Host) keeps legacy roster.
fn factory_handoff_active(result:Result<Option<Techno>,Status>)->bool{
    matches!(result,Ok(Some(_)))
}
pub(super) fn roster(me: House, objects: &[(ActorId, i64)], select: bool, cash: i64, vehicle: Line)
    -> Option<(Roster, Option<(i64, i64)>,Vec<i64>,Vec<(i64,i64,i64)>)> {
    let infantry = infantry(me)?;
    let mut mobile = vec![];
    let mut choices = vec![];
    let mut reserve = None;
    let mut truck = None;
    let mut naval_types=Vec::new();
    let mut makers=Vec::new();
    let mut cache = BTreeMap::new();
    let mut ordinary_complete=true;
    for &(id, ty) in objects {
        if client::budget_left() < MIN_BUDGET {
            return None;
        }
        // H5/AP-BLD-07 completion: units still held by a factory contact/tether
        // stay in census/assets but are not available roster fighters. Missing/
        // unsupported handoff facts fall back to the legacy roster.
        if factory_handoff_active(crate::adapter_facts::factory_handoff(Techno(id.native))) {
            continue;
        }
        match *cache.entry(ty).or_insert_with(|| profile_fact(TypeRef(ty))) {
            Some(Some((kind,_)))=>mobile.push((id,ty,kind)),
            Some(None)=>{},
            None=>ordinary_complete=false,
        }
    }
    if select
        && (!AUTONOMOUS || (vehicle == Line::Empty || infantry == Line::Empty)
            && client::frame().rem_euclid(30) < 15)
        && (AUTONOMOUS || infantry == Line::Empty)
        && (AUTONOMOUS || mobile.len() < skylyn::ra2::l0::strategy_policy::ARMY_TO_ATTACK)
    {
        for cat in [Category::Vehicle, Category::Infantry] {
            let Some(types) = collect(
                Find::types(TypeRef::any(NameKind::TechnoType))
                    .seen_by(me)
                    .where_prop(Prop::Buildable, Op::Eq, 1)
                    .where_prop(Prop::Category, Op::Eq, cat as i64),
            )
            else {
                // Buildability is an optional complete observation, not a
                // partial offer list with a misleadingly cheap floor.
                choices.clear(); reserve=None; truck=None; naval_types.clear(); makers.clear();
                break;
            };
            for raw in types {
                if client::budget_left() < MIN_BUDGET {
                    return None;
                }
                let t = TypeRef(raw);
                let cost = purchase_cost(t).ok()?;
                if cost <= 0 {
                    continue;
                }
                if AUTONOMOUS && cat==Category::Vehicle && aux_production::sea_type(raw)==Some(true){
                    naval_types.push(raw);
                    continue;
                }
                if AUTONOMOUS&&cat==Category::Vehicle
                    &&let Some(Role::Maker(into))=classify(t){
                    makers.push((raw,cost,into));continue;
                }
                if classify(t) == Some(Role::Truck) {
                    reserve = Some(reserve.map_or(cost, |r: i64| r.min(cost)));
                    if cat == Category::Vehicle && cost <= cash && truck.is_none() {
                        truck = Some((raw, cost));
                    }
                    continue;
                }
                match *cache.entry(raw).or_insert_with(|| profile_fact(t)) {
                    Some(Some((kind,range)))=>choices.push(Candidate{kind,ty:raw,cost,range}),
                    Some(None)=>{},
                    None=>ordinary_complete=false,
                }
            }
        }
    }
    let mut native_products=Vec::new();
    if AUTONOMOUS {
        if let Line::Ready(ty)|Line::Busy(ty)=vehicle {
            if classify(TypeRef(ty))==Some(Role::Truck) { native_products.push((ty,Product::Miner)); }
            else if matches!(classify(TypeRef(ty)),Some(Role::Maker(_))) {native_products.push((ty,Product::Maker));}
            else if profile(TypeRef(ty)).is_some_and(|p|p.0==Product::Armor) { native_products.push((ty,Product::Armor)); }
        }
        if let Line::Ready(ty)|Line::Busy(ty)=infantry {
            if profile(TypeRef(ty)).is_some_and(|p|p.0==Product::Infantry)||specialist::is_specialist(ty) { native_products.push((ty,Product::Infantry)); }
        }
    }
    // An incomplete ordinary roster must not masquerade as a small
    // complete roster. Retain essential native price/producer quotes and
    // delivery classifications, but omit ordinary discretionary offers.
    if AUTONOMOUS && !ordinary_complete {choices.clear();}
    let held_tiers = if AUTONOMOUS && !choices.is_empty() {
        (|| {
            let mut bands=[[0usize;3];2];
            let mut costs=BTreeMap::new();
            for &(_,ty,kind) in &mobile {
                if client::budget_left() < FIND_RESERVE {return None;}
                let price=if let Some(&price)=costs.get(&ty){price}else{
                    let price=i32::try_from(purchase_cost(TypeRef(ty)).ok()?).ok()?;
                    if price<=0{return None;}
                    costs.insert(ty,price);price
                };
                bands[usize::from(kind==Product::Armor)][skylyn::ra2::census::price_tier(price)]+=1;
            }
            Some(bands)
        })()
    } else {None};
    Some((Roster { infantry, reserve, mobile, choices,matchup:None,held_tiers,native_products }, truck,naval_types,makers))
}

#[cfg(test)]
mod handoff_roster_tests {
    use super::*;
    #[test]
    fn factory_handoff_filter_is_positive_ok_only_and_unsupported_falls_back() {
        assert!(factory_handoff_active(Ok(Some(Techno(77)))));
        assert!(!factory_handoff_active(Ok(None)));
        assert!(!factory_handoff_active(Err(Status::Unsupported)));
        assert!(!factory_handoff_active(Err(Status::Gone)));
        assert!(!factory_handoff_active(Err(Status::Refused)));
    }
}
