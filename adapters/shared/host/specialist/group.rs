//! M16 native evidence for ordinary garrisons and small amphibious convoys.
use super::*;
use skylyn::ra2::{
    l0::{
        combat::{DirectFire, TargetFacts, WarheadEffectFacts, WeaponEffect, WeaponFacts,
            WeaponMatch, WeaponRuleFacts, weapon_effect_from_facts, weapon_match},
        combination_policy::{FRONT_RADIUS_SQUARED, PassengerWeapons, ProjectedWeapon,
            VisibleWeaponMatch, passenger_value},
    },
    runtime::specialist::group::{self as g,Mode,Site,Quote,Plan,Manifest},
};
use vera20k_sdk::Layer;

pub(super) fn garrison_rule(ty:i64)->bool{
    name(ty).is_some_and(|n|client::get(TypeRef(ty),Prop::Category)==Ok(Category::Building as i64)
        &&flag(&n,"CanBeOccupied",false)==Some(true)
        &&integer(&n,"MaxNumberOccupants",0).is_some_and(|v|(1..=g::MANIFEST_STORAGE_CAP as i32).contains(&v))
        &&integer(&n,"Passengers",0)==Some(0)&&flag(&n,"GapGenerator",false)==Some(false)
        &&flag(&n,"BridgeRepairHut",false)==Some(false)&&flag(&n,"TankBunker",false)==Some(false)
        &&flag(&n,"Hospital",false)==Some(false)&&flag(&n,"UnitRepair",false)==Some(false)
        &&rule(&n,"Factory").is_some_and(|s|s.is_empty())
        &&flag(&n,"Bunker.Raidable",false)==Some(false)&&integer(&n,"Tunnel",-1)==Some(-1)
        &&rule(&n,"CanBeOccupiedBy").is_some_and(|s|s.is_empty())
        &&rule(&n,"IsTrench").is_some_and(|s|s.is_empty())
        &&rule(&n,"UndeploysInto").is_some_and(|s|s.is_empty()))
}
/// Pure F21 ABI-420 gate for own Garrison candidate discovery: old Host/
/// unavailable keeps the legacy rule/detail path; on a new Host Ok(false)
/// (own non-occupiable/full/zero-room/inactive) rejects this candidate;
/// Ok(true) and Err/Unknown keep the existing exact capacity/cargo rechecks.
/// Never called on foreign/neutral rows (foreign OccupiableBuildings is
/// Unsupported and must not be read).
fn own_occupiable_candidate(available:bool,result:Result<bool,Status>)->bool{
    if !available{return true;}
    !matches!(result,Ok(false))
}
pub(super) fn occupier(a:s::Actor)->bool{
    a.kind==s::Kind::Infantry&&name(a.who.ty).is_some_and(|n|
        flag(&n,"Occupier",false)==Some(true)&&flag(&n,"Assaulter",false)==Some(false))
}
fn eligible(a:s::Actor)->bool{
    matches!(a.kind,s::Kind::Infantry|s::Kind::Engineer|s::Kind::Spy)&&a.hp>=80&&ready(a)
}
/// Pure carrier-type contracts for the two on-map group modes. Combat keeps
/// the existing Gunner/OpenTopped land-vehicle contract. Transport covers
/// multi-passenger Land/Air carriers (ordinary Vehicles and landed Aircraft)
/// that are not the Sea/Sortie/Ferry mobility modes; all manifest/boarding
/// logic uses dynamic Site capacity (DR-12H-02 approved; storage cap only).
fn combat_carrier_contract(category:i64,passengers:i32,size_limit:i32,gunner:bool,open_top:bool,other_mode:bool)->bool{
    !other_mode&&category==Category::Vehicle as i64&&passengers>=1&&size_limit>=1&&(gunner||open_top)
}
fn transport_carrier_contract(category:i64,passengers:i32,size_limit:i32,gunner:bool,open_top:bool,other_mode:bool)->bool{
    !other_mode&&(category==Category::Vehicle as i64||category==Category::Aircraft as i64)
        &&passengers>=1&&size_limit>=1
        &&!(category==Category::Vehicle as i64&&(gunner||open_top))
}

// F9 passenger value: consume L0 combination_policy::passenger_value from
// current rules/visible contacts. No mutable simulation state or guessed weapon
// is read; incomplete projections return None and the caller keeps the prior
// first-eligible ordering (conservative Unknown fallback).
const COMBAT_ARMOUR_NAMES:[&str;11]=["none","flak","plate","light","medium","heavy","wood","steel","concrete","special_1","special_2"];
fn no_weapon_name(w:&str)->bool{w.is_empty()||w.eq_ignore_ascii_case("none")||w.eq_ignore_ascii_case("<none>")}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum CombatSeat{Gunner,OpenTopped,Other}
fn combat_seat(ty:i64)->Option<CombatSeat>{
    let n=name(ty)?;
    let gunner=flag(&n,"Gunner",false)?;
    let open_top=flag(&n,"OpenTopped",false)?;
    Some(if gunner{CombatSeat::Gunner}else if open_top{CombatSeat::OpenTopped}else{CombatSeat::Other})
}
/// Static base weapon slot lookup matching native WeaponSlots: TurretCount>0
/// reads Weapon{1..WeaponCount}; otherwise Primary/Secondary map to slots 0/1.
/// Returns None for unavailable/unknown rules, and Some(None) for a known
/// absent/empty slot. MultiWeapon/ClearAllWeapons stay Unknown (no guess).
fn slot_weapon(ty:i64,index:i32)->Option<Option<String>>{
    let nm=name(ty)?;
    if flag(&nm,"MultiWeapon",false)?||flag(&nm,"ClearAllWeapons",false)?{return None;}
    if !(0..18).contains(&index){return Some(None);}
    let turret=integer(&nm,"TurretCount",0)?;
    let raw=if turret>0{
        let count=integer(&nm,"WeaponCount",0)?;
        if !(0..=18).contains(&count){return None;}
        if index>=count{return Some(None);}
        rule(&nm,&format!("Weapon{}",index+1))?
    }else{
        match index{0=>rule(&nm,"Primary")?,1=>rule(&nm,"Secondary")?,_=>return Some(None)}
    };
    if no_weapon_name(&raw){Some(None)}else{Some(Some(raw))}
}
#[derive(Clone,Copy,Debug)]
struct CombatTarget{id:i64,distance_squared:u32,airborne:bool,immune:bool,armor:usize}
/// Current visible contacts within native 32-cell squared front radius. Unknown
/// target facts or more than 32 contacts degrade to Unknown instead of a
/// partial ranking.
fn combat_targets(contacts:&m::Frame,at:Post)->Option<Vec<CombatTarget>>{
    let mut out=Vec::new();
    let mut inspected=0usize;
    for c in &contacts.contacts{
        if client::budget_left()<FLOOR{return None;}
        let dx=i64::from(c.at.xy.0)-i64::from(at.xy.0);
        let dy=i64::from(c.at.xy.1)-i64::from(at.xy.1);
        let d2=dx.checked_mul(dx)?.checked_add(dy.checked_mul(dy)?)?;
        if d2>i64::from(FRONT_RADIUS_SQUARED){continue;}
        inspected+=1;
        if inspected>32{return None;}
        if c.id<=0||c.ty<=0{continue;}
        let tn=name(c.ty)?;
        let cat=client::get(TypeRef(c.ty),Prop::Category).ok()?;
        let airborne=cat==Category::Aircraft as i64
            ||flag(&tn,"BalloonHover",false)?||flag(&tn,"JumpJet",false)?;
        let immune=flag(&tn,"Immune",false)?;
        let armor=usize::try_from(client::get(TypeRef(c.ty),Prop::Armor).ok()?).ok()?;
        if armor>=COMBAT_ARMOUR_NAMES.len(){return None;}
        out.push(CombatTarget{id:c.id,distance_squared:u32::try_from(d2).ok()?,
            airborne,immune,armor});
    }
    Some(out)
}
fn combat_armor_ratio(wh:&str,armor:usize)->Option<(f64,bool)>{
    let armor_name=*COMBAT_ARMOUR_NAMES.get(armor)?;
    let key=format!("Versus.{armor_name}");
    if !rule(wh,&key)?.is_empty()||!rule(wh,&format!("{key}.ForceFire"))?.is_empty(){return None;}
    let raw=rule(wh,"Verses")?;
    let values:Vec<_>=raw.split(',').collect();
    if values.len()!=11{return None;}
    let ratio=values[armor].trim().strip_suffix('%')?.trim().parse::<f64>().ok()?/100.0;
    ratio.is_finite().then_some((ratio,ratio!=0.0))
}
#[derive(Clone,Debug)]
struct PassengerWeaponProjection{
    effect:WeaponEffect,projectile_known:bool,damage:i32,burst:i32,
    range_leptons:i32,rate_of_fire:i32,visible_matches:Vec<VisibleWeaponMatch>,
}
impl PassengerWeaponProjection{
    fn view(&self)->ProjectedWeapon<'_>{
        ProjectedWeapon{effect:self.effect,projectile_known:self.projectile_known,
            damage:self.damage,burst:self.burst,range_leptons:self.range_leptons,
            rate_of_fire:self.rate_of_fire,visible_matches:&self.visible_matches}
    }
}
fn read_passenger_weapon(weapon:&str,targets:&[CombatTarget])->Option<PassengerWeaponProjection>{
    if client::budget_left()<FLOOR{return None;}
    let wid=client::lookup(NameKind::Weapon,weapon).ok()?;
    let wref=TypeRef::new(NameKind::Weapon,wid);
    let warhead=rule(weapon,"Warhead")?;
    if warhead.is_empty(){return None;}
    let damage=i32::try_from(client::get(wref,Prop::Damage).ok()?).ok()?;
    let rule_facts=WeaponRuleFacts{
        never_use:Some(flag(weapon,"NeverUse",false)?),
        suicide:Some(flag(weapon,"Suicide",false)?),
        spawner:Some(flag(weapon,"Spawner",false)?),
        area_fire:Some(flag(weapon,"AreaFire",false)?),
        damage:Some(damage),
        warhead:Some(WarheadEffectFacts{
            mind_control:Some(flag(&warhead,"MindControl",false)?),
            temporal:Some(flag(&warhead,"Temporal",false)?),
            locomotor:Some(flag(&warhead,"IsLocomotor",false)?),
            parasite:Some(flag(&warhead,"Parasite",false)?),
            ivan_bomb:Some(flag(&warhead,"IvanBomb",false)?),
            bomb_disarm:Some(flag(&warhead,"BombDisarm",false)?),
        }),
    };
    let effect=weapon_effect_from_facts(&rule_facts)?;
    if effect!=WeaponEffect::Direct{
        return Some(PassengerWeaponProjection{effect,projectile_known:false,damage:0,burst:1,
            range_leptons:0,rate_of_fire:90,visible_matches:Vec::new()});
    }
    let burst=i32::try_from(client::get(wref,Prop::Burst).ok()?).ok()?;
    let rof=i32::try_from(client::get(wref,Prop::ROF).ok()?).ok()?;
    let range_leptons=i32::try_from(client::get(wref,Prop::Range).ok()?).ok()?;
    let minimum_range=i32::try_from(client::get(wref,Prop::MinimumRange).ok()?).ok()?;
    let projectile=rule(weapon,"Projectile")?;
    let projectile_known=if !no_weapon_name(&projectile){
        client::lookup(NameKind::Projectile,&projectile).ok()?;true
    }else{false};
    let mut matches=Vec::with_capacity(targets.len());
    if projectile_known{
        let aa=flag(&projectile,"AA",false)?;
        let ag=flag(&projectile,"AG",true)?;
        for t in targets{
            if client::budget_left()<FLOOR{return None;}
            let (ratio,allows)=combat_armor_ratio(&warhead,t.armor)?;
            let answer=weapon_match(&WeaponFacts{effect,aa:Some(aa),ag:Some(ag),
                damage:Some(damage),burst:Some(burst),rof:Some(rof),
                range_leptons:Some(range_leptons),minimum_range_leptons:Some(minimum_range),
                armor_multiplier:Some(ratio),armor_allows_fire:Some(allows)},
                TargetFacts{airborne:Some(t.airborne),immune:Some(t.immune)});
            matches.push(VisibleWeaponMatch{target_id:u64::try_from(t.id).ok()?,
                distance_squared:t.distance_squared,answer});
        }
    }else{
        for t in targets{
            matches.push(VisibleWeaponMatch{target_id:u64::try_from(t.id).ok()?,
                distance_squared:t.distance_squared,answer:WeaponMatch::Incompatible});
        }
    }
    Some(PassengerWeaponProjection{effect,projectile_known,damage,burst,
        range_leptons,rate_of_fire:rof,visible_matches:matches})
}
fn projected_gunner_value(loaded:&PassengerWeaponProjection,
    empty:Option<&PassengerWeaponProjection>)->i64{
    let selected=loaded.view();
    let empty_view=empty.map(|w|w.view());
    passenger_value(PassengerWeapons::Gunner{selected:Some(selected),empty:empty_view})
}
fn projected_open_value(candidates:&[PassengerWeaponProjection])->i64{
    let views:Vec<_>=candidates.iter().map(|w|w.view()).collect();
    passenger_value(PassengerWeapons::OpenTopped{candidates:&views})
}
fn cached_passenger_weapon(weapon:&str,targets:&[CombatTarget],
    cache:&mut std::collections::BTreeMap<String,Option<PassengerWeaponProjection>>)
    ->Option<PassengerWeaponProjection>{
    if let Some(hit)=cache.get(weapon){return hit.clone();}
    if client::budget_left()<FLOOR{return None;}
    let projected=read_passenger_weapon(weapon,targets);
    cache.insert(weapon.to_owned(),projected.clone());
    projected
}
fn combat_passenger_value(carrier_ty:i64,passenger_ty:i64,
    targets:&[CombatTarget],
    cache:&mut std::collections::BTreeMap<String,Option<PassengerWeaponProjection>>)->Option<i64>{
    match combat_seat(carrier_ty)?{
        CombatSeat::Other=>Some(0),
        CombatSeat::Gunner=>{
            let pn=name(passenger_ty)?;
            let mode=integer(&pn,"IFVMode",0)?;
            let Some(loaded)=slot_weapon(carrier_ty,mode)?else{return Some(0);};
            let loaded=cached_passenger_weapon(&loaded,targets,cache)?;
            let empty=match slot_weapon(carrier_ty,0)?{
                Some(w)=>Some(cached_passenger_weapon(&w,targets,cache)?),
                None=>None,
            };
            Some(projected_gunner_value(&loaded,empty.as_ref()))
        }
        CombatSeat::OpenTopped=>{
            let pn=name(passenger_ty)?;
            let open_transport=integer(&pn,"OpenTransportWeapon",-1)?;
            let indices:Vec<i32>=if open_transport>=0{vec![open_transport]}else{vec![0,1]};
            let mut weapons=Vec::new();
            for slot in indices{
                if client::budget_left()<FLOOR{return None;}
                if let Some(w)=slot_weapon(passenger_ty,slot)?{
                    weapons.push(cached_passenger_weapon(&w,targets,cache)?);
                }
            }
            Some(projected_open_value(&weapons))
        }
    }
}
/// All candidates must have complete projections; any Unknown returns None so
/// the caller keeps the legacy first-eligible choice. Ties keep the prior
/// candidate order rather than dropping an old legal boarder.
fn best_combat_passenger_index(values:&[Option<i64>])->Option<usize>{
    if values.is_empty(){return None;}
    let mut best:Option<(usize,i64)>=None;
    for (index,value) in values.iter().enumerate(){
        let Some(value)=*value else{return None;};
        if best.is_none_or(|(_,old)|value>old){best=Some((index,value));}
    }
    best.map(|(index,_)|index)
}
fn combat_passenger_choice(candidates:&[s::Actor],site:Site,contacts:&m::Frame)->Option<s::Actor>{
    let first=candidates.first().copied()?;
    let Some(targets)=combat_targets(contacts,site.at)else{return Some(first);};
    let mut cache=std::collections::BTreeMap::new();
    let mut values=Vec::with_capacity(candidates.len());
    for actor in candidates{
        if client::budget_left()<FLOOR{return Some(first);}
        values.push(combat_passenger_value(site.ty,actor.who.ty,&targets,&mut cache));
    }
    match best_combat_passenger_index(&values){
        Some(index)=>candidates.get(index).copied().or(Some(first)),
        None=>Some(first),
    }
}
fn site(me:House,grant:Delegation,raw:i64,ty:i64,own:Option<ActorId>,mode:Mode,recheck:Option<Manifest>)->Option<Site>{
    let u=Techno(raw);
    if unavailable(u)||client::get(u,Prop::OnMap)!=Ok(1)||client::get(u,Prop::Type)!=Ok(ty)||!unselected(u){return None;}
    let owner=client::get(u,Prop::Owner).ok()?;
    if owner==0||(own.is_some()!=(owner==me.0)){return None;}
    let at=client::get(u,Prop::Cell).ok()?;if at==0{return None;}
    let at=mobility::post(Cell(at));
    let hp=u16::try_from(client::get(u,Prop::HealthPercent).ok()?).ok()?;
    if !(1..=100).contains(&hp){return None;}
    let mut capacity:u8=0;
    if mode==Mode::Garrison{
        if !garrison_rule(ty)||client::get(u,Prop::UnderConstruction)!=Ok(0)
            ||own.is_none()&&client::get(House(owner),Prop::IsCivilian)!=Ok(1){return None;}
        let nm=name(ty)?;
        let max=integer(&nm,"MaxNumberOccupants",0)?;
        if max<1||max as usize>g::MANIFEST_STORAGE_CAP{return None;}
        capacity=u8::try_from(max).ok()?;
    }else if mode==Mode::Ferry{
        if own.is_none()||mobility::mode(ty)!=Some(m::Kind::Ferry){return None;}
        let nm=name(ty)?;
        let passengers=integer(&nm,"Passengers",0)?;
        if integer(&nm,"SizeLimit",0)?<1||passengers<1{return None;}
        capacity=u8::try_from(passengers.min(g::MANIFEST_STORAGE_CAP as i32)).ok()?;
        let n=mobility::read_native(u,ty,m::Kind::Ferry,at)?;
        if !n.landed||n.zone<=0{return None;}
    }else{
        // Combat (Gunner/OpenTopped) or Transport (multi-passenger Land/Air)
        // on-map carrier. A loaded carrier keeps its own mission/idle state;
        // an Aircraft must be positively landed on Ground/Surface for both
        // boarding and unloading (rechecked by site/admit every frame).
        if own.is_none(){return None;}
        let nm=name(ty)?;
        let cat=client::get(TypeRef(ty),Prop::Category).ok()?;
        let passengers=integer(&nm,"Passengers",0)?;
        let limit=integer(&nm,"SizeLimit",0)?;
        let gunner=flag(&nm,"Gunner",false)?;
        let open_top=flag(&nm,"OpenTopped",false)?;
        let other_mode=mobility::mode(ty).is_some();
        let ok=if mode==Mode::Combat{
            combat_carrier_contract(cat,passengers,limit,gunner,open_top,other_mode)
        }else{
            transport_carrier_contract(cat,passengers,limit,gunner,open_top,other_mode)
        };
        if !ok{return None;}
        capacity=u8::try_from(passengers.min(g::MANIFEST_STORAGE_CAP as i32)).ok()?;
        if cat==Category::Aircraft as i64{
            let layer=client::get(u,Prop::Layer).ok()?;
            if layer!=Layer::Ground as i64&&layer!=Layer::Surface as i64{return None;}
        }
        if client::get(u,Prop::Deployed)!=Ok(0)||client::get(u,Prop::OnBridge)!=Ok(0){return None;}
    }
    let (cargo,space)=if let Some(id)=own{
        if id.native!=raw||!grant.allows_entity(Domain::Forces,grouped(u))
            ||client::get(u,Prop::Mission)==Ok(Mission::Selling as i64){return None;}
        let count=client::get(u,Prop::PassengerCount).ok()?;
        let space=client::get(u,Prop::TransportSpaceLeft).ok()?;
        if count<0||count>i64::from(capacity)||space<0
            ||count.saturating_add(space)>i64::from(capacity){return None;}
        let manifest=if count==0{Manifest::default()}else if let Some(m)=recheck{
            if !mobility::cargo_matches(me,grant,u,count,&m.rows()){return None;}
            m
        }else{Manifest::new(mobility::exact_cargo(me,grant,u,count)?)?};
        if recheck.is_some_and(|m|m!=manifest){return None;}
        if mode!=Mode::Garrison{
            let nm=name(ty)?;
            let limit=i64::from(integer(&nm,"SizeLimit",0)?);
            if limit<1{return None;}
            for (_,pty) in manifest.rows(){
                let pn=name(pty)?;
                let size=integer(&pn,"Size",1)?;
                if super::cargo_size_fits(limit,Some(i64::from(size)))!=Some(true){return None;}
            }
        }
        (Some(manifest),space)
    }else{(None,-1)};
    Some(Site{mode,raw,ty,owner,at,own,hp,cargo,space,capacity})
}
fn visible_neutral(me:House,near:Option<Site>)->Vec<i64>{
    let mut find=Find::objects().seen_by(me).where_prop(Prop::Category,Op::Eq,Category::Building as i64)
        .where_prop(Prop::Relation,Op::Eq,Relation::Neutral as i64).where_prop(Prop::Visible,Op::Eq,1)
        .where_prop(Prop::OnMap,Op::Eq,1).where_prop(Prop::HealthPercent,Op::Gt,0);
    if let Some(s)=near{find=find.near(Cell(s.at.cell.0),256);}
    pages::<16>(find,1).handles
}
fn same(a:Site,b:Site)->bool{a.raw==b.raw&&a.ty==b.ty&&a.mode==b.mode&&(a.mode==Mode::Ferry||a.at==b.at)}
fn target_for(site:Site)->s::Target{
    // Used only for the geometric perimeter, never as a capture or repair quote.
    s::Target{raw:site.raw,ty:site.ty,owner:site.owner,at:site.at,hp:1,strength:1,kind:s::TargetKind::Capture,own:site.own}
}
fn perimeter_ready(a:s::Actor,site:Site)->bool{
    let t=target_for(site);
    perimeter(t).contains(&a.at)&&facts(a).is_some_and(|f|open(a.at,f))
}
fn neutral_site(me:House,grant:Delegation,raw:i64)->Option<Site>{
    let ty=client::get(Techno(raw),Prop::Type).ok()?;
    site(me,grant,raw,ty,None,Mode::Garrison,None)
}
/// Dynamic free boarders for this Site: own sites are bounded by both native
/// total capacity (rules) and current free native space; neutral garrisons use
/// their projected MaxNumberOccupants capacity. No fixed policy MAX exists.
fn capacity(site:Site)->u8{
    let total=usize::from(site.capacity);
    if site.own.is_some(){
        let used=site.cargo.map_or(0,|m|m.len());
        let free=usize::try_from(site.space).unwrap_or(0);
        u8::try_from(total.saturating_sub(used).min(free)).unwrap_or(u8::MAX)
    }else{site.capacity}
}
fn current_idle(site:Site)->bool{
    let u=Techno(site.raw);
    idle(u)&&client::get(u,Prop::Target)==Ok(NO_HANDLE)
}
/// Conservative pre-project capability for native `UnloadKeep`. Stock uses
/// `TurretCount>0`; Ares uses `Gunner=` (source revision). The Host has no
/// reliable Ares/Stock mode bit here, so a positive on either rule permits at
/// most one kept passenger; unknown rules stay Unknown and also permit only
/// that bounded remainder. Runtime still requires exact exit receipts and
/// current cargo validation, so a false positive can never fake an unload.
fn transport_keep_cap(turret:Option<i32>,gunner:Option<bool>)->u8{
    match (turret,gunner){(Some(t),Some(g))=>u8::from(t>0||g),_=>1}
}
fn unload_keep_cap(ty:i64)->u8{
    let Some(nm)=name(ty)else{return 1;};
    transport_keep_cap(integer(&nm,"TurretCount",0),flag(&nm,"Gunner",false))
}
fn add_site(f:&mut s::Frame,auth:&mut Authority,s:Site){
    if let Some(id)=s.own{auth.allowed.insert((id,Domain::Forces));}
    if s.mode!=Mode::Garrison&&s.own.is_some(){
        f.groups.unload_keep.insert(s.raw,unload_keep_cap(s.ty));
    }
    if !f.groups.sites.iter().any(|v|same(*v,s)){f.groups.sites.push(s);}
}
fn safe_ferry(a:s::Actor,site:Site,p:m::Pad,h:&m::Frame)->bool{
    adjacent(a.at,site.at)&&hazards(h,a.who.ty).is_some_and(|h|
        mobility::risk_clear(a.at,site.at,&h)&&mobility::risk_clear(p.at,p.at,&h))
}
/// F6/W13 enemy-shore anchor validation from current visible facts only:
/// visible hostile Land contact with live positive health, legal shore
/// projection for this own carrier/type and a positive ground-walkable drop.
/// Incomplete observation frames, old Host or unsupported facts never admit.
fn enemy_ferry_drop(me:House,site:Site,p:m::Pad,contacts:&m::Frame)->bool{
    if !contacts.complete||p.id.native<=0||p.ty<=0||p.at.cell.0==0{return false;}
    if !contacts.contacts.iter().any(|c|c.id==p.id.native&&c.ty==p.ty
        &&c.domain==m::TargetDomain::Land&&c.hp>0){return false;}
    let target=Techno(p.id.native);
    if client::get(target,Prop::OnMap)!=Ok(1)||client::get(target,Prop::Type)!=Ok(p.ty)
        ||client::get(target,Prop::Owner).ok().is_none_or(|o|o==me.0)
        ||client::get(target,Prop::HealthPercent).ok().is_none_or(|h|h<=0){return false;}
    if crate::adapter_facts::ground_walkable(Cell(p.at.cell.0))!=Ok(true){return false;}
    let Some(h)=hazards(contacts,site.ty)else{return false;};
    let projection=mobility::legal_shore_projection_handle(me,site.raw,site.ty,
        p.at,Some(&h),FLOOR.saturating_add(40_000));
    projection.legal_positive()
}
fn safe_garrison(a:s::Actor,site:Site,h:&m::Frame)->bool{
    occupier(a)&&perimeter_ready(a,site)
        &&hazards(h,a.who.ty).is_some_and(|h|mobility::risk_clear(a.at,site.at,&h))
}
/// Positive own garrison availability is a candidate preference only:
/// Ok(true) sorts first for own buildings; Ok(false)/Err/unknown keep the
/// original distance/id order. Neutral sites never query the own-only fact.
fn garrison_choice_key(own:Option<Result<bool,Status>>,distance:i32,id:i64)->(bool,i32,i64){
    garrison_choice_key_with_pair(own,false,distance,id)
}
/// CanGarrisonBy(380) is positive-only confirmation: Ok(true) for the exact
/// own building/own viewpoint sorts first, while false/Err/old Host keeps the
/// existing own legal derivation and distance/id ordering (never drops a
/// candidate that the prior own-only rules already permitted).
fn garrison_choice_key_with_pair(own:Option<Result<bool,Status>>,pair_confirmed:bool,
    distance:i32,id:i64)->(bool,i32,i64){
    (!(own.is_some_and(super::own_garrison_available_state)||pair_confirmed),distance,id)
}
/// Production billet ordering consumes L0 site_risk::quiet_billet_rank:
/// positive own/pair confirmation first, then real asset coverage, short walk,
/// and under-filled slot count; id breaks ties deterministically.
fn garrison_stage_key(own:Option<Result<bool,Status>>,pair_confirmed:bool,asset:bool,
    distance:i32,assigned:usize,id:i64)->(bool,bool,i32,usize,i64){
    let (not_asset,billet_distance,billet_assigned)=
        skylyn::ra2::l0::site_risk::quiet_billet_rank(asset,assigned,distance);
    let (not_confirmed,_,_)=garrison_choice_key_with_pair(own,pair_confirmed,distance,id);
    (not_confirmed,not_asset,billet_distance,billet_assigned,id)
}
fn stage(me:House,site:Site,actors:&[s::Actor],contacts:&m::Frame,f:&mut s::Frame){
    let Some(t)=target(me,site.raw,site.ty,s::TargetKind::Garrison,site.own)else{return;};
    let a=actors.iter().filter(|a|occupier(**a)&&m::distance(a.at,site.at)<=12)
        .min_by_key(|a|{
            let own=site.own.is_some().then(||
                crate::adapter_facts::own_garrison_available(Techno(a.who.id.native)));
            // Only own building/own infantry pair; Host pair ACL enforces
            // visibility/ownership and never reads foreign occupants/upgrades.
            let pair=site.own.is_some()&&super::can_garrison_by_confirmed(
                Techno(a.who.id.native),Techno(site.raw));
            garrison_stage_key(own,pair,site.own.is_some(),i32::from(m::distance(a.at,site.at)),0,a.who.id.native)
        });
    if let Some(a)=a{
        if let Some(h)=hazards(contacts,a.who.ty){
            if let Some(c)=target_choice(*a,t,&h){
                if !f.targets.contains(&t){f.targets.push(t);}
                f.choices.push(c);
            }
        }
    }
}
fn near_yard(assets:&[Asset],at:Post)->bool{
    assets.iter().any(|a|a.ready&&a.role==Role::Yard
        &&m::distance(at,mobility::post(Cell(a.cell.0)))<=8)
}
fn manifest_releasable(rows:&[(i64,i64)],kind_of:impl Fn(i64)->Option<s::Kind>)->bool{
    rows.iter().any(|&(_,ty)|matches!(kind_of(ty),Some(s::Kind::Engineer|s::Kind::Spy)))
}
fn combat_releasable(t:g::Plan)->bool{
    t.site.mode==Mode::Combat&&manifest_releasable(&t.manifest().rows(),kind)
}
fn combat_adjacent(a:Post,b:Post)->bool{
    u32::from(a.xy.0.abs_diff(b.xy.0))+u32::from(a.xy.1.abs_diff(b.xy.1))==1
}
fn safe_combat(a:s::Actor,site:Site,h:&m::Frame)->bool{
    // The runtime group step checks this exact Manhattan adjacency for an
    // Enter order; unlike foot-only adjacency it does not require the vehicle's
    // own cell to be foot-passable.
    eligible(a)&&combat_adjacent(a.at,site.at)
        &&board_links_clear(Techno(a.who.id.native),Techno(site.raw))
        &&hazards(h,a.who.ty).is_some_and(|h|mobility::risk_clear(a.at,site.at,&h))
}
fn unload_clear(site:Site,q:Quote,contacts:&m::Frame,enemy_ferry:bool)->bool{
    let Some(cargo)=site.cargo else{return false;};
    if cargo.len()==0||!current_idle(site){return false;}
    let points=if site.mode==Mode::Ferry{
        if enemy_ferry{
            if q.anchor.is_none_or(|a|m::distance(site.at,a.at)>1)
                ||crate::adapter_facts::ground_walkable(Cell(site.at.cell.0))!=Ok(true){return false;}
        }else if q.anchor.is_none_or(|a|a.at!=site.at)||!landing(site.at){return false;}
        [(-1,0),(1,0),(0,-1),(0,1)].into_iter().filter_map(|(x,y)|offset(site.at,x,y)).collect::<Vec<_>>()
    }else if site.mode==Mode::Combat||site.mode==Mode::Transport{
        if q.anchor.is_some(){return false;}
        [(-1,0),(1,0),(0,-1),(0,1),(-1,-1),(1,-1),(-1,1),(1,1)].into_iter()
            .filter_map(|(x,y)|offset(site.at,x,y))
            .filter(|p|foot(*p).is_some()&&client::get(Cell(p.cell.0),Prop::Obstructed)==Ok(0))
            .collect()
    }else{
        if !(25..=60).contains(&site.hp){return false;}
        perimeter(target_for(site)).into_iter().filter(|p|foot(*p).is_some()
            &&client::get(Cell(p.cell.0),Prop::Obstructed)==Ok(0)).collect()
    };
    // Every recorded type must have enough positively clear exterior cells.
    cargo.rows().into_iter().all(|(_,ty)|hazards(contacts,ty).is_some_and(|h|
        mobility::risk_clear(site.at,site.at,&h)
        &&points.iter().filter(|p|mobility::risk_clear(site.at,**p,&h)).count()>=cargo.len()))
}
pub(super) fn project(me:House,grant:Delegation,assets:&[Asset],own:&[(ActorId,i64)],auth:&mut Authority,
    contacts:&m::Frame,plans:&[Plan],interests:&[Site],blocked:&[i64],single:Option<s::Trip>,f:&mut s::Frame){
    // Reconciliation is independent of a full foreign scan: all current own
    // rows are proven by the already completed census. Foreign rechecks
    // originate only in a new sight-filtered neutral query.
    for &old in interests.iter().take(4){
        if client::budget_left()<FLOOR{break;}
        if let Some(&(id,ty))=own.iter().find(|(id,ty)|id.native==old.raw&&*ty==old.ty){
            if let Some(s)=site(me,grant,id.native,ty,Some(id),old.mode,None){add_site(f,auth,s);}
        }else if old.mode==Mode::Garrison&&visible_neutral(me,Some(old)).contains(&old.raw){
            if let Some(s)=neutral_site(me,grant,old.raw){add_site(f,auth,s);}
        }
    }
    // A tracked plan's own carrier is re-projected from the current census
    // each frame, independent of the bounded foreign/interest rotation, so
    // continued boarding or release never depends on being in the first four
    // interest rows.
    for t in plans.iter().take(4){
        if client::budget_left()<FLOOR{break;}
        if f.groups.sites.iter().any(|s|same(*s,t.site)){continue;}
        if let Some(&(id,ty))=own.iter().find(|(id,ty)|id.native==t.site.raw&&*ty==t.site.ty)
            &&let Some(s)=site(me,grant,id.native,ty,Some(id),t.site.mode,None){
            add_site(f,auth,s);
        }
    }
    if !f.complete||client::budget_left()<FLOOR{return;}
    let actors:Vec<_>=f.actors.iter().copied().filter(|a|eligible(*a)&&!blocked.contains(&a.who.id.native)).collect();
    if !plans.iter().any(|t|t.site.mode==Mode::Garrison)&&!interests.iter().any(|s|s.mode==Mode::Garrison)
        &&actors.iter().any(|a|occupier(*a)){
        for raw in visible_neutral(me,None).into_iter().take(8){
            if client::budget_left()<FLOOR{break;}
            if let Some(s)=neutral_site(me,grant,raw){add_site(f,auth,s);}
        }
        for &(id,ty) in own.iter().take(36){
            if client::budget_left()<FLOOR{break;}
            if blocked.contains(&id.native)||!garrison_rule(ty){continue;}
            // ABI-420 own-building occupancy positive/known-negative witness;
            // only own rows here, foreign neutral occupancy stays unread/Unsupported.
            if crate::adapter_facts::occupiable_buildings_available()
                && !own_occupiable_candidate(true,crate::adapter_facts::occupiable_buildings(Techno(id.native))){continue;}
            if let Some(s)=site(me,grant,id.native,ty,Some(id),Mode::Garrison,None)
                &&s.cargo==Some(Manifest::default()){add_site(f,auth,s);}
        }
    }
    if !plans.iter().any(|t|t.site.mode==Mode::Ferry)&&!interests.iter().any(|s|s.mode==Mode::Ferry)
        &&actors.len()>=2{
        let carriers=f.carriers.clone();
        for c in carriers.iter().filter(|c|c.idle&&c.count==0&&c.hp>=80&&c.space>=2&&c.landing
            &&!blocked.contains(&c.who.id.native)&&single.is_none_or(|t|t.carrier!=c.who)){
            if client::budget_left()<FLOOR{break;}
            if let Some(s)=site(me,grant,c.who.id.native,c.who.ty,Some(c.who.id),Mode::Ferry,None){
                add_site(f,auth,s);
            }
        }
    }
    if !plans.iter().any(|t|t.site.mode==Mode::Combat)&&!interests.iter().any(|s|s.mode==Mode::Combat)
        &&actors.iter().any(|a|a.kind==s::Kind::Infantry){
        let mut found=0;
        for &(id,ty) in own.iter().take(24){
            if found>=4||client::budget_left()<FLOOR{break;}
            if blocked.contains(&id.native){continue;}
            let Some(nm)=name(ty)else{continue;};
            if client::get(TypeRef(ty),Prop::Category)!=Ok(Category::Vehicle as i64){continue;}
            if !(flag(&nm,"Gunner",false)==Some(true)||flag(&nm,"OpenTopped",false)==Some(true)){continue;}
            if let Some(s)=site(me,grant,id.native,ty,Some(id),Mode::Combat,None)
                &&s.hp>=80&&s.space>=1&&current_idle(s)&&s.cargo==Some(Manifest::default())
                &&actors.iter().any(|a|a.who.id!=id&&safe_combat(*a,s,contacts))
                &&!f.groups.sites.iter().any(|v|same(*v,s)){
                add_site(f,auth,s);found+=1;
            }
        }
    }
    if !plans.iter().any(|t|t.site.mode==Mode::Transport)&&!interests.iter().any(|s|s.mode==Mode::Transport)
        &&actors.iter().any(|a|a.kind==s::Kind::Infantry){
        let mut found=0;
        for &(id,ty) in own.iter().take(32){
            if found>=4||client::budget_left()<FLOOR{break;}
            if blocked.contains(&id.native){continue;}
            let Some(nm)=name(ty)else{continue;};
            let Some(cat)=client::get(TypeRef(ty),Prop::Category).ok()else{continue;};
            let passengers=integer(&nm,"Passengers",0).unwrap_or(0);
            let limit=integer(&nm,"SizeLimit",0).unwrap_or(0);
            let gunner=flag(&nm,"Gunner",false).unwrap_or(false);
            let open_top=flag(&nm,"OpenTopped",false).unwrap_or(false);
            let other_mode=mobility::mode(ty).is_some();
            if !transport_carrier_contract(cat,passengers,limit,gunner,open_top,other_mode){continue;}
            if let Some(s)=site(me,grant,id.native,ty,Some(id),Mode::Transport,None)
                &&s.hp>=80&&s.space>=1&&current_idle(s)&&s.cargo==Some(Manifest::default())
                &&actors.iter().any(|a|a.who.id!=id&&safe_combat(*a,s,contacts))
                &&!f.groups.sites.iter().any(|v|same(*v,s)){
                add_site(f,auth,s);found+=1;
            }
        }
    }
    // Recover already-loaded own carriers from positively verified Site cargo:
    // `site()`/exact_cargo verify own/off-map/owner/count/type/grant, so no
    // prior Board receipt is required and arbitrary preloads are not fabricated
    // as empty or dropped. Untracked loaded Transport and specialist-bearing
    // Combat carriers can be offered GroupUnload; unverifiable/foreign/limbo
    // or tracked-plan cargo keeps its existing conservative path. Ferry needs
    // a destination anchor plan and is not inferred from raw cargo here.
    let mut recovered=0usize;
    for &(id,ty) in own.iter().take(32){
        if recovered>=4||client::budget_left()<FLOOR{break;}
        if blocked.contains(&id.native)||plans.iter().any(|p|p.site.raw==id.native)
            ||f.groups.sites.iter().any(|s|s.raw==id.native){continue;}
        let Some(nm)=name(ty)else{continue;};
        let Some(cat)=client::get(TypeRef(ty),Prop::Category).ok()else{continue;};
        let passengers=integer(&nm,"Passengers",0).unwrap_or(0);
        let limit=integer(&nm,"SizeLimit",0).unwrap_or(0);
        let gunner=flag(&nm,"Gunner",false).unwrap_or(false);
        let open_top=flag(&nm,"OpenTopped",false).unwrap_or(false);
        let other_mode=mobility::mode(ty).is_some();
        let mode=if combat_carrier_contract(cat,passengers,limit,gunner,open_top,other_mode){
            Mode::Combat
        }else if transport_carrier_contract(cat,passengers,limit,gunner,open_top,other_mode){
            Mode::Transport
        }else{continue;};
        let Some(s)=site(me,grant,id.native,ty,Some(id),mode,None)else{continue;};
        let Some(cargo)=s.cargo else{continue;};
        if cargo.len()==0||!current_idle(s){continue;}
        let releasable=match mode{
            Mode::Combat=>near_yard(assets,s.at)&&manifest_releasable(&cargo.rows(),kind),
            Mode::Transport=>true,
            _=>false,
        };
        if !releasable{continue;}
        if !f.groups.sites.iter().any(|v|same(*v,s)){add_site(f,auth,s);recovered+=1;}
    }
    for s in f.groups.sites.clone(){
        if client::budget_left()<FLOOR{break;}
        let plan=plans.iter().find(|t|same(t.site,s)).copied();
        if let Some(t)=plan{
            // F6/W13 enemy-shore anchor facts for Runtime admission. The
            // entry is current-frame only (visible hostile Land target, safe
            // legal drop, own carrier); it is pushed before exact-cargo checks
            // so Runtime keeps a pending unload trip while cargo is changing.
            let enemy_anchor=t.anchor.filter(|a|s.mode==Mode::Ferry&&s.own.is_some()
                &&enemy_ferry_drop(me,s,*a,contacts));
            if let Some(a)=enemy_anchor{
                let loaded=t.travel&&s.cargo==Some(t.manifest())&&t.manifest().len()>0;
                let entry=g::EnemyFerryAnchor{carrier:s.raw,carrier_ty:s.ty,
                    target:a.id.native,target_ty:a.ty,drop:a.at,origin:t.site.at,
                    loaded,cargo:if loaded{t.manifest().rows()}else{Vec::new()}};
                if !f.groups.ferry_anchors.iter().any(|e|*e==entry){
                    f.groups.ferry_anchors.push(entry);
                }
            }
            // A tracked plan unloads only its exact manifest (no foreign or
            // user-loaded passengers). Untracked exact-cargo recovery is
            // handled separately below from Host-verified current cargo; an
            // unknown/partial manifest is never treated as empty.
            if s.cargo!=Some(t.manifest())||s.own!=t.site.own{continue;}
            if let Some(enemy_a)=enemy_anchor{
                if t.travel{
                    let q=Quote{site:s,anchor:Some(enemy_a),want:t.want};
                    if s.own.is_some()&&unload_clear(s,q,contacts,true)
                        &&let Some(id)=s.own{
                        f.choices.push(s::Choice{who:s::Identity{id,ty:s.ty},at:s.at,
                            action:s::Action::GroupUnload{q},utility:3000});
                    }
                }else if t.manifest().len()<usize::from(t.want)&&s.space>=1&&s.hp>=80
                    &&current_idle(s)&&m::distance(s.at,t.site.at)<=1{
                    // Empty enemy cohort: the carrier must already be at the
                    // Host-planned pickup (origin). Push every eligible adjacent
                    // actor; Runtime selects only the exact Host cohort and
                    // rejects non-cohort/other-side actors at admission.
                    let remaining=usize::from(t.want).saturating_sub(t.manifest().len());
                    let mut added=0usize;
                    for a in actors.iter().filter(|a|
                        !t.members.iter().flatten().any(|m|m.id.native==a.who.id.native)
                            &&safe_ferry(**a,s,enemy_a,contacts)){
                        if added>=remaining{break;}
                        let q=Quote{site:s,anchor:Some(enemy_a),want:t.want};
                        f.choices.push(s::Choice{who:a.who,at:a.at,
                            action:s::Action::GroupBoard{q},utility:2200});
                        added+=1;
                    }
                }
                continue;
            }
            if s.mode==Mode::Ferry&&t.travel&&let Some(old)=t.anchor
                &&!own.iter().any(|(id,ty)|id.native==old.id.native&&*ty==old.ty){
                // A destroyed/captured yard does not authorize dropping the
                // manifest constraint. Quote another positively reachable
                // own yard and hold until Runtime installs that destination.
                if s.hp>=60&&current_idle(s)&&let Some(h)=hazards(contacts,s.ty){
                    for to in mobility::anchors(assets,s.at,s.ty,true).into_iter().take(4){
                        if client::budget_left()<FLOOR{break;}
                        if to.id.native==old.id.native||!landing(to.at)
                            ||!mobility::risk_clear(s.at,to.at,&h)
                            ||s.at!=to.at&&mobility::best_step(s.ty,s.at,to.at,None,&h).is_none()
                            ||!t.manifest().rows().iter().all(|&(_,ty)|hazards(contacts,ty).is_some_and(|h|
                                mobility::risk_clear(to.at,to.at,&h)
                                    &&[(-1,0),(1,0),(0,-1),(0,1)].into_iter()
                                        .filter_map(|(dx,dy)|offset(to.at,dx,dy))
                                        .filter(|p|mobility::risk_clear(to.at,*p,&h)).count()>=t.manifest().len())){
                            continue;
                        }
                        f.groups.diversions.push(g::Diversion{site:s,from:old,to,manifest:t.manifest()});break;
                    }
                }
                continue;
            }
            let q=Quote{site:s,anchor:t.anchor,want:t.want};
            if let Some(id)=s.own{
                // Combat carriers release at base only for a specialist
                // passenger (free a repair/capture seat); never at the enemy
                // gate and never while moving or fighting.
                let release=match s.mode{
                    Mode::Garrison=>true,
                    Mode::Ferry=>t.travel,
                    Mode::Combat=>combat_releasable(t)&&near_yard(assets,s.at),
                    // Transport unloads the tracked manifest when the carrier
                    // is currently idle (unload_clear rechecks landing/foot
                    // clearance and hazards); no combat-only specialist gate.
                    Mode::Transport=>true,
                };
                if release&&unload_clear(s,q,contacts,false)
                    &&q.anchor.is_none_or(|a|assets.iter().any(|x|x.id==a.id&&x.ty==a.ty&&x.ready)){
                    f.choices.push(s::Choice{who:s::Identity{id,ty:s.ty},at:s.at,action:s::Action::GroupUnload{q},utility:3000});
                }
            }
            if t.travel||t.manifest().len()>=usize::from(t.want)||s.space<1||s.hp<80||!current_idle(s){continue;}
            let chosen=if s.mode==Mode::Combat{
                let candidates:Vec<_>=actors.iter().copied().filter(|a|
                    !t.members.iter().flatten().any(|m|m.id.native==a.who.id.native)
                        &&safe_combat(*a,s,contacts)).collect();
                combat_passenger_choice(&candidates,s,contacts)
            }else{
                actors.iter().copied().find(|a|match s.mode{
                    Mode::Garrison=>safe_garrison(*a,s,contacts),
                    Mode::Ferry=>t.anchor.is_some_and(|p|safe_ferry(*a,s,p,contacts)),
                    Mode::Transport=>!t.members.iter().flatten().any(|m|m.id.native==a.who.id.native)
                        &&safe_combat(*a,s,contacts),
                    Mode::Combat=>false,
                })
            };
            if let Some(a)=chosen{
                f.choices.push(s::Choice{who:a.who,at:a.at,action:s::Action::GroupBoard{q},utility:2200});
            }else if s.mode==Mode::Garrison{stage(me,s,&actors,contacts,f);}
        }else if matches!(s.mode,Mode::Combat|Mode::Transport)
            &&s.own.is_some()&&s.cargo.is_some_and(|m|m.len()>0)
            &&!plans.iter().any(|t|same(t.site,s))
            &&!interests.iter().any(|x|same(*x,s))&&current_idle(s){
            let Some(cargo)=s.cargo else{continue;};
            let Some(want)=u8::try_from(cargo.len()).ok()else{continue;};
            let releasable=s.mode==Mode::Transport
                ||near_yard(assets,s.at)&&manifest_releasable(&cargo.rows(),kind);
            let q=Quote{site:s,anchor:None,want};
            if releasable&&unload_clear(s,q,contacts,false)
                &&let Some(id)=s.own{
                f.choices.push(s::Choice{who:s::Identity{id,ty:s.ty},at:s.at,
                    action:s::Action::GroupUnload{q},utility:3000});
            }
        }else if !interests.iter().any(|x|x.mode==s.mode)&&s.hp>=80&&capacity(s)>0
            &&s.own.is_none_or(|_|current_idle(s)){
            if s.mode==Mode::Garrison{
                let candidates:Vec<_>=actors.iter().filter(|a|safe_garrison(**a,s,contacts)).collect();
                if let Some(a)=candidates.first(){
                    let want=capacity(s); // dynamic native garrison capacity (no fixed 2/3/8 cap)
                    let q=Quote{site:s,anchor:None,want};
                    f.choices.push(s::Choice{who:a.who,at:a.at,action:s::Action::GroupBoard{q},utility:1600});
                }else{stage(me,s,&actors,contacts,f);}
            }else if s.mode==Mode::Combat||s.mode==Mode::Transport{
                if s.cargo!=Some(Manifest::default()){continue;}
                let candidates:Vec<_>=actors.iter().filter(|a|safe_combat(**a,s,contacts)).collect();
                if let Some(a)=candidates.first(){
                    let want=capacity(s);
                    if want>=1&&a.who.id.native!=s.raw{
                        let q=Quote{site:s,anchor:None,want};
                        f.choices.push(s::Choice{who:a.who,at:a.at,action:s::Action::GroupBoard{q},utility:1800});
                    }
                }
            }else if capacity(s)>=2{
                let Some(h)=hazards(contacts,s.ty)else{continue;};
                for p in mobility::anchors(assets,s.at,s.ty,false).into_iter().take(4){
                    if !(8..=32).contains(&m::distance(s.at,p.at))||!landing(p.at)
                        ||!mobility::risk_clear(s.at,p.at,&h)||mobility::best_step(s.ty,s.at,p.at,None,&h).is_none(){continue;}
                    let candidates:Vec<_>=actors.iter().filter(|a|safe_ferry(**a,s,p,contacts)).collect();
                    if candidates.len()<2{continue;}
                    // Specialists receive an actual transport leg, but no
                    // assumed objective completion when they disembark.
                    let a=candidates.iter().min_by_key(|a|(a.kind==s::Kind::Infantry,a.who.id)).unwrap();
                    let want=capacity(s).min(candidates.len() as u8);
                    let q=Quote{site:s,anchor:Some(p),want};
                    f.choices.push(s::Choice{who:a.who,at:a.at,action:s::Action::GroupBoard{q},utility:1900});break;
                }
            }
        }
    }
}
fn ferry_anchor_entry<'a>(f:&'a s::Frame,s:Site,q:Quote)->Option<&'a g::EnemyFerryAnchor>{
    let a=q.anchor?;
    f.groups.ferry_anchors.iter().find(|e|e.carrier==s.raw&&e.carrier_ty==s.ty
        &&e.target==a.id.native&&e.target_ty==a.ty&&e.drop==a.at)
}
fn enemy_anchor_public(me:House,e:&g::EnemyFerryAnchor)->bool{
    if e.target<=0||e.target_ty<=0||e.drop.cell.0==0
        ||crate::adapter_facts::ground_walkable(Cell(e.drop.cell.0))!=Ok(true){return false;}
    let u=Techno(e.target);
    client::get(u,Prop::OnMap)==Ok(1)&&client::get(u,Prop::Type)==Ok(e.target_ty)
        &&client::get(u,Prop::Owner).ok().is_some_and(|o|o!=me.0)
        &&client::get(u,Prop::HealthPercent).is_ok_and(|h|h>0)
}
pub(super) fn admit(me:House,grant:Delegation,ledger:&IdentityLedger,who:s::Identity,at:CellKey,
    q:Quote,enter:bool,f:&s::Frame)->bool{
    if !f.groups.sites.contains(&q.site)||!q.site.cargo.is_none_or(|m|m.valid()){return false;}
    let s=q.site;
    if let Some(id)=s.own{
        if !ledger.own(s.raw).is_some_and(|o|o.id==id&&o.ty==s.ty){return false;}
    }else if client::get(House(s.owner),Prop::IsCivilian)!=Ok(1){return false;}
    // Current original quote was obtained only via a current visibility
    // filter. Never query an old hidden building to create a new quote.
    if site(me,grant,s.raw,s.ty,s.own,s.mode,s.cargo)!=Some(s){return false;}
    if s.own.is_some()&&!current_idle(s){return false;}
    let enemy_anchor=ferry_anchor_entry(f,s,q);
    if let Some(a)=q.anchor{
        let own_pad=mobility::current_pad(me,a,false,ledger)&&landing(a.at);
        let enemy=enemy_anchor.is_some_and(|e|enemy_anchor_public(me,e));
        if !own_pad&&!enemy{return false;}
    }
    if enter{
        let Some(a)=f.actors.iter().find(|a|a.who==who&&a.at.cell==at)else{return false;};
        if q.want==0||usize::from(q.want)>usize::from(s.capacity)
            ||usize::from(q.want)>g::MANIFEST_STORAGE_CAP
            ||!eligible(*a)||read_actor(me,who)!=Some(*a)||s.hp<80||capacity(s)==0{return false;}
        match s.mode{
            Mode::Garrison=>q.anchor.is_none()&&occupier(*a)&&perimeter_ready(*a,s),
            Mode::Ferry=>q.anchor.is_some_and(|p|adjacent(a.at,s.at)&&match enemy_anchor{
                Some(e)=>enemy_anchor_public(me,e)&&!e.loaded&&m::distance(s.at,e.origin)<=1,
                None=>mobility::route(s.ty,Cell(s.at.cell.0)).is_some_and(|(z,pass,id)|
                    client::get(Cell(p.at.cell.0),z)==Ok(id)&&client::get(Cell(p.at.cell.0),pass)==Ok(1)
                    &&client::get(Cell(p.at.cell.0),Prop::Obstructed)==Ok(0)),
            }),
            Mode::Combat|Mode::Transport=>q.anchor.is_none()&&combat_adjacent(a.at,s.at)&&s.space>=1
                &&board_links_clear(Techno(a.who.id.native),Techno(s.raw)),
        }
    }else{
        s.own==Some(who.id)&&s.ty==who.ty&&s.at.cell==at&&s.cargo.is_some_and(|m|m.len()>0)
            &&match s.mode{Mode::Ferry=>match enemy_anchor{
                Some(e)=>enemy_anchor_public(me,e)&&e.loaded
                    &&s.cargo.is_some_and(|m|m.len()>0&&e.cargo==m.rows())
                    &&q.anchor.is_some_and(|a|m::distance(s.at,a.at)<=1)
                    &&crate::adapter_facts::ground_walkable(Cell(s.at.cell.0))==Ok(true),
                None=>q.anchor.is_some_and(|a|a.at==s.at)&&landing(s.at),
            },
                Mode::Combat|Mode::Transport=>q.anchor.is_none()&&current_idle(s),
                Mode::Garrison=>(25..=60).contains(&s.hp)&&q.anchor.is_none()
                    &&perimeter(target_for(s)).iter().filter(|p|foot(**p).is_some()
                        &&client::get(Cell(p.cell.0),Prop::Obstructed)==Ok(0)).count()>=s.cargo.map_or(0,|m|m.len())}
    }
}

#[cfg(test)]
mod combat_release_tests{
    use super::*;
    #[test]
    fn combat_release_requires_a_specialist_passenger(){
        let kind_of=|ty:i64|match ty{10=>Some(s::Kind::Infantry),11=>Some(s::Kind::Engineer),12=>Some(s::Kind::Spy),_=>None};
        assert!(!manifest_releasable(&[(1,10),(2,10)],kind_of));
        assert!(manifest_releasable(&[(1,10),(2,11)],kind_of));
        assert!(manifest_releasable(&[(1,12)],kind_of));
        assert!(!manifest_releasable(&[],kind_of));
    }
    #[test]
    fn transport_keep_cap_is_a_bounded_conservative_union_of_turret_and_gunner(){
        assert_eq!(transport_keep_cap(Some(1),Some(false)),1);
        assert_eq!(transport_keep_cap(Some(0),Some(true)),1);
        assert_eq!(transport_keep_cap(Some(0),Some(false)),0);
        // Unknown Stock/Ares rule projection never removes the possible native
        // single kept passenger; runtime still requires exact exit receipts.
        assert_eq!(transport_keep_cap(Some(0),None),1);
        assert_eq!(transport_keep_cap(None,Some(false)),1);
        assert_eq!(transport_keep_cap(None,None),1);
    }
    #[test]
    fn own_garrison_available_prefers_positive_candidate_and_keeps_unknown_distance_order(){
        // Positive own-garrison evidence outranks a nearer unknown candidate.
        assert!(garrison_choice_key(Some(Ok(true)),20,1)<garrison_choice_key(Some(Ok(false)),4,2));
        assert!(garrison_choice_key(Some(Ok(true)),20,1)<garrison_choice_key(Some(Err(Status::Unsupported)),4,2));
        // Ok(false)/Err/unknown keep old distance/id ordering.
        assert!(garrison_choice_key(None,4,2)<garrison_choice_key(None,20,1));
        assert!(garrison_choice_key(Some(Err(Status::Gone)),4,2)<garrison_choice_key(Some(Ok(false)),20,1));
        // CanGarrisonBy positive confirmation outranks a nearer unknown/negative
        // candidate, while false/Unknown never removes/reorders existing ones.
        assert!(garrison_choice_key_with_pair(Some(Err(Status::Unsupported)),true,20,1)
            <garrison_choice_key_with_pair(Some(Ok(false)),false,4,2));
        assert!(garrison_choice_key_with_pair(None,true,20,1)
            <garrison_choice_key_with_pair(Some(Err(Status::Unsupported)),false,4,2));
        assert!(garrison_choice_key_with_pair(Some(Ok(false)),false,4,2)
            <garrison_choice_key_with_pair(Some(Err(Status::Unsupported)),false,20,1));
        // quiet_billet_rank consumes L0 ordering inside production stage key.
        assert!(garrison_stage_key(Some(Err(Status::Gone)),false,true,20,0,1)
            <garrison_stage_key(Some(Err(Status::Gone)),false,false,4,0,2));
        assert!(garrison_stage_key(None,false,true,20,0,1)
            <garrison_stage_key(None,false,true,80,0,2));
        assert!(garrison_stage_key(None,false,true,20,0,1)
            <garrison_stage_key(None,false,true,20,2,2));
        assert!(garrison_stage_key(None,true,false,80,2,3)
            <garrison_stage_key(Some(Ok(false)),false,true,4,0,1));
    }
    #[test]
    fn dynamic_capacity_uses_native_site_capacity_and_free_space_not_fixed_max(){
        let site=|mode,own,space,capacity,cargo:&[i64]|Site{mode,raw:90,ty:190,owner:1,
            at:mobility::post(Cell::at(20,10)),own,hp:100,
            cargo:Some(Manifest::new(cargo.iter().map(|&n|(n,100+n)).collect()).unwrap()),
            space,capacity};
        // Own carrier: remaining boarders = min(total capacity - used, free native space).
        assert_eq!(capacity(site(Mode::Combat,Some(ActorId{session:1,native:90,incarnation:1}),3,5,&[20,21])),3);
        assert_eq!(capacity(site(Mode::Transport,Some(ActorId{session:1,native:90,incarnation:1}),1,6,&[20,21])),1);
        // Neutral garrison uses projected native MaxNumberOccupants capacity (no fixed 3/8).
        assert_eq!(capacity(site(Mode::Garrison,None,-1,7,&[])),7);
        assert_eq!(capacity(site(Mode::Ferry,Some(ActorId{session:1,native:90,incarnation:1}),0,5,&[20,21])),0);
    }
    #[test]
    fn transport_carrier_contract_accepts_land_and_air_but_not_combat_or_mobility_modes(){
        let v=Category::Vehicle as i64;let a=Category::Aircraft as i64;let b=Category::Building as i64;
        // Multi-passenger ordinary Land and landed Air carriers become Transport.
        assert!(transport_carrier_contract(v,5,1,false,false,false));
        assert!(transport_carrier_contract(a,5,1,false,false,false));
        // Gunner/OpenTopped land vehicles stay in Combat; Ferry/Sea/Sortie
        // mobility types and non-carrier categories are excluded.
        assert!(!transport_carrier_contract(v,5,1,true,false,false));
        assert!(!transport_carrier_contract(a,5,1,false,false,true));
        assert!(!transport_carrier_contract(a,0,1,false,false,false));
        assert!(!transport_carrier_contract(a,5,0,false,false,false));
        assert!(!transport_carrier_contract(b,5,1,false,false,false));
        assert!(combat_carrier_contract(v,1,1,true,false,false));
        assert!(!combat_carrier_contract(a,5,1,false,true,false));
    }
    #[test]
    fn passenger_value_consumes_l0_gunner_gain_and_open_topped_max(){
        let hit=|output_milli:u64,range_cells:i32|VisibleWeaponMatch{target_id:1,distance_squared:100,
            answer:WeaponMatch::Direct(DirectFire{volley_milli:output_milli,
                output90_milli:output_milli,range_leptons:range_cells*256,minimum_range_leptons:0})};
        let direct=|output_milli:u64,range_cells:i32,matches:Vec<VisibleWeaponMatch>|
            PassengerWeaponProjection{effect:WeaponEffect::Direct,projectile_known:true,damage:100,
                burst:1,range_leptons:range_cells*256,rate_of_fire:60,visible_matches:matches};
        // Loaded 100+4*3 minus empty 20+2*3 = 86 incremental direct fire.
        let loaded=direct(100_000,4,vec![hit(100_000,4)]);
        let empty=direct(20_000,2,vec![hit(20_000,2)]);
        assert_eq!(projected_gunner_value(&loaded,Some(&empty)),86);
        assert_eq!(projected_gunner_value(&loaded,None),112);
        // Non-direct modes (repair/suicide/controller) remain zero, never DPS.
        let repair=PassengerWeaponProjection{effect:WeaponEffect::Repair,projectile_known:false,
            damage:0,burst:1,range_leptons:0,rate_of_fire:90,visible_matches:vec![hit(100_000,4)]};
        assert_eq!(projected_gunner_value(&repair,None),0);
        assert_eq!(projected_open_value(std::slice::from_ref(&repair)),0);
        // Open-topped chooses the best actual weapon candidate on the visible front.
        let weak=direct(10_000,1,vec![hit(10_000,1)]);
        assert_eq!(projected_open_value(&[weak.clone(),loaded.clone()]),112);
        assert_eq!(projected_open_value(&[weak]),13);
        // No known visible match uses the bounded generic direct score:
        // 100 damage * 2 burst * 6 cells / 30 ROF = 40, never an unprojected guess.
        let generic=PassengerWeaponProjection{effect:WeaponEffect::Direct,projectile_known:true,
            damage:100,burst:2,range_leptons:6*256,rate_of_fire:30,visible_matches:vec![]};
        assert_eq!(projected_open_value(&[generic]),40);
        // A known incompatible visible target blocks the broad generic estimate.
        let incompatible=PassengerWeaponProjection{effect:WeaponEffect::Direct,projectile_known:true,
            damage:100,burst:2,range_leptons:6*256,rate_of_fire:30,
            visible_matches:vec![VisibleWeaponMatch{target_id:1,distance_squared:100,answer:WeaponMatch::Incompatible}]};
        assert_eq!(projected_open_value(&[incompatible]),0);
        assert_eq!(passenger_value(PassengerWeapons::None),0);
    }
    #[test]
    fn combat_passenger_ranking_prefers_value_and_preserves_legacy_on_unknown(){
        assert_eq!(best_combat_passenger_index(&[Some(10),Some(50),Some(20)]),Some(1));
        // Equal legal values keep the prior candidate order.
        assert_eq!(best_combat_passenger_index(&[Some(10),Some(10),Some(0)]),Some(0));
        // Unknown projection on any candidate disables reordering (legacy first).
        assert_eq!(best_combat_passenger_index(&[Some(50),None]),None);
        assert_eq!(best_combat_passenger_index(&[None,Some(50)]),None);
        assert_eq!(best_combat_passenger_index(&[]),None);
        assert_eq!(best_combat_passenger_index(&[Some(0),Some(0)]),Some(0));
    }
    #[test]
    fn own_garrison_occupiable_gate_keeps_old_host_and_rejects_known_full(){
        assert!(own_occupiable_candidate(false,Ok(false)),"old Host keeps legacy path");
        assert!(own_occupiable_candidate(true,Ok(true)),"positive own occupancy");
        assert!(!own_occupiable_candidate(true,Ok(false)),"known full/non-occupiable own site rejected");
        assert!(own_occupiable_candidate(true,Err(Status::Unsupported)),
            "Unsupported/Err stays Unknown and falls back to existing exact checks");
    }
}
