//! Native air stock, maritime contact, rule/zone and shipyard projection.
//! A missing rule or incomplete scan never supplies a positive purchase fact.
use super::*;
use skylyn::ra2::{
    census::price_tier,
    l0::{combat::{field_heal_match,field_healer_unit,weapon_effect_from_facts,weapon_match,
            weapon_role,FieldHealFacts,FieldHealMatch,FieldHealerStatus,FieldHealerWeaponFacts,
            HealTargetClass,TargetFacts,WarheadEffectFacts,WeaponFacts,WeaponMatch,WeaponRole,
            WeaponRuleFacts},
        facility_policy::{self,FactoryCandidate,FactoryDomain},
        naval_purchase as sea,plan_policy::BuildPlanItem as Item},
    runtime::{aux_production::{AirCandidate,AirFrame,Contact,Frame,SeaFrame,YardQuote},production::QueueCommit},
    runtime::front::rotation::Post,
};
use std::collections::BTreeSet;

thread_local! {
    static SEA_FLAGS:std::cell::RefCell<BTreeMap<i64,bool>>=Default::default();
    // A complete enumeration may be reused across adjacent budget phases;
    // final Port buildability/cost is still re-read before every send.
    static AIR_TYPES:std::cell::RefCell<Option<(i64,u64,Vec<(ActorId,i64)>,Vec<i64>)>>=Default::default();
}
pub(super) fn invalidate(){SEA_FLAGS.with(|c|c.borrow_mut().clear());AIR_TYPES.with(|c|*c.borrow_mut()=None);}
pub(super) fn name(t:i64)->Option<String>{
    let mut b=[0;128];
    Some(client::name_of(NameKind::TechnoType,TypeRef(t).id(),&mut b).ok()?.to_owned())
}
pub(super) fn flag(s:&str,k:&str,default:bool)->Option<bool>{
    match rule(s,k)?.to_ascii_lowercase().as_str(){
        ""=>Some(default),"yes"|"true"|"1"=>Some(true),"no"|"false"|"0"=>Some(false),_=>None
    }
}
pub(super) fn integer(s:&str,k:&str,default:i32)->Option<i32>{
    let v=rule(s,k)?; if v.is_empty(){Some(default)}else{v.parse().ok()}
}
fn tokens(s:&str)->Vec<String>{s.split(',').map(str::trim).filter(|s|!s.is_empty()).map(str::to_owned).collect()}
fn country(me:House)->Option<String>{
    let raw=client::get(me,Prop::Country).ok()?;
    let mut b=[0;128];
    Some(client::name_of(NameKind::Country,TypeRef(raw).id(),&mut b).ok()?.to_owned())
}
pub(super) fn sea_type(ty:i64)->Option<bool>{
    if let Some(v)=SEA_FLAGS.with(|c|c.borrow().get(&ty).copied()){return Some(v);}
    let n=name(ty)?;
    let v=flag(&n,"Naval",false)?||flag(&n,"Underwater",false)?;
    SEA_FLAGS.with(|c|{let mut c=c.borrow_mut();if c.len()<1024{c.insert(ty,v);}});
    Some(v)
}
pub(super) fn contact(u:Techno,ty:i64,now:u64)->Option<Contact>{
    let c=Cell(client::get(u,Prop::Cell).ok()?);
    let hp=u64::try_from(client::get(u,Prop::Health).ok()?).ok()?;
    if c.0==NO_HANDLE||hp==0{return None;}
    let (water_zone,waterbeach_zone)=if direct_water(c){
        (client::get(c,Prop::Zone_Water).ok().filter(|&z|z>0),
         client::get(c,Prop::Zone_WaterBeach).ok().filter(|&z|z>0))
    }else{(None,None)};
    Some(Contact{id:u.0,ty,cell:CellKey(c.0),xy:(c.x(),c.y()),hp,seen:now,water_zone,waterbeach_zone})
}
fn weapon_name(n:&str,slot:usize)->Option<String>{
    let turret=integer(n,"TurretCount",0)?;
    if turret>0{rule(n,&format!("Weapon{}",slot+1))}
    else {rule(n,if slot==0{"Primary"}else{"Secondary"})}
}
pub(super) fn naval_slot(n:&str,target:&str)->Option<Option<usize>>{
    Some(sea::naval_slot(integer(n,"NavalTargeting",0)?,flag(target,"Underwater",false)?,
        flag(target,"Organic",false)?,flag(target,"Unnatural",false)?,
        rule(target,"SpeedType")?.eq_ignore_ascii_case("Hover")))
}
pub(super) fn weapon(name:&str)->Option<TypeRef>{
    Some(TypeRef::new(NameKind::Weapon,client::lookup(NameKind::Weapon,name).ok()?))
}
fn warhead_effect_facts(wh:&str)->Option<WarheadEffectFacts>{
    Some(WarheadEffectFacts{
        mind_control:Some(flag(wh,"MindControl",false)?),
        temporal:Some(flag(wh,"Temporal",false)?),
        locomotor:Some(flag(wh,"IsLocomotor",false)?),
        parasite:Some(flag(wh,"Parasite",false)?),
        ivan_bomb:Some(flag(wh,"IvanBomb",false)?),
        bomb_disarm:Some(flag(wh,"BombDisarm",false)?),
    })
}
fn weapon_rule_facts(n:&str,wh:&str)->Option<WeaponRuleFacts>{
    let w=weapon(n)?;
    let damage=i32::try_from(client::get(w,Prop::Damage).ok()?).ok()?;
    Some(WeaponRuleFacts{
        never_use:Some(flag(n,"NeverUse",false)?),suicide:Some(flag(n,"Suicide",false)?),
        spawner:Some(flag(n,"Spawner",false)?),area_fire:Some(flag(n,"AreaFire",false)?),
        damage:Some(damage),warhead:Some(warhead_effect_facts(wh)?),
    })
}
fn armor_ratio(wh:&str,target:i64)->Option<(f64,bool)>{
    let armour=usize::try_from(client::get(TypeRef(target),Prop::Armor).ok()?).ok()?;
    const ARMOURS:[&str;11]=["none","flak","plate","light","medium","heavy","wood","steel","concrete","special_1","special_2"];
    let armor_name=*ARMOURS.get(armour)?;
    // Retail explicit Verses only. Ares overrides are not flattened to a
    // guessed multiplier or guessed permission.
    let key=format!("Versus.{armor_name}");
    if !rule(wh,&key)?.is_empty()||!rule(wh,&format!("{key}.ForceFire"))?.is_empty(){return None;}
    let raw=rule(wh,"Verses")?;
    let values:Vec<_>=raw.split(',').collect();
    if values.len()!=11{return None;}
    let ratio=values[armour].trim().strip_suffix('%')?.trim().parse::<f64>().ok()?/100.0;
    ratio.is_finite().then_some((ratio,ratio!=0.0))
}
pub(super) fn direct_match(n:&str,target:i64,airborne:bool)->Option<WeaponMatch>{
    if n.is_empty(){return Some(WeaponMatch::Incompatible);}
    let w=weapon(n)?;
    let wh=rule(n,"Warhead")?;
    if wh.is_empty(){return None;}
    let rule_facts=weapon_rule_facts(n,&wh)?;
    // Project the real weapon effect; do not hardcode Direct. Disabled/Repair
    // (including BombDisarm and negative-damage heal guns) are not direct
    // fire; special effects remain Unmodeled instead of guessed.
    let effect=weapon_effect_from_facts(&rule_facts)?;
    if weapon_role(&rule_facts)==Some(WeaponRole::Disabled){return Some(WeaponMatch::Incompatible);}
    let projectile=rule(n,"Projectile")?;
    if projectile.is_empty(){return None;}
    let target_name=name(target)?;
    let (ratio,allows)=armor_ratio(&wh,target)?;
    let get=|p|i32::try_from(client::get(w,p).ok()?).ok();
    let result=weapon_match(&WeaponFacts {
        effect,aa:Some(flag(&projectile,"AA",false)?),
        ag:Some(flag(&projectile,"AG",true)?),damage:get(Prop::Damage),burst:get(Prop::Burst),
        rof:get(Prop::ROF),range_leptons:get(Prop::Range),minimum_range_leptons:get(Prop::MinimumRange),
        armor_multiplier:Some(ratio),armor_allows_fire:Some(allows),
    },TargetFacts{airborne:Some(airborne),immune:Some(flag(&target_name,"Immune",false)?)});
    Some(result)
}
fn heal_target_class_category(category:i64)->HealTargetClass{
    if category==Category::Infantry as i64{HealTargetClass::Infantry}
    else if category==Category::Vehicle as i64{HealTargetClass::Vehicle}
    else{HealTargetClass::Other}
}
/// Own/visible rules-only Guard field-heal evaluation for one weapon against
/// a target type. Target category/armor are static rules facts; caller keeps
/// ownership/self, HP<950, risk/Guard/LOS and exact target identity checks.
/// None = incomplete/unknown projection; never positive.
pub(super) fn field_heal_weapon(n:&str,target_ty:i64)->Option<FieldHealMatch>{
    if n.is_empty(){return None;}
    let w=weapon(n)?;
    let wh=rule(n,"Warhead")?;
    if wh.is_empty(){return None;}
    let rule_facts=weapon_rule_facts(n,&wh)?;
    let role=weapon_role(&rule_facts);
    let projectile=rule(n,"Projectile")?;
    if projectile.is_empty(){return None;}
    let (ratio,allows)=armor_ratio(&wh,target_ty)?;
    let damage=i32::try_from(client::get(w,Prop::Damage).ok()?).ok()?;
    let ambient=integer(n,"AmbientDamage",0)?;
    let get=|p|i32::try_from(client::get(w,p).ok()?).ok();
    let facts=FieldHealFacts{
        role,damage:Some(damage),ambient_damage:Some(ambient),
        never_use:Some(flag(n,"NeverUse",false)?),
        ag:Some(flag(&projectile,"AG",true)?),armor_multiplier:Some(ratio),
        armor_allows_fire:Some(allows),range_leptons:get(Prop::Range),
        minimum_range_leptons:get(Prop::MinimumRange),burst:get(Prop::Burst),rof:get(Prop::ROF),
    };
    let category=client::get(TypeRef(target_ty),Prop::Category).ok()?;
    Some(field_heal_match(&facts,heal_target_class_category(category)))
}
fn active_weapon_name(u:Techno)->Option<Option<String>>{
    let index=crate::adapter_facts::active_weapon(u).ok()?;
    if index<0{return Some(None);}
    let id=i32::try_from(index).ok()?;
    let mut buf=[0u8;128];
    let name=client::name_of(NameKind::Weapon,id,&mut buf).ok()?;
    if name.is_empty(){return None;}
    client::lookup(NameKind::Weapon,name).ok().filter(|v|*v==id).map(|_|Some(name.to_owned()))
}
fn none_weapon_name(w:&str)->bool{w.is_empty()||w.eq_ignore_ascii_case("none")||w.eq_ignore_ascii_case("<none>")}
fn own_observed_weapon_names(u:Techno,ty:i64)->Option<Vec<String>>{
    let n=name(ty)?;
    let category=client::get(TypeRef(ty),Prop::Category).ok()?;
    if category!=Category::Infantry as i64&&category!=Category::Vehicle as i64{return Some(Vec::new());}
    if flag(&n,"Gunner",false)?{
        return Some(active_weapon_name(u)?.into_iter().collect());
    }
    // Phobos MultiWeapon / ClearAllWeapons are not projected conservatively.
    if flag(&n,"MultiWeapon",false)?||flag(&n,"ClearAllWeapons",false)?{return None;}
    let rank=client::get(u,Prop::Rank).ok()?;
    if !matches!(rank,0..=2){return None;}
    let elite=rank==2;
    let mut names=Vec::new();
    if integer(&n,"TurretCount",0)?>0{
        let count=integer(&n,"WeaponCount",0)?;
        if !(0..=18).contains(&count){return None;}
        for i in 0..count{
            let mut weapon=rule(&n,&format!("Weapon{}",i+1))?;
            if elite{let e=rule(&n,&format!("EliteWeapon{}",i+1))?;if !none_weapon_name(&e){weapon=e;}}
            if !none_weapon_name(&weapon){names.push(weapon);}
        }
    }else{
        for (base,elite_key) in [("Primary","ElitePrimary"),("Secondary","EliteSecondary")]{
            let mut weapon=rule(&n,base)?;
            if elite{let e=rule(&n,elite_key)?;if !none_weapon_name(&e){weapon=e;}}
            if !none_weapon_name(&weapon){names.push(weapon);}
        }
    }
    Some(names)
}
/// Own-actor native `field_healer` projection using current dynamic weapons
/// (Gunner/active slot from ActiveWeapon; static rank slots otherwise).
/// Copilot/old-host ActiveWeapon errors, missing rules/weapons, special mode
/// flags or unknown Damage/NeverUse degrade to Unmodeled, never Eligible.
pub(super) fn field_healer_status(u:Techno,ty:i64)->FieldHealerStatus{
    let run=||->Option<FieldHealerStatus>{
        let n=name(ty)?;
        let category=client::get(TypeRef(ty),Prop::Category).ok()?;
        let spawned=flag(&n,"Spawned",false)?;
        let speed=integer(&n,"Speed",0)?;
        let names=own_observed_weapon_names(u,ty)?;
        let mut weapons=Vec::with_capacity(names.len());
        for gun in names{
            let w=weapon(&gun)?;
            let damage=i32::try_from(client::get(w,Prop::Damage).ok()?).ok()?;
            weapons.push(FieldHealerWeaponFacts{damage:Some(damage),
                never_use:Some(flag(&gun,"NeverUse",false)?)});
        }
        Some(field_healer_unit(Some(heal_target_class_category(category)),
            Some(spawned),Some(speed),&weapons))
    };
    run().unwrap_or(FieldHealerStatus::Unmodeled)
}
fn direct_fire(n:&str,target:i64)->Option<(u64,i32)>{
    match direct_match(n,target,false)?{
        WeaponMatch::Direct(f)=>Some((f.output90_milli,f.range_cells())),
        WeaponMatch::Incompatible=>Some((0,0)),_=>None
    }
}
fn sea_fire_with_reach(attacker:i64,target:i64)->Option<(u64,i32)>{
    let n=name(attacker)?;let t=name(target)?;
    let Some(slot)=naval_slot(&n,&t)? else{return Some((0,0));};
    if flag(&n,"Gunner",false)?&&slot!=0{return Some((0,0));}
    let gun=weapon_name(&n,slot)?;
    if gun.is_empty(){return Some((0,0));}
    if flag(&gun,"NeverUse",false)?{return Some((0,0));}
    if flag(&gun,"Spawner",false)?{
        let child=rule(&n,"Spawns")?;
        if child.is_empty()||flag(&child,"MissileSpawn",false)? {return None;}
        let Some(child_slot)=naval_slot(&child,&t)? else{return Some((0,0));};
        let child_gun=weapon_name(&child,child_slot)?;
        let (output,reach)=direct_fire(&child_gun,target)?;
        return Some(if output==0{(0,0)}else{((output/4).max(1),reach)});
    }
    direct_fire(&gun,target)
}
fn sea_fire(attacker:i64,target:i64)->Option<u64>{sea_fire_with_reach(attacker,target).map(|(o,_)|o)}
// Direct get has NO viewpoint in the native ABI. Only own or just
// visibly observed location may use this terrain query; producer entries
// come from Find with explicit seen_by and Revealed.
fn direct_water(c:Cell)->bool{
    client::get(c,Prop::Passable_Float)==Ok(1)&&client::get(c,Prop::BridgeDeck)==Ok(0)
}
fn entries(me:House,base:Cell)->Vec<CellKey>{
    if client::budget_left()<FIND_RESERVE.saturating_add(100_000){return Vec::new();}
    let mut q=Find::cells().near(base,12*256).seen_by(me)
        .where_prop(Prop::Revealed,Op::Eq,1).where_prop(Prop::Passable_Float,Op::Eq,1)
        .where_prop(Prop::BridgeDeck,Op::Eq,0);
    let mut page=[NO_HANDLE;64];
    let Ok((n,_))=read_page(&mut q,&mut page,0)else{return Vec::new();};
    let mut out=BTreeSet::new();
    for &raw in page.get(..n).unwrap_or(&[]){
        if raw==NO_HANDLE{continue;}
        let c=Cell(raw);
        let dx=c.x().abs_diff(base.x());let dy=c.y().abs_diff(base.y());
        let r=dx.max(dy);
        if [0u16,2,4,6,8].contains(&r)&&(dx==0||dy==0||dx==dy){out.insert(raw);}
    }
    out.into_iter().map(CellKey).collect()
}
fn zone(ty:i64)->Option<Prop>{
    let n=name(ty)?;
    match rule(&n,"MovementZone")?.to_ascii_lowercase().as_str(){
        "water"=>Some(Prop::Zone_Water),"waterbeach"=>Some(Prop::Zone_WaterBeach),
        "amphibious"=>Some(Prop::Zone_Amphibious),"amphibiouscrusher"=>Some(Prop::Zone_AmphibiousCrusher),
        "amphibiousdestroyer"=>Some(Prop::Zone_AmphibiousDestroyer),
        "normal"=>Some(Prop::Zone_Normal),"crusher"=>Some(Prop::Zone_Crusher),
        "destroyer"=>Some(Prop::Zone_Destroyer),_=>None
    }
}
fn connected(from:&[CellKey],to:Contact,z:Prop)->bool{
    // Memory keeps the witnessed zone at the contact's last visible cell,
    // never a fresh read of a hidden object or hidden map location.
    let id=if z==Prop::Zone_Water{to.water_zone}
        else if z==Prop::Zone_WaterBeach{to.waterbeach_zone}else{None};
    id.is_some_and(|id|id>0&&from.iter().any(|c|client::get(Cell(c.0),z)==Ok(id)))
}
fn answer(ty:i64,from:&[CellKey],at:Contact,target:sea::Target)->Option<sea::Capacity>{
    let z=zone(ty)?;
    if !connected(from,at,z){return Some(Default::default());}
    let n=name(ty)?;
    let output=sea_fire(ty,target.ty)?;
    Some(sea::Capacity{connected:true,output90_milli:output,detector:integer(&n,"SensorsSight",0)?>0})
}
fn groups(contacts:&[Contact],now:u64)->Option<Vec<(sea::Target,Contact)>>{
    let mut g:BTreeMap<(i64,(u16,u16)),(sea::Target,Contact)>=BTreeMap::new();
    for c in contacts{
        if c.seen>now||now-c.seen>5400||c.hp==0{continue;}
        let key=(c.ty,(c.xy.0/24,c.xy.1/24));
        if let Some((t,at))=g.get_mut(&key){
            t.hp=t.hp.saturating_add(c.hp);t.count+=1;t.recent|=now-c.seen<=600;
            // Conservatively refuse a district whose witnessed water
            // components differ. The original native grouping is geometric,
            // but the SDK projection cannot connect the entire group.
            if at.water_zone!=c.water_zone||at.waterbeach_zone!=c.waterbeach_zone{return None;}
        }else{
            let n=name(c.ty)?;
            // NavalContactSensedAt(392) is legal only on a currently visible
            // cell; HIDDEN/old Host/Err stays Unknown(None), never Some(false).
            let sensed=if c.seen==now&&client::budget_left()>=MIN_BUDGET{
                client::get(Cell(c.cell.0),Prop(392)).ok().map(|v|v!=0)
            }else{None};
            g.insert(key,(sea::Target{ty:c.ty,district:key.1,hp:c.hp,count:1,
                underwater:flag(&n,"Underwater",false)?,sensed,recent:now-c.seen<=600},*c));
        }
    }
    if g.len()>8{return None;}
    Some(g.into_values().collect())
}
fn combat_air(ty:i64,n:&str)->Option<bool>{
    if flag(n,"Spawned",false)?||flag(n,"Suicide",false)?||flag(n,"Engineer",false)?
        ||flag(n,"Infiltrate",false)?||flag(n,"Harvester",false)?||flag(n,"ResourceGatherer",false)?
        ||flag(n,"C4",false)?||!rule(n,"DeploysInto")?.is_empty(){return Some(false);}
    if client::get(TypeRef(ty),Prop::Passengers).ok()?>=5&&!flag(n,"OpenTopped",false)? {return Some(false);}
    let gun=weapon_name(n,0)?;
    if gun.is_empty()||flag(&gun,"NeverUse",false)?||flag(&gun,"Suicide",false)?{return Some(false);}
    let w=weapon(&gun)?;
    Some(client::get(w,Prop::Damage).ok()?>0&&client::get(w,Prop::Range).ok()?>0&&client::get(w,Prop::ROF).ok()?>0)
}
fn heavy(ty:i64,n:&str)->Option<bool>{
    Some(flag(n,"BalloonHover",false)?&&!flag(n,"AirportBound",false)?
        &&client::get(TypeRef(ty),Prop::Strength).ok()?>=500)
}
fn signature(n:&str,country:Option<&str>)->Option<bool>{
    let Some(c)=country else{return Some(false);};
    Some(facility_policy::country_special_tokens(&tokens(&rule(n,"Owner")?),&tokens(&rule(n,"RequiredHouses")?),c))
}
fn air_frame(me:House,assets:&[Asset],auth:&Authority,line:Line,cash:i64)->Option<AirFrame>{
    let mut f=AirFrame::default();
    for a in assets.iter().filter(|a|a.ready&&a.role==Role::Building(Item::Aircraft)&&auth.permits(a.id,Domain::Production)){
        let n=name(a.ty)?;
        f.pads=f.pads.saturating_add(integer(&n,"NumberOfDocks",1)?.max(0) as usize);
    }
    if !assets.iter().any(|a|a.ready&&a.role==Role::Building(Item::Aircraft)&&auth.permits(a.id,Domain::Production)){return None;}
    if client::budget_left()<FIND_RESERVE.saturating_add(100_000){return None;}
    let now=u64::try_from(client::frame()).ok()?;
    let fingerprint:Vec<_>=assets.iter().filter(|a|matches!(a.role,Role::Building(_)|Role::Yard))
        .map(|a|(a.id,a.ty)).collect();
    let mut types=AIR_TYPES.with(|c|c.borrow().as_ref().filter(|(house,at,fp,_)|
        *house==me.0&&now>=*at&&now-*at<=120&&fp==&fingerprint).map(|(_,_,_,v)|v.clone()));
    if line==Line::Empty&&cash>=500&&types.is_none(){
        if let Some(v)=collect(Find::types(TypeRef::any(NameKind::TechnoType)).seen_by(me)
            .where_prop(Prop::Category,Op::Eq,Category::Aircraft as i64).where_prop(Prop::Buildable,Op::Eq,1)){
            AIR_TYPES.with(|c|*c.borrow_mut()=Some((me.0,now,fingerprint,v.clone())));
            types=Some(v);
        }
    }
    if client::budget_left()<FIND_RESERVE.saturating_add(100_000){return None;}
    // The stock scan is independent of OnMap: a plane being serviced still
    // consumes stock. A partial page cannot authorize a new purchase.
    let own=collect(Find::objects().owned_by(me).where_prop(Prop::Category,Op::Eq,Category::Aircraft as i64)
        .where_prop(Prop::HealthPercent,Op::Gt,0))?;
    let c=country(me);
    let signature_country=c.as_deref().filter(|c|rule(c,"Side").is_some_and(|s|!s.eq_ignore_ascii_case("ThirdSide")&&!s.eq_ignore_ascii_case("Yuri")));
    let mut held=BTreeMap::<i64,usize>::new();
    for raw in own {
        if client::budget_left()<MIN_BUDGET{return None;}
        let u=Techno(raw);
        let ty=client::get(u,Prop::Type).ok()?;
        let n=name(ty)?;
        let bound=flag(&n,"AirportBound",false)?;
        if bound{f.stock+=1;}
        if heavy(ty,&n)?{f.heavy+=1;}
        if !combat_air(ty,&n)?{continue;}
        *held.entry(ty).or_default()+=1;f.pool+=1;
        f.signatures+=usize::from(signature(&n,signature_country)?);
        f.tiers[price_tier(i32::try_from(purchase_cost(TypeRef(ty)).ok()?).ok()?)]+=1;
        if bound{
            let ammo=client::get(u,Prop::Ammo).ok()?;
            let target=client::get(u,Prop::Target).ok()?;
            let mission=client::get(u,Prop::Mission).ok()?;
            let hp=client::get(u,Prop::HealthPercent).ok()?;
            let x=f.idle_by_type.entry(ty).or_default();x.0+=1;
            if ammo>0&&target==NO_HANDLE&&mission!=Mission::Enter as i64&&hp>=50{x.1+=1;}
        }
    }
    if line!=Line::Empty||cash<500{return Some(f);}
    let Some(types)=types else{return Some(f);};
    for ty in types{
        if client::budget_left()<MIN_BUDGET{return None;}
        let n=name(ty)?;
        if !combat_air(ty,&n)?{continue;}
        let cost=purchase_cost(TypeRef(ty)).ok()?;
        if cost<=0||cost>cash{continue;}
        let airport_bound=flag(&n,"AirportBound",false)?;
        if airport_bound&&f.stock>=f.pads{continue;}
        f.candidates.push(AirCandidate{ty,cost,owned:*held.get(&ty).unwrap_or(&0),airport_bound,
            heavy:heavy(ty,&n)?,signature:signature(&n,signature_country)?});
    }
    Some(f)
}
const SHORE_MAX_FRONTS:usize=8;
const SHORE_MAX_TARGETS:usize=4;
fn shore_gap_milli(hp:u64)->u64{sea::required(hp)}
fn shore_reach_covers(front:Post,reach:i32,safe:&[Post])->bool{
    reach>1&&safe.iter().any(|p|{
        let d=i32::from(p.xy.0.abs_diff(front.xy.0).max(p.xy.1.abs_diff(front.xy.1)));
        d<=reach-1
    })
}
fn shore_contact_fronts(ground:&[skylyn::ra2::runtime::front::Contact],view:Post)
    ->Vec<(Post,i64,u64)>
{
    let mut out:Vec<_>=ground.iter().filter_map(|c|{
        if !c.building||c.target==NO_HANDLE||c.ty==NO_HANDLE||c.hp<=0{return None;}
        if c.cell.0!=Cell::at(c.xy.0,c.xy.1).0{return None;}
        let hp=u64::try_from(c.hp).ok()?;
        Some((Post{cell:c.cell,xy:c.xy},c.ty,hp))
    }).collect();
    out.sort_by_key(|(p,ty,_)|{
        let d=i32::from(view.xy.0.abs_diff(p.xy.0)).max(i32::from(view.xy.1.abs_diff(p.xy.1)));
        (d,*ty,p.cell.0)
    });
    out.truncate(SHORE_MAX_FRONTS);
    out
}
fn shore_visible_hazards(own_ty:i64,complete:bool,
    ground:&[skylyn::ra2::runtime::front::Contact],
    air:&[skylyn::ra2::runtime::mobility::Contact],sea:&[Contact])->Option<Vec<(Post,i32)>>
{
    use skylyn::ra2::runtime::mobility::{Contact as MovingContact,TargetDomain as MovingDomain};
    if !complete{return None;}
    let mut threats=Vec::new();
    for c in ground{
        if c.target==NO_HANDLE||c.ty==NO_HANDLE||c.hp<=0{return None;}
        threats.push(MovingContact{id:c.target,ty:c.ty,at:Post{cell:c.cell,xy:c.xy},
            hp:c.hp,domain:MovingDomain::Land,building:c.building});
    }
    threats.extend(air.iter().copied());
    for c in sea{
        if c.id==NO_HANDLE||c.ty==NO_HANDLE||c.hp==0{return None;}
        threats.push(MovingContact{id:c.id,ty:c.ty,at:Post{cell:c.cell,xy:c.xy},
            hp:i64::try_from(c.hp).unwrap_or(i64::MAX),domain:MovingDomain::Sea,building:false});
    }
    if threats.len()>96{return None;}
    let mut out=Vec::new();
    for c in &threats{
        if client::budget_left()<MIN_BUDGET{return None;}
        let reach=super::mobility::danger(*c,own_ty,false)?;
        if reach>0{out.push((c.at,reach));}
    }
    Some(out)
}
fn shore_entry_zone(entry:&[CellKey],water_zone:i64)->Option<bool>{
    if water_zone<=0||entry.is_empty(){return None;}
    let mut unknown=false;
    for c in entry{
        if client::budget_left()<MIN_BUDGET{return None;}
        match client::get(Cell(c.0),Prop::Zone_Water){
            Ok(z) if z==water_zone=>return Some(true),
            Ok(_)=>{},
            Err(_)=>unknown=true,
        }
    }
    if unknown{None}else{Some(false)}
}
fn shore_candidate_answer(ty:i64,target_ty:i64,front:Post,entry:&[CellKey],
    projection:&skylyn::ra2::runtime::mobility::shore::ShorePostProjection)
    ->Option<sea::ShoreAnswer>
{
    if !projection.legal_positive(){return None;}
    let water_zone=projection.water_zone?;
    if zone(ty)!=Some(Prop::Zone_Water){return None;}
    if shore_entry_zone(entry,water_zone)!=Some(true){return None;}
    let (output,reach)=sea_fire_with_reach(ty,target_ty)?;
    let connected=shore_reach_covers(front,reach,&projection.safe_posts);
    Some(sea::ShoreAnswer{connected,output90_milli:output,reach_cells:reach})
}
fn shore_long_covered(me:House,raw:i64,ty:i64,view:Post,front:Post,target_ty:i64,
    projection:&skylyn::ra2::runtime::mobility::shore::ShorePostProjection,
    hazards:&[(Post,i32)])->bool{
    if client::budget_left()<MIN_BUDGET.saturating_add(40_000){return false;}
    let u=Techno(raw);
    if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1)
        ||client::get(u,Prop::Type)!=Ok(ty)||client::get(u,Prop::Target).ok()!=Some(NO_HANDLE)
        ||!client::get(u,Prop::HealthPercent).is_ok_and(|h|h>=50){return false;}
    let Some((output,reach))=sea_fire_with_reach(ty,target_ty)else{return false;};
    if reach<12||output==0{return false;}
    projection.legal_positive()&&projection.safe_posts.iter().any(|p|{
        let d=i32::from(p.xy.0.abs_diff(front.xy.0).max(p.xy.1.abs_diff(front.xy.1)));
        d<=reach-1&&super::mobility::risk_clear(view,*p,hazards)
    })
}
/// W13-1/2 legal shore projection for procurement: only complete positive
/// safe-shore evidence on currently visible coastal building fronts from one
/// own afloat viewpoint and projected visible threats. Any unknown/incomplete/
/// budget-limited input aborts all shore fields so choose_naval stays sea-only;
/// no safe post, connected answer or disconnected answer is fabricated.
fn project_shore_support(me:House,rows:&[(i64,i64)],candidates:&[sea::Candidate],
    entry:&[CellKey],now:u64)->Option<(Vec<sea::ShoreTarget>,Vec<sea::ShoreCandidate>)>
{
    if candidates.is_empty()||entry.is_empty()||client::budget_left()<FIND_RESERVE{return None;}
    let (ground,complete,air,enemy_sea)=front::contacts(me)?;
    if !complete{return None;}
    let mut view=None;
    for &(raw,ty) in rows.iter().take(16){
        if client::budget_left()<FIND_RESERVE{return None;}
        let u=Techno(raw);
        // Viewpoint must be an own native afloat class (Sea/Ferry water movement
        // mode with Naval); an amphibious/ground unit merely standing on a
        // water cell is not a legal afloat ShoreReachBy/Host shore viewpoint.
        if !super::mobility::afloat_viewpoint(ty){continue;}
        if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1)
            ||client::get(u,Prop::Type)!=Ok(ty)||!client::get(u,Prop::HealthPercent).is_ok_and(|h|h>0){continue;}
        let raw_cell=client::get(u,Prop::Cell).ok()?;
        if raw_cell==NO_HANDLE{continue;}
        let cell=Cell(raw_cell);
        if client::get(cell,Prop::Zone_Water).is_ok_and(|z|z>0){
            view=Some((raw,ty,Post{cell:CellKey(cell.0),xy:(cell.x(),cell.y())}));
            break;
        }
    }
    let (raw,view_ty,view_post)=view?;
    let hazards=shore_visible_hazards(view_ty,complete,&ground,&air,&enemy_sea)?;
    let fronts=shore_contact_fronts(&ground,view_post);
    if fronts.is_empty(){return None;}
    let mut targets=Vec::new();
    let mut evidence=Vec::new();
    for (front,target_ty,hp) in fronts{
        if targets.len()>=SHORE_MAX_TARGETS{break;}
        if client::budget_left()<MIN_BUDGET.saturating_add(40_000){return None;}
        let projection=super::mobility::legal_shore_projection_handle(
            me,raw,view_ty,front,Some(&hazards),MIN_BUDGET.saturating_add(40_000));
        if !projection.complete{return None;}
        if !projection.legal_positive(){continue;}
        let long_covered=shore_long_covered(me,raw,view_ty,view_post,front,target_ty,
            &projection,&hazards);
        targets.push(sea::ShoreTarget{gap90_milli:shore_gap_milli(hp),long_covered});
        evidence.push((front,target_ty,projection));
    }
    if targets.is_empty(){return None;}
    let mut shore_candidates=Vec::with_capacity(candidates.len());
    for c in candidates{
        if client::budget_left()<MIN_BUDGET{return None;}
        let mut shore=Vec::with_capacity(evidence.len());
        for (front,target_ty,projection) in &evidence{
            shore.push(shore_candidate_answer(c.ty,*target_ty,*front,entry,projection)?);
        }
        shore_candidates.push(sea::ShoreCandidate{base:c.clone(),shore});
    }
    (shore_candidates.len()==candidates.len()).then_some((targets,shore_candidates))
}
fn sea_frame(me:House,assets:&[Asset],auth:&Authority,rows:&[(i64,i64)],contacts:&[Contact],native_types:&[i64],now:u64,cash:i64)->Option<SeaFrame>{
    if contacts.is_empty()||native_types.is_empty()||client::budget_left()<FIND_RESERVE{return None;}
    let mut yards=assets.iter().filter(|a|a.ready&&a.role==Role::Building(Item::Shipyard)&&auth.permits(a.id,Domain::Production));
    let yard=yards.next()?;
    // The SDK queue command does not pick a regional producer. When there
    // are multiple yards, we cannot prove the native chosen region here.
    if yards.next().is_some()||assets.iter().filter(|a|a.ready&&a.role==Role::Building(Item::Shipyard)).count()!=1{return None;}
    let groups=groups(contacts,now)?;
    if groups.is_empty(){return None;}
    let entry=entries(me,Cell(yard.cell.0));
    if entry.is_empty(){return None;}
    let mut f=SeaFrame{targets:groups.iter().map(|(t,_)|*t).collect(),..Default::default()};
    for &(raw,ty) in rows{
        if client::budget_left()<MIN_BUDGET{return None;}
        if client::get(TypeRef(ty),Prop::Category)!=Ok(Category::Vehicle as i64)||!sea_type(ty)?{continue;}
        let n=name(ty)?;
        if flag(&n,"Spawned",false)?||flag(&n,"Harvester",false)?{continue;}
        let u=Techno(raw);let c=Cell(client::get(u,Prop::Cell).ok()?);
        if c.0==NO_HANDLE||!direct_water(c){continue;}
        let hp=client::get(u,Prop::HealthPercent).ok()?.clamp(0,100) as u16*10;
        let target=client::get(u,Prop::Target).ok()?;
        let committed=contacts.iter().find(|x|x.id==target).map(|x|(x.ty,(x.xy.0/24,x.xy.1/24)));
        if target!=NO_HANDLE&&committed.is_none()&&client::get(u,Prop::CanFireAtTarget)==Ok(1){continue;}
        let mut answers=Vec::new();let mut distance=Vec::new();
        for (t,at) in &groups{
            // Unknown existing compatible output must not become zero and
            // create a false deficit; defer the procurement review.
            answers.push(answer(ty,&[CellKey(c.0)],*at,*t)?);
            let d=Cell(at.cell.0);distance.push(i32::from(c.x().abs_diff(d.x()).max(c.y().abs_diff(d.y()))));
        }
        f.hulls.push(sea::Hull{health_permille:hp,committed,answers,distance});
    }
    for &ty in native_types{
        if client::budget_left()<MIN_BUDGET{return None;}
        let n=name(ty)?;
        if !flag(&n,"Naval",false)?||flag(&n,"Spawned",false)?||flag(&n,"Harvester",false)?
            ||flag(&n,"Suicide",false)?||client::get(TypeRef(ty),Prop::Passengers).ok()?>0{continue;}
        let cost=purchase_cost(TypeRef(ty)).ok()?;
        if cost<=0||cost>cash{continue;}
        let Some(answers)=groups.iter().map(|(t,at)|answer(ty,&entry,*at,*t)).collect::<Option<Vec<_>>>()else{continue;};
        f.candidates.push(sea::Candidate{ty,cost,producer:yard.id.native,
            owned:rows.iter().filter(|(_,t)|*t==ty).count(),answers});
    }
    // W13-1 urgent flag follows sea::choose's exact existing condition over
    // the observed hull answers (no invented reach/detection).
    {
        let n=f.targets.len();
        if f.hulls.iter().any(|h|h.answers.len()!=n||h.distance.len()!=n){return None;}
        let mut output=vec![0u64;n];
        let mut detected:Vec<_>=f.targets.iter().map(|t|t.sensed!=Some(false)).collect();
        for h in &f.hulls{
            if let Some((_,_,_,i))=f.targets.iter().enumerate().filter_map(|(i,t)|{
                let a=h.answers[i];
                let sensor=t.underwater&&a.detector&&!detected[i];
                if !a.connected||(a.output90_milli==0&&!sensor){return None;}
                Some((output[i]>=sea::required(t.hp)&&!sensor,
                    h.committed!=Some((t.ty,t.district)),h.distance[i],i))
            }).min(){
                let a=h.answers[i];
                output[i]=output[i].saturating_add(a.output90_milli
                    .saturating_mul(u64::from(h.health_permille.min(1000)))/1000);
                detected[i]|=a.detector&&f.targets[i].underwater;
            }
        }
        f.urgent_sea=f.targets.iter().enumerate().any(|(i,t)|t.recent
            &&(output[i]<sea::required(t.hp)||t.underwater&&!detected[i]));
    }
    // W13-1/2: only a complete legal positive shore projection (own afloat
    // viewpoint + known water zone + visible-threat hazard review + safe
    // post + real producer water entry) fills shore fields; unknown/old Host/
    // incomplete/budget leaves both empty so choose_naval stays sea-only.
    if let Some((targets,candidates))=project_shore_support(me,rows,&f.candidates,&entry,now){
        f.shore_targets=targets;
        f.shore_candidates=candidates;
    }
    Some(f)
}
pub(super) fn yard_site(me:House,ty:i64,base:Cell,contacts:&[Contact])->Option<CellKey>{
    if !crate::adapter_facts::known_placeable_available(){return None;}
    if client::budget_left()<FIND_RESERVE.saturating_add(100_000){return None;}
    let mut q=Find::cells().near(base,14*256).seen_by(me).of_type(TypeRef(ty))
        .known_placeable();
    let mut page=[NO_HANDLE;32];let (n,_)=read_page(&mut q,&mut page,0).ok()?;
    let mut plots:Vec<_>=page.get(..n)?.iter().copied().filter(|&p|p!=NO_HANDLE).collect();
    plots.sort_by_key(|p|{let c=Cell(*p);(c.x().abs_diff(base.x()).max(c.y().abs_diff(base.y())),*p)});
    let targets=contacts;
    // Native legal coastal footprint plus a positive known water-component
    // witness. Do not infer that an unrelated lake can reach this contact.
    plots.into_iter().take(4).find(|&p|{
        if client::budget_left()<MIN_BUDGET{return false;}
        let entries=entries(me,Cell(p));
        targets.iter().any(|&at|connected(&entries,at,Prop::Zone_Water))
    }).map(CellKey)
}
fn yard_quote(me:House,assets:&[Asset],auth:&Authority,offers:&[Offer],contacts:&[Contact])->Option<YardQuote>{
    if !contacts.iter().any(|c|c.water_zone.is_some())||assets.iter().any(|a|a.role==Role::Building(Item::Shipyard)){return None;}
    let base=assets.iter().find(|a|a.ready&&a.role==Role::Yard&&auth.permits(a.id,Domain::Production))?;
    let named=tokens(&rule("AI","BuildNavalYard")?);
    let mut options:Vec<_>=offers.iter().copied().filter(|o|o.item==Item::Shipyard&&o.cost>0).collect();
    options.sort_by_key(|o|{let name=name(o.product);(name.as_ref().and_then(|n|named.iter().position(|v|v.eq_ignore_ascii_case(n))).unwrap_or(usize::MAX),o.product)});
    for offer in options.into_iter().take(2){
        if client::budget_left()<FIND_RESERVE.saturating_add(100_000){return None;}
        if let Some(site)=yard_site(me,offer.product,Cell(base.cell.0),contacts){
            let candidate=FactoryCandidate{type_id:offer.product,domain:FactoryDomain::NavalUnit,
                is_building:true,house_owns:true,already_owned:false,can_build:true,producer_available:true,
                naval_site_exists:true,available:true};
            if facility_policy::naval_factory(&[candidate])==Some(offer.product){return Some(YardQuote{offer,site});}
        }
    }
    None
}
/// Conservative mapping for one own HouseFactory queued line. A readable
/// negative/error count or insufficient budget is Unknown. Count 0 is
/// known-empty and must not read cost. For a positive count, ask the
/// own-seat current Cost_Of total: Ok(cost>=0) becomes one exact Entries
/// item (0 still blocks purchase because count>0 is real queued work);
/// Err/old Host/Copilot Unsupported/negative cost becomes conservative Unknown.
fn queued_commit_from(raw:Result<i64,Status>,budget_ok:bool,
    cost:impl FnOnce()->Result<i64,Status>)->QueueCommit{
    if !budget_ok{return QueueCommit::Unknown;}
    let count=match raw{
        Ok(v) if v>=0=>v,
        _=>return QueueCommit::Unknown,
    };
    if count==0{return QueueCommit::Empty;}
    match cost(){
        Ok(v) if v>=0=>QueueCommit::Entries(vec![Some(i32::try_from(v).unwrap_or(i32::MAX))]),
        _=>QueueCommit::Unknown,
    }
}
pub(super) fn project(me:House,assets:&[Asset],auth:&Authority,rows:&[(i64,i64)],offers:&[Offer],
    contacts:&[Contact],native_types:&[i64],lines:AuxiliaryLines,line:Line,cash:i64,now:u64,build_frame:bool)->Frame{
    let mut f=Frame::default();
    // H20: same own-seat HouseFactory queued counts used by the native
    // lines; count>0 without per-entry costs becomes conservative unknown,
    // unreadable props Unknown, zero keeps Empty/Ready/held balance intact.
    let props=[Prop::Factory_Building_Queued,Prop::Factory_Defense_Queued,
        Prop::Factory_Vehicle_Queued,Prop::Factory_Infantry_Queued,
        Prop::Factory_Naval_Queued,Prop::Factory_Aircraft_Queued];
    // adapter_facts line ids: 0=Building,1=Defense,2=Infantry,3=Vehicle,
    // 4=Naval,5=Aircraft; map from this SCOPES-ordered props array.
    const COST_LINES:[i64;6]=[0,1,3,2,4,5];
    f.line_queues=Some(std::array::from_fn(|i|{
        queued_commit_from(client::get(me,props[i]),client::budget_left()>=MIN_BUDGET,||{
            crate::adapter_facts::factory_queued_cost(me,COST_LINES[i])
        })
    }));
    if !build_frame{return f;}
    // Sea is first only when real contact evidence exists; air is sampled
    // on the ordinary construction callbacks. Low budget means no quote.
    if lines.naval==Line::Empty {f.sea=sea_frame(me,assets,auth,rows,contacts,native_types,now,cash);}
    if line==Line::Empty&&cash>=6000
        && assets.iter().filter(|a|a.role==Role::Building(Item::Refinery)&&a.ready).count()>=2
        && assets.iter().filter(|a|a.role==Role::Truck).count()>=2{
        f.shipyard=yard_quote(me,assets,auth,offers,contacts);
    }
    if client::budget_left()>=FIND_RESERVE.saturating_add(100_000){
        f.air=air_frame(me,assets,auth,lines.aircraft,cash);
    }
    f
}


#[cfg(test)]
mod queue_projection_tests {
    use super::*;
    use skylyn::ra2::runtime::production::QueueCommit;
    use vera20k_sdk::Status;
    #[test]
    fn repair_projection_maps_only_infantry_vehicle_as_heal_targets(){
        assert_eq!(heal_target_class_category(Category::Infantry as i64), HealTargetClass::Infantry);
        assert_eq!(heal_target_class_category(Category::Vehicle as i64), HealTargetClass::Vehicle);
        assert_eq!(heal_target_class_category(Category::Building as i64), HealTargetClass::Other);
        assert_eq!(heal_target_class_category(Category::Aircraft as i64), HealTargetClass::Other);
    }
    #[test]
    fn queued_projection_is_conservative_for_errors_negative_and_budget(){
        // count 0 must not call cost and remains Empty even with no budget?
        // Budget is checked first; count0 with budget stays Empty without cost.
        assert_eq!(queued_commit_from(Ok(0),true,||->Result<i64,Status>{panic!("count0 cost read")}),QueueCommit::Empty);
        assert_eq!(queued_commit_from(Ok(2),true,||Ok(1200)),QueueCommit::Entries(vec![Some(1200)]));
        assert_eq!(queued_commit_from(Ok(2),true,||Ok(0)),QueueCommit::Entries(vec![Some(0)]));
        assert!(queued_commit_from(Ok(2),true,||Ok(0)).blocks_purchase(),"queued cost zero still blocks purchase");
        assert_eq!(queued_commit_from(Ok(2),true,||Ok(i64::MAX)),QueueCommit::Entries(vec![Some(i32::MAX)]));
        assert_eq!(queued_commit_from(Ok(2),true,||Ok(-1)),QueueCommit::Unknown);
        assert_eq!(queued_commit_from(Ok(2),true,||Err(Status::Unsupported)),QueueCommit::Unknown);
        assert_eq!(queued_commit_from(Ok(2),true,||Err(Status::Gone)),QueueCommit::Unknown);
        assert_eq!(queued_commit_from(Ok(2),true,||Err(Status::NotFound)),QueueCommit::Unknown);
        assert_eq!(queued_commit_from(Ok(2),true,||Err(Status::Refused)),QueueCommit::Unknown);
        assert_eq!(queued_commit_from(Ok(-1),true,||->Result<i64,Status>{panic!("negative count cost read")}),QueueCommit::Unknown);
        assert_eq!(queued_commit_from(Err(Status::Unsupported),true,||->Result<i64,Status>{panic!("err count cost read")}),QueueCommit::Unknown);
        assert_eq!(queued_commit_from(Ok(0),false,||->Result<i64,Status>{panic!("budget cost read")}),QueueCommit::Unknown);
        assert_eq!(queued_commit_from(Ok(2),false,||->Result<i64,Status>{panic!("budget cost read")}),QueueCommit::Unknown);
        assert_eq!(queued_commit_from(Err(Status::Unsupported),false,||->Result<i64,Status>{panic!("budget cost read")}),QueueCommit::Unknown);
    }
}

#[cfg(test)]
mod shore_projection_tests{
    use super::*;
    use skylyn::ra2::runtime::mobility::shore::{ShoreApproach,ShorePostProjection,shore_approach};
    fn p(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn a()->skylyn::core::ActorId{skylyn::core::ActorId{session:1,native:7,incarnation:1}}
    #[test]
    fn shore_projection_gate_only_accepts_complete_safe_known_water_else_sea_only(){
        let front=p(20,20);
        let base=ShorePostProjection{actor:a(),front,water_zone:Some(4),
            front_connected:Some(true),posts:vec![p(21,20)],safe_posts:vec![p(21,20)],
            hazards_checked:true,complete:true};
        assert!(base.legal_positive());
        assert_eq!(shore_approach(&base),ShoreApproach::Safe(p(21,20)));
        // Unknown/old Host (front_connected None) or incomplete/budget is never Safe.
        assert!(!ShorePostProjection{front_connected:None,..base.clone()}.legal_positive());
        assert!(!ShorePostProjection{complete:false,..base.clone()}.legal_positive());
        assert!(!ShorePostProjection{hazards_checked:false,safe_posts:vec![],..base.clone()}.legal_positive());
        assert_eq!(shore_approach(&ShorePostProjection{complete:false,..base.clone()}),ShoreApproach::Unknown);
        assert_eq!(shore_approach(&ShorePostProjection{front_connected:None,..base.clone()}),ShoreApproach::Unknown);
        assert_eq!(shore_approach(&ShorePostProjection{safe_posts:vec![],..base}),ShoreApproach::Unsafe);
    }
    #[test]
    fn shore_gap_and_reach_keep_native_thresholds_without_fabricated_coverage(){
        // Native required(hp)=ceil(hp*1000/10) ten-volley window; supplied is
        // conservatively zero until a proven ready shore supply witness exists.
        assert_eq!(shore_gap_milli(1),100);
        assert_eq!(shore_gap_milli(1000),100_000);
        let front=p(20,20);
        // shore_connection requires reach>1 and post distance <= reach-1.
        assert!(shore_reach_covers(front,8,&[p(20,27)]));
        assert!(!shore_reach_covers(front,8,&[p(20,28)]));
        assert!(!shore_reach_covers(front,1,&[front]));
        assert!(!shore_reach_covers(front,8,&[]));
    }
}
