//! M07 native projection; no commands are issued here. All observations are
//! bounded, current, and specific to the caller's actual seat.
use super::*;
use aux_production::{name,flag,integer};
use skylyn::ra2::{l0::plan_policy::BuildPlanItem as Item,
    runtime::{specialist as s,mobility as m,front::rotation::Post}};
use vera20k_sdk::{Layer,Relation};
use skylyn::ra2::l0::policy::asset_policy::{self,EngineerSiteFacts,EngineerSiteMode};
const FLOOR:i32=195_000;
/// Positive own-only evidence; Err/Unsupported and ordinary units are not
/// rejected. A repairing/repair_bay unit is outside specialist availability,
/// and an own-controlled (mind-controlled) unit is not committed to a
/// long-lived engineer/spy/transport duty.
fn in_repair_state(repairing:Result<bool,Status>,bay:Result<Option<Techno>,Status>)->bool{
    matches!(repairing,Ok(true))||matches!(bay,Ok(Some(_)))
}
fn in_repair(u:Techno)->bool{
    in_repair_state(crate::adapter_facts::repairing(u),
        crate::adapter_facts::repair_bay(u))
}
fn own_controlled_state(flag:Result<bool,Status>,named:Result<Option<Techno>,Status>,
    immune:Result<bool,Status>)->bool{
    !matches!(immune,Ok(true))&&(matches!(flag,Ok(true))||matches!(named,Ok(Some(_))))
}
fn own_controlled(u:Techno)->bool{
    own_controlled_state(crate::adapter_facts::controlled_by_own(u),
        crate::adapter_facts::controller(u),
        crate::adapter_facts::control_immune(u))
}
/// Positive own-only parasite/bunker risk; Err (legacy/unsupported) stays
/// Unknown and keeps the existing conservative gates unchanged.
fn risk_state(parasite:Result<bool,Status>,bunker:Result<Option<Techno>,Status>)->bool{
    matches!(parasite,Ok(true))||matches!(bunker,Ok(Some(_)))
}
fn risk_blocked(u:Techno)->bool{
    risk_state(crate::adapter_facts::has_parasite(u),
        crate::adapter_facts::own_tank_bunker(u))
}
/// Positive own-only repair-bay availability combined with a currently
/// damaged own Vehicle. Err/Unsupported/Gone and healthy/unknown-health actors
/// preserve the prior gates; never fabricates a bay identity/CanLoad.
fn damaged_repair_health(health_percent:Option<i64>)->bool{
    health_percent.is_some_and(|hp|(1..100).contains(&hp))
}
fn repair_bay_available_state(available:Result<bool,Status>,health_percent:Option<i64>)->bool{
    matches!(available,Ok(true))&&damaged_repair_health(health_percent)
}
/// Prop 363 accessible-bay witness (CanLoad Roger); still no bay identity or
/// docking/completion promise.
fn repair_bay_visit_available_state(visit:Result<bool,Status>,health_percent:Option<i64>)->bool{
    matches!(visit,Ok(true))&&damaged_repair_health(health_percent)
}
/// Only own grounded damaged Vehicles qualify; new visit fact is combined
/// with the prior existence-only gate and non-positive/unknown falls back.
fn repair_bay_visit_actor(category:i64,layer:i64,on_map:i64,
    available:Result<bool,Status>,visit:Result<bool,Status>,health_percent:Option<i64>)->bool{
    category==Category::Vehicle as i64
        &&(layer==Layer::Ground as i64||layer==Layer::Surface as i64)
        &&on_map==1
        &&(repair_bay_visit_available_state(visit,health_percent)
            ||repair_bay_available_state(available,health_percent))
}
fn vehicle_awaiting_repair_bay(u:Techno)->bool{
    let Ok(ty)=client::get(u,Prop::Type) else{return false;};
    let Ok(layer)=client::get(u,Prop::Layer) else{return false;};
    let Ok(on_map)=client::get(u,Prop::OnMap) else{return false;};
    let Ok(category)=client::get(TypeRef(ty),Prop::Category) else{return false;};
    repair_bay_visit_actor(category,layer,on_map,
        crate::adapter_facts::repair_bay_available(u),
        crate::adapter_facts::repair_bay_visit_available(u),
        client::get(u,Prop::HealthPercent).ok())
}
/// Prop 374 own-only current foreign-control fact. Only Ok(true) is
/// affirmative; Ok(false)/Err/HIDDEN/Gone/legacy Unsupported keep the prior
/// gates. Raw ownership stays unchanged in the own census; this only removes
/// AI action authorization for the controlled actor/site.
fn foreign_controlled_state(fact:Result<bool,Status>)->bool{matches!(fact,Ok(true))}
fn foreign_controlled(u:Techno)->bool{
    foreign_controlled_state(crate::adapter_facts::controlled_by_foreign(u))
}
fn unavailable(u:Techno)->bool{in_repair(u)||own_controlled(u)||foreign_controlled(u)
    ||risk_blocked(u)||vehicle_awaiting_repair_bay(u)}
/// Prop 365: positive own-Infantry existential projection of an available own
/// garrison building. Only Ok(true) is affirmative; Ok(false)/Err/HIDDEN/Gone
/// and unknown keep the prior rules, and no building identity/acceptance or
/// completion is inferred from this boolean.
pub(super) fn own_garrison_available_state(fact:Result<bool,Status>)->bool{matches!(fact,Ok(true))}
#[path="specialist/group.rs"]
mod group;
fn kind(ty:i64)->Option<s::Kind>{
    let n=name(ty)?;
    let cat=client::get(TypeRef(ty),Prop::Category).ok()?;
    if cat==Category::Infantry as i64||cat==Category::Vehicle as i64{
        match errand_rule_kind(&n){
            Some(ErrandKind::C4)=>return Some(s::Kind::C4),
            Some(ErrandKind::Suicide)=>return Some(s::Kind::Suicide),
            Some(ErrandKind::Bomb)=>return Some(s::Kind::BombPlanter),
            None=>{},
        }
    }
    if cat==Category::Infantry as i64{
        if front::ground(TypeRef(ty))?.1!=Prop::Passable_Foot
            ||integer(&n,"Size",1)?!=1||flag(&n,"C4",false)?||flag(&n,"Suicide",false)?
            ||flag(&n,"Agent",false)?&& !flag(&n,"Infiltrate",false)?
            ||!rule(&n,"DeploysInto")?.is_empty(){return None;}
        if flag(&n,"Engineer",false)?{return Some(s::Kind::Engineer);}
        if flag(&n,"Infiltrate",false)?{return (flag(&n,"Agent",false)?&&flag(&n,"CanDisguise",false)?).then_some(s::Kind::Spy);}
        if reinforce::profile(TypeRef(ty)).is_some_and(|p|p.0==Product::Infantry)
            {return Some(s::Kind::Infantry);}
    }else if cat==Category::Vehicle as i64&&front::ground(TypeRef(ty)).is_some()
        &&reinforce::profile(TypeRef(ty)).is_some_and(|p|p.0==Product::Armor){
        return Some(s::Kind::Wounded);
    }
    None
}
/// Host.rs direct Order::Attack admission helper for autonomous F3 errands.
pub(super) fn errand_attack_actor(ty:i64)->bool{
    matches!(kind(ty),Some(s::Kind::Suicide|s::Kind::BombPlanter))
}
fn read_actor(me:House,who:s::Identity)->Option<s::Actor>{
    let u=Techno(who.id.native);
    if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::Type)!=Ok(who.ty)
        ||client::get(u,Prop::OnMap)!=Ok(1)||client::get(u,Prop::Transport)!=Ok(NO_HANDLE)
        ||client::get(u,Prop::PassengerCount)!=Ok(0)||client::get(u,Prop::Parasite)!=Ok(NO_HANDLE)
        ||client::get(u,Prop::OnBridge)!=Ok(0)||client::get(u,Prop::Deployed)!=Ok(0)
        ||unavailable(u)
        ||!unselected(u)||!client::get(u,Prop::Layer).is_ok_and(|l|
            l==Layer::Ground as i64||l==Layer::Surface as i64){return None;}
    let k=kind(who.ty)?;
    let hp=u16::try_from(client::get(u,Prop::HealthPercent).ok()?).ok()?;
    let raw=client::get(u,Prop::Cell).ok()?;
    if hp==0||hp>100||raw==NO_HANDLE{return None;}
    let mission=client::get(u,Prop::Mission).ok()?;
    let intent=if idle(u){s::Intent::Idle}else{
        match mission{
            x if x==Mission::Capture as i64=>s::Intent::Capture,
            x if x==Mission::Enter as i64=>s::Intent::Enter,
            x if x==Mission::Move as i64=>s::Intent::Move,
            x if x==Mission::Unload as i64=>s::Intent::Unload,
            _=>s::Intent::Other,
        }
    };
    Some(s::Actor{who,at:mobility::post(Cell(raw)),kind:k,intent,
        target:client::get(u,Prop::Target).ok()?,destination:client::get(u,Prop::Destination).ok()?,hp})
}
fn errand_weapon_slots(n:&str)->Option<Vec<(String,String)>>{
    let mut keys=vec!["Primary".to_owned(),"Secondary".to_owned()];
    let turret=integer(n,"TurretCount",0)?;
    let count=integer(n,"WeaponCount",0)?;
    if turret>0&&count>0{
        for i in 0..count.min(18){keys.push(format!("Weapon{}",i+1));}
    }
    let mut out:Vec<(String,String)>=Vec::new();
    for key in keys{
        let w=rule(n,&key).unwrap_or_default().trim().to_owned();
        if w.is_empty()||w.eq_ignore_ascii_case("none")||w.eq_ignore_ascii_case("<none>"){continue;}
        if out.iter().any(|(old,_)|old==&w){continue;}
        let wh=rule(&w,"Warhead").unwrap_or_default().trim().to_owned();
        if wh.is_empty(){continue;}
        out.push((w,wh));
    }
    Some(out)
}
/// Rules-only actor classification for F3 errands. C4=yes -> C4; a
/// non-NeverUse? rules Suicide flag on type/weapon -> Suicide; Ivan=yes or
/// IvanBomb warhead -> BombPlanter. Host CanEngageBy/C4PlantableBy remain the
/// live pair authority; this only gives runtime a bounded actor role.
fn errand_rule_kind(n:&str)->Option<ErrandKind>{
    if flag(n,"C4",false)==Some(true){return Some(ErrandKind::C4);}
    let slots=errand_weapon_slots(n)?;
    let mut suicide=flag(n,"Suicide",false)==Some(true);
    let mut bomb=flag(n,"Ivan",false)==Some(true);
    for (weapon,warhead) in &slots{
        if flag(weapon,"Suicide",false)==Some(true){suicide=true;}
        if flag(warhead,"IvanBomb",false)==Some(true){bomb=true;}
    }
    if suicide{Some(ErrandKind::Suicide)}else if bomb{Some(ErrandKind::Bomb)}else{None}
}
/// Native blast_radius approximation from weapon/warhead rules. Missing
/// relevant warhead/spread facts stay None (skip errand rather than guess
/// friendly-fire safety). C4 does not use the suicide-friends check.
fn errand_blast_radius(ty:i64)->Option<i32>{
    let n=name(ty)?;
    let mode=errand_rule_kind(&n)?;
    if mode==ErrandKind::C4{return Some(0);}
    let slots=errand_weapon_slots(&n)?;
    let mut radius=0i32;
    for (weapon,warhead) in slots{
        let relevant=match mode{
            ErrandKind::Bomb=>flag(&warhead,"IvanBomb",false)==Some(true),
            ErrandKind::Suicide=>flag(&weapon,"Suicide",false)==Some(true),
            ErrandKind::C4=>false,
        };
        if !relevant{continue;}
        let spread=rule(&warhead,"CellSpread").and_then(|v|v.trim().parse::<f64>().ok())
            .map(|v|v.ceil() as i32).unwrap_or(0);
        radius=radius.max(spread);
    }
    (radius>0).then_some(radius.clamp(1,32)+1)
}
fn errand_cost(ty:i64)->Option<i64>{
    let n=name(ty)?;
    rule(&n,"Cost")?.trim().parse::<i64>().ok().filter(|c|*c>0)
}
/// Native doctrine::valuable(rules,attacker,target): Building/Vehicle target
/// with target Cost >= max(attacker Cost*2, 500). Missing facts are Unknown.
fn errand_valuable_costs(attacker_cost:i64,target_cost:i64,structure_or_vehicle:bool)->bool{
    structure_or_vehicle&&attacker_cost>0&&target_cost>0
        &&target_cost>=attacker_cost.saturating_mul(2).max(500)
}
fn errand_valuable(attacker_ty:i64,target_ty:i64,contact:&m::Contact)->Option<i64>{
    let cat=if contact.building{Category::Building as i64}
        else{client::get(TypeRef(target_ty),Prop::Category).ok()?};
    let structure_or_vehicle=cat==Category::Building as i64||cat==Category::Vehicle as i64;
    if !structure_or_vehicle{return None;}
    let atk=errand_cost(attacker_ty)?;
    let tgt=errand_cost(target_ty)?;
    errand_valuable_costs(atk,tgt,true).then_some(tgt)
}
/// Current own entity cells for native friends_clear. Any read error or a
/// roster larger than the bounded scan returns None (no errand guess).
fn errand_own_cells(own:&[(ActorId,i64)],assets:&[Asset])->Option<Vec<(i64,(u16,u16))>>{
    if own.len()>64{return None;}
    let mut out:Vec<(i64,(u16,u16))>=Vec::new();
    for a in assets{
        if a.cell.0!=0{out.push((a.id.native,mobility::post(Cell(a.cell.0)).xy));}
    }
    for &(id,_ty) in own{
        if client::budget_left()<FLOOR+30_000{return None;}
        let cell=client::get(Techno(id.native),Prop::Cell).ok()?;
        if cell==NO_HANDLE{continue;}
        out.push((id.native,mobility::post(Cell(cell)).xy));
    }
    Some(out)
}
fn errand_friends_clear(actor_raw:i64,site:(u16,u16),radius:i32,
    own:&[(i64,(u16,u16))])->bool{
    let bound=radius.clamp(0,40);
    !own.iter().any(|&(raw,(x,y))|raw!=actor_raw
        &&i32::from(x.abs_diff(site.0).max(y.abs_diff(site.1)))<=bound)
}
/// Conservative approximation of native tactics::unsafe_post for a bomb
/// planter at the target cell: any current visible enemy that can hurt the
/// actor and reaches the cell (danger already includes a static margin), or
/// an armed building whose reach cannot be bounded, refuses the errand.
fn bomb_post_safe_from_reaches(target:Post,enemies:&[(Post,i32)])->bool{
    enemies.iter().all(|&(at,reach)|reach<=0
        ||i32::from(m::distance(at,target))>reach.saturating_add(1))
}
fn bomb_post_safe(actor_ty:i64,target:Post,contacts:&m::Frame)->bool{
    if !contacts.complete{return false;}
    let mut reaches:Vec<(Post,i32)>=Vec::new();
    for c in contacts.contacts.iter().filter(|c|c.id>0&&c.ty>0&&c.hp>0){
        let reach=match mobility::danger(*c,actor_ty,false){
            Some(r)=>r,
            None=>{
                let Some(n)=name(c.ty)else{return false;};
                let Some(slots)=errand_weapon_slots(&n)else{return false;};
                if slots.is_empty(){0}else{return false;}
            }
        };
        reaches.push((c.at,reach));
    }
    bomb_post_safe_from_reaches(target,&reaches)
}
/// Strict foreign-target errand Attack admission facts: CanHurtBy(414) must
/// be available+Ok(true); an explicit supported CanEngageBy(412) Ok(false) is
/// rejected (no publicly compatible weapon slot / invulnerable / unengageable
/// target). Unsupported/Err/unavailable stay tolerated (broken/old Host), and
/// out-of-range compatible approach is not rejected because CanEngageBy uses
/// the public compatibility query with check_range=false (out-of-range
/// compatible weapons still answer Ok(true)); CanFireAtBy handles range later.
/// Old Host without CanHurtBy stays conservative (false).
fn errand_attack_facts(hurt_available:bool,hurt:Result<bool,Status>,
    engage_available:bool,engage:Result<bool,Status>)->bool{
    hurt_available&&matches!(hurt,Ok(true))
        &&(!engage_available||!matches!(engage,Ok(false)))
}
fn errand_attack_admission_facts(hurt_available:bool,hurt:Result<bool,Status>,
    engage_available:bool,engage:Result<bool,Status>)->bool{
    errand_attack_facts(hurt_available,hurt,engage_available,engage)
}
/// Positive-only Ready/own-target (Disarm) approximation: own/friendly target
/// pairs may legitimately answer CanEngageBy Ok(false), so only CanHurtBy is
/// required here; explicit CanFireAtBy Ok(false) is still handled by Ready.
fn errand_ready_facts(hurt_available:bool,hurt:Result<bool,Status>,
    _engage_available:bool,_engage:Result<bool,Status>)->bool{
    hurt_available&&matches!(hurt,Ok(true))
}
/// Public target facts required in addition to CanHurtBy: current visible
/// hostile non-own target with positive live health (visibility/non-invuln
/// are enforced by the CanHurtBy ACL/rule). Unknown/own targets never pass.
fn errand_target_public(own:Option<ActorId>,owner:i64,hp:i64,strength:i64)->bool{
    own.is_none()&&owner>0&&hp>0&&strength>=hp
}
fn errand_attack_rule(actor_raw:i64,t:s::Target)->bool{
    if t.raw<=0||t.ty<=0||!errand_target_public(t.own,t.owner,t.hp,t.strength){return false;}
    let hurt_available=crate::adapter_facts::can_hurt_by_available();
    if !hurt_available{return false;}
    let hurt=crate::adapter_facts::can_hurt_by(Techno(actor_raw),Techno(t.raw));
    let engage_available=crate::adapter_facts::can_engage_by_available();
    let engage=if engage_available{crate::adapter_facts::can_engage_by(Techno(actor_raw),Techno(t.raw))}
        else{Err(Status::Unsupported)};
    errand_attack_admission_facts(hurt_available,hurt,engage_available,engage)
}
fn c4_plant_rule(actor_raw:i64,t:s::Target)->bool{
    if t.raw<=0||t.ty<=0||!errand_target_public(t.own,t.owner,t.hp,t.strength){return false;}
    let available=crate::adapter_facts::c4_plantable_by_available();
    c4_plantable_positive(available,if available{
        crate::adapter_facts::c4_plantable_by(Techno(actor_raw),Techno(t.raw))
    }else{Err(Status::Unsupported)})
}
fn errand_target_order_key(actor_ty:i64,from:Post,t:s::Target,contact:&m::Contact,
    mode:ErrandKind)->Option<(i64,i64,i64)>{
    match mode{
        ErrandKind::Suicide=>{
            let cost=errand_valuable(actor_ty,t.ty,contact)?;
            Some((engineer_sq_dist(from.xy,t.at.xy),-cost,t.raw))
        }
        ErrandKind::Bomb=>{
            errand_valuable(actor_ty,t.ty,contact)?;
            Some((engineer_sq_dist(from.xy,t.at.xy),0,t.raw))
        }
        ErrandKind::C4=>Some((engineer_sq_dist(from.xy,t.at.xy),0,t.raw)),
    }
}
fn offset(p:Post,dx:i32,dy:i32)->Option<Post>{
    Some(mobility::post(Cell::at(u16::try_from(i32::from(p.xy.0)+dx).ok()?,
        u16::try_from(i32::from(p.xy.1)+dy).ok()?)))
}
fn foot(p:Post)->Option<i64>{
    let c=Cell(p.cell.0);let z=client::get(c,Prop::Zone_Infantry).ok()?;
    (z>0&&client::get(c,Prop::Passable_Foot)==Ok(1)&&client::get(c,Prop::BridgeDeck)==Ok(0)
        &&client::get(c,Prop::Revealed)==Ok(1)).then_some(z)
}
fn landing(p:Post)->bool{
    let Some(z)=foot(p)else{return false;};
    [(0,-1),(-1,0),(1,0),(0,1)].into_iter().all(|(dx,dy)|offset(p,dx,dy)
        .is_some_and(|q|foot(q)==Some(z)&&client::get(Cell(q.cell.0),Prop::Obstructed)==Ok(0)))
}
// Native free space and object count are different quantities. Size-one
// cargo is the supported single-passenger protocol; reject impossible facts.
fn capacity_consistent(capacity:i64,count:i64,space:i64)->bool{
    capacity>0&&(0..=capacity).contains(&count)&&(0..=capacity).contains(&space)
        &&count<=capacity-space
}
/// Positive rule Size/SizeLimit compatibility for one own passenger. None
/// means the Size rule could not be read (Unknown -> reject, never default
/// to a guessed size); an explicit non-positive size or oversize is a
/// positive refusal.
fn cargo_size_fits(limit:i64,size:Option<i64>)->Option<bool>{
    if limit<1{return Some(false);}
    match size{Some(s)=>Some(s>0&&s<=limit),None=>None}
}
fn board_links_clear(passenger:Techno,carrier:Techno)->bool{
    !AUTONOMOUS||(client::get(passenger,Prop::ServiceLinkClear)==Ok(1)
        &&client::get(carrier,Prop::ServiceLinkClear)==Ok(1))
}
fn read_carrier(me:House,grant:Delegation,who:s::Identity,tracked:Option<s::Trip>)->Option<s::Carrier>{
    let u=Techno(who.id.native);let ty=who.ty;
    if unavailable(u)||client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::Type)!=Ok(ty)
        ||mobility::mode(ty)!=Some(m::Kind::Ferry){return None;}
    let raw=client::get(u,Prop::Cell).ok()?;if raw==NO_HANDLE{return None;}
    let at=mobility::post(Cell(raw));
    let n=mobility::read_native(u,ty,m::Kind::Ferry,at)?;
    let nm=name(ty)?;
    let capacity=i64::from(integer(&nm,"Passengers",0)?);
    let space=client::get(u,Prop::TransportSpaceLeft).ok()?;
    let size_limit=integer(&nm,"SizeLimit",0)?;
    if !n.landed||n.zone<=0||size_limit<1
        ||!capacity_consistent(capacity,n.passengers,space){return None;}
    let passenger=tracked.filter(|t|t.carrier==who&&n.passengers==1
        &&mobility::cargo_matches(me,grant,u,1,&[(t.passenger.id.native,t.passenger.ty)]))
        .map(|t|t.passenger);
    if let Some(p)=passenger{
        let pn=name(p.ty)?;
        let size=integer(&pn,"Size",1)?;
        if cargo_size_fits(i64::from(size_limit),Some(i64::from(size)))!=Some(true){return None;}
    }
    Some(s::Carrier{who,at,idle:n.intent==m::Intent::Idle&&n.target==0&&n.destination==0,
        hp:n.hp,count:n.passengers,space,
        passenger,landing:landing(at)})
}
fn target(me:House,raw:i64,ty:i64,k:s::TargetKind,own:Option<ActorId>)->Option<s::Target>{
    let u=Techno(raw);
    let non_building=matches!(k,s::TargetKind::Disarm|s::TargetKind::DisarmDone|s::TargetKind::Errand);
    if client::get(u,Prop::Type)!=Ok(ty)||client::get(u,Prop::OnMap)!=Ok(1)
        ||(!non_building&&client::get(u,Prop::Category)!=Ok(Category::Building as i64)){return None;}
    let owner=client::get(u,Prop::Owner).ok()?;
    if owner==0||(own.is_some()!=(owner==me.0)){return None;}
    // Foreign rows originate exclusively in the current visible Find;
    // Visible is a query predicate, not a direct seen-object ACL property.
    if !non_building{
        if client::get(u,Prop::UnderConstruction)!=Ok(0){return None;}
        if own.is_some()&&(client::get(u,Prop::UnderConstruction)!=Ok(0)
            ||client::get(u,Prop::Mission)==Ok(Mission::Selling as i64)){return None;}
    }
    let at=client::get(u,Prop::Cell).ok()?;if at==NO_HANDLE{return None;}
    let hp=client::get(u,Prop::Health).ok()?;let strength=client::get(u,Prop::Strength).ok()?;
    if hp<=0||strength<=0||hp>strength{return None;}
    Some(s::Target{raw,ty,owner,at:mobility::post(Cell(at)),hp,strength,kind:k,own})
}
/// Project legal public fields and resolved native type rules, never the
/// retired Host 367/390 strategic filters. Unknown is not an engineering site.
fn engineer_site_facts(t:s::Target)->Option<EngineerSiteFacts>{
    let u=Techno(t.raw);
    if client::get(u,Prop::Type)!=Ok(t.ty)||client::get(u,Prop::Owner)!=Ok(t.owner)
        ||client::get(u,Prop::OnMap)!=Ok(1)||client::get(u,Prop::Cell)!=Ok(t.at.cell.0)
        ||client::get(u,Prop::Health)!=Ok(t.hp)||client::get(u,Prop::UnderConstruction)!=Ok(0)
        ||crate::adapter_facts::cell_visible(Cell(t.at.cell.0))!=Ok(true){return None;}
    let ty=crate::adapter_facts::engineer_type_facts(TypeRef(t.ty)).ok()?;
    let strength=client::get(TypeRef(t.ty),Prop::Strength).ok()?;
    if strength!=t.strength{return None;}
    let own=t.own.is_some();
    let relation=client::get(u,Prop::Relation).ok()?;
    if own!=(relation==Relation::SameHouse as i64){return None;}
    let allied=relation==Relation::Ally as i64;
    if !own&&!allied&&relation!=Relation::Neutral as i64&&relation!=Relation::Enemy as i64{return None;}
    let passive=if own{false}else{crate::adapter_facts::visible_passive_structure(u).ok()?};
    // Own status can be read exactly. Never infer foreign queued mission or
    // warping from a strategy-filtered read; native actor pair gate handles it.
    let ready=if own{
        let mission=client::get(u,Prop::Mission).ok()?;
        mission!=Mission::Construction as i64&&mission!=Mission::Selling as i64
            &&client::get(u,Prop::Warping)==Ok(0)
    }else{true};
    Some(EngineerSiteFacts{ty,own,allied,passive,ready,hp:t.hp,strength})
}
fn capture_rule(t:s::Target)->bool{
    matches!(t.kind,s::TargetKind::Capture|s::TargetKind::EnemyCapture)
        &&engineer_site_facts(t).is_some_and(|f|
            asset_policy::engineering_site_policy(f,None)==Some(EngineerSiteMode::Capture))
}
fn easy_capture_for(t:s::Target)->bool{
    t.kind==s::TargetKind::EnemyCapture&&engineer_site_facts(t).is_some_and(|f|
        !f.passive&&asset_policy::easy_capture_policy(f,crate::adapter_facts::engineer_capture_level().ok()))
}
/// Positive own auto-repair state from maintenance (property 358+): only an
/// explicit Ok(true) routes an own structure away from engineer repair;
/// Err/Unsupported stays Unknown and preserves the prior conservative rule.
fn building_repairing_busy(r:Result<bool,Status>)->bool{matches!(r,Ok(true))}
/// Candidate role independently of the red-health selection policy.
/// Own service exclusions preserved; foreign sites require positive
/// current visible passive ownership/type facts, never an own repair latch.
fn repair_positive_allowed(t:s::Target)->bool{
    if !name(t.ty).is_some_and(|n|
        flag(&n,"Hospital",false)==Some(false)
            &&flag(&n,"UnitRepair",false)==Some(false)
            &&flag(&n,"BridgeRepairHut",false)==Some(false)){return false;}
    if t.own.is_some(){
        !building_repairing_busy(crate::adapter_facts::building_repairing(Techno(t.raw)))
    }else{
        engineer_site_facts(t).is_some_and(|f|f.passive&&f.ty.occupiable&&f.ty.building
            &&f.ty.repairable&&!f.ty.considered_vehicle&&!f.ty.bridge_hut)
    }
}
fn repair_rule(t:s::Target)->bool{
    repair_positive_allowed(t)&&engineer_site_facts(t).is_some_and(|f|
        asset_policy::engineering_site_policy(f,crate::adapter_facts::condition_red().ok())
            ==Some(EngineerSiteMode::Repair))
}
/// Spy candidates require both the static Spyable type rule and positive
/// current Spyable evidence from Host (property 358). Err/HIDDEN/Unsupported
/// remains Unknown and is never treated as a safe/authorized spy objective.
fn spyable_positive(fact:Result<bool,Status>)->bool{matches!(fact,Ok(true))}
fn spy_rule(t:s::Target)->bool{
    name(t.ty).is_some_and(|n|flag(&n,"Spyable",false)==Some(true))
        &&spyable_positive(crate::adapter_facts::spyable(Techno(t.raw)))
}
/// Pair query truth for one exact (own actor viewpoint, visible target pair).
/// Unavailable/Err/unfinished scan is Unknown, never denied. Ok(false) is
/// only meaningful when the adapter's availability gate is true and the
/// wrapper completed its exact scan.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum PairFact{Confirmed,Denied,Unknown}
fn pair_fact(available:bool,result:impl FnOnce()->Result<bool,Status>)->PairFact{
    if !available{return PairFact::Unknown;}
    match result(){Ok(true)=>PairFact::Confirmed,Ok(false)=>PairFact::Denied,Err(_)=>PairFact::Unknown}
}
/// Capture admission fusion for `EngineerTakesInOne`(410). That pair query
/// mirrors native `engineer_building_action == Capture` only; it is not
/// `PairCanTakeBuilding`(379), which is also 1 for Damage/Repair/Infiltrate
/// and must never manufacture a Capture receipt. When the pair query is
/// available, Confirmed is still bounded by the guest target rule and
/// every Denied/Unknown/Err result fails closed; absence of 410 is not native admission. Keep Ares ambiguous
/// Damage/NoEnter outcomes from being dispatched as Capture.
fn engineer_capture_pair_rule(target_rule:bool,pair_available:bool,pair:PairFact)->bool{
    if !pair_available{return false;}
    match pair{PairFact::Confirmed=>target_rule,PairFact::Denied|PairFact::Unknown=>false}
}
fn capture_actor_rule(actor_raw:i64,t:s::Target)->bool{
    if t.own.is_some()||actor_raw<=0||t.raw<=0{return false;}
    let target_rule=capture_rule(t);
    let pair_available=crate::adapter_facts::engineer_takes_in_one_available();
    let pair=if pair_available{
        pair_fact(true,||crate::adapter_facts::engineer_takes_in_one(Techno(actor_raw),Techno(t.raw)))
    }else{PairFact::Unknown};
    engineer_capture_pair_rule(target_rule,pair_available,pair)
}
fn target_pair_fact(actor_raw:i64,target_raw:i64)->PairFact{
    if actor_raw<=0||target_raw<=0{return PairFact::Unknown;}
    pair_fact(crate::adapter_facts::pair_can_take_building_available(),
        ||crate::adapter_facts::pair_can_take_building(Techno(actor_raw),Techno(target_raw)))
}
/// Bridge admission: target must be non-own, positively listed by the current
/// visible bridge-hut query, positively reported as damaged by Host 366, and
/// not denied by PairCanTakeBuilding. Unknown pair facts keep the legacy
/// visible-damage derivation; unavailable/Err/Ok(false) never confirm.
fn bridge_rule_fact(own:Option<ActorId>,listed:Result<bool,Status>,
    needs_repair:Result<bool,Status>,pair:PairFact)->bool{
    if own.is_some(){return false;}
    !matches!(pair,PairFact::Denied)&&matches!(listed,Ok(true))&&matches!(needs_repair,Ok(true))
}
/// Disarm admission: own carrier must be positively listed by the current
/// visible-bomb query, and the exact actor/target pair must be positively
/// confirmed by can_disarm_own_bomb_by. Old Hosts/Unsupported/Unknown refuse.
fn disarm_rule_fact(own:Option<ActorId>,available:bool,listed:Result<bool,Status>,
    pair:PairFact)->bool{
    own.is_some()&&available&&matches!(listed,Ok(true))&&pair==PairFact::Confirmed
}
/// F3 Host-sdk wrappers availability + exact pair positive evidence only:
/// Ok(true) with a current available property confirms; Err/Unavailable/
/// Ok(false) never grants a special errand/plant/disarm authority.
fn bomb_attachment_positive(available:bool,result:Result<bool,Status>)->bool{
    available&&matches!(result,Ok(true))
}
fn c4_plantable_positive(available:bool,result:Result<bool,Status>)->bool{
    available&&matches!(result,Ok(true))
}
/// Ready approximation: CanHurtBy must be available+Ok(true). CanEngageBy is
/// optional positive/negative-only (Unsupported/Err/unavailable ignored).
/// CanFireAtBy: Ok(true) ready; Ok(false) not-ready; Err/Unsupported/unavailable
/// falls back to public own weapon/range/Ready/adjacency facts (public_ready).
fn errand_ready_pair(hurt_available:bool,hurt:Result<bool,Status>,
    engage_available:bool,engage:Result<bool,Status>,
    fire_available:bool,fire:Result<bool,Status>,public_ready:bool)->bool{
    if !errand_ready_facts(hurt_available,hurt,engage_available,engage){return false;}
    if !fire_available{return public_ready;}
    match fire{Ok(true)=>true,Ok(false)=>false,Err(_)=>public_ready}
}
fn own_ready_pair(hurt_available:bool,hurt:Result<bool,Status>,
    engage_available:bool,engage:Result<bool,Status>,
    fire_available:bool,fire:Result<bool,Status>,public_ready:bool)->bool{
    errand_ready_pair(hurt_available,hurt,engage_available,engage,
        fire_available,fire,public_ready)
}
/// Public own-only Ready/geometry fallback used when CanFireAtBy(415) is
/// Unsupported/Unknown (and never as a substitute for a missing CanHurtBy):
/// current native Attack target with non-false TargetInRange/CanFireAtTarget,
/// or own engineer adjacent to the own bomb carrier (Disarm perimeter).
fn own_public_ready_approx(actor_raw:i64,target_raw:i64)->bool{
    if actor_raw<=0||target_raw<=0{return false;}
    if crate::adapter_facts::mission_available()&&crate::adapter_facts::target_available(){
        if let (Ok(m),Ok(t))=(crate::adapter_facts::mission(Techno(actor_raw)),
            crate::adapter_facts::target(Techno(actor_raw))){
            if m==Mission::Attack as i64&&t==target_raw{
                let range=if crate::adapter_facts::target_in_range_available(){
                    crate::adapter_facts::target_in_range(Techno(actor_raw)).ok()
                }else{None};
                let fire=if crate::adapter_facts::can_fire_at_target_available(){
                    crate::adapter_facts::can_fire_at_target(Techno(actor_raw)).ok()
                }else{None};
                if range==Some(false)||fire==Some(false){return false;}
                if range==Some(true)||fire==Some(true){return true;}
            }
        }
    }
    let (Ok(a),Ok(t))=(client::get(Techno(actor_raw),Prop::Cell),
        client::get(Techno(target_raw),Prop::Cell))else{return false;};
    if a==NO_HANDLE||t==NO_HANDLE{return false;}
    m::distance(mobility::post(Cell(a)),mobility::post(Cell(t)))<=1
}
fn own_target_ready_pair(actor_raw:i64,target_raw:i64)->bool{
    if actor_raw<=0||target_raw<=0{return false;}
    let hurt_available=crate::adapter_facts::can_hurt_by_available();
    if !hurt_available{return false;}
    let hurt=crate::adapter_facts::can_hurt_by(Techno(actor_raw),Techno(target_raw));
    let engage_available=crate::adapter_facts::can_engage_by_available();
    let engage=if engage_available{
        crate::adapter_facts::can_engage_by(Techno(actor_raw),Techno(target_raw))
    }else{Err(Status::Unsupported)};
    let fire_available=crate::adapter_facts::can_fire_at_by_available();
    let fire=if fire_available{
        crate::adapter_facts::can_fire_at_by(Techno(actor_raw),Techno(target_raw))
    }else{Err(Status::Unsupported)};
    let public_ready=own_public_ready_approx(actor_raw,target_raw);
    own_ready_pair(hurt_available,hurt,engage_available,engage,fire_available,fire,public_ready)
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum ErrandKind{Suicide,Bomb,C4}
/// Pure owner-side admission fact for F3 errands. Suicide and Crazy-Ivan/bomb
/// errands require positive CanHurtBy and reject explicit supported
/// CanEngageBy Ok(false), while Unsupported/Err tolerate broken/old Host;
/// C4 PlantC4 requires positive C4PlantableBy. Missing Host support or any
/// Err/denied stays false.
fn errand_admission(kind:ErrandKind,hurt_available:bool,hurt:Result<bool,Status>,
    engage_available:bool,engage:Result<bool,Status>,
    c4_available:bool,c4:Result<bool,Status>)->bool{
    match kind{
        ErrandKind::Suicide|ErrandKind::Bomb=>errand_attack_admission_facts(hurt_available,hurt,
            engage_available,engage),
        ErrandKind::C4=>c4_plantable_positive(c4_available,c4),
    }
}
/// Only a completed Ok bomb-carrier enumeration is evidence of "no current
/// bombs"/bomb cleared or of current candidates. Err/Unsupported/Refused stay
/// Unknown and force the projected frame incomplete; a skipped query (old Host
/// without disarm capability and no pending Disarm) leaves other specialist
/// facts untouched.
fn bomb_carrier_scan(should_query:bool,
    query:impl FnOnce()->Result<Vec<Techno>,Status>)->(Option<Vec<Techno>>,bool){
    if !should_query{return (None,true);}
    match query(){
        Ok(list)=>(Some(list),true),
        Err(_)=>(None,false),
    }
}
/// Admission/rule membership uses only a completed Ok list containing the
/// exact own carrier raw; Err/Unsupported/partial is never authorization.
fn bomb_listed(result:Result<Vec<Techno>,Status>,raw:i64)->bool{
    result.is_ok_and(|v|v.iter().any(|c|c.0==raw))
}
/// Per-actor specialist target fusion. Callers have already established the
/// own actor census and current visible target from the exact scan; Host
/// enforces the viewpoint ACL and Hidden/Gone/Unsupported answers. Recruit has
/// no actor viewpoint and keeps legacy rules.
fn actor_target_rule(actor_raw:i64,t:s::Target)->bool{
    match t.kind{
        s::TargetKind::Capture|s::TargetKind::EnemyCapture=>{
            capture_actor_rule(actor_raw,t)
        }
        s::TargetKind::Spy=>{
            if t.own.is_some(){return false;}
            // `PairCanTakeBuilding`(379) answers 1 for Capture/Damage/Repair/
            // Infiltrate/garrison through one boolean. It is not a Spy action
            // receipt; static Spyable plus current Host `Spyable`(358) are the
            // conservative target facts, and actor kind is checked by the
            // caller. No 379 fallback can turn a non-Spyable/other action into
            // a Spy objective.
            spy_rule(t)
        }
        s::TargetKind::Repair=>{
            // Guest red-health/type policy plus positive native entry pair;
            // pair availability is not itself a Repair effect receipt.
            repair_rule(t)&&if t.own.is_some(){
                target_pair_fact(actor_raw,t.raw)==PairFact::Confirmed
            }else{
                pair_confirmed(crate::adapter_facts::engineer_repairs_building_by_available(),||
                    crate::adapter_facts::engineer_repairs_building_by(Techno(actor_raw),Techno(t.raw)))
            }
        }
        s::TargetKind::Depot=>t.own.is_some()&&depot_rule(t),
        s::TargetKind::Bridge=>{
            let visible=crate::adapter_facts::visible_bridge_needs_repair_available();
            let listed=if visible{crate::adapter_facts::visible_bridge_repair_huts()
                .map(|v|v.iter().any(|h|h.0==t.raw))}else{Err(Status::Unsupported)};
            let needs_repair=if visible{crate::adapter_facts::visible_bridge_needs_repair(Techno(t.raw))}
                else{Err(Status::Unsupported)};
            bridge_rule_fact(t.own,listed,needs_repair,target_pair_fact(actor_raw,t.raw))
        }
        s::TargetKind::Disarm=>{
            let available=crate::adapter_facts::can_disarm_own_bomb_by_available();
            let listed=if available{crate::adapter_facts::visible_bomb_carriers(House(t.owner))
                .map(|v|v.iter().any(|c|c.0==t.raw))}else{Err(Status::Unsupported)};
            let pair=if available{pair_fact(true,||crate::adapter_facts::can_disarm_own_bomb_by(
                Techno(actor_raw),Techno(t.raw)))}else{PairFact::Unknown};
            // VisibleBombAttachment(253) only proves a legal own/visible
            // carrier's attachment; require positive availability+Ok(true).
            let attach_available=crate::adapter_facts::visible_bomb_attachment_available();
            let attached=bomb_attachment_positive(attach_available,
                if attach_available{crate::adapter_facts::visible_bomb_attachment(Techno(t.raw))}
                else{Err(Status::Unsupported)});
            disarm_rule_fact(t.own,available,listed,pair)&&attached
        }
        s::TargetKind::Errand=>errand_attack_rule(actor_raw,t),
        s::TargetKind::PlantC4=>c4_plant_rule(actor_raw,t),
        s::TargetKind::BridgeDone|s::TargetKind::DisarmDone=>false,
        s::TargetKind::Garrison=>false,
    }
}
/// PairFact::Confirmed only; unavailable/Err/denied/unknown are false and
/// callers preserve their existing own legal derivation.
pub(super) fn pair_confirmed(available:bool,result:impl FnOnce()->Result<bool,Status>)->bool{
    pair_fact(available,result)==PairFact::Confirmed
}
/// CanGarrisonBy(380) positive confirmation for a pair of an own building and
/// own infantry/engineer viewpoint. Denied/Err/legacy unavailable does NOT
/// erase existing own legal derivation; it only adds positive confirmation.
pub(super) fn can_garrison_by_confirmed(actor:Techno,building:Techno)->bool{
    pair_confirmed(crate::adapter_facts::can_garrison_by_available(),
        ||crate::adapter_facts::can_garrison_by(actor,building))
}
fn own_cash()->Option<i64>{
    let raw=client::get(Global,Prop::SeatHouse).ok()?;
    if raw==0{return None;}
    crate::adapter_facts::earned(House(raw)).ok()
}
fn host_now()->u64{u64::try_from(client::frame()).unwrap_or(0)}
/// Pure native spy_purpose inputs (rules Get cannot expose [AI] build-tech
/// lists/Ares custom here; missing categories fall to factory/0 and stay hook).
#[derive(Clone,Copy,Default)]
struct SpyProfile{radar:bool,power:i32,superweapon:bool,storage:i32,factory:u8,custom:bool}
fn spy_purpose_profile(p:SpyProfile)->u8{
    if p.custom{return 24;}
    if p.radar{20}
    else if p.power>0{21}
    else if p.superweapon{22}
    else if p.storage>0{23}
    else{match p.factory{1=>1,2=>2,_=>0}}
}
fn infiltration_value(purpose:u8,free:i64)->u8{
    match purpose{
        1|2=>8,3..=5=>10,20=>3,21=>6,22=>5,
        23=>if free<3000{9}else{8},
        24=>1,_=>0,
    }
}
fn spy_opportunity_rank(effect:i32,distance:i32)->i32{
    effect.saturating_mul(100).saturating_sub(distance.max(0).min(160).saturating_mul(3))
}
/// Legal/native spy context facts. All fields default to Unknown/absent so
/// call sites without a current Host/L0 projection stay on the legacy score.
#[derive(Clone,Copy,Debug,Default,PartialEq,Eq)]
struct SpyContext {
    recent: Option<u64>,
    open_breach: bool,
    needed_blackout: bool,
    recovering_income: bool,
}
/// Native spy_context_value (orders.rs:2562-2579).
fn spy_context_value(base:i32,purpose:u8,recent:Option<u64>,tick:u64,
    open_breach:bool,needed_blackout:bool)->i32{
    let mut score=base;
    if open_breach&&(1..=5).contains(&purpose){score+=4;}
    if needed_blackout&&purpose==21{score+=9;}
    if recent.is_some_and(|when|tick.saturating_sub(when)<1_800)&&!needed_blackout{score-=5;}
    score
}
/// Native useful_spy_site permanent-class gate. Observed true excludes only
/// already-acquired permanent classes 1..=5; repeatable cash/power/radar/
/// super effects stay candidates even when the mask is true, and None/Err
/// keeps the conservative candidate set. `SpyClassEffectMask`(409) is an
/// own-house permanent-class snapshot, never proof of an infiltration result.
fn spy_target_useful(purpose:u8,permanent_effect_observed:Option<bool>)->bool{
    purpose!=0&&(!(1..=5).contains(&purpose)||permanent_effect_observed!=Some(true))
}
fn spy_permanent_effect(me:House,purpose:u8)->Option<bool>{
    if !(1..=5).contains(&purpose){return None;}
    if !crate::adapter_facts::spy_class_effect_observed_available(){return None;}
    match crate::adapter_facts::spy_class_effect_observed(me,purpose){
        Ok(v)=>Some(v),Err(_)=>None,
    }
}
fn spy_target_useful_for(me:House,t:s::Target)->bool{
    let Some(profile)=spy_profile(t)else{return false;};
    let purpose=spy_purpose_profile(profile);
    spy_target_useful(purpose,spy_permanent_effect(me,purpose))
}
/// Conservative open-breach projection from complete current visible facts:
/// target cell visible, at least three own combat-capable cells within 14,
/// and no visible enemy contact within 12. Missing complete contacts or own
/// census yields false (Unknown, never guessed true).
fn spy_open_breach_from_counts(target_visible:bool,own_within_14:usize,
    enemies_within_12:usize,contacts_complete:bool)->bool{
    target_visible&&contacts_complete&&own_within_14>=3&&enemies_within_12==0
}
fn engineer_sq_dist(a:(u16,u16),b:(u16,u16))->i64{
    let dx=i64::from(a.0)-i64::from(b.0);let dy=i64::from(a.1)-i64::from(b.1);
    dx*dx+dy*dy
}
fn spy_own_combat_cells(own:&[(ActorId,i64)])->Option<Vec<(u16,u16)>>{
    let mut out=Vec::new();
    for &(id,ty) in own.iter().take(48){
        if client::budget_left()<FLOOR+20_000{return None;}
        if !matches!(kind(ty),Some(s::Kind::Infantry|s::Kind::Wounded)){continue;}
        let n=name(ty)?;
        let primary=rule(&n,"Primary").unwrap_or_default();
        let secondary=rule(&n,"Secondary").unwrap_or_default();
        let nonempty=|w:&str|!w.is_empty()&&!w.eq_ignore_ascii_case("none")&&!w.eq_ignore_ascii_case("<none>");
        if !nonempty(&primary)&&!nonempty(&secondary){continue;}
        let u=Techno(id.native);
        if unavailable(u){continue;}
        let cell=client::get(u,Prop::Cell).ok()?;
        if cell==NO_HANDLE{return None;}
        out.push(mobility::post(Cell(cell)).xy);
    }
    Some(out)
}
fn spy_open_breach_for(at:(u16,u16),contacts:&m::Frame,own_cells:&[(u16,u16)],
    target_visible:bool)->bool{
    let own=own_cells.iter().filter(|&&cell|engineer_sq_dist(cell,at)<=14*14).count();
    let enemies=contacts.contacts.iter().filter(|c|c.ty>0&&c.hp>0
        &&engineer_sq_dist(c.at.xy,at)<=12*12).count();
    spy_open_breach_from_counts(target_visible,own,enemies,contacts.complete)
}
fn spy_context_for(at:(u16,u16),contacts:&m::Frame,own_cells:Option<&[(u16,u16)]>,
    target_visible:bool)->SpyContext{
    // HOOK-12H-SPY-OUTCOME-01: Host exposes no dynamic infiltration outcome,
    // last-attempt tick, observed enemy blackout need, or own recovering-income
    // fact to this projection. Keep those fields explicitly Unknown/false;
    // never substitute the static own `SpyClassEffectMask`(409), a prior
    // `SpiedBy`(2), or an open-breach heuristic for an actual outcome. Targets
    // for repeatable effects remain candidates without guessed bonuses.
    SpyContext{
        recent:None,
        open_breach:own_cells.is_some_and(|cells|
            spy_open_breach_for(at,contacts,cells,target_visible)),
        needed_blackout:false,
        recovering_income:false,
    }
}
fn spy_target_score_profile_with(purpose:u8,free:i64,cash:Option<i64>,now:u64,distance:i32,
    ctx:SpyContext)->i32{
    let base=i32::from(infiltration_value(purpose,free));
    let effect=spy_context_value(base,purpose,ctx.recent,now,ctx.open_breach,ctx.needed_blackout);
    // Missing own liquidity stays Unknown -> no bonus (credits=1500 neutral).
    let credits=match cash{Some(c)=>c.clamp(i64::from(i32::MIN),i64::from(i32::MAX)) as i32,None=>1500};
    let liquidity=skylyn::ra2::l0::orders_policy::spy_liquidity_bonus(
        purpose,credits,ctx.recovering_income,ctx.recent,now);
    spy_opportunity_rank(effect+liquidity,distance)
}
fn spy_target_score_profile(purpose:u8,free:i64,cash:Option<i64>,now:u64,distance:i32)->i32{
    spy_target_score_profile_with(purpose,free,cash,now,distance,SpyContext::default())
}
fn spy_profile(t:s::Target)->Option<SpyProfile>{
    let n=name(t.ty)?;
    let factory=match rule(&n,"Factory")?.to_ascii_lowercase().as_str(){
        "infantrytype"=>1,"unittype"=>2,_=>0};
    Some(SpyProfile{radar:flag(&n,"Radar",false)?,power:integer(&n,"Power",0)?,
        superweapon:rule(&n,"SuperWeapon").is_some_and(|v|!v.is_empty()),
        storage:integer(&n,"Storage",0)?,factory,
        custom:flag(&n,"SpyEffect.Custom",false)?})
}
#[derive(Clone,Copy,Default)]
struct CaptureProfile{yard:bool,factory:bool,superweapon:bool,produce_cash:bool,
    hospital:bool,unit_repair:bool,refinery:bool,radar:bool,power_positive:bool,
    tech_negative:bool,no_factory:bool,no_weapons:bool,resource_destination:bool}
fn capture_public(p:CaptureProfile)->bool{
    p.produce_cash||p.hospital||p.unit_repair||p.refinery||p.radar||p.superweapon
        ||(p.tech_negative&&p.power_positive&&p.no_factory&&p.no_weapons)
}
fn built_capture_value_profile(p:CaptureProfile)->u8{
    if p.yard||p.superweapon{5}
    else if p.resource_destination{4}
    else if p.radar{3}
    else if p.power_positive{2}
    else{0}
}
fn capture_value_profile(p:CaptureProfile,short_of_income:bool)->u8{
    if p.yard{return 10;}
    if p.factory{return 9;}
    if p.superweapon{return 8;}
    if capture_public(p){return if short_of_income{8}else{7};}
    let built=built_capture_value_profile(p);
    if built>0{return built;}
    if short_of_income{6}else{3}
}
fn capture_profile(t:s::Target)->Option<CaptureProfile>{
    let n=name(t.ty)?;
    let factory=rule(&n,"Factory")?.to_ascii_lowercase();
    let nonempty=|k:&str|rule(&n,k).is_some_and(|v|!v.is_empty()&&!v.eq_ignore_ascii_case("none"));
    let yard=factory=="buildingtype";
    let factory_on=matches!(factory.as_str(),"unittype"|"infantrytype"|"buildingtype"|"aircrafttype");
    Some(CaptureProfile{yard,factory:factory_on&&!yard,
        superweapon:nonempty("SuperWeapon")||nonempty("SuperWeapon2"),
        produce_cash:integer(&n,"ProduceCashAmount",0).is_some_and(|v|v>0),
        hospital:flag(&n,"Hospital",false)?,unit_repair:flag(&n,"UnitRepair",false)?,
        refinery:flag(&n,"Refinery",false)?||flag(&n,"OrePurifier",false)?,
        radar:flag(&n,"Radar",false)?,power_positive:integer(&n,"Power",0).is_some_and(|v|v>0),
        tech_negative:integer(&n,"TechLevel",0).is_some_and(|v|v<0),
        no_factory:factory.is_empty(),no_weapons:!nonempty("Primary")&&!nonempty("Secondary"),
        resource_destination:flag(&n,"ResourceDestination",false)?})
}
const ENGINEER_CAPTURE_CLEAR_CELLS:i32=6;
const ENGINEER_PATH_CLEAR_CELLS:i32=3;
const ENGINEER_BASE_SKIRT_CELLS:i32=4;
/// Native orders.rs::path_crosses: whether a cell stands within `radius` of
/// the walk from->to, excluding a cell equal to the destination.
fn engineer_path_crosses(cells:&[(u16,u16)],from:(u16,u16),to:(u16,u16),radius:i32)->bool{
    let clear=i64::from(radius*radius);
    let (x0,y0)=(i64::from(from.0),i64::from(from.1));
    let (x1,y1)=(i64::from(to.0),i64::from(to.1));
    let (dx,dy)=(x1-x0,y1-y0);
    let length=dx*dx+dy*dy;
    cells.iter().any(|&(gx,gy)|{
        if (gx,gy)==to{return false;}
        let (px,py)=(i64::from(gx),i64::from(gy));
        if length==0{return (px-x0)*(px-x0)+(py-y0)*(py-y0)<=clear;}
        let raw=(px-x0)*dx+(py-y0)*dy;
        // Native path_crosses considers only the segment from->to: cells behind
        // the start or beyond the destination are not on the walk.
        if raw<0||raw>length{return false;}
        let t=raw*1024/length;
        let (cx,cy)=(x0+dx*t/1024,y0+dy*t/1024);
        let (ox,oy)=(px-cx,py-cy);
        ox*ox+oy*oy<=clear
    })
}
/// Current visible enemy non-building contacts as native engineer guards.
fn engineer_guard_cells(contacts:&m::Frame)->Vec<(u16,u16)>{
    if !contacts.complete{return vec![];}
    contacts.contacts.iter().filter(|c|!c.building&&c.id>0&&c.ty>0&&c.hp>0)
        .take(32).map(|c|c.at.xy).collect()
}
/// Current visible operational enemy base defenses as native structures.
/// A visible contact's UnderConstruction read is legal; Unknown/Err includes
/// it conservatively rather than pretending the base gun is absent.
fn engineer_structure_cells(contacts:&m::Frame)->Vec<(u16,u16)>{
    if !contacts.complete{return vec![];}
    let mut out=Vec::new();
    for c in contacts.contacts.iter().filter(|c|c.building&&c.id>0&&c.ty>0&&c.hp>0).take(24){
        if out.len()>=16||client::budget_left()<FLOOR+40_000{break;}
        let Some(n)=name(c.ty)else{continue;};
        if flag(&n,"IsBaseDefense",false)!=Some(true){continue;}
        let operational=client::get(Techno(c.id),Prop::UnderConstruction)
            .map(|v|v==0).unwrap_or(true);
        if operational{out.push(c.at.xy);}
    }
    out
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct EngineerPreference{risk:u8,value:u8,public_asset:bool,owned:u8,distance_sq:i64,raw:i64}
/// Pure native engineer_preference facts/key inputs. `owned==1` means the
/// target is a visible enemy structure; guarded hostile targets are rejected
/// (None), neutral guarded targets remain candidates but rank after clear ones.
fn engineer_preference_from_profile(t:s::Target,p:CaptureProfile,from:Post,
    short_of_income:bool,guards:&[(u16,u16)],structures:&[(u16,u16)])->Option<EngineerPreference>{
    if !matches!(t.kind,s::TargetKind::Capture|s::TargetKind::EnemyCapture){return None;}
    let owned=u8::from(t.kind==s::TargetKind::EnemyCapture);
    let clear=i64::from(ENGINEER_CAPTURE_CLEAR_CELLS*ENGINEER_CAPTURE_CLEAR_CELLS);
    let guarded=guards.iter().any(|&g|engineer_sq_dist(g,t.at.xy)<=clear)
        ||engineer_path_crosses(guards,from.xy,t.at.xy,ENGINEER_PATH_CLEAR_CELLS)
        ||engineer_path_crosses(structures,from.xy,t.at.xy,ENGINEER_BASE_SKIRT_CELLS);
    if owned!=0&&guarded{return None;}
    let risk=if owned==0{u8::from(guarded)}else{0};
    Some(EngineerPreference{risk,value:capture_value_profile(p,short_of_income),
        public_asset:capture_public(p),owned,
        distance_sq:engineer_sq_dist(from.xy,t.at.xy),raw:t.raw})
}
fn engineer_preference_facts(t:s::Target,from:Post,short_of_income:bool,
    guards:&[(u16,u16)],structures:&[(u16,u16)])->Option<EngineerPreference>{
    let profile=capture_profile(t)?;
    engineer_preference_from_profile(t,profile,from,short_of_income,guards,structures)
}
/// Native lexicographic rank: risk, higher capture value, strategic public
/// asset, neutral before hostile, smaller squared walk, raw id. Mapped below
/// Disarm/Bridge mission priorities but above ordinary Repair/Depot utility.
fn engineer_capture_utility(p:EngineerPreference)->u64{
    let mut score=if p.risk==0{500_000u64}else{0};
    score=score.saturating_add(u64::from(p.value.min(10)).saturating_mul(40_000));
    if p.public_asset{score=score.saturating_add(4_000);}
    if p.owned==0{score=score.saturating_add(400);}
    let dist=u64::try_from(p.distance_sq.max(0)).unwrap_or(u64::MAX).min(399);
    score.saturating_sub(dist)
}
fn engineer_capture_utility_for(t:s::Target,from:Post,short_of_income:bool,
    guards:&[(u16,u16)],structures:&[(u16,u16)])->Option<u64>{
    engineer_preference_facts(t,from,short_of_income,guards,structures)
        .map(engineer_capture_utility)
}
#[derive(Clone,Copy,Debug,PartialEq,Eq,PartialOrd,Ord)]
struct EngineerTargetKey{class:u8,risk:u8,value_rev:u8,public_rank:u8,owned:u8,
    distance_sq:i64,raw:i64,priority_rev:u64}
fn engineer_sort_key(t:s::Target,from:Post,cash:Option<i64>,now:u64,short_of_income:bool,
    guards:&[(u16,u16)],structures:&[(u16,u16)])->EngineerTargetKey{
    let raw=t.raw;
    match t.kind{
        s::TargetKind::Disarm=>{
            let p=target_priority_for(t,None,cash,now);
            EngineerTargetKey{class:0,risk:0,value_rev:0,public_rank:0,owned:0,distance_sq:0,raw,priority_rev:u64::MAX-p}
        }
        s::TargetKind::Bridge=>{
            let p=target_priority_for(t,None,cash,now);
            EngineerTargetKey{class:1,risk:0,value_rev:0,public_rank:0,owned:0,distance_sq:0,raw,priority_rev:u64::MAX-p}
        }
        s::TargetKind::Capture|s::TargetKind::EnemyCapture=>{
            match engineer_preference_facts(t,from,short_of_income,guards,structures){
                Some(p)=>EngineerTargetKey{class:2,risk:p.risk,value_rev:u8::MAX-p.value,
                    public_rank:u8::from(!p.public_asset),owned:p.owned,distance_sq:p.distance_sq,
                    raw:p.raw,priority_rev:0},
                None=>EngineerTargetKey{class:4,risk:2,value_rev:u8::MAX,public_rank:1,
                    owned:1,distance_sq:i64::MAX,raw,priority_rev:0},
            }
        }
        _=>{
            let p=target_priority_for(t,None,cash,now)
                .saturating_sub(u64::from(m::distance(from,t.at))*12);
            EngineerTargetKey{class:3,risk:0,value_rev:0,public_rank:0,owned:0,distance_sq:0,
                raw,priority_rev:u64::MAX-p}
        }
    }
}
/// Native-style target priority fused with current own liquidity and actor
/// distance. Spy uses spy_purpose/infiltration_value/opportunity_rank plus
/// L0 spy_liquidity_bonus; engineer capture uses capture_value (own cash
/// shortage approximated conservatively). Missing build-list/Ares context
/// falls back to lower rule-only tiers (HOOK). Engineer_preference
/// guard/structures/path keys are projected in project(); avoid-fire route
/// ranking beyond those native straight-line checks remains Front/Lead hook.
fn target_priority_for(t:s::Target,from:Option<Post>,cash:Option<i64>,now:u64)->u64{
    target_priority_for_with(t,from,cash,now,SpyContext::default())
}
fn target_priority_for_with(t:s::Target,from:Option<Post>,cash:Option<i64>,now:u64,
    spy_ctx:SpyContext)->u64{
    let distance=from.map_or(0,|p|m::distance(p,t.at));
    if t.kind==s::TargetKind::Spy{
        if let Some(profile)=spy_profile(t){
            let purpose=spy_purpose_profile(profile);
            let score=spy_target_score_profile_with(purpose,cash.unwrap_or(3000),
                cash,now,i32::from(distance),spy_ctx);
            return u64::try_from(score.max(0)).unwrap_or(0);
        }
        return 400;
    }
    if matches!(t.kind,s::TargetKind::Capture|s::TargetKind::EnemyCapture){
        if let Some(profile)=capture_profile(t){
            let short=cash.is_some_and(|c|c<1500);
            let value=u64::from(capture_value_profile(profile,short));
            // value strictly dominates; neutral precedes enemy on ties; walk
            // is a small tiebreak as native value-before-distance ordering.
            let owner_bonus=if t.kind==s::TargetKind::Capture{100}else{0};
            let easy_bonus=if easy_capture_for(t){1800}else{0};
            return value.saturating_mul(10_000).saturating_add(owner_bonus).saturating_add(easy_bonus)
                .saturating_sub(u64::try_from(distance.min(160)).unwrap_or(0)*3);
        }
        return if t.kind==s::TargetKind::Capture{600}else{650};
    }
    let base:u64=match t.kind{
        s::TargetKind::Repair=>500,
        s::TargetKind::Depot=>200,s::TargetKind::Garrison=>550,
        // Native disarm_bombs/bridges dispatch before captures/transports;
        // one emergency engineer mission outranks ordinary capture values.
        s::TargetKind::Bridge=>1_100_000,s::TargetKind::Disarm=>1_200_000,
        s::TargetKind::BridgeDone|s::TargetKind::DisarmDone=>0,
        _=>0,
    };
    if t.kind==s::TargetKind::Garrison
        &&let Ok(reach)=crate::adapter_facts::occupied_reach(Techno(t.raw))
        &&reach>0
    {
        return base.saturating_add(u64::try_from(reach.min(16)).unwrap_or(0));
    }
    let Some(n)=name(t.ty)else{return base;};
    let factory=rule(&n,"Factory").unwrap_or_default();
    let production=matches!(factory.to_ascii_lowercase().as_str(),"unittype"|"infantrytype"|"buildingtype"|"aircrafttype");
    let cash=integer(&n,"Storage",0).is_some_and(|v|v>0)||integer(&n,"ProduceCashAmount",0).is_some_and(|v|v>0);
    let power=integer(&n,"Power",0).is_some_and(|v|v>0);
    let tech=flag(&n,"Hospital",false)==Some(true)||flag(&n,"Radar",false)==Some(true);
    if t.kind==s::TargetKind::Repair{
        if cash{return base+180;}
        if production{return base+140;}
        if tech{return base+100;}
        if power{return base+60;}
    }
    base
}
fn depot_rule(t:s::Target)->bool{
    name(t.ty).is_some_and(|n|flag(&n,"UnitRepair",false)==Some(true))
}
fn hazards(contacts:&m::Frame,ty:i64)->Option<Vec<(Post,i32)>>{
    if !contacts.complete{return None;}
    let mut out=vec![];
    for &c in &contacts.contacts{
        if client::budget_left()<FLOOR{return None;}
        let r=mobility::danger(c,ty,false)?;if r>0{out.push((c.at,r));}
    }
    Some(out)
}
fn facts(a:s::Actor)->Option<(Prop,Prop,i64)>{
    let (z,p)=front::ground(TypeRef(a.who.ty))?;
    let c=Cell(a.at.cell.0);let id=client::get(c,z).ok()?;
    (id>0&&client::get(c,p)==Ok(1)&&client::get(c,Prop::BridgeDeck)==Ok(0)).then_some((z,p,id))
}
fn footprint(t:s::Target)->Option<(i32,i32)>{
    let n=name(t.ty)?;let s=rule(&n,"Foundation")?.to_ascii_lowercase();
    let (w,h)=s.split_once('x')?;let (w,h):(i32,i32)=(w.parse().ok()?,h.parse().ok()?);
    if !(1..=4).contains(&w)||!(1..=4).contains(&h){return None;}
    // Rules.Get cannot supply art foundations. Explicit values must also
    // match positive current building obstruction; otherwise use only NW
    // exterior witnesses, never assume 1x1 or certify a far edge.
    (0..w).all(|x|(0..h).all(|y|offset(t.at,x,y).is_some_and(|p|{
        let c=Cell(p.cell.0);
        client::get(c,Prop::Revealed)==Ok(1)&&client::get(c,Prop::Obstructed)==Ok(1)
            &&client::get(c,Prop::Overlay)==Ok(0)&&client::get(c,Prop::BridgeDeck)==Ok(0)
    }))).then_some((w,h))
}
fn perimeter(t:s::Target)->Vec<Post>{
    let Some((w,h))=footprint(t)else{
        // Disarm may target an own non-building carrier with no Foundation.
        // Native attack reachability accepts any reachable adjacent cell; keep
        // all four orthogonal neighbors instead of the building fallback pair.
        if t.kind==s::TargetKind::Disarm{
            return [offset(t.at,-1,0),offset(t.at,1,0),offset(t.at,0,-1),offset(t.at,0,1)]
                .into_iter().flatten().collect();
        }
        return [offset(t.at,-1,0),offset(t.at,0,-1)].into_iter().flatten().collect();
    };
    let mut out=vec![];
    for x in 0..w{for y in [-1,h]{if let Some(p)=offset(t.at,x,y){out.push(p);}}}
    for y in 0..h{for x in [-1,w]{if let Some(p)=offset(t.at,x,y){out.push(p);}}}
    out
}
fn open(p:Post,f:(Prop,Prop,i64))->bool{
    let c=Cell(p.cell.0);
    client::get(c,f.0)==Ok(f.2)&&client::get(c,f.1)==Ok(1)&&client::get(c,Prop::BridgeDeck)==Ok(0)
        &&client::get(c,Prop::Revealed)==Ok(1)&&client::get(c,Prop::Obstructed)==Ok(0)
}
fn target_choice(a:s::Actor,t:s::Target,h:&[(Post,i32)])->Option<s::Choice>{
    target_choice_with_guards(a,t,h,&[],&[],false,SpyContext::default())
}
/// Exact target already held by a current pending Specialist obligation.
/// Used to keep per-actor new-target choices disjoint across concurrent
/// target-keyed lanes while observation/done witnesses stay projected.
fn target_is_pending(pending:&[s::Target],t:s::Target)->bool{
    pending.iter().any(|p|p.raw==t.raw&&p.ty==t.ty)
}
fn target_choice_with_guards(a:s::Actor,t:s::Target,h:&[(Post,i32)],
    guards:&[(u16,u16)],structures:&[(u16,u16)],short_of_income:bool,
    spy_ctx:SpyContext)->Option<s::Choice>{
    let f=facts(a)?;
    let expected=match t.kind{
        s::TargetKind::Capture|s::TargetKind::EnemyCapture|s::TargetKind::Repair
            |s::TargetKind::Bridge|s::TargetKind::Disarm=>s::Kind::Engineer,
        s::TargetKind::Spy=>s::Kind::Spy,s::TargetKind::Depot=>s::Kind::Wounded,s::TargetKind::Garrison=>s::Kind::Infantry,
        s::TargetKind::BridgeDone|s::TargetKind::DisarmDone
            |s::TargetKind::Errand|s::TargetKind::PlantC4=>return None,
    };
    let cash=own_cash();let now=host_now();
    let mut priority=if a.kind==s::Kind::Spy{
        target_priority_for_with(t,Some(a.at),cash,now,spy_ctx)
    }else if a.kind==s::Kind::Engineer&&matches!(t.kind,
        s::TargetKind::Capture|s::TargetKind::EnemyCapture){
        engineer_capture_utility_for(t,a.at,short_of_income,guards,structures)?
    }else{
        target_priority_for(t,Some(a.at),cash,now)
    };
    // F3 Disarm Ready approximation: positive CanHurtBy+CanFireAtBy for the
    // exact own engineer/own bomb-carrier pair sorts its utility ahead of a
    // not-ready responder. Old Host/Err keeps the legacy priority unchanged.
    if t.kind==s::TargetKind::Disarm{
        // Native disarm prefers an engineer already targeting/claiming the
        // bomb carrier, then a positively Ready responder; either is only a
        // preference bonus, final Host admission/reachability still applies.
        if a.target==t.raw||a.destination==t.raw{priority=priority.saturating_add(20_000);}
        if own_target_ready_pair(a.who.id.native,t.raw){priority=priority.saturating_add(10_000);}
    }
    // CanGarrisonBy(380) positive confirmation for an own building/own
    // engineer viewpoint: preference bonus only; false/Err/old Host keeps the
    // existing own legal derivation and admission unchanged.
    if t.kind==s::TargetKind::Repair&&t.own.is_some()
        &&can_garrison_by_confirmed(Techno(a.who.id.native),Techno(t.raw)){
        priority=priority.saturating_add(40);
    }
    if a.kind!=expected||m::distance(a.at,t.at)>24
        ||if a.kind==s::Kind::Wounded{a.hp>55}else{a.hp<80}{return None;}
    let mut ps=perimeter(t);ps.sort_by_key(|&p|(m::distance(a.at,p),p.cell.0));
    if ps.contains(&a.at){
        if !open(a.at,f)||!mobility::risk_clear(a.at,t.at,h){return None;}
        let action=match t.kind{
            s::TargetKind::Capture|s::TargetKind::EnemyCapture|s::TargetKind::Bridge
                |s::TargetKind::Disarm=>s::Action::Capture{target:t},
            s::TargetKind::Repair=>s::Action::Repair{target:t},
            s::TargetKind::Spy=>s::Action::Infiltrate{target:t},
            s::TargetKind::Depot|s::TargetKind::Garrison|s::TargetKind::BridgeDone
                |s::TargetKind::DisarmDone|s::TargetKind::Errand|s::TargetKind::PlantC4
                =>return None, // staging only, not an unquoted paid service
        };
        return Some(s::Choice{who:a.who,at:a.at,action,utility:priority+100});
    }
    let goal=ps.into_iter().find(|&p|open(p,f)&&mobility::risk_clear(a.at,p,h))?;
    let dx=(i32::from(goal.xy.0)-i32::from(a.at.xy.0)).signum();
    let dy=(i32::from(goal.xy.1)-i32::from(a.at.xy.1)).signum();
    for l in [4,2,1]{
        if client::budget_left()<FLOOR{return None;}
        let Some(p)=offset(a.at,dx*l,dy*l)else{continue;};
        if m::distance(p,goal)>=m::distance(a.at,goal)||!open(p,f)||!mobility::risk_clear(a.at,p,h)
            ||!engagement::clear_segment(f,Cell(a.at.cell.0),Cell(p.cell.0),&mut BTreeMap::new(),FLOOR){continue;}
        return Some(s::Choice{who:a.who,at:a.at,action:s::Action::Stage{target:t,post:p},utility:priority});
    }
    None
}
fn ready(a:s::Actor)->bool{a.intent==s::Intent::Idle&&a.target==0&&a.destination==0}
fn adjacent(a:Post,b:Post)->bool{
    u32::from(a.xy.0.abs_diff(b.xy.0))+u32::from(a.xy.1.abs_diff(b.xy.1))==1&&foot(a).is_some_and(|z|foot(b)==Some(z))
}
pub(super) fn has_actor(own:&[(ActorId,i64)],assets:&[Asset])->bool{
    let mut seen=std::collections::BTreeSet::new();
    let depot=assets.iter().any(|a|a.ready&&a.role==Role::Building(Item::Repair));
    let mut infantry=false;let mut combat_carrier=false;
    for &(_,ty) in own{
        if client::budget_left()<255_000||seen.len()>=48{break;}
        if !seen.insert(ty){continue;}
        if matches!(kind(ty),Some(s::Kind::Engineer|s::Kind::Spy
            |s::Kind::Suicide|s::Kind::BombPlanter|s::Kind::C4))
            ||depot&&kind(ty)==Some(s::Kind::Wounded)||kind(ty)==Some(s::Kind::Infantry)&&name(ty).is_some_and(|n|flag(&n,"Occupier",false)==Some(true))||mobility::mode(ty)==Some(m::Kind::Ferry){return true;}
        // Combat-carrier boarding needs both an own infantry actor and an
        // own Gunner/OpenTopped vehicle, even without a garrison or ferry.
        if kind(ty)==Some(s::Kind::Infantry){infantry=true;}
        if name(ty).is_some_and(|n|client::get(TypeRef(ty),Prop::Category)==Ok(Category::Vehicle as i64)
            &&(flag(&n,"Gunner",false)==Some(true)||flag(&n,"OpenTopped",false)==Some(true))){combat_carrier=true;}
    }
    infantry&&combat_carrier
}
/// W13-2 real pending sea-landing projection. A drop is published only for
/// a real active transport source (traveling group Ferry plan or boarded
/// single trip whose anchor is the actual landing post), an own live current
/// carrier, and a complete positive legal shore projection around that post
/// (Front ShorePostProjection::legal_positive: CellVisible/ShoreReachBy 381,
/// visible known safe water posts, hazards checked). Old Host/Unsupported/
/// incomplete/unsafe/own-lost/unknown yields no sea landing, never a guess;
/// own-yard anchors may be real landing posts only when this positive legal
/// shore witness holds (no longer blindly excluded, no longer blindly added).
pub(super) fn sea_landing_drop_allowed(own_live:bool,
    projection:&skylyn::ra2::runtime::mobility::shore::ShorePostProjection,drop:Post)->bool{
    own_live&&drop.cell.0!=0&&projection.legal_positive()
}
fn projected_sea_landings(me:House,own:&[(ActorId,i64)],
    plans:&[s::group::Plan],trip:Option<s::Trip>,contacts:&m::Frame)->Vec<(i64,Post)>{
    let mut out=Vec::new();
    let mut push=|carrier:i64,carrier_ty:i64,anchor:m::Pad|{
        if out.len()>=8||carrier<=0||carrier_ty<=0||anchor.at.cell.0==0{return;}
        if !own.iter().any(|&(id,_)|id.native==carrier){return;}
        let u=Techno(carrier);
        if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1)
            ||client::get(u,Prop::Type)!=Ok(carrier_ty)
            ||!client::get(u,Prop::Health).is_ok_and(|h|h>0){return;}
        let Some(h)=hazards(contacts,carrier_ty)else{return;};
        let projection=super::mobility::legal_shore_projection_handle(me,carrier,carrier_ty,
            anchor.at,Some(&h),FLOOR.saturating_add(40_000));
        if !sea_landing_drop_allowed(true,&projection,anchor.at){return;}
        out.push((carrier,anchor.at));
    };
    for plan in plans.iter().filter(|p|p.site.mode==s::group::Mode::Ferry&&p.travel).take(8){
        if let (Some(id),Some(anchor))=(plan.site.own,plan.anchor){push(id.native,plan.site.ty,anchor);}
    }
    if let Some(t)=trip{push(t.carrier.id.native,t.carrier.ty,t.anchor);}
    out.sort_by_key(|(raw,post)|(*raw,post.cell.0,post.xy));
    out.dedup_by_key(|(raw,post)|(*raw,post.cell.0,post.xy));
    out
}
/// Native bridge_objectives local-operation filter: front within 24 =>3,
/// nearby own combatable within 24 =>2, home infrastructure within 36 =>1;
/// remote bridges without local support are Unknown/not objectives.
fn bridge_priority(front:Option<i32>,near_combat:bool,home:bool)->Option<u8>{
    if front.is_some_and(|d|d<=24){Some(3)}
    else if near_combat{Some(2)}
    else if home{Some(1)}
    else{None}
}
fn bridge_near_combat(own:&[(ActorId,i64)],at:Post)->bool{
    own.iter().take(48).any(|(id,ty)|{
        if client::budget_left()<FLOOR{return false;}
        let combat=match kind(*ty){
            Some(s::Kind::Infantry|s::Kind::Wounded)=>true,
            Some(_)=>false,
            None=>client::get(TypeRef(*ty),Prop::Category)==Ok(Category::Vehicle as i64),
        };
        combat&&client::get(Techno(id.native),Prop::Cell).ok().is_some_and(|c|c!=NO_HANDLE
            &&m::distance(mobility::post(Cell(c)),at)<=24)
    })
}
pub(super) fn project(me:House,grant:Delegation,assets:&[Asset],own:&[(ActorId,i64)],auth:&mut Authority,
    contacts:&m::Frame,interests:&[i64],tracked:Option<s::Trip>,trip:Option<s::Trip>,pending:&[s::Target],
    blocked:&[i64],events:bool,spy_events:bool,repair_events:bool,plans:&[s::group::Plan],group_sites:&[s::group::Site],now:u64)->s::Frame{
    let mut f=s::Frame{at:now,complete:contacts.complete,..Default::default()};
    // W13-2: real transport landing sources (traveling Ferry plan or boarded
    // trip) + own live carrier + complete legal positive shore projection.
    f.sea_landings=projected_sea_landings(me,own,plans,trip,contacts);
    // A returning passenger has a new on-map incarnation by design.
    // Pin its raw handle for observation only; do not turn it into the
    // original identity. The carrier must still match its full identity.
    let rank=|id:&ActorId|if tracked.is_some_and(|t|
        t.carrier.id.native==id.native||t.passenger.id.native==id.native){0}
        else if interests.contains(&id.native){1}else{2};
    let mut rows=own.to_vec();rows.sort_by_key(|(id,_)|(rank(id),*id));
    let n=rows.iter().take_while(|(id,_)|rank(id)<2).count();
    if n<rows.len(){let len=rows.len()-n;rows[n..].rotate_left(((now/120) as usize).wrapping_mul(24)%len);}
    // Observation-only callbacks do not enumerate unrelated candidates or
    // run the foreign target/route scans below.
    let review_limit=if contacts.complete{n.max(36)}else{n};
    for &(id,ty) in rows.iter().take(review_limit){
        if client::budget_left()<FLOOR{f.complete=false;break;}
        if !grant.allows_entity(Domain::Forces,grouped(Techno(id.native))){continue;}
        let who=s::Identity{id,ty};
        if f.carriers.len()<2{
            if let Some(c)=read_carrier(me,grant,who,tracked){f.carriers.push(c);auth.allowed.insert((id,Domain::Forces));continue;}
        }
        if f.actors.len()<8{
            if let Some(a)=read_actor(me,who){
                if rank(&id)==2{
                    if a.kind==s::Kind::Wounded&&(a.hp>55||f.actors.iter().filter(|v|v.kind==s::Kind::Wounded).count()>=2){continue;}
                    if a.kind==s::Kind::Infantry&&f.actors.iter().filter(|v|v.kind==s::Kind::Infantry).count()>=3{continue;}
                    if a.kind==s::Kind::Suicide&&f.actors.iter().filter(|v|v.kind==s::Kind::Suicide).count()>=3{continue;}
                    if a.kind==s::Kind::BombPlanter&&f.actors.iter().filter(|v|v.kind==s::Kind::BombPlanter).count()>=2{continue;}
                    if a.kind==s::Kind::C4&&f.actors.iter().filter(|v|v.kind==s::Kind::C4).count()>=2{continue;}
                }
                f.actors.push(a);auth.allowed.insert((id,Domain::Forces));
            }
        }
    }
    // A previously foreign building can be checked only through the fresh
    // own census. No probing a remembered hidden enemy handle.
    for t in pending{
        if client::budget_left()<FLOOR{break;}
        if matches!(t.kind,s::TargetKind::Bridge|s::TargetKind::BridgeDone
            |s::TargetKind::Disarm|s::TargetKind::DisarmDone)
            ||(t.kind==s::TargetKind::Repair&&t.own.is_none()){continue;}
        if let Some(&(id,ty))=own.iter().find(|(id,ty)|id.native==t.raw&&*ty==t.ty)
            &&let Some(current)=target(me,id.native,ty,t.kind,Some(id)){f.targets.push(current);}
    }
    // Group observations are independently useful even without a full tactical scan.
    if events{
        group::project(me,grant,assets,own,auth,contacts,plans,group_sites,blocked,tracked,&mut f);
    }
    if !f.complete{return f;}
    let engineer_exists=f.actors.iter().any(|a|a.kind==s::Kind::Engineer);
    // Bridge repair objectives (visible_damaged_bridges): only current visible
    // repair huts with positive Host 366 and local front/combat/home support.
    if engineer_exists&&crate::adapter_facts::visible_bridge_needs_repair_available(){
        if let Ok(huts)=crate::adapter_facts::visible_bridge_repair_huts(){
            for hut in huts.into_iter().take(8){
                if client::budget_left()<FLOOR{f.complete=false;break;}
                let raw=hut.0;
                if raw<=0{continue;}
                let Ok(ty)=client::get(Techno(raw),Prop::Type)else{continue;};
                if !matches!(crate::adapter_facts::visible_bridge_needs_repair(Techno(raw)),Ok(true)){continue;}
                let Some(t)=target(me,raw,ty,s::TargetKind::Bridge,None)else{continue;};
                if f.actors.iter().any(|a|a.target==raw||a.destination==raw){continue;}
                let front=contacts.contacts.iter().map(|c|m::distance(c.at,t.at)).min();
                let near_combat=bridge_near_combat(&rows,t.at);
                let home=assets.iter().filter(|a|a.ready&&matches!(a.role,Role::Yard|Role::Building(_)))
                    .any(|a|m::distance(mobility::post(Cell(a.cell.0)),t.at)<=36);
                if bridge_priority(front.map(i32::from),near_combat,home).is_none(){continue;}
                if !f.targets.contains(&t){f.targets.push(t);}
            }
        }
    }
    // Bridge repaired witness: the still-visible authored bridge hut is now
    // positively reported as not needing repair by Host 366 (never inferred
    // from invisibility, fog, or actor disappearance).
    if pending.iter().any(|t|t.kind==s::TargetKind::Bridge)
        &&crate::adapter_facts::visible_bridge_needs_repair_available(){
        let scan=pages::<16>(Find::objects().seen_by(me)
            .where_prop(Prop::Category,Op::Eq,Category::Building as i64)
            .where_prop(Prop::Visible,Op::Eq,1).where_prop(Prop::OnMap,Op::Eq,1)
            .where_prop(Prop::HealthPercent,Op::Gt,0),1);
        for raw in scan.handles.into_iter().take(16){
            if client::budget_left()<FLOOR{f.complete=false;break;}
            if let Ok(ty)=client::get(Techno(raw),Prop::Type)
                &&name(ty).is_some_and(|n|flag(&n,"BridgeRepairHut",false)==Some(true))
                &&matches!(crate::adapter_facts::visible_bridge_needs_repair(Techno(raw)),Ok(false))
                &&let Some(t)=target(me,raw,ty,s::TargetKind::BridgeDone,None)
                &&!f.targets.iter().any(|x|x.raw==raw&&x.ty==ty&&x.kind==s::TargetKind::BridgeDone)
                {f.targets.push(t);}
        }
    }
    // Disarm candidates every 5 ticks and bomb-cleared witness on the exact
    // own carrier while it is still live. Err/old-Host leaves Unknown.
    let disarm_pending=pending.iter().any(|t|t.kind==s::TargetKind::Disarm);
    let disarm_available=crate::adapter_facts::can_disarm_own_bomb_by_available();
    let bomb_query=disarm_available&&((engineer_exists&&now%5==0)||disarm_pending);
    let (bomb_list,bomb_ok)=if disarm_pending&&!disarm_available{
        // A restored pending Disarm cannot prove bomb clearance on a legacy/
        // unavailable host: Unknown, never a fabricated DisarmDone.
        (None,false)
    }else{
        bomb_carrier_scan(bomb_query,||crate::adapter_facts::visible_bomb_carriers(House(me.0)))
    };
    if !bomb_ok{f.complete=false;}
    if let Some(carriers)=&bomb_list{
        if engineer_exists&&now%5==0&&crate::adapter_facts::can_disarm_own_bomb_by_available(){
            for c in carriers.iter().take(8){
                if client::budget_left()<FLOOR{f.complete=false;break;}
                let raw=c.0;
                let Ok(ty)=client::get(Techno(raw),Prop::Type)else{continue;};
                let Some(&(id,_))=rows.iter().find(|(id,t)|id.native==raw&&*t==ty)else{continue;};
                let attach_available=crate::adapter_facts::visible_bomb_attachment_available();
                let attached=bomb_attachment_positive(attach_available,
                    if attach_available{crate::adapter_facts::visible_bomb_attachment(Techno(raw))}
                    else{Err(Status::Unsupported)});
                if attached&&let Some(t)=target(me,raw,ty,s::TargetKind::Disarm,Some(id))
                    &&!f.targets.contains(&t){f.targets.push(t);}
            }
        }
        if disarm_pending{
            for pt in pending.iter().filter(|t|t.kind==s::TargetKind::Disarm){
                if client::budget_left()<FLOOR{f.complete=false;break;}
                if carriers.iter().any(|c|c.0==pt.raw){continue;}
                let Some(&(id,ty))=own.iter().find(|(id,ty)|id.native==pt.raw&&*ty==pt.ty)else{continue;};
                if let Some(t)=target(me,pt.raw,ty,s::TargetKind::DisarmDone,Some(id))
                    &&!f.targets.iter().any(|x|x.raw==pt.raw&&x.ty==ty&&x.kind==s::TargetKind::DisarmDone)
                    {f.targets.push(t);}
            }
        }
    }
    if engineer_exists{
        let scan=pages::<16>(Find::objects().seen_by(me).where_prop(Prop::Category,Op::Eq,Category::Building as i64)
            .where_prop(Prop::Relation,Op::Eq,Relation::Neutral as i64).where_prop(Prop::Visible,Op::Eq,1)
            .where_prop(Prop::OnMap,Op::Eq,1).where_prop(Prop::HealthPercent,Op::Gt,0),1);
        for raw in scan.handles.into_iter().take(8){
            if client::budget_left()<FLOOR{f.complete=false;return f;}
            if let Ok(ty)=client::get(Techno(raw),Prop::Type){
                if repair_events&&crate::adapter_facts::engineer_repairs_building_by_available()
                    &&let Some(t)=target(me,raw,ty,s::TargetKind::Repair,None)&&repair_rule(t)
                    &&!f.targets.contains(&t){f.targets.push(t);}
                else if let Some(t)=target(me,raw,ty,s::TargetKind::Capture,None)&&capture_rule(t){
                    f.targets.push(t);
                }
            }
        }
        for c in contacts.contacts.iter().filter(|c|c.building).take(8){
            if client::budget_left()<FLOOR{f.complete=false;return f;}
            if let Some(t)=target(me,c.id,c.ty,s::TargetKind::EnemyCapture,None){f.targets.push(t);}
        }
        for &(id,ty) in rows.iter().take(48){
            if client::budget_left()<FLOOR{f.complete=false;return f;}
            if let Some(t)=target(me,id.native,ty,s::TargetKind::Repair,Some(id))
                &&repair_rule(t)&&!f.targets.contains(&t){f.targets.push(t);}
        }
    }
    let own_combat_cells=if contacts.complete
        &&f.actors.iter().any(|a|a.kind==s::Kind::Spy){
        spy_own_combat_cells(own)
    }else{None};
    if spy_events&&f.actors.iter().any(|a|a.kind==s::Kind::Spy){
        for c in contacts.contacts.iter().filter(|c|c.building).take(8){
            if client::budget_left()<FLOOR{f.complete=false;return f;}
            if let Some(t)=target(me,c.id,c.ty,s::TargetKind::Spy,None)
                &&spy_target_useful_for(me,t){f.targets.push(t);}
        }
    }
    if f.actors.iter().any(|a|a.kind==s::Kind::Wounded){
        for a in assets.iter().filter(|a|a.ready&&a.role==Role::Building(Item::Repair)).take(4){
            if let Some(t)=target(me,a.id.native,a.ty,s::TargetKind::Depot,Some(a.id))&&depot_rule(t){f.targets.push(t);}
        }
    }
    if events{
        if let Some(t)=trip{
            if let Some(c)=f.carriers.iter().find(|c|c.who==t.carrier&&c.idle&&c.at==t.anchor.at
                &&c.count==1&&c.passenger==Some(t.passenger)&&c.landing)
                &&hazards(contacts,c.who.ty).is_some_and(|h|mobility::risk_clear(c.at,c.at,&h))
                &&hazards(contacts,t.passenger.ty).is_some_and(|h|mobility::risk_clear(c.at,c.at,&h)){
                f.choices.push(s::Choice{who:c.who,at:c.at,action:s::Action::Unload{passenger:t.passenger,anchor:t.anchor},utility:2000});
            }
        }else if tracked.is_none(){
            for c in f.carriers.iter().filter(|c|c.idle&&c.hp>=80&&c.count==0&&c.space>=1&&!blocked.contains(&c.who.id.native)){
                if client::budget_left()<FLOOR{break;}
                let Some(h)=hazards(contacts,c.who.ty)else{continue;};
                for a in f.actors.iter().filter(|a|a.kind==s::Kind::Infantry&&a.hp>=80&&ready(**a)
                    &&!blocked.contains(&a.who.id.native)&&adjacent(a.at,c.at)){
                    if !board_links_clear(Techno(a.who.id.native),Techno(c.who.id.native)){continue;}
                    let Some(ih)=hazards(contacts,a.who.ty)else{continue;};
                    if !mobility::risk_clear(a.at,c.at,&ih){continue;}
                    if let Some(anchor)=mobility::anchors(assets,c.at,c.who.ty,false).into_iter()
                        .find(|p|(8..=32).contains(&m::distance(c.at,p.at))&&landing(p.at)
                            &&mobility::risk_clear(p.at,p.at,&ih)&&mobility::risk_clear(c.at,p.at,&h)
                            &&mobility::best_step(c.who.ty,c.at,p.at,None,&h).is_some()){
                        f.choices.push(s::Choice{who:a.who,at:a.at,action:s::Action::Board{carrier:c.who,anchor},utility:1000});
                        break;
                    }
                }
            }
        }
    }
    let errand_actors:Vec<s::Actor>=f.actors.iter().copied().filter(|a|matches!(a.kind,
        s::Kind::Suicide|s::Kind::BombPlanter|s::Kind::C4)).collect();
    if !errand_actors.is_empty(){
        let any_attack=errand_actors.iter().any(|a|matches!(a.kind,s::Kind::Suicide|s::Kind::BombPlanter));
        let any_c4=errand_actors.iter().any(|a|a.kind==s::Kind::C4);
        if any_attack{
            for c in contacts.contacts.iter().filter(|c|c.id>0&&c.ty>0&&c.hp>0).take(24){
                if client::budget_left()<FLOOR+20_000{f.complete=false;break;}
                if let Some(t)=target(me,c.id,c.ty,s::TargetKind::Errand,None)
                    &&!f.targets.iter().any(|x|x.raw==t.raw&&x.ty==t.ty&&x.kind==t.kind){f.targets.push(t);}
            }
        }
        if any_c4{
            for c in contacts.contacts.iter().filter(|c|c.building&&c.id>0&&c.ty>0&&c.hp>0).take(16){
                if client::budget_left()<FLOOR+20_000{f.complete=false;break;}
                if let Some(t)=target(me,c.id,c.ty,s::TargetKind::PlantC4,None)
                    &&!f.targets.iter().any(|x|x.raw==t.raw&&x.ty==t.ty&&x.kind==t.kind){f.targets.push(t);}
            }
        }
        let own_cells=if any_attack{errand_own_cells(own,assets)}else{None};
        let hurt_available=crate::adapter_facts::can_hurt_by_available();
        let c4_available=crate::adapter_facts::c4_plantable_by_available();
        let mut errand_choices:Vec<(u64,s::Choice,s::Kind)>=Vec::new();
        for a in &errand_actors{
            if !ready(*a)||a.hp==0||blocked.contains(&a.who.id.native){continue;}
            if matches!(a.kind,s::Kind::Suicide|s::Kind::BombPlanter){
                if !hurt_available{continue;}
                let Some(own_cells)=own_cells.as_deref()else{continue;};
                let mode=if a.kind==s::Kind::Suicide{ErrandKind::Suicide}else{ErrandKind::Bomb};
                let Some(radius)=errand_blast_radius(a.who.ty)else{continue;};
                let mut best:Option<((i64,i64,i64),s::Target)>=None;
                for t in f.targets.iter().copied().filter(|t|t.kind==s::TargetKind::Errand){
                    if client::budget_left()<FLOOR+20_000{break;}
                    let limit=if mode==ErrandKind::Suicide{30}else{12};
                    if m::distance(a.at,t.at)>limit{continue;}
                    let Some(c)=contacts.contacts.iter().find(|c|c.id==t.raw&&c.ty==t.ty&&c.hp>0)else{continue;};
                    if !errand_friends_clear(a.who.id.native,t.at.xy,radius,own_cells){continue;}
                    if mode==ErrandKind::Bomb&&!bomb_post_safe(a.who.ty,t.at,contacts){continue;}
                    if target(me,t.raw,t.ty,t.kind,None)!=Some(t){continue;}
                    let Some(key)=errand_target_order_key(a.who.ty,a.at,t,c,mode)else{continue;};
                    if best.as_ref().is_none_or(|(old,_)|key<*old){best=Some((key,t));}
                }
                let Some((_,t))=best else{continue;};
                // CanHurtBy primary; CanEngageBy Unsupported/Err tolerated,
                // explicit supported Ok(false) still refuses.
                if !errand_attack_rule(a.who.id.native,t){continue;}
                let utility=1_000_000u64.saturating_sub(u64::from(m::distance(a.at,t.at))*10);
                let q=s::Choice{who:a.who,at:a.at,action:s::Action::Attack{target:t},utility};
                errand_choices.push((utility,q,a.kind));
            }else if a.kind==s::Kind::C4{
                if !c4_available{continue;}
                let mut best:Option<((i64,i64),s::Target)>=None;
                for t in f.targets.iter().copied().filter(|t|t.kind==s::TargetKind::PlantC4){
                    if client::budget_left()<FLOOR+20_000{break;}
                    let Some(c)=contacts.contacts.iter().find(|c|c.id==t.raw&&c.ty==t.ty&&c.hp>0&&c.building)else{continue;};
                    if !matches!(crate::adapter_facts::c4_plantable_by(Techno(a.who.id.native),Techno(t.raw)),Ok(true)){continue;}
                    if target(me,t.raw,t.ty,t.kind,None)!=Some(t){continue;}
                    let key=(engineer_sq_dist(a.at.xy,t.at.xy),t.raw);
                    let _=c;
                    if best.as_ref().is_none_or(|(old,_)|key<*old){best=Some((key,t));}
                }
                let Some((_,t))=best else{continue;};
                let utility=1_000_000u64.saturating_sub(u64::from(m::distance(a.at,t.at))*10);
                let q=s::Choice{who:a.who,at:a.at,action:s::Action::PlantC4{target:t},utility};
                errand_choices.push((utility,q,a.kind));
            }
        }
        errand_choices.sort_by_key(|(u,q,_)|(std::cmp::Reverse(*u),q.who.id));
        let (mut suicide_n,mut bomb_n,mut c4_n)=(0usize,0usize,0usize);
        for (_,q,k) in errand_choices{
            let allowed=match k{
                s::Kind::Suicide=>{let ok=suicide_n<3;if ok{suicide_n+=1;}ok}
                s::Kind::BombPlanter=>{let ok=bomb_n<2;if ok{bomb_n+=1;}ok}
                s::Kind::C4=>{let ok=c4_n<2;if ok{c4_n+=1;}ok}
                _=>false,
            };
            if allowed&&!f.choices.iter().any(|old|old.who==q.who){f.choices.push(q);}
        }
    }
    let short_income=assets.iter().filter(|a|a.ready
        &&a.role==Role::Building(Item::Refinery)).count()<2;
    let guards=if engineer_exists&&contacts.complete{engineer_guard_cells(contacts)}else{vec![]};
    let structures=if engineer_exists&&contacts.complete{engineer_structure_cells(contacts)}else{vec![]};
    for &a in &f.actors{
        if client::budget_left()<FLOOR{break;}
        if a.kind==s::Kind::Infantry||!ready(a)||blocked.contains(&a.who.id.native){continue;}
        let Some(h)=hazards(contacts,a.who.ty)else{continue;};
        // Round23 dynamic target-keyed lanes: a target already held by any
        // current pending Specialist obligation is not re-offered to another
        // actor, so concurrent actors choose different targets while same
        // target remains serialized. Observation/done witnesses were projected
        // above independently; only new per-actor choices are filtered here.
        let mut ts:Vec<_>=f.targets.iter().copied().filter(|t|match a.kind{
            s::Kind::Engineer=>matches!(t.kind,s::TargetKind::Capture|s::TargetKind::EnemyCapture
                |s::TargetKind::Repair|s::TargetKind::Bridge|s::TargetKind::Disarm),
            s::Kind::Spy=>t.kind==s::TargetKind::Spy,s::Kind::Wounded=>t.kind==s::TargetKind::Depot,
            _=>false}).filter(|t|m::distance(a.at,t.at)<=24
                &&!target_is_pending(pending,*t)).collect();
        // Key computed once; distant expensive assets cannot preempt local
        // ready objectives or cause unbounded route reviews.
        let actor_cash=own_cash();let actor_now=host_now();
        if a.kind==s::Kind::Engineer{
            // Guarded hostile captures are rejected; guarded neutral captures
            // remain ranked after clear ground exactly like engineer_preference.
            ts.retain(|t|!matches!(t.kind,s::TargetKind::Capture|s::TargetKind::EnemyCapture)
                ||engineer_preference_facts(*t,a.at,short_income,&guards,&structures).is_some());
            ts.sort_by_cached_key(|t|engineer_sort_key(*t,a.at,actor_cash,actor_now,
                short_income,&guards,&structures));
        }else{
            ts.sort_by_cached_key(|t|{
                let spy_ctx=spy_context_for(t.at.xy,contacts,own_combat_cells.as_deref(),true);
                (std::cmp::Reverse(
                    if matches!(t.kind,s::TargetKind::Spy|s::TargetKind::Capture|s::TargetKind::EnemyCapture){
                        target_priority_for_with(*t,Some(a.at),actor_cash,actor_now,spy_ctx)
                    }else{
                        target_priority_for(*t,None,actor_cash,actor_now)
                            .saturating_sub(u64::from(m::distance(a.at,t.at))*12)
                    }),t.raw)
            });
        }
        for t in ts.into_iter().take(6){
            // Pending effect rows do not automatically provide a new target.
            if !match t.kind{
                s::TargetKind::Capture|s::TargetKind::EnemyCapture|s::TargetKind::Spy
                    |s::TargetKind::Repair|s::TargetKind::Depot|s::TargetKind::Bridge
                    |s::TargetKind::Disarm=>actor_target_rule(a.who.id.native,t),
                s::TargetKind::Garrison|s::TargetKind::BridgeDone
                    |s::TargetKind::DisarmDone=>false, // group/observation-only
                s::TargetKind::Errand|s::TargetKind::PlantC4=>false, // errand targets use project() errand choices
            }{continue;}
            let spy_ctx=spy_context_for(t.at.xy,contacts,own_combat_cells.as_deref(),true);
            if let Some(q)=target_choice_with_guards(a,t,&h,&guards,&structures,
                short_income,spy_ctx){f.choices.push(q);break;}
        }
    }
    f
}
pub(super) fn admit(me:House,grant:Delegation,ledger:&IdentityLedger,who:s::Identity,at:CellKey,
    action:s::Action,frame:Option<&s::Frame>)->bool{
    let Some(f)=frame else{return false;};
    if unavailable(Techno(who.id.native)){return false;}
    if !f.complete||u64::try_from(client::frame())!=Ok(f.at)
        ||!f.choices.iter().any(|q|q.who==who&&q.at.cell==at&&q.action==action){return false;}
    if let s::Action::GroupBoard{q}|s::Action::GroupUnload{q}=action{
        return group::admit(me,grant,ledger,who,at,q,matches!(action,s::Action::GroupBoard{..}),f);
    }
    if let s::Action::Unload{passenger,anchor}=action{
        let Some(c)=f.carriers.iter().find(|c|c.who==who&&c.at==anchor.at)else{return false;};
        let trip=s::Trip{carrier:who,passenger,anchor,boarded:f.at};
        return c.idle&&c.count==1&&c.landing&&c.passenger==Some(passenger)
            &&mobility::current_pad(me,anchor,false,ledger)&&read_carrier(me,grant,who,Some(trip))==Some(*c);
    }
    let Some(a)=f.actors.iter().find(|a|a.who==who&&a.at.cell==at)else{return false;};
    if !ready(*a)||read_actor(me,who)!=Some(*a){return false;}
    if let s::Action::Board{carrier,anchor}=action{
        let Some(c)=f.carriers.iter().find(|c|c.who==carrier)else{return false;};
        return ledger.own(carrier.id.native).is_some_and(|o|o.id==carrier.id&&o.ty==carrier.ty)
            &&grant.allows_entity(Domain::Forces,grouped(Techno(carrier.id.native)))
            &&c.idle&&c.count==0&&c.space>=1&&adjacent(a.at,c.at)&&landing(anchor.at)
            &&board_links_clear(Techno(who.id.native),Techno(carrier.id.native))
            &&read_carrier(me,grant,carrier,None)==Some(*c)&&mobility::current_pad(me,anchor,false,ledger)
            &&mobility::route(carrier.ty,Cell(c.at.cell.0)).is_some_and(|(z,p,id)|
                client::get(Cell(anchor.at.cell.0),z)==Ok(id)&&client::get(Cell(anchor.at.cell.0),p)==Ok(1)
                &&client::get(Cell(anchor.at.cell.0),Prop::Obstructed)==Ok(0));
    }
    let Some(t)=action.target()else{return false;};
    if target(me,t.raw,t.ty,t.kind,t.own)!=Some(t)
        ||t.own.is_some_and(|id|!ledger.own(id.native).is_some_and(|o|o.id==id&&o.ty==t.ty)){return false;}
    if !match t.kind{
        s::TargetKind::Capture|s::TargetKind::EnemyCapture|s::TargetKind::Spy
            |s::TargetKind::Repair|s::TargetKind::Depot|s::TargetKind::Bridge
            |s::TargetKind::Disarm=>actor_target_rule(who.id.native,t),
        s::TargetKind::Errand=>matches!(kind(who.ty),Some(s::Kind::Suicide|s::Kind::BombPlanter))
            &&actor_target_rule(who.id.native,t),
        s::TargetKind::PlantC4=>kind(who.ty)==Some(s::Kind::C4)
            &&actor_target_rule(who.id.native,t),
        s::TargetKind::BridgeDone|s::TargetKind::DisarmDone=>false,
        s::TargetKind::Garrison=>matches!(action,s::Action::Stage{..})&&group::occupier(*a)&&group::garrison_rule(t.ty)
            &&f.groups.sites.iter().any(|s|s.raw==t.raw&&s.ty==t.ty&&s.at==t.at&&s.owner==t.owner),
    }{return false;}
    if t.kind==s::TargetKind::Disarm
        &&!bomb_listed(crate::adapter_facts::visible_bomb_carriers(House(me.0)),t.raw){return false;}
    match action{
        s::Action::Stage{post,..}=>facts(*a).is_some_and(|f|open(post,f)&&engagement::clear_segment(f,
            Cell(at.0),Cell(post.cell.0),&mut BTreeMap::new(),MIN_BUDGET+10_000)),
        s::Action::Capture{..}|s::Action::Repair{..}|s::Action::Infiltrate{..}=>perimeter(t).contains(&a.at)
            &&facts(*a).is_some_and(|f|open(a.at,f)),
        // Errand Attack/PlantC4 target/rule/actor-kind checks above are the
        // exact Host specialist admission; the runtime submits the concrete
        // Order::Attack / Order::PlantC4 which Host final-admits again.
        s::Action::Attack{..}|s::Action::PlantC4{..}=>true,
        _=>false,
    }
}
/// Current-frame Host admission helper for direct autonomous Order::Attack
/// errands. Host.rs Request::Attack should call this in addition to its
/// public target/CanHurtBy checks: it requires the exact current-host frame,
/// exact projected Attack choice, own ready actor, current target membership
/// and errand_attack_rule/actor-kind admission. Never reads hidden enemies.
pub(super) fn errand_attack_current(me:House,grant:Delegation,ledger:&IdentityLedger,
    who:s::Identity,target_raw:i64,target_ty:i64,frame:Option<&s::Frame>)->bool{
    let Some(f)=frame else{return false;};
    let Some(raw)=client::get(Techno(who.id.native),Prop::Cell).ok().filter(|&r|r!=NO_HANDLE)
        else{return false;};
    let Some(t)=f.targets.iter().copied().find(|t|t.kind==s::TargetKind::Errand
        &&t.raw==target_raw&&t.ty==target_ty)else{return false;};
    admit(me,grant,ledger,who,CellKey(raw),s::Action::Attack{target:t},Some(f))
}
/// Current-frame Host admission helper for direct Order::PlantC4. Requires
/// exact current-host frame, exact projected PlantC4 choice, own ready C4
/// actor, live visible building target/rule and actor current cell; all are
/// rechecked inside admit.
pub(super) fn plant_c4_current(me:House,grant:Delegation,ledger:&IdentityLedger,
    who:s::Identity,target:i64,frame:Option<&s::Frame>)->bool{
    let Some(f)=frame else{return false;};
    let Some(raw)=client::get(Techno(who.id.native),Prop::Cell).ok().filter(|&r|r!=NO_HANDLE)
        else{return false;};
    let Some(t)=f.targets.iter().copied().find(|t|t.kind==s::TargetKind::PlantC4
        &&t.raw==target)else{return false;};
    admit(me,grant,ledger,who,CellKey(raw),s::Action::PlantC4{target:t},Some(f))
}
/// One current quote for an existing native specialist objective. No generic
/// recruit is inserted in the ordinary fighting-strength roster.
pub(super) fn recruit(me:House,own:&[(ActorId,i64)],now:u64,allow_engineer:bool,allow_spy:bool,repair_events:bool)->Option<s::Recruit>{
    let mut types=std::collections::BTreeSet::new();
    let (mut engineer,mut spy)=(false,false);
    for &(_,ty) in own{
        if client::budget_left()<FLOOR||types.len()>=64{return None;}
        if types.insert(ty){
            match kind(ty){Some(s::Kind::Engineer)=>engineer=true,Some(s::Kind::Spy)=>spy=true,_=>{}}
        }
    }
    let want_engineer=allow_engineer&&!engineer;
    let want_spy=allow_spy&&!spy;
    let mut objective=None;
    if want_engineer{
        let scan=pages::<16>(Find::objects().seen_by(me).where_prop(Prop::Category,Op::Eq,Category::Building as i64)
            .where_prop(Prop::Relation,Op::Eq,Relation::Neutral as i64).where_prop(Prop::Visible,Op::Eq,1)
            .where_prop(Prop::OnMap,Op::Eq,1).where_prop(Prop::HealthPercent,Op::Gt,0),1);
        for raw in scan.handles.into_iter().take(8){
            if client::budget_left()<FLOOR{return None;}
            if let Ok(ty)=client::get(Techno(raw),Prop::Type){
                if let Some(t)=target(me,raw,ty,s::TargetKind::Capture,None)&&capture_rule(t){
                    objective=Some((s::Kind::Engineer,t));break;
                }
                if repair_events&&crate::adapter_facts::engineer_repairs_building_by_available()
                    &&let Some(t)=target(me,raw,ty,s::TargetKind::Repair,None)&&repair_rule(t)
                    &&objective.is_none(){
                    // Prospect only: no hypothetical actor or action receipt.
                    objective=Some((s::Kind::Engineer,t));
                }
            }
        }
        if objective.is_none(){
            let scan=pages::<16>(Find::objects().seen_by(me).where_prop(Prop::Category,Op::Eq,Category::Building as i64)
                .where_prop(Prop::Relation,Op::Eq,Relation::Enemy as i64).where_prop(Prop::Visible,Op::Eq,1)
                .where_prop(Prop::OnMap,Op::Eq,1).where_prop(Prop::HealthPercent,Op::Gt,0),1);
            for raw in scan.handles.into_iter().take(8){
                if client::budget_left()<FLOOR{return None;}
                if let Ok(ty)=client::get(Techno(raw),Prop::Type)
                    &&let Some(t)=target(me,raw,ty,s::TargetKind::EnemyCapture,None)&&capture_rule(t){
                    let score=target_priority_for(t,None,own_cash(),host_now());
                    if objective.is_none_or(|(_,old)|score>target_priority_for(old,None,own_cash(),host_now())){objective=Some((s::Kind::Engineer,t));}
                }
            }
        }
        if objective.is_none(){
            for &(id,ty) in own.iter().take(32){
                if client::budget_left()<FLOOR{return None;}
                if let Some(t)=target(me,id.native,ty,s::TargetKind::Repair,Some(id))&&repair_rule(t){
                    objective=Some((s::Kind::Engineer,t));break;
                }
            }
        }
    }
    if objective.is_none()&&want_spy{
        let scan=pages::<16>(Find::objects().seen_by(me).where_prop(Prop::Category,Op::Eq,Category::Building as i64)
            .where_prop(Prop::Relation,Op::Eq,Relation::Enemy as i64).where_prop(Prop::Visible,Op::Eq,1)
            .where_prop(Prop::OnMap,Op::Eq,1).where_prop(Prop::HealthPercent,Op::Gt,0),1);
        for raw in scan.handles.into_iter().take(8){
            if client::budget_left()<FLOOR{return None;}
            if let Ok(ty)=client::get(Techno(raw),Prop::Type)
                &&let Some(t)=target(me,raw,ty,s::TargetKind::Spy,None)&&spy_rule(t)
                &&spy_target_useful_for(me,t){
                let score=target_priority_for(t,None,own_cash(),host_now());
                if objective.is_none_or(|(_,old)|score>target_priority_for(old,None,own_cash(),host_now())){objective=Some((s::Kind::Spy,t));}
            }
        }
    }
    let (wanted,objective)=objective?;
    let rows=pages::<16>(Find::types(TypeRef::any(NameKind::TechnoType)).seen_by(me)
        .where_prop(Prop::Buildable,Op::Eq,1).where_prop(Prop::Category,Op::Eq,Category::Infantry as i64),2).complete().ok()?;
    let mut best=None;
    for ty in rows{
        if client::budget_left()<FLOOR{return None;}
        if kind(ty)!=Some(wanted){continue;}
        let cost=purchase_cost(TypeRef(ty)).ok()?;
        if cost>0&&best.as_ref().is_none_or(|q:&s::Recruit|(cost,ty)<(q.cost,q.ty)){
            best=Some(s::Recruit{at:now,kind:wanted,ty,cost,objective});
        }
    }
    best
}
pub(super) fn is_specialist(ty:i64)->bool{matches!(kind(ty),Some(s::Kind::Engineer|s::Kind::Spy))}
pub(super) fn recruit_admit(me:House,ty:i64,q:Option<s::Recruit>)->bool{
    q.is_some_and(|q|q.ty==ty&&u64::try_from(client::frame())==Ok(q.at)&&kind(ty)==Some(q.kind)
        &&purchase_cost(TypeRef(ty))==Ok(q.cost)
        &&target(me,q.objective.raw,q.objective.ty,q.objective.kind,q.objective.own)==Some(q.objective)
        &&match q.objective.kind{
            s::TargetKind::Capture|s::TargetKind::EnemyCapture=>capture_rule(q.objective),s::TargetKind::Repair=>repair_rule(q.objective),
            s::TargetKind::Spy=>spy_rule(q.objective),s::TargetKind::Depot|s::TargetKind::Garrison
                |s::TargetKind::Bridge|s::TargetKind::BridgeDone
                |s::TargetKind::Disarm|s::TargetKind::DisarmDone
                |s::TargetKind::Errand|s::TargetKind::PlantC4=>false,
        })
}

#[cfg(test)]
mod round12_tests{
    use super::*;
    #[test]
    fn round12_transport_capacity_is_not_passenger_count(){
        assert!(capacity_consistent(10,0,10));
        assert!(capacity_consistent(10,2,3)); // size slots need not equal count
        assert!(capacity_consistent(10,10,0));
        assert!(!capacity_consistent(10,2,9));
        assert!(!capacity_consistent(10,11,0));
        assert!(!capacity_consistent(10,0,11));
        assert!(!capacity_consistent(10,-1,5));
        assert!(!capacity_consistent(10,1,-1));
        assert!(!capacity_consistent(0,0,0));
    }
    #[test]
    fn transport_size_limit_accepts_size_one_and_rejects_oversize_or_unknown(){
        assert_eq!(cargo_size_fits(1,Some(1)),Some(true));
        assert_eq!(cargo_size_fits(2,Some(1)),Some(true));
        assert_eq!(cargo_size_fits(1,Some(2)),Some(false));
        assert_eq!(cargo_size_fits(0,Some(1)),Some(false));
        assert_eq!(cargo_size_fits(1,Some(0)),Some(false));
        assert_eq!(cargo_size_fits(1,Some(-1)),Some(false));
        // A failed Size rule read is Unknown, never a default size guess.
        assert_eq!(cargo_size_fits(1,None),None);
    }
}

#[cfg(test)]
mod h2_specialist_tests{
    use super::*;
    #[test]
    fn repair_and_own_control_use_positive_evidence_only(){
        assert!(in_repair_state(Ok(true),Ok(None)));
        assert!(in_repair_state(Ok(false),Ok(Some(Techno(9)))));
        assert!(!in_repair_state(Ok(false),Ok(None)));
        assert!(!in_repair_state(Err(Status::Unsupported),Err(Status::Refused)));
        assert!(own_controlled_state(Ok(true),Ok(None),Ok(false)));
        assert!(own_controlled_state(Ok(false),Ok(Some(Techno(4))),Err(Status::Unsupported)));
        assert!(!own_controlled_state(Ok(false),Ok(None),Ok(false)));
        assert!(!own_controlled_state(Ok(true),Ok(None),Ok(true)));
        assert!(!own_controlled_state(Err(Status::Unsupported),Err(Status::Gone),Ok(false)));
    }
    #[test]
    fn parasite_and_tank_bunker_risk_evidence_is_positive_only(){
        assert!(risk_state(Ok(true),Ok(None)));
        assert!(risk_state(Ok(false),Ok(Some(Techno(8)))));
        assert!(!risk_state(Ok(false),Ok(None)));
        assert!(!risk_state(Err(Status::Unsupported),Err(Status::Refused)));
    }
    #[test]
    fn repair_bay_available_for_own_damaged_vehicle_is_positive_only(){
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
        assert!(foreign_controlled_state(Ok(true)));
        assert!(!foreign_controlled_state(Ok(false)));
        assert!(!foreign_controlled_state(Err(Status::Unsupported)));
        assert!(!foreign_controlled_state(Err(Status::NotFound)));
        assert!(!foreign_controlled_state(Err(Status::Gone)));
        assert!(!foreign_controlled_state(Err(Status::Refused)));
    }
    #[test]
    fn own_garrison_available_is_positive_only_for_own_infantry(){
        assert!(own_garrison_available_state(Ok(true)));
        assert!(!own_garrison_available_state(Ok(false)));
        assert!(!own_garrison_available_state(Err(Status::Unsupported)));
        assert!(!own_garrison_available_state(Err(Status::Gone)));
        assert!(!own_garrison_available_state(Err(Status::Refused)));
    }
    #[test]
    fn repair_bay_visit_requires_own_grounded_damaged_vehicle_and_positive_visit(){
        let (v,g,s)=(Category::Vehicle as i64,Layer::Ground as i64,Layer::Surface as i64);
        assert!(repair_bay_visit_actor(v,g,1,Ok(false),Ok(true),Some(50)));
        assert!(repair_bay_visit_actor(v,s,1,Ok(false),Ok(true),Some(50)));
        assert!(repair_bay_visit_actor(v,g,1,Ok(true),Ok(false),Some(50)));
        assert!(repair_bay_visit_actor(v,g,1,Ok(true),Err(Status::Unsupported),Some(50)));
        assert!(!repair_bay_visit_actor(v,g,1,Ok(false),Ok(false),Some(50)));
        assert!(!repair_bay_visit_actor(v,g,1,Err(Status::Gone),Err(Status::Unsupported),Some(50)));
        assert!(!repair_bay_visit_actor(v,g,1,Ok(true),Ok(true),Some(100)));
        assert!(!repair_bay_visit_actor(v,g,1,Ok(true),Ok(true),Some(0)));
        assert!(!repair_bay_visit_actor(v,g,1,Ok(true),Ok(true),None));
        assert!(!repair_bay_visit_actor(v,Layer::Air as i64,1,Ok(true),Ok(true),Some(50)));
        assert!(!repair_bay_visit_actor(Category::Infantry as i64,g,1,Ok(true),Ok(true),Some(50)));
        assert!(!repair_bay_visit_actor(v,g,0,Ok(true),Ok(true),Some(50)));
    }
    #[test]
    fn pair_truth_fusion_is_conservative_for_unavailable_and_errors(){
        use PairFact::*;
        assert_eq!(pair_fact(true,||Ok(true)),Confirmed);
        assert_eq!(pair_fact(true,||Ok(false)),Denied);
        for e in [Status::Unsupported,Status::Gone,Status::Refused,Status::NotFound]{
            assert_eq!(pair_fact(true,||Err(e)),Unknown);
            assert_eq!(pair_fact(false,||Err(e)),Unknown);
        }
        // Availability false must remain Unknown even if a stub produced a value.
        assert_eq!(pair_fact(false,||Ok(true)),Unknown);
        assert_eq!(pair_fact(false,||Ok(false)),Unknown);
        // EngineerTakesInOne(410) Capture-only fusion: no 379/Damage bypass,
        // and an available-but-unsupported/unknown query fails closed.
        assert!(engineer_capture_pair_rule(true,true,Confirmed));
        assert!(!engineer_capture_pair_rule(false,true,Confirmed));
        assert!(!engineer_capture_pair_rule(true,true,Denied));
        assert!(!engineer_capture_pair_rule(true,true,Unknown));
        assert!(!engineer_capture_pair_rule(true,false,Unknown));
        assert!(!engineer_capture_pair_rule(false,false,Unknown));
        assert!(pair_confirmed(true,||Ok(true)));
        assert!(!pair_confirmed(true,||Ok(false)));
        assert!(!pair_confirmed(false,||Ok(true)));
        assert!(!pair_confirmed(true,||Err(Status::Unsupported)));
        // Invalid raw handles never query Host; they stay Unknown.
        assert_eq!(target_pair_fact(0,10),Unknown);
        assert_eq!(target_pair_fact(10,0),Unknown);
        // Bridge/disarm positive-current-fact gates and legacy Unsupported.
        assert!(bridge_rule_fact(None,Ok(true),Ok(true),Confirmed));
        assert!(bridge_rule_fact(None,Ok(true),Ok(true),Unknown));
        assert!(!bridge_rule_fact(None,Ok(true),Ok(true),Denied));
        assert!(!bridge_rule_fact(Some(ActorId{session:1,native:91,incarnation:91}),Ok(true),Ok(true),Confirmed));
        assert!(!bridge_rule_fact(None,Ok(false),Ok(true),Confirmed));
        assert!(!bridge_rule_fact(None,Ok(true),Ok(false),Confirmed));
        assert!(!bridge_rule_fact(None,Err(Status::Unsupported),Ok(true),Confirmed));
        assert!(!bridge_rule_fact(None,Ok(true),Err(Status::Gone),Confirmed));
        // Bomb carrier list: Ok(empty) is positive cleared evidence; every
        // Err/old-Host/budget failure is Unknown and cannot prove clear/safe.
        let (list,complete)=bomb_carrier_scan(false,||panic!("skipped query must not run"));
        assert!(complete&&list.is_none());
        let (list,complete)=bomb_carrier_scan(true,||Ok(vec![]));
        assert!(complete&&list.is_some_and(|v|v.is_empty()));
        let (list,complete)=bomb_carrier_scan(true,||Ok(vec![Techno(91)]));
        assert!(complete&&list.is_some_and(|v|v.len()==1&&v[0].0==91));
        for error in [Status::Unsupported,Status::Refused,Status::NotFound,Status::Gone]{
            let (list,complete)=bomb_carrier_scan(true,||Err(error));
            assert!(!complete,"bomb query Err must mark frame incomplete");
            assert!(list.is_none(),"bomb query Err must not become an empty list");
        }
        assert!(bomb_listed(Ok(vec![Techno(91)]),91));
        assert!(!bomb_listed(Ok(vec![Techno(92)]),91));
        assert!(!bomb_listed(Ok(vec![]),91));
        assert!(!bomb_listed(Err(Status::Unsupported),91));
        assert!(!bomb_listed(Err(Status::Refused),91));
        let own=Some(ActorId{session:1,native:91,incarnation:91});
        assert!(disarm_rule_fact(own,true,Ok(true),Confirmed));
        assert!(!disarm_rule_fact(None,true,Ok(true),Confirmed));
        assert!(!disarm_rule_fact(own,false,Ok(true),Confirmed));
        assert!(!disarm_rule_fact(own,true,Ok(false),Confirmed));
        assert!(!disarm_rule_fact(own,true,Ok(true),Denied));
        assert!(!disarm_rule_fact(own,true,Ok(true),Unknown));
        assert!(!disarm_rule_fact(own,true,Err(Status::Unsupported),Confirmed));
    }
    #[test]
    fn bridge_priority_follows_native_front_combat_home_order(){
        assert_eq!(bridge_priority(Some(0),true,true),Some(3));
        assert_eq!(bridge_priority(Some(24),true,true),Some(3));
        assert_eq!(bridge_priority(Some(25),true,true),Some(2));
        assert_eq!(bridge_priority(None,true,true),Some(2));
        assert_eq!(bridge_priority(Some(25),false,true),Some(1));
        assert_eq!(bridge_priority(None,false,true),Some(1));
        assert_eq!(bridge_priority(Some(25),false,false),None);
        assert_eq!(bridge_priority(None,false,false),None);
    }
    #[test]
    fn spy_and_capture_profiles_follow_native_scores_and_l0_liquidity(){
        assert_eq!(spy_purpose_profile(SpyProfile{radar:true,..Default::default()}),20);
        assert_eq!(spy_purpose_profile(SpyProfile{power:1,..Default::default()}),21);
        assert_eq!(spy_purpose_profile(SpyProfile{superweapon:true,..Default::default()}),22);
        assert_eq!(spy_purpose_profile(SpyProfile{storage:1,..Default::default()}),23);
        assert_eq!(spy_purpose_profile(SpyProfile{factory:1,..Default::default()}),1);
        assert_eq!(spy_purpose_profile(SpyProfile{factory:2,..Default::default()}),2);
        assert_eq!(spy_purpose_profile(SpyProfile{custom:true,..Default::default()}),24);
        assert_eq!(spy_purpose_profile(SpyProfile::default()),0);
        assert_eq!(infiltration_value(1,3000),8);
        assert_eq!(infiltration_value(3,3000),10);
        assert_eq!(infiltration_value(20,3000),3);
        assert_eq!(infiltration_value(21,3000),6);
        assert_eq!(infiltration_value(22,3000),5);
        assert_eq!(infiltration_value(23,2999),9);
        assert_eq!(infiltration_value(23,3000),8);
        assert_eq!(infiltration_value(24,3000),1);
        assert_eq!(spy_opportunity_rank(10,5),985);
        // L0 spy_liquidity_bonus adds 4 only for cash purpose 23 under own
        // liquidity pressure; missing cash gives no guessed bonus.
        assert_eq!(spy_target_score_profile(23,1000,Some(1000),100,10),13*100-30);
        assert_eq!(spy_target_score_profile(23,4000,Some(4000),100,10),8*100-30);
        assert_eq!(spy_target_score_profile(21,1000,Some(1000),100,10),6*100-30);
        assert_eq!(spy_target_score_profile(23,3000,None,100,0),800);
        // Capture value tiers and built_capture_value.
        assert_eq!(capture_value_profile(CaptureProfile{yard:true,..Default::default()},false),10);
        assert_eq!(capture_value_profile(CaptureProfile{factory:true,..Default::default()},false),9);
        assert_eq!(capture_value_profile(CaptureProfile{superweapon:true,..Default::default()},false),8);
        assert_eq!(capture_value_profile(CaptureProfile{produce_cash:true,..Default::default()},false),7);
        assert_eq!(capture_value_profile(CaptureProfile{produce_cash:true,..Default::default()},true),8);
        assert_eq!(capture_value_profile(CaptureProfile::default(),true),6);
        assert_eq!(capture_value_profile(CaptureProfile::default(),false),3);
        assert_eq!(built_capture_value_profile(CaptureProfile{superweapon:true,..Default::default()}),5);
        assert_eq!(built_capture_value_profile(CaptureProfile{resource_destination:true,..Default::default()}),4);
        assert_eq!(built_capture_value_profile(CaptureProfile{radar:true,..Default::default()}),3);
        assert_eq!(built_capture_value_profile(CaptureProfile{power_positive:true,..Default::default()}),2);
        assert_eq!(built_capture_value_profile(CaptureProfile::default()),0);
    }
    #[test]
    fn spyable_and_building_repairing_require_positive_current_facts(){
        assert!(spyable_positive(Ok(true)));
        assert!(!spyable_positive(Ok(false)));
        assert!(!spyable_positive(Err(Status::Unsupported)));
        assert!(!spyable_positive(Err(Status::Gone)));
        assert!(building_repairing_busy(Ok(true)));
        assert!(!building_repairing_busy(Ok(false)));
        assert!(!building_repairing_busy(Err(Status::Unsupported)));
        assert!(!building_repairing_busy(Err(Status::NotFound)));
    }
    #[test]
    fn sea_landing_projection_requires_live_own_carrier_complete_legal_shore(){
        use skylyn::ra2::runtime::mobility::shore::ShorePostProjection;
        use skylyn::ra2::runtime::front::rotation::Post;
        let actor=ActorId{session:1,native:30,incarnation:30};
        let drop=Post{cell:skylyn::ra2::CellKey(1+9+512*10),xy:(9,10)};
        let base=ShorePostProjection{actor,front:drop,water_zone:Some(3),
            front_connected:Some(true),posts:vec![drop],safe_posts:vec![drop],
            hazards_checked:true,complete:true};
        assert!(sea_landing_drop_allowed(true,&base,drop));
        assert!(!sea_landing_drop_allowed(false,&base,drop));
        assert!(!sea_landing_drop_allowed(true,&ShorePostProjection{complete:false,..base.clone()},drop));
        assert!(!sea_landing_drop_allowed(true,&ShorePostProjection{front_connected:None,..base.clone()},drop));
        assert!(!sea_landing_drop_allowed(true,&ShorePostProjection{front_connected:Some(false),..base.clone()},drop));
        assert!(!sea_landing_drop_allowed(true,&ShorePostProjection{hazards_checked:false,..base.clone()},drop));
        assert!(!sea_landing_drop_allowed(true,&ShorePostProjection{safe_posts:vec![],..base.clone()},drop));
        assert!(!sea_landing_drop_allowed(true,&base,Post{cell:skylyn::ra2::CellKey(0),xy:(0,0)}));
    }
    #[test]
    fn engineer_preference_uses_guards_structures_paths_and_native_rank(){
        let p=|x:u16,y:u16|Post{cell:skylyn::ra2::CellKey(0),xy:(x,y)};
        let from=p(10,10);
        let target=|raw:i64,kind:s::TargetKind,xy:(u16,u16)|s::Target{raw,ty:300,owner:1,
            at:p(xy.0,xy.1),hp:500,strength:1000,kind,own:None};
        let neutral=target(30,s::TargetKind::Capture,(20,10));
        let hostile=target(31,s::TargetKind::EnemyCapture,(20,10));
        let profile=CaptureProfile{factory:true,..Default::default()};
        // Path geometry matches native path_crosses: midpoint/radius true,
        // destination cell excluded from path crossing, cells behind false.
        assert!(engineer_path_crosses(&[(15,10)],from.xy,neutral.at.xy,3));
        assert!(engineer_path_crosses(&[(15,13)],from.xy,neutral.at.xy,3));
        assert!(!engineer_path_crosses(&[(15,14)],from.xy,neutral.at.xy,3));
        assert!(!engineer_path_crosses(&[(20,10)],from.xy,neutral.at.xy,4));
        assert!(!engineer_path_crosses(&[(6,10)],from.xy,neutral.at.xy,4));
        // Clear neutral and clear hostile are Some(risk0); a guard within 6
        // of target, on the walk (radius 3) or near a structure skirt (4)
        // makes neutral guarded(risk1) and rejects guarded hostile entirely.
        let clear=engineer_preference_from_profile(neutral,profile,from,false,&[],&[]).unwrap();
        assert_eq!((clear.risk,clear.value,clear.public_asset,clear.owned), (0,9,false,0));
        let clear_hostile=engineer_preference_from_profile(hostile,profile,from,false,&[],&[]).unwrap();
        assert_eq!((clear_hostile.risk,clear_hostile.owned),(0,1));
        assert!(engineer_preference_from_profile(hostile,profile,from,false,&[(20,16)],&[]).is_none());
        let near_guard=engineer_preference_from_profile(neutral,profile,from,false,&[(20,16)],&[]).unwrap();
        assert_eq!(near_guard.risk,1);
        let path_guard=engineer_preference_from_profile(neutral,profile,from,false,&[(15,11)],&[]).unwrap();
        assert_eq!(path_guard.risk,1);
        let behind=engineer_preference_from_profile(neutral,profile,from,false,&[(6,10)],&[]).unwrap();
        assert_eq!(behind.risk,0);
        let structure=engineer_preference_from_profile(neutral,profile,from,false,&[],&[(15,12)]).unwrap();
        assert_eq!(structure.risk,1);
        let far_structure=engineer_preference_from_profile(neutral,profile,from,false,&[],&[(2,2)]).unwrap();
        assert_eq!(far_structure.risk,0);
        // Lexicographic rank: risk dominates value, then higher value, public
        // asset, neutral ownership, smaller squared distance; hostile guarded
        // key sorts last. Clear capture outranks guarded high-value neutral.
        let pref=|risk,value,public_asset,owned,distance_sq,raw|EngineerPreference{
            risk,value,public_asset,owned,distance_sq,raw};
        let clear_low=engineer_capture_utility(pref(0,3,false,1,400,1));
        let clear_high=engineer_capture_utility(pref(0,9,false,1,400,2));
        let guarded_high=engineer_capture_utility(pref(1,9,false,0,100,3));
        assert!(clear_low>guarded_high,"clear ground ranks before guarded value");
        assert!(clear_high>clear_low&&clear_high<1_100_000);
        assert!(engineer_capture_utility(pref(0,5,true,1,100,4))
            >engineer_capture_utility(pref(0,5,false,0,100,5)));
        assert!(engineer_capture_utility(pref(0,5,false,0,100,6))
            >engineer_capture_utility(pref(0,5,false,1,100,7)));
        assert!(engineer_capture_utility(pref(0,5,false,0,100,8))
            >engineer_capture_utility(pref(0,5,false,0,400,8)));
        let disarm=target(40,s::TargetKind::Disarm,(20,10));
        let bridge=target(41,s::TargetKind::Bridge,(20,10));
        let repair=target(42,s::TargetKind::Repair,(20,10));
        let k_of=|t,guards:&[(u16,u16)],structures:&[(u16,u16)]|
            engineer_sort_key(t,from,None,0,false,guards,structures);
        assert!(k_of(disarm,&[],&[])<k_of(bridge,&[],&[]));
        assert!(k_of(bridge,&[],&[])<k_of(neutral,&[],&[]));
        assert!(k_of(neutral,&[],&[])<k_of(neutral,&[(15,10)],&[]));
        assert!(k_of(neutral,&[(15,10)],&[])<k_of(repair,&[],&[]));
        // Guard extraction only uses visible non-building contacts and
        // refuses an incomplete contact frame.
        let c=|id:i64,xy:(u16,u16),building:bool|m::Contact{id,ty:300,
            at:p(xy.0,xy.1),hp:100,domain:m::TargetDomain::Land,building};
        let frame=m::Frame{observed_at:1,complete:true,units:vec![],
            contacts:vec![c(1,(4,4),false),c(2,(8,8),true),c(3,(9,9),false)],
            ..Default::default()};
        assert_eq!(engineer_guard_cells(&frame),vec![(4,4),(9,9)]);
        assert!(engineer_guard_cells(&m::Frame{complete:false,..frame}).is_empty());
    }
    #[test]
    fn spy_context_flags_follow_native_truth_table_and_open_breach_needs_legal_facts(){
        // Base context value: open breach +4 only for steal classes 1..=5;
        // needed blackout +9 only for power(21); recent suppresses -5 unless
        // needed blackout is true.
        assert_eq!(spy_context_value(8,1,None,100,true,false),12);
        assert_eq!(spy_context_value(8,23,None,100,true,false),8);
        assert_eq!(spy_context_value(6,21,None,100,false,true),15);
        assert_eq!(spy_context_value(8,1,Some(0),100,false,false),3);
        assert_eq!(spy_context_value(8,1,Some(0),1900,false,false),8);
        assert_eq!(spy_context_value(6,21,Some(0),100,false,true),15);
        // L0 liquidity uses recovering_income and same recent suppression;
        // recovery bonus only purpose 23 and only with no recent <1800.
        let recovering=SpyContext{recovering_income:true,..Default::default()};
        assert_eq!(spy_target_score_profile_with(23,3000,Some(5000),100,10,recovering),12*100-30);
        let old_recent=SpyContext{recovering_income:true,recent:Some(0),..Default::default()};
        assert_eq!(spy_target_score_profile_with(23,3000,Some(5000),1000,10,old_recent),3*100-30);
        let blackout=SpyContext{needed_blackout:true,recent:Some(0),..Default::default()};
        assert_eq!(spy_target_score_profile_with(21,3000,Some(4000),100,10,blackout),15*100-30);
        let breach=SpyContext{open_breach:true,..Default::default()};
        assert_eq!(spy_target_score_profile_with(1,3000,Some(4000),100,10,breach),(8+4)*100-30);
        // Permanent class gate: observed true excludes only 1..=5; temporary
        // money/power remain candidates; Unknown/Err keeps legacy candidate.
        assert!(!spy_target_useful(0,None));
        assert!(spy_target_useful(1,None));
        assert!(spy_target_useful(1,Some(false)));
        assert!(!spy_target_useful(1,Some(true)));
        assert!(!spy_target_useful(3,Some(true)));
        assert!(spy_target_useful(21,Some(true)));
        assert!(spy_target_useful(23,Some(true)));
        // Open breach requires legal complete visible facts: three own combat
        // cells within 14, zero visible enemy contacts within 12, visible cell.
        assert!(spy_open_breach_from_counts(true,3,0,true));
        assert!(!spy_open_breach_from_counts(true,2,0,true));
        assert!(!spy_open_breach_from_counts(true,3,1,true));
        assert!(!spy_open_breach_from_counts(true,3,0,false));
        assert!(!spy_open_breach_from_counts(false,3,0,true));
        let p=|x:u16,y:u16|Post{cell:skylyn::ra2::CellKey(0),xy:(x,y)};
        let c=|id:i64,xy:(u16,u16)|m::Contact{id,ty:300,at:p(xy.0,xy.1),hp:100,
            domain:m::TargetDomain::Land,building:false};
        let own=[(5,10),(6,10),(7,16)];
        let quiet=m::Frame{observed_at:1,complete:true,units:vec![],
            contacts:vec![c(1,(30,30)),c(2,(20,20))],..Default::default()};
        assert!(spy_open_breach_for((10,10),&quiet,&own,true));
        let near=m::Frame{contacts:vec![c(3,(10,18))],..quiet.clone()};
        assert!(!spy_open_breach_for((10,10),&near,&own,true));
        let incomplete=m::Frame{complete:false,..quiet.clone()};
        assert!(!spy_open_breach_for((10,10),&incomplete,&own,true));
        let ctx=spy_context_for((10,10),&near,Some(&own),true);
        assert!(!ctx.open_breach&&!ctx.needed_blackout&&ctx.recent.is_none());
        assert!(spy_context_for((10,10),&quiet,Some(&own),true).open_breach);
        assert!(!spy_context_for((10,10),&quiet,None,true).open_breach);
        // HOOK-12H-SPY-OUTCOME-01: missing dynamic Host facts stay explicitly
        // Unknown/false and are never inferred from static mask/SpiedBy; only
        // permanent classes 1..=5 are excluded by an observed mask, while
        // repeatable money/power/radar/super effects remain candidates.
        let quiet=spy_context_for((10,10),&quiet,Some(&own),true);
        assert!(quiet.open_breach);
        assert!(quiet.recent.is_none());
        assert!(!quiet.needed_blackout);
        assert!(!quiet.recovering_income);
        assert!(spy_target_useful(21,Some(true)));
        assert!(spy_target_useful(22,Some(true)));
        assert!(spy_target_useful(23,Some(true)));
        assert!(!spy_target_useful(1,Some(true)));
    }
    #[test]
    fn f3_special_errand_facts_are_positive_only_and_mode_specific(){
        assert!(bomb_attachment_positive(true,Ok(true)));
        assert!(!bomb_attachment_positive(true,Ok(false)));
        assert!(!bomb_attachment_positive(true,Err(Status::Unsupported)));
        assert!(!bomb_attachment_positive(false,Ok(true)));
        assert!(c4_plantable_positive(true,Ok(true)));
        assert!(!c4_plantable_positive(true,Ok(false)));
        assert!(!c4_plantable_positive(false,Ok(true)));
        // Suicide/Ivan bomb errand: CanHurtBy(414) Ok(true) is primary; a
        // broken/Unsupported CanEngageBy(412) is tolerated, explicit
        // supported Ok(false) still refuses; old Host without CanHurtBy is
        // conservative. C4 PlantC4 still requires C4PlantableBy(413).
        assert!(errand_admission(ErrandKind::Suicide,true,Ok(true),true,Err(Status::Unsupported),false,Err(Status::Unsupported)));
        assert!(errand_admission(ErrandKind::Bomb,true,Ok(true),false,Err(Status::Unsupported),false,Err(Status::Unsupported)));
        assert!(errand_admission(ErrandKind::Suicide,true,Ok(true),true,Ok(true),false,Err(Status::Unsupported)));
        assert!(!errand_admission(ErrandKind::Suicide,false,Ok(true),true,Err(Status::Unsupported),true,Ok(true)));
        // Public hostile/live target gate: own/owner0/dead/strength-invalid refuse.
        assert!(errand_target_public(None,2,200,400));
        assert!(!errand_target_public(Some(ActorId{session:1,native:20,incarnation:20}),2,200,400));
        assert!(!errand_target_public(None,0,200,400));
        assert!(!errand_target_public(None,2,0,400));
        assert!(!errand_target_public(None,2,500,400));
        assert!(!errand_admission(ErrandKind::Suicide,true,Ok(false),true,Err(Status::Unsupported),true,Ok(true)));
        // Strict Attack admission: explicit supported CanEngageBy Ok(false)
        // refuses; Unsupported/Err/Gone/unavailable remain tolerated so broken
        // Host and out-of-range compatible approach are not blocked.
        assert!(!errand_admission(ErrandKind::Suicide,true,Ok(true),true,Ok(false),true,Ok(true)));
        assert!(errand_admission(ErrandKind::Suicide,true,Ok(true),true,Err(Status::Gone),true,Ok(true)));
        assert!(errand_admission(ErrandKind::Bomb,true,Ok(true),true,Err(Status::Unsupported),false,Err(Status::Unsupported)));
        assert!(errand_attack_admission_facts(true,Ok(true),true,Err(Status::Unsupported)));
        assert!(errand_attack_admission_facts(true,Ok(true),true,Err(Status::Gone)));
        assert!(errand_attack_admission_facts(true,Ok(true),false,Err(Status::Unsupported)));
        assert!(!errand_attack_admission_facts(true,Ok(true),true,Ok(false)));
        assert!(!errand_attack_admission_facts(true,Ok(false),true,Ok(true)));
        assert!(!errand_admission(ErrandKind::Bomb,true,Ok(false),true,Ok(true),false,Err(Status::Unsupported)));
        assert!(errand_admission(ErrandKind::C4,false,Err(Status::Unsupported),false,Err(Status::Unsupported),true,Ok(true)));
        assert!(!errand_admission(ErrandKind::C4,true,Ok(true),true,Ok(true),true,Ok(false)));
        assert!(!errand_admission(ErrandKind::C4,false,Err(Status::Unsupported),false,Err(Status::Unsupported),false,Err(Status::Unsupported)));
        // Ready approximation keeps positive-only CanEngageBy for own-target
        // Disarm compatibility; CanHurtBy must be available+Ok(true); when
        // CanFireAtBy(415)/CanEngageBy(412) are Unsupported or unavailable,
        // fall back to public own-only Ready/geometry (public_ready) instead
        // of rejecting; explicit Ok(false) from supported CanFireAtBy denies.
        assert!(errand_ready_pair(true,Ok(true),true,Ok(true),true,Ok(true),false));
        assert!(errand_ready_pair(true,Ok(true),true,Err(Status::Unsupported),true,Err(Status::Unsupported),true));
        assert!(!errand_ready_pair(true,Ok(true),true,Err(Status::Unsupported),true,Err(Status::Unsupported),false));
        assert!(errand_ready_pair(true,Ok(true),false,Err(Status::Unsupported),false,Err(Status::Unsupported),true));
        assert!(!errand_ready_pair(true,Ok(true),true,Ok(true),true,Ok(false),true));
        assert!(errand_ready_pair(true,Ok(true),true,Ok(false),true,Ok(true),true));
        assert!(!errand_ready_pair(true,Ok(false),true,Ok(true),true,Ok(true),true));
        assert!(!errand_ready_pair(false,Ok(true),true,Ok(true),true,Ok(true),true));
        assert!(own_ready_pair(true,Ok(true),true,Err(Status::Unsupported),true,Err(Status::Unsupported),true));
        assert!(!own_ready_pair(false,Ok(true),true,Ok(true),true,Ok(true),true));
        assert!(!own_ready_pair(true,Ok(false),true,Ok(true),true,Ok(true),true));
        assert!(own_ready_pair(true,Ok(true),true,Ok(false),true,Ok(true),true));
        assert!(!own_ready_pair(true,Ok(true),true,Ok(true),true,Ok(false),true));
    }
    #[test]
    fn f3_errand_blast_and_post_helpers_are_conservative(){
        // friends_clear excludes the source itself; any other own cell within
        // the blast radius (Chebyshev) refuses; distant friends are clear.
        let own=[(20i64,(10u16,10u16)),(21,(12,12)),(22,(30,30))];
        assert!(!errand_friends_clear(20,(10,10),8,&own));
        let far=[(20,(10,10)),(21,(30,30)),(22,(31,31))];
        assert!(errand_friends_clear(20,(10,10),8,&far));
        assert!(!errand_friends_clear(20,(10,10),8,&[(20,(10,10)),(21,(18,10))]));
        assert!(errand_friends_clear(20,(10,10),8,&[(20,(10,10)),(21,(19,10))]));
        // valuable requires Building/Vehicle and target cost >= max(2*attacker,500).
        assert!(errand_valuable_costs(200,500,true));
        assert!(errand_valuable_costs(200,499,true)==false);
        assert!(!errand_valuable_costs(300,599,true));
        assert!(errand_valuable_costs(300,600,true));
        assert!(!errand_valuable_costs(200,5000,false));
        assert!(!errand_valuable_costs(0,5000,true));
        // Bomb post safety: any visible enemy reach covering the target cell
        // (+1) refuses; far/zero-reach contacts leave it clear.
        let target=Post{cell:skylyn::ra2::CellKey(0),xy:(10,10)};
        let at=|x:u16,y:u16|Post{cell:skylyn::ra2::CellKey(0),xy:(x,y)};
        assert!(bomb_post_safe_from_reaches(target,&[]));
        assert!(bomb_post_safe_from_reaches(target,&[(at(30,30),6),(at(10,30),0)]));
        assert!(!bomb_post_safe_from_reaches(target,&[(at(10,17),6)]));
        assert!(bomb_post_safe_from_reaches(target,&[(at(10,18),6)]));
    }
    #[test]
    fn dynamic_lane_pending_targets_are_not_reoffered_to_other_actors(){
        let t1=s::Target{raw:91,ty:191,owner:2,at:Post{cell:skylyn::ra2::CellKey(1),xy:(9,10)},
            hp:200,strength:400,kind:s::TargetKind::Capture,own:None};
        let t2=s::Target{raw:92,..t1};
        assert!(target_is_pending(&[t1],t1));
        assert!(!target_is_pending(&[t1],t2));
        assert!(!target_is_pending(&[],t1));
        // Same raw but different type is not the same target identity.
        assert!(!target_is_pending(&[t1],s::Target{ty:192,..t1}));
    }
}
