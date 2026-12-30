//! Current native ground observations. Only the existing visible Front can
//! authorize a hostile reference. W10 additionally projects currently
//! visible projectiles through `adapter_facts::visible_projectiles()`: the
//! Host seat gate already limits that scan to own/allied/current-sight
//! bullets, and the projection reads only Cell/Type/ImpactCell/Homing. Aim
//! cells in fog or unsupported fields stay Unknown (never a landing claim).
use super::*;
use skylyn::ra2::{l0::combat::{WeaponMatch,FieldHealMatch,FieldHealerStatus},runtime::{
    front::{Contact,Front,Unit,rotation::Post,tactical::{Ring,Victim}},ground_ops as g}};
use skylyn::ra2::l0::tactical as l0_tactical;
use skylyn::ra2::runtime::mobility::reach::ReachResult;
use vera20k_sdk::Layer;
const FLOOR:i32=145_000;
// Bound the W15 warning zone list; if the legal catalog exceeds this,
/// retain its positive prefix and keep the review incomplete.
const STRIKE_MAX_ZONES:usize=16;


fn name(ty:i64)->Option<String>{aux_production::name(ty)}
fn flag(n:&str,k:&str)->Option<bool>{aux_production::flag(n,k,false)}
fn integer(n:&str,k:&str,default:i32)->Option<i32>{aux_production::integer(n,k,default)}
fn bool_prop(u:Techno,p:Prop)->Option<bool>{match client::get(u,p).ok()?{0=>Some(false),1=>Some(true),_=>None}}
fn intent(v:i64)->g::Intent{
    use g::Intent::*;
    if v==Mission::Guard as i64||v==Mission::AreaGuard as i64{Guard}
    else if v==Mission::Sleep as i64||v==255{Sleep}
    else if v==Mission::Move as i64{Move}
    else if v==Mission::AttackMove as i64{AttackMove}
    else if v==Mission::Attack as i64{Attack}
    else if v==Mission::Unload as i64{Transition}
    else{Other}
}
/// FACTS-02: positive own-only parasite/tank-bunker excludes ground pose/
/// evade/danger actors; Err/Unsupported stays Unknown (existing gates only).
fn own_risk(u:Techno)->bool{
    matches!(crate::adapter_facts::has_parasite(u),Ok(true))
        ||matches!(crate::adapter_facts::own_tank_bunker(u),Ok(Some(_)))
}
fn live_row(me:House,grant:Delegation,id:ActorId,ty:i64)->Option<g::Actor>{
    let u=Techno(id.native);
    if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1)
        ||client::get(u,Prop::Type)!=Ok(ty){return None;}
    if own_risk(u){return None;}
    // F32: new status withholding (EMP/Temporal/Operational=false or Berserk
    // uncertainty) excludes ground pose/guard/evade actors; old Host/Err/HIDDEN
    // stays Clear and falls back to the prior gates.
    if engagement::weapon_status_withholds(u){return None;}
    let at=Cell(client::get(u,Prop::Cell).ok()?);if at.0==NO_HANDLE{return None;}
    let hp=u16::try_from(client::get(u,Prop::HealthPercent).ok()?).ok()?.min(100)*10;
    if hp==0{return None;}
    let deployed=bool_prop(u,Prop::Deployed)?;
    let controllable=grant.allows_entity(Domain::Forces,grouped(u))&&unselected(u)
        &&client::get(u,Prop::IgnoreOrders)==Ok(0)&&client::get(u,Prop::PassengerCount)==Ok(0)
        &&client::get(u,Prop::Transport)==Ok(NO_HANDLE)&&client::get(u,Prop::Parasite)==Ok(NO_HANDLE)
        &&client::get(u,Prop::OnBridge)==Ok(0)
        &&client::get(u,Prop::Layer).is_ok_and(|v|v==Layer::Ground as i64||v==Layer::Surface as i64);
    let rank=client::get(u,Prop::Rank).ok()?;
    let pose_capable=pose_weapon(ty,rank).is_some();
    let elite=rank==2;
    let irreplaceable=name(ty).is_some_and(|n|rule(&n,"BuildLimit").and_then(|v|v.parse::<i32>().ok())==Some(1));
    Some(g::Actor{id,ty,at:Post{cell:CellKey(at.0),xy:(at.x(),at.y())},hp,
        mission:intent(client::get(u,Prop::Mission).ok()?),target:client::get(u,Prop::Target).ok()?,
        destination:client::get(u,Prop::Destination).ok()?,moving:bool_prop(u,Prop::Moving)?,
        deployed,controllable,pose_capable,deploy_target:None,quiet:false,elite,irreplaceable})
}

/// DR-12H-03 Guard field-heal legal projection (host-owned facts only).
///
/// Healer eligibility and target/armor/range/AG compatibility are delegated
/// to Specialist's `aux_production::field_healer_status` / `field_heal_weapon`
/// (which call L0 `field_healer_unit`/`field_heal_match`); raw negative damage
/// never becomes Healing here. Only current own actors and current visible
/// contacts/routes are read. This projection never authorizes an order by
/// itself: runtime `ground_ops::plan_guard_heals` and `start_guard_heal` recheck
/// current frame facts, quiet scene, Guard admission and authority.
fn guard_heal_actor(me:House,grant:Delegation,id:ActorId,ty:i64)->Option<g::GuardHealActor>{
    if client::get(Techno(id.native),Prop::Owner)!=Ok(me.0)
        ||client::get(Techno(id.native),Prop::OnMap)!=Ok(1)
        ||client::get(Techno(id.native),Prop::Type)!=Ok(ty){return None;}
    let u=Techno(id.native);
    if engagement::weapon_status_withholds(u){return None;}
    let at=Cell(client::get(u,Prop::Cell).ok()?);if at.0==NO_HANDLE{return None;}
    let hp=u16::try_from(client::get(u,Prop::HealthPercent).ok()?).ok()?.min(100)*10;
    if hp==0{return None;}
    let class=match client::get(TypeRef(ty),Prop::Category).ok()?{
        v if v==Category::Infantry as i64=>g::GuardUnitClass::Infantry,
        v if v==Category::Vehicle as i64=>g::GuardUnitClass::Vehicle,
        _=>return None,
    };
    let n=name(ty)?;
    let spawned=flag(&n,"Spawned")?;
    let speed=integer(&n,"Speed",0)?;
    let transport=client::get(u,Prop::Transport).ok()?;
    let inside_transport=transport!=NO_HANDLE;
    // Unknown/Err repair-service state is not treated as clear; skip this
    // actor rather than guess it is free for field healing.
    if crate::adapter_facts::repairing(u)!=Ok(false)||!matches!(crate::adapter_facts::repair_bay(u),Ok(None)){
        return None;
    }
    let controllable=grant.allows_entity(Domain::Forces,grouped(u))&&unselected(u)
        &&client::get(u,Prop::IgnoreOrders)==Ok(0)&&client::get(u,Prop::PassengerCount)==Ok(0)
        &&transport==NO_HANDLE&&client::get(u,Prop::Parasite)==Ok(NO_HANDLE)
        &&client::get(u,Prop::OnBridge)==Ok(0)
        &&client::get(u,Prop::Layer).is_ok_and(|v|v==Layer::Ground as i64||v==Layer::Surface as i64);
    let target=client::get(u,Prop::Target).ok()?;
    let destination=client::get(u,Prop::Destination).ok()?;
    let rank=client::get(u,Prop::Rank).ok()?;
    Some(g::GuardHealActor{actor:id,ty,at:Post{cell:CellKey(at.0),xy:(at.x(),at.y())},
        hp:Some(hp),class,own:true,controllable,in_service:false,inside_transport,
        repair_service:false,spawned,speed,elite:rank==2,
        has_attack_target:target!=NO_HANDLE&&target!=0,
        has_destination:destination!=NO_HANDLE&&destination!=0,
        reserved:false,retry_ready:true,safe_leg:false,enemy_can_hurt_near:true,
        weapons:Vec::new(),healer_status:Some(aux_production::field_healer_status(u,ty)),
        heal_targets:None})
}
fn guard_active_weapon_name(u:Techno)->Option<Option<String>>{
    let index=crate::adapter_facts::active_weapon(u).ok()?;
    if index<0{return Some(None);}
    let id=i32::try_from(index).ok()?;
    let mut buf=[0u8;128];
    let name=client::name_of(NameKind::Weapon,id,&mut buf).ok()?;
    if name.is_empty(){return None;}
    client::lookup(NameKind::Weapon,name).ok().filter(|v|*v==id).map(|_|Some(name.to_owned()))
}
fn guard_none_weapon_name(w:&str)->bool{w.is_empty()||w.eq_ignore_ascii_case("none")||w.eq_ignore_ascii_case("<none>")}
/// Candidate observed own weapon names for pair compatibility. This mirrors
/// aux_production's own-only dynamic/static slot enumeration so Front can call
/// the Specialist-owned `field_heal_weapon(gun,target_ty)` evaluator; all
/// Repair/Healing semantics remain in L0/aux_production, never duplicated here.
fn guard_observed_weapon_names(u:Techno,ty:i64)->Option<Vec<String>>{
    let n=name(ty)?;
    let category=client::get(TypeRef(ty),Prop::Category).ok()?;
    if category!=Category::Infantry as i64&&category!=Category::Vehicle as i64{return Some(Vec::new());}
    if flag(&n,"Gunner")?{return Some(guard_active_weapon_name(u)?.into_iter().collect());}
    if flag(&n,"MultiWeapon")?||flag(&n,"ClearAllWeapons")?{return None;}
    let rank=client::get(u,Prop::Rank).ok()?;
    if !matches!(rank,0..=2){return None;}
    let elite=rank==2;
    let mut names=Vec::new();
    if integer(&n,"TurretCount",0)?>0{
        let count=integer(&n,"WeaponCount",0)?;
        if !(0..=18).contains(&count){return None;}
        for i in 0..count{
            let mut weapon=rule(&n,&format!("Weapon{}",i+1))?;
            if elite{let e=rule(&n,&format!("EliteWeapon{}",i+1))?;if !guard_none_weapon_name(&e){weapon=e;}}
            if !guard_none_weapon_name(&weapon){names.push(weapon);}
        }
    }else{
        for (base,elite_key) in [("Primary","ElitePrimary"),("Secondary","EliteSecondary")]{
            let mut weapon=rule(&n,base)?;
            if elite{let e=rule(&n,elite_key)?;if !guard_none_weapon_name(&e){weapon=e;}}
            if !guard_none_weapon_name(&weapon){names.push(weapon);}
        }
    }
    Some(names)
}
fn guard_hazard_rows(front:&Front,ty:i64,floor:i32)->Option<Vec<(Post,i32)>>{
    let mut out=Vec::new();
    for c in &front.contacts{
        if client::budget_left()<floor{return None;}
        let mc=skylyn::ra2::runtime::mobility::Contact{id:c.target,ty:c.ty,
            at:Post{cell:c.cell,xy:c.xy},hp:c.hp,building:c.building,
            domain:skylyn::ra2::runtime::mobility::TargetDomain::Land};
        let radius=mobility::danger(mc,ty,false)?;
        if radius>0{out.push((Post{cell:c.cell,xy:c.xy},radius));}
    }
    Some(out)
}
fn guard_enemy_near(front:&Front,at:Post)->bool{
    front.contacts.iter().any(|c|{
        let dx=i64::from(at.xy.0.abs_diff(c.xy.0));
        let dy=i64::from(at.xy.1.abs_diff(c.xy.1));
        dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))<=36
    })
}
/// GuardAt approach-post projection. Only the eight cells adjacent to the
/// patient are considered; each must be public in-playfield, positively
/// reachable from the healer by legal DR-12H-04 known-ground reach, and
/// outside every current visible hazard envelope. Unknown/Err/budget-limited
/// cells are omitted, never guessed safe.
pub(super) fn guard_heal_posts(front:&Front,healer:&g::GuardHealActor,patient:&g::GuardHealActor,
    hazards:&[(Post,i32)])->Vec<g::GuardHealPost>
{
    use skylyn::ra2::runtime::mobility::reach::ReachResult;
    let mut out=Vec::new();
    for (dx,dy) in [(1i32,0),(-1,0),(0,1),(0,-1),(1,1),(-1,1),(1,-1),(-1,-1)]{
        if client::budget_left()<FLOOR+40_000{break;}
        let (Ok(x),Ok(y))=(u16::try_from(i32::from(patient.at.xy.0)+dx),
            u16::try_from(i32::from(patient.at.xy.1)+dy))else{continue;};
        let cell=Cell::at(x,y);
        if crate::adapter_facts::is_cell_in_playfield(cell)!=Ok(true){continue;}
        if !matches!(mobility::known_ground_reach_with_host(Techno(healer.actor.native),healer.ty,healer.at.xy,(x,y),FLOOR+40_000),
            ReachResult::Reachable{..}){continue;}
        let post=Post{cell:CellKey(cell.0),xy:(x,y)};
        if !mobility::risk_clear(post,post,hazards){continue;}
        let occupied=front.units.iter().filter(|u|u.id!=healer.actor
            && u.xy.0.abs_diff(x)<=1&&u.xy.1.abs_diff(y)<=1).count();
        out.push(g::GuardHealPost{cell:post,in_playfield:true,walkable:true,
            reachable_from_healer:true,safe:true,occupied:u16::try_from(occupied).unwrap_or(u16::MAX)});
    }
    out
}
fn project_guard_heal(me:House,grant:Delegation,out:&mut g::Frame,own:&[(ActorId,i64)],front:&Front,_now:u64){
    out.guard_heal.clear();out.guard_heal_posts.clear();
    if !front.complete||front.contacts.len()>24||client::budget_left()<FLOOR+90_000{return;}
    let mut raw=Vec::new();
    for &(id,ty) in own.iter().take(24){
        if raw.len()>=16||client::budget_left()<FLOOR+60_000{break;}
        if let Some(a)=guard_heal_actor(me,grant,id,ty){raw.push(a);}
    }
    if raw.is_empty(){return;}
    let mut hazards_by_ty:BTreeMap<i64,Option<Vec<(Post,i32)>>>=BTreeMap::new();
    for a in &mut raw{
        if !hazards_by_ty.contains_key(&a.ty){
            let h=guard_hazard_rows(front,a.ty,FLOOR+40_000);
            hazards_by_ty.insert(a.ty,h);
        }
        let Some(Some(h))=hazards_by_ty.get(&a.ty)else{a.safe_leg=false;a.enemy_can_hurt_near=true;continue;};
        a.safe_leg=mobility::risk_clear(a.at,a.at,h);
        a.enemy_can_hurt_near=guard_enemy_near(front,a.at);
    }
    let snapshot=raw.clone();
    let mut posts=Vec::new();
    let mut post_pairs=0usize;
    for (i,healer) in snapshot.iter().enumerate(){
        let mut targets=Vec::new();
        if healer.healer_status==Some(FieldHealerStatus::Eligible)
            && let Some(names)=guard_observed_weapon_names(Techno(healer.actor.native),healer.ty)
            && let Some(hazards)=hazards_by_ty.get(&healer.ty).and_then(|h|h.as_ref())
        {
            for patient in snapshot.iter(){
                if client::budget_left()<FLOOR+40_000{break;}
                if patient.actor==healer.actor||!patient.own
                    ||!matches!(patient.class,g::GuardUnitClass::Infantry|g::GuardUnitClass::Vehicle){continue;}
                let compatible=names.iter().any(|gun|
                    matches!(aux_production::field_heal_weapon(gun,patient.ty),Some(FieldHealMatch::Healing(_))));
                if !compatible||!mobility::risk_clear(healer.at,patient.at,hazards){continue;}
                targets.push(patient.actor);
                let dx=i64::from(healer.at.xy.0.abs_diff(patient.at.xy.0));
                let dy=i64::from(healer.at.xy.1.abs_diff(patient.at.xy.1));
                let near=dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))<=4;
                if !near&&post_pairs<8&&client::budget_left()>=FLOOR+50_000{
                    post_pairs+=1;
                    for p in guard_heal_posts(front,healer,patient,hazards){
                        if !posts.iter().any(|q:&g::GuardHealPost|q.cell.cell==p.cell.cell){posts.push(p);}
                    }
                }
            }
        }
        raw[i].heal_targets=Some(targets);
    }
    out.guard_heal=raw;out.guard_heal_posts=posts;
}
// Only ordinary infantry with a distinct direct deploy-fire slot. No
// radiation, area fire, suicide, garrison, vehicle conversion or special gun.
fn pose_weapon(ty:i64,rank:i64)->Option<String>{
    if client::get(TypeRef(ty),Prop::Category)!=Ok(Category::Infantry as i64)||!matches!(rank,0..=2){return None;}
    let n=name(ty)?;
    if !flag(&n,"Deployer")?||!flag(&n,"DeployFire")?||flag(&n,"DeployToFire")?
        ||flag(&n,"Suicide")?||flag(&n,"IsGattling")?||flag(&n,"Gunner")?||flag(&n,"C4")?
        ||!rule(&n,"DeploysInto")?.is_empty()||!rule(&n,"Enslaves")?.is_empty()
        ||!rule(&n,"Spawns")?.is_empty()||integer(&n,"TurretCount",0)?>0{return None;}
    let slot=integer(&n,"DeployFireWeapon",1)?;
    let (base,elite)=match slot{0=>("Primary","ElitePrimary"),1=>("Secondary","EliteSecondary"),_=>return None};
    let mut w=rule(&n,base)?;
    if rank==2{let q=rule(&n,elite)?;if !q.is_empty(){w=q;}}
    if w.is_empty()||flag(&w,"AreaFire")?||flag(&w,"Suicide")?||flag(&w,"Spawner")?
        ||integer(&w,"RadLevel",0)?>0{return None;}
    let wh=rule(&w,"Warhead")?;if wh.is_empty(){return None;}
    for k in ["MindControl","Temporal","IsLocomotor","Parasite","IvanBomb","BombDisarm"]{if flag(&wh,k)?{return None;}}
    let spread=rule(&wh,"CellSpread")?;
    if !spread.is_empty(){let v=spread.parse::<f64>().ok()?;if !v.is_finite()||!(0.0..=1.0).contains(&v){return None;}}
    Some(w)
}
fn deployed_ring(row:g::Actor,c:Contact)->Option<Ring>{
    let u=Techno(row.id.native);
    // F31: old DisableWeapons is module-only effective_stat; positive nonzero
    // is a known module block, but zero/Err never proves effective not-disabled
    // (Ares/Phobos disable missing). Do not use it as positive permission.
    if engagement::module_disable_blocks(client::get(u,Prop::DisableWeapons))||!engagement::type_ground(c.ty,c.building)?{return None;}
    let unit=name(row.ty)?;
    let capacity=integer(&unit,"Ammo",-1)?;
    if capacity>=0&&!client::get(u,Prop::Ammo).is_ok_and(|v|v>0){return None;}
    let w=pose_weapon(row.ty,client::get(u,Prop::Rank).ok()?)?;
    let WeaponMatch::Direct(q)=aux_production::direct_match(&w,c.ty,false)?else{return None;};
    let ring=Ring{minimum:q.minimum_range_leptons,maximum:q.range_leptons,volley:q.volley_milli,rate90:q.output90_milli};
    // F31: legacy range props are module-only effective_stat; use base authored
    // ring; native TargetInRange/CanFireAtTarget/fire-error remain final.
    engagement::adjusted(ring,engagement::base_range_mods(),false)
}
fn add_scene(row:&mut g::Actor,front:Option<&Front>,complete:bool){
    let Some(f)=front else{return;};
    row.quiet=complete&&f.complete&&f.contacts.iter().all(|c|distance(row.at.xy,c.xy)>12);
    if !row.pose_capable||row.deployed||!row.idle()||!row.controllable||row.hp<=600{return;}
    // A visible match may justify digging in even with incomplete distant
    // contacts. No target handle from cache, no speculative deployed shot.
    let origin=row.at.xy;
    for c in f.contacts.iter().copied().filter(|c|distance(origin,c.xy)<=10).take(12){
        if client::budget_left()<FLOOR{return;}
        if deployed_ring(*row,c).is_some_and(|r|r.contains(row.at.xy,c.xy)){
            row.deploy_target=Some(Victim{contact:c,ty:c.ty});return;
        }
    }
}
fn distance(a:(u16,u16),b:(u16,u16))->u16{a.0.abs_diff(b.0).max(a.1.abs_diff(b.1))}
fn cell_post(raw:i64)->Option<Post>{
    if raw<=0{return None;}
    let c=Cell(raw);
    Some(Post{cell:CellKey(raw),xy:(c.x(),c.y())})
}
/// Rule-side facts for a visible projectile type. Only the projectile's own
/// public rule section is consulted; missing/invalid Warhead/CellSpread is
/// Unknown. Arrival frames, damage and a foreign warhead projection are not
/// exposed by the Host yet, so they remain None rather than guessed.
fn parse_cell_spread(raw:&str)->Option<u16>{
    if raw.is_empty(){return Some(0);}
    raw.parse::<f64>().ok().filter(|v|v.is_finite()&&*v>=0.0&&*v<=u16::MAX as f64)
        .map(|v|v.floor() as u16)
}
fn warhead_cell_spread(warhead:TypeRef)->Option<u16>{
    let mut buf=[0u8;128];
    let name=client::name_of(NameKind::Warhead,warhead.id(),&mut buf).ok()?;
    let raw=rule(&name,"CellSpread")?;
    parse_cell_spread(&raw)
}
fn projectile_rule_facts(ty:i64)->(Option<u16>,Option<u32>,Option<i32>){
    let mut buf=[0u8;128];
    let Ok(name)=client::name_of(NameKind::Projectile,TypeRef(ty).id(),&mut buf)else{return (None,None,None);};
    let Some(warhead)=rule(name,"Warhead")else{return (None,None,None);};
    if warhead.is_empty(){return (None,None,None);}
    let Some(spread)=rule(&warhead,"CellSpread")else{return (None,None,None);};
    (parse_cell_spread(&spread),None,None)
}
/// F22 AP-OBS-04: normalized own-target primary incoming-shot projection.
/// All fields are optional in the raw candidate so missing/unknown/Err can
/// never be mistaken for a harmless zero/known fact. `Unknown` means the
/// incoming-shot read itself was incomplete/budget/Err (explicit partial).
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct IncomingShotCandidate{
    target_raw:i64,target_ty:i64,count:i64,
    min_frames:Option<i64>,damage:Option<i64>,spread:Option<u16>,
    impact:Option<(u16,u16)>,source:Option<i64>,projectile:Option<i64>,homing:Option<bool>,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum IncomingShotRead{Empty,Primary(IncomingShotCandidate),Unknown}
/// Pure target gate for own-target incoming-shot reads: only own live/on-map
/// objects may be queried; foreign/off-map/dead rows are skipped without any
/// property read, Err is Unknown (incomplete), never foreign/hidden access.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum IncomingTargetGate{OwnLive,Skip,Unknown}
fn incoming_target_gate(me:i64,owner:Result<i64,vera20k_sdk::Status>,
    on_map:Result<i64,vera20k_sdk::Status>,health:Result<i64,vera20k_sdk::Status>)->IncomingTargetGate{
    match(owner,on_map,health){
        (Ok(o),Ok(1),Ok(h)) if o==me&&h>0=>IncomingTargetGate::OwnLive,
        (Ok(o),Ok(_),Ok(_)) if o!=me=>IncomingTargetGate::Skip,
        (Ok(_),Ok(_),Ok(_))=>IncomingTargetGate::Skip,
        _=>IncomingTargetGate::Unknown,
    }
}
/// Pure merge of one normalized primary incoming shot into visible projectile
/// threats. Exact/consistent only: all primary fields (ETA/damage/warhead
/// spread/impact/homing/projectile raw) must be present/valid, projectile raw
/// must match an existing visible projectile row (never fabricate a current
/// position), and any existing threat field must agree. Returns false for
/// Unknown/incomplete/inconsistent without fabricating conflicting facts. For
/// a valid primary with multiple shots, retain the exact primary but return
/// false: caller sets ballistics_complete=false.
fn apply_incoming_shot_read(threats:&mut [g::ProjectileThreat],read:&IncomingShotRead)->bool{
    match read{
        IncomingShotRead::Empty=>true,
        IncomingShotRead::Unknown=>false,
        IncomingShotRead::Primary(c)=>{
            if c.target_raw<=0||c.target_ty<=0||c.count<=0{return false;}
            let Some(min_frames)=c.min_frames else{return false;};
            let Some(damage)=c.damage else{return false;};
            let Some(spread)=c.spread else{return false;};
            let Some(impact)=c.impact else{return false;};
            let Some(homing)=c.homing else{return false;};
            let Some(projectile)=c.projectile.filter(|&p|p>0) else{return false;};
            if c.source.is_some_and(|s|s<=0){return false;}
            if min_frames<0{return false;}
            let Ok(frames)=u32::try_from(min_frames)else{return false;};
            if damage<0{return false;}
            let Ok(damage)=i32::try_from(damage)else{return false;};
            let idx:Vec<usize>=threats.iter().enumerate()
                .filter(|(_,t)|t.id==projectile).map(|(i,_)|i).collect();
            if idx.is_empty(){return false;} // never fabricate current position
            for &i in &idx{
                let t=threats[i];
                if t.impact.is_some_and(|v|v!=impact)
                    ||t.homing.is_some_and(|v|v!=homing)
                    ||t.spread.is_some_and(|v|v!=spread)
                    ||t.frames.is_some_and(|v|v!=frames)
                    ||t.damage.is_some_and(|v|v!=damage){return false;}
            }
            for &i in &idx{
                let t=&mut threats[i];
                t.impact=Some(impact);t.homing=Some(homing);t.spread=Some(spread);
                t.frames=Some(frames);t.damage=Some(damage);
            }
            // The legacy tuple describes only the first-arriving projectile.
            // Keep its useful exact facts, but do not mark the incoming-shot
            // review complete when other target-correlated rows are unknown.
            c.count == 1
        }
    }
}
/// F22 source identity gate: Host hides foreign/allied source identities as
/// HIDDEN/Refused (wire 0 + Status::Refused) for own targets; that is a
/// normal public foreign-source shot, not an incomplete read, so map it to
/// source=None and continue consuming ETA/damage/warhead/impact/homing.
/// Other Err (Unsupported/Gone/etc.) remains incomplete Unknown.
fn incoming_source_handle(result:Result<Option<Techno>,vera20k_sdk::Status>)
    ->Result<Option<i64>,()>{
    match result{
        Ok(Some(t))=>Ok(Some(t.0)),
        Ok(None)=>Ok(None),
        Err(vera20k_sdk::Status::Refused)=>Ok(None),
        Err(_)=>Err(()),
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum IncomingAvailability{Legacy,Incomplete,Complete}
/// F23 P2: Count availability is the gate for new-Host detection. Old Host
/// (Count unavailable) keeps legacy behavior; if Count is available but any
/// required primary field availability is missing, return Incomplete rather
/// than silently falling back legacy (partial exposure must not look safe).
fn incoming_availability_gate(count:bool,min_frames:bool,damage:bool,warhead:bool,
    impact:bool,source:bool,projectile:bool,homing:bool)->IncomingAvailability{
    if !count{return IncomingAvailability::Legacy;}
    if !(min_frames&&damage&&warhead&&impact&&source&&projectile&&homing){
        return IncomingAvailability::Incomplete;
    }
    IncomingAvailability::Complete
}
fn incoming_shot_properties_available()->IncomingAvailability{
    incoming_availability_gate(crate::adapter_facts::incoming_shot_count_available(),
        crate::adapter_facts::incoming_shot_min_frames_available(),
        crate::adapter_facts::incoming_shot_damage_available(),
        crate::adapter_facts::incoming_shot_warhead_available(),
        crate::adapter_facts::incoming_shot_impact_cell_available(),
        crate::adapter_facts::incoming_shot_source_available(),
        crate::adapter_facts::incoming_shot_projectile_available(),
        crate::adapter_facts::incoming_shot_homing_available())
}
/// Read own-target primary incoming shots and merge exact facts into the
/// already-built visible projectile threats. Old Host (availability=false)
/// returns true with legacy semantics untouched; any new-Host target Err/
/// budget/truncation/unassociable projectile/unknown field returns false so
/// caller marks ballistics_complete=false (Unknown, never safe). Only own
/// census rows verified Owner==me/OnMap/Health>0 are ever queried; foreign/
/// hidden contacts are never passed to incoming_shot_* wrappers.
fn apply_own_incoming_shots(me:House,own:&[(ActorId,i64)],out:&mut g::Frame,floor:i32)->bool{
    use g::IncomingCoverage as C;
    let available=incoming_shot_properties_available();
    if available==IncomingAvailability::Legacy{return true;}
    let initial=if available==IncomingAvailability::Complete{C::Deferred}else{C::Unavailable};
    let mut coverage:std::collections::BTreeMap<_,_>=own.iter().map(|&(id,ty)|
        (id,g::IncomingTargetCoverage{ty,state:initial})).collect();
    if available==IncomingAvailability::Incomplete{
        out.incoming_coverage=Some(coverage);
        return false;
    }
    let mut complete=true;
    for &(id,ty) in own.iter(){
        if client::budget_left()<floor{complete=false;break;}
        let Some(entry)=coverage.get_mut(&id)else{complete=false;continue;};
        let u=Techno(id.native);
        match incoming_target_gate(me.0,client::get(u,Prop::Owner),
            client::get(u,Prop::OnMap),client::get(u,Prop::Health)){
            IncomingTargetGate::OwnLive=>{},
            IncomingTargetGate::Skip=>{entry.state=C::NotLive;continue;},
            IncomingTargetGate::Unknown=>{entry.state=C::Unavailable;complete=false;continue;},
        }
        let count=match crate::adapter_facts::incoming_shot_count(u){
            Ok(c) if c>=0=>c,
            _=>{entry.state=C::Unavailable;complete=false;continue;},
        };
        if count==0{entry.state=C::Empty;continue;}
        // A positive count without a correlated, valid row remains Partial.
        // This actor-local fact must not turn another actor's Empty into Unknown.
        entry.state=C::Partial;
        let fields=match crate::adapter_facts::incoming_shot_primary_fields(u){
            Ok(fields)=>fields,Err(_)=>{complete=false;continue;},
        };
        let min_frames=fields.min_frames;
        let damage=fields.damage;
        let spread=fields.warhead.and_then(warhead_cell_spread);
        let impact=fields.impact_cell.and_then(|cell|cell_post(cell.0)).map(|p|p.xy);
        let projectile=fields.projectile.map(|p|p.0);
        let homing=fields.homing;
        let source=match incoming_source_handle(crate::adapter_facts::incoming_shot_source(u)){
            Ok(source)=>source,
            Err(())=>{complete=false;continue;},
        };
        let read=IncomingShotRead::Primary(IncomingShotCandidate{
            target_raw:id.native,target_ty:ty,count,min_frames,damage,spread,
            impact,source,projectile,homing});
        if apply_incoming_shot_read(&mut out.projectiles,&read){
            entry.state=C::PrimaryComplete;
        }else{
            complete=false;
        }
    }
    out.incoming_coverage=Some(coverage);
    complete
}
/// Read the seat-visible projectile scan into the ground frame. Err leaves
/// the catalog incomplete (never an empty safe sky); a visible bullet with
/// unknown aim/homing stays an explicit Unknown in the pure L0 review.
fn project_projectiles(me:House,own:&[(ActorId,i64)],out:&mut g::Frame){
    out.projectile_catalog_complete=Some(false);
    // Keep a reserve for the legacy hazard review and host-vetted posts.
    // Reserve for live actor rows and the W10 native-vetted escape post
    // review. Do not exhaust the entire remainder fielding tuple reads.
    let reserve=FLOOR+90_000;
    if client::budget_left()<reserve.max(300_000){out.ballistics_complete=false;return;}
    match crate::adapter_facts::visible_projectiles(reserve){
        Ok((rows,mut complete))=>{
            let mut threats=Vec::with_capacity(rows.len());
            for v in rows{
                if v.raw<=0||v.ty==0{complete=false;continue;}
                let Some(pos)=cell_post(v.cell)else{complete=false;continue;};
                let impact=v.impact.and_then(cell_post).map(|p|p.xy);
                let (spread,frames,damage)=projectile_rule_facts(v.ty);
                threats.push(g::ProjectileThreat{id:v.raw,current:pos.xy,impact,homing:v.homing,
                    spread,frames,damage});
            }
            out.projectiles=threats;
            out.projectile_catalog_complete=Some(complete);
            out.ballistics_complete=complete;
            // AP-OBS-04: exact own-target primary incoming-shot facts refine
            // matching visible threats; incomplete/unknown/unassociable => false
            // (out.ballistics_complete=false, never a safe sky).
            if !apply_own_incoming_shots(me,own,out,reserve){
                out.ballistics_complete=false;
            }
        }
        Err(_)=>{out.projectiles.clear();out.ballistics_complete=false;}
    }
}
/// Public stock superweapon warning risk for one reviewed own target.
/// Covered only means a positive visible warning zone contains the target;
/// its ETA/severity stay Unknown (`partial`), and any incomplete/Err scan
/// makes every non-covered reviewed target explicitly Unknown, never safe.
fn strike_risk_at(out:&g::Frame, at:Post)->(bool,bool,bool){
    if !out.strikes_checked{return (false,false,false);}
    let covered=out.strikes.iter().any(|z|z.covers(at));
    if covered{return (true,true,!out.strikes_complete);}
    if !out.strikes_complete{return (false,true,true);}
    (false,false,false)
}
/// Consume the same current legal public warning catalog as maintenance.
/// Neither a local fog gap nor an empty complete public catalog is a hidden
/// threat claim; unsupported/short scans are still incomplete.
pub(super) fn project_strike_scan(out:&mut g::Frame,warnings:&maintenance::PublicStrikeScan){
    out.strikes_checked=true;
    out.strikes.clear();
    out.strikes_complete=warnings.complete&&warnings.warnings.len()<=STRIKE_MAX_ZONES;
    for warning in warnings.warnings.iter().take(STRIKE_MAX_ZONES){
        let (x,y)=warning.cell;
        let Some(p)=cell_post(Cell::at(x,y).0)else{out.strikes_complete=false;continue;};
        out.strikes.push(g::StrikeZone{center:p,kinds:warning.kinds,radius:warning.radius});
    }
}
/// Project warning/Unknown strike state into actor BallisticPlan records
/// consumed by runtime ground_ops (no speculative pose/evade) and front
/// engagement holds. Existing projectile plans are merged; any strike
/// coverage/Unknown clears move_to and records timing_unknown because no
/// public warning ETA or safe landing cell exists.
fn apply_strike_actor_risk(out:&mut g::Frame){
    if !out.strikes_checked{return;}
    let actors:Vec<(ActorId,i64,Post,bool)>=out.actors.iter().map(|a|(a.id,a.ty,a.at,a.deployed)).collect();
    for (id,ty,at,deployed) in actors{
        let (covered,partial,unknown)=strike_risk_at(out,at);
        if !(covered||partial||unknown){continue;}
        if let Some(p)=out.ballistic.iter_mut().find(|p|p.actor==id&&p.ty==ty&&p.at==at){
            p.covered=p.covered||covered;p.partial=p.partial||partial;p.unknown=p.unknown||unknown;
            p.timing_unknown=true;p.timely=None;p.move_to=None;
        }else{
            out.ballistic.push(g::BallisticPlan{actor:id,ty,at,covered,unknown,partial,guided:false,
                timing_unknown:true,timely:None,deadline:None,deployed,move_to:None});
        }
    }
    if !out.strikes_complete{
        for p in &mut out.ballistic{p.unknown=true;p.partial=true;p.timing_unknown=true;
            p.timely=None;p.move_to=None;}
    }
}
/// Stock strike receiver outcome is usable only on Ok(Some(known nonnegative))
/// or Ok(None) (no centre-hit estimate for this kind). Err/HIDDEN/unsupported
/// receiver stays Unknown; negative values are never treated as zero/safe.
fn strike_damage_outcome(r:Result<Option<i32>,vera20k_sdk::Status>)->(Option<i32>,bool){
    match r{
        Ok(Some(d)) if d>=0=>(Some(d),false),
        Ok(None)=>(None,false),
        _=>(None,true),
    }
}
/// Project own live buildings covered/possibly covered by currently visible
/// projectiles OR public superweapon warning zones, and Unknown when the
/// bounded warning scan is incomplete/Err. StrikeKind centre-hit damage and
/// raw centre-hit estimates are consumed per warned kind on
/// covered live own buildings; Err/HIDDEN receiver stays Unknown. Never
/// selects a sell/abandon action itself, never invents an ETA/hit/kill and
/// never emits an EvadeGround for a structure.
fn project_structures(out:&mut g::Frame,own:&[(ActorId,i64)]){
    out.strike_buildings.clear();
    let mut plans=Vec::new();
    let mut strike_rows=Vec::new();
    let projectile_review_needed=match out.projectile_catalog_complete{
        None=>out.ballistics_complete&&!out.projectiles.is_empty(),
        Some(complete)=>!complete||!out.projectiles.is_empty()
            ||out.incoming_coverage.as_ref().is_some_and(|rows|rows.values().any(|row|
                !matches!(row.state,g::IncomingCoverage::Empty|g::IncomingCoverage::PrimaryComplete))),
    };
    let strike_review_needed=out.strikes_checked&&(!out.strikes_complete||!out.strikes.is_empty());
    if !projectile_review_needed&&!strike_review_needed{return;}
    // Incomplete/Err warning scans must mark every reviewed building Unknown;
    // do not stop at the old projectile-only cap of 16 rows in that case.
    let cap=if out.strikes_checked&&!out.strikes_complete{48}else{16};
    for &(id,ty) in own.iter().take(48){
        if plans.len()>=cap||client::budget_left()<FLOOR{break;}
        if client::get(TypeRef(ty),Prop::Category)!=Ok(Category::Building as i64){continue;}
        let u=Techno(id.native);
        if client::get(u,Prop::OnMap)!=Ok(1){continue;}
        let Ok(raw)=client::get(u,Prop::Cell)else{continue;};
        let Some(at)=cell_post(raw)else{continue;};
        if !client::get(u,Prop::Health).is_ok_and(|hp|hp>0){continue;}
        let mut row=g::StructureRisk{id,ty,at,covered:false,partial:false,unknown:false,
            known_hits:0,unknown_near:0};
        if projectile_review_needed{
            if !out.ballistics_resolved_for(id,ty){row.unknown=true;row.partial=true;}
            // Positive observed geometry remains useful even when some other
            // target's tuple or the public catalog could not be resolved.
            let plan=l0_tactical::structure_plan(at.xy,&out.projectiles);
            row.covered=row.covered||plan.covered;row.partial=row.partial||plan.partial;row.unknown=row.unknown||plan.unknown;
            row.known_hits=row.known_hits.saturating_add(plan.known_hits);
            row.unknown_near=row.unknown_near.saturating_add(plan.unknown_near);
        }
        let (mut covered,mut partial,mut unknown)=strike_risk_at(out,at);
        if out.strikes_checked&&(covered||partial||unknown){
            let mut mask=0u8;
            for z in &out.strikes{if z.covers(at){mask|=z.kinds&0x07;}}
            let mut sr=g::StrikeBuildingRisk{id,ty,at,nuclear_damage:None,
                lightning_damage:None,dominator_damage:None,
                covered,partial,unknown};
            if covered&&mask!=0{
                if mask&1!=0{
                    let (d,bad)=strike_damage_outcome(crate::adapter_facts::strike_building_damage(u,1));
                    sr.nuclear_damage=d;if bad{unknown=true;}
                }
                if mask&2!=0{
                    let (d,bad)=strike_damage_outcome(crate::adapter_facts::strike_building_damage(u,2));
                    sr.lightning_damage=d;if bad{unknown=true;}
                }
                if mask&4!=0{
                    let (d,bad)=strike_damage_outcome(crate::adapter_facts::strike_building_damage(u,4));
                    sr.dominator_damage=d;if bad{unknown=true;}
                }
            }
            sr.covered=covered;sr.partial=partial;sr.unknown=unknown;
            strike_rows.push(sr);
        }
        if covered{row.covered=true;row.known_hits=row.known_hits.saturating_add(1);}
        if partial{row.partial=true;}
        if unknown{row.unknown=true;row.unknown_near=row.unknown_near.saturating_add(1);}
        if row.covered||row.partial||row.unknown{plans.push(row);}
    }
    out.structures=plans;
    out.strike_buildings=strike_rows;
}
fn unit_speed(ty:i64)->Option<i32>{
    let n=name(ty)?;
    let raw=integer(&n,"Speed",0)?;
    Some((raw.clamp(0,100)*256/100).min(255))
}
fn near_projectile(p:&g::ProjectileThreat,at:(u16,u16))->bool{
    distance(p.current,at)<=16||p.impact.is_some_and(|imp|
        distance(imp,at)<=16u16.max(p.spread.unwrap_or(0).saturating_add(4)))
}
#[cfg(test)]
#[test]
fn broad_public_blast_is_not_cut_off_by_watch_prefilter(){
    let p=g::ProjectileThreat{id:1,current:(100,100),impact:Some((30,30)),
        homing:Some(false),spread:Some(20),frames:Some(50),damage:Some(100)};
    assert!(near_projectile(&p,(50,30)));
    assert!(!near_projectile(&p,(60,30)));
}

// Rule envelope, independent of hidden native rank/immunity/target. Union of
// rookie and elite slots. Unsupported complex modes deny the whole review.
fn envelope(c:Contact)->Option<Option<g::Hazard>>{
    let n=name(c.ty)?;
    let occupied=integer(&n,"MaxNumberOccupants",0)?>0||flag(&n,"CanBeOccupied")?;
    if !engagement::type_ground(c.ty,c.building)?||integer(&n,"TurretCount",0)?>0
        ||integer(&n,"Passengers",0)?>0||flag(&n,"OpenTopped")?||flag(&n,"Gunner")?
        ||flag(&n,"IsGattling")?||!rule(&n,"Spawns")?.is_empty()||!rule(&n,"DeploysInto")?.is_empty()
        ||!rule(&n,"SuperWeapon")?.is_empty()||!rule(&n,"SuperWeapon2")?.is_empty(){return None;}
    let mut special=flag(&n,"Suicide")?||flag(&n,"C4")?;
    let mut radius=if special{3}else{0};
    // SDK occupied_reach (cells) is lawful for own or seen structures only;
    // an occupied structure without that witness stays Unknown and denies
    // the whole hazard review instead of being assumed harmless.
    if occupied{
        let reach=crate::adapter_facts::occupied_reach(Techno(c.target)).ok()?;
        if reach<=0{return None;}
        radius=radius.max(u16::try_from(reach).unwrap_or(u16::MAX));
    }
    for k in ["Primary","Secondary","ElitePrimary","EliteSecondary"]{
        let w=rule(&n,k)?;if w.is_empty(){continue;}
        if flag(&w,"Spawner")?{return None;}
        let wh=rule(&w,"Warhead")?;if wh.is_empty(){return None;}
        let mut unusual=flag(&w,"AreaFire")?||flag(&w,"Suicide")?||integer(&w,"RadLevel",0)?>0;
        for key in ["MindControl","Temporal","IsLocomotor","Parasite","IvanBomb"]{unusual|=flag(&wh,key)?;}
        let spread=rule(&wh,"CellSpread")?;
        let spread=if spread.is_empty(){0.0}else{spread.parse::<f64>().ok()?};
        if !spread.is_finite()||!(0.0..=16.0).contains(&spread){return None;}
        let range=client::get(aux_production::weapon(&w)?,Prop::Range).ok()?;
        if range<0||range>64*256{return None;}
        radius=radius.max(u16::try_from((range+255)/256).ok()?.saturating_add(spread.ceil() as u16).saturating_add(2));
        special|=unusual;
    }
    if radius==0{return Some(None);}
    Some(Some(g::Hazard{contact:c,radius,special}))
}
fn enemy_same(c:Contact)->bool{
    let u=Techno(c.target);
    client::get(u,Prop::Type)==Ok(c.ty)&&client::get(u,Prop::Cell)==Ok(c.cell.0)
        &&client::get(u,Prop::OnMap)==Ok(1)&&client::get(u,Prop::Health).is_ok_and(|hp|hp>0)
}
/// AP022 F10: own core/home/captured building sites from legal own rows and
/// currently visible mobile enemy contacts. Captured/Own asset guards only
/// use own ownership/type/cell/health facts and visible threats; no hidden
/// occupant, target or strength is read.
fn project_asset_sites(me:House,out:&mut g::Frame,own:&[(ActorId,i64)],front:&Front){
    use skylyn::ra2::l0::plan_policy::BuildPlanItem as Item;
    let mut sites=Vec::new();
    for &(id,ty) in own.iter().take(48){
        if sites.len()>=16||client::budget_left()<FLOOR{break;}
        if client::get(TypeRef(ty),Prop::Category)!=Ok(Category::Building as i64){continue;}
        let u=Techno(id.native);
        if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1)
            ||client::get(u,Prop::Type)!=Ok(ty){continue;}
        let raw=client::get(u,Prop::Cell).ok().unwrap_or(NO_HANDLE);
        if raw==NO_HANDLE{continue;}
        let hp=u16::try_from(client::get(u,Prop::HealthPercent).ok().unwrap_or(0)).unwrap_or(0).min(100)*10;
        if hp==0{continue;}
        let cell=Cell(raw);let at=Post{cell:CellKey(raw),xy:(cell.x(),cell.y())};
        let mut kind=match super::classify(TypeRef(ty)){
            Some(Role::Yard)=>g::AssetKind::Core,
            Some(Role::Building(Item::Tech))|Some(Role::Other)=>g::AssetKind::Captured,
            Some(Role::Building(_))=>g::AssetKind::Home,
            _=>continue,
        };
        if front.bases.contains(&at.xy){kind=g::AssetKind::Core;}
        let radius=match kind{g::AssetKind::Captured=>g::ASSET_GUARD_CAPTURED_THREAT_RADIUS,_=>g::ASSET_GUARD_CORE_RADIUS};
        let threatened=front.complete&&front.contacts.iter().any(|c|!c.building&&{
            let dx=i64::from(c.xy.0.abs_diff(at.xy.0));let dy=i64::from(c.xy.1.abs_diff(at.xy.1));
            dx*dx+dy*dy<=i64::from(radius)*i64::from(radius)
        });
        sites.push(g::AssetSite{id,ty,at,hp,kind,threatened});
    }
    sites.sort_by_key(|s|{
        let pri=match s.kind{g::AssetKind::Core=>0,g::AssetKind::Captured=>1,g::AssetKind::Home=>2};
        (pri,!s.threatened,s.hp,s.id)
    });
    out.asset_sites=sites;
}
/// AP022 F11: legal own bunker entry/installed projection. BunkerEntryAvailable
/// (364) is an existential own-actor witness; the exact enter_site is resolved
/// by the Host pair BunkerEntryBy(405) queried per own Bunker= site and only
/// Ok(true) is accepted. Multi-site own censuses are therefore supported
/// (nearest useful positively-confirmed site wins); old Host/Copilot without
/// BunkerEntryBy, Unsupported/Err, or unknown/negative answers expose no
/// enter_site and never guess. Installed links require own TankBunker(348)
/// and, when available, reciprocal OwnBunkerContact(394). Old Host/Err/
/// Unsupported stays false/None (never fabricated).
/// Pure F11 selection over positively confirmed BunkerEntryBy(405) own sites.
/// Only candidates whose confirmed callback returns true are considered;
/// ones with useful post equipment at the site win over remote/non-useful
/// sites, then nearest actor distance, then stable site id. Errs/Unsupported/
/// unknown are filtered by the caller (Ok(true) only).
fn choose_bunker_enter_site(sites:&[g::BunkerSite],actor_at:Post,
    useful_at:&dyn Fn(Post)->bool,mut confirmed:impl FnMut(&g::BunkerSite)->bool,
    mut budget_ok:impl FnMut()->bool)->Option<g::BunkerSite>{
    let mut best:Option<((bool,u16,i64),g::BunkerSite)>=None;
    for &site in sites{
        if !budget_ok(){break;}
        if !confirmed(&site){continue;}
        let score=(!useful_at(site.at),distance(actor_at.xy,site.at.xy),site.id.native);
        if best.as_ref().is_none_or(|(old,_)|score<*old){best=Some((score,site));}
    }
    best.map(|(_,site)|site)
}
fn project_bunkers(me:House,grant:Delegation,out:&mut g::Frame,own:&[(ActorId,i64)],front:&Front){
    if client::budget_left()<FLOOR+60_000{return;}
    let mut sites=Vec::new();
    let mut own_buildings=Vec::new();
    for &(id,ty) in own.iter().take(48){
        if client::budget_left()<FLOOR{break;}
        if client::get(TypeRef(ty),Prop::Category)!=Ok(Category::Building as i64){continue;}
        let u=Techno(id.native);
        if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1)
            ||client::get(u,Prop::Type)!=Ok(ty){continue;}
        let raw=client::get(u,Prop::Cell).ok().unwrap_or(NO_HANDLE);
        if raw==NO_HANDLE{continue;}
        let cell=Cell(raw);let at=Post{cell:CellKey(raw),xy:(cell.x(),cell.y())};
        own_buildings.push(at.xy);
        if sites.len()>=8{continue;}
        let Some(n)=name(ty)else{continue;};
        if flag(&n,"Bunker")!=Some(true){continue;}
        let hp=u16::try_from(client::get(u,Prop::HealthPercent).ok().unwrap_or(0)).unwrap_or(0).min(100)*10;
        if hp==0{continue;}
        if client::get(u,Prop::UnderConstruction).ok().is_some_and(|v|v!=0){continue;}
        let mission=client::get(u,Prop::Mission).ok().unwrap_or(-1);
        if mission==Mission::Construction as i64||mission==Mission::Selling as i64{continue;}
        sites.push(g::BunkerSite{id,ty,at,hp});
    }
    let live_front=front.complete&&front.contacts.iter().any(|c|!c.building);
    let useful_at=|at:Post|{
        front.complete&&(front.contacts.iter().any(|c|!c.building&&distance(c.xy,at.xy)<=16)
            ||own_buildings.iter().any(|&xy|distance(at.xy,xy)<=12))
    };
    for &(id,ty) in own.iter().take(48){
        if out.bunkers.len()>=16||client::budget_left()<FLOOR{break;}
        if client::get(TypeRef(ty),Prop::Category)!=Ok(Category::Vehicle as i64){continue;}
        let u=Techno(id.native);
        if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1)
            ||client::get(u,Prop::Type)!=Ok(ty){continue;}
        let hp=u16::try_from(client::get(u,Prop::HealthPercent).ok().unwrap_or(0)).unwrap_or(0).min(100)*10;
        if hp==0{continue;}
        let raw=client::get(u,Prop::Cell).ok().unwrap_or(NO_HANDLE);
        if raw==NO_HANDLE{continue;}
        let cell=Cell(raw);let at=Post{cell:CellKey(raw),xy:(cell.x(),cell.y())};
        if client::get(u,Prop::Parasite)!=Ok(NO_HANDLE)||client::get(u,Prop::Transport)!=Ok(NO_HANDLE)
            ||client::get(u,Prop::OnBridge)!=Ok(0)||matches!(crate::adapter_facts::has_parasite(u),Ok(true)){continue;}
        let installed_raw=client::get(u,Prop(348)).ok().unwrap_or(0);
        let mut installed=if installed_raw>0{sites.iter().find(|s|s.id.native==installed_raw).copied()}else{None};
        if let Some(site)=installed&&crate::adapter_facts::own_bunker_contact_by_available()
            &&crate::adapter_facts::own_bunker_contact_by(u,Techno(site.id.native))!=Ok(true){installed=None;}
        let controllable=grant.allows_entity(Domain::Forces,grouped(u))&&unselected(u)
            &&client::get(u,Prop::IgnoreOrders)==Ok(0)&&client::get(u,Prop::PassengerCount)==Ok(0)
            &&client::get(u,Prop::Layer).is_ok_and(|v|v==Layer::Ground as i64||v==Layer::Surface as i64)
            &&!engagement::weapon_status_withholds(u);
        let moving=bool_prop(u,Prop::Moving).unwrap_or(false);
        let target=client::get(u,Prop::Target).ok().unwrap_or(NO_HANDLE);
        let destination=client::get(u,Prop::Destination).ok().unwrap_or(NO_HANDLE);
        let entry_available=installed.is_none()&&crate::adapter_facts::bunker_entry_available(u)==Ok(true);
        // Exact per-site pair admission: only Ok(true) from BunkerEntryBy(405)
        // for this own actor + own site is positive; unavailability/Err/unknown
        // never guesses. Multi-site censuses now resolve the best confirmed site.
        let enter_site=if entry_available&&crate::adapter_facts::bunker_entry_by_available(){
            choose_bunker_enter_site(&sites,at,&useful_at,
                |site|crate::adapter_facts::bunker_entry_by(u,Techno(site.id.native))==Ok(true),
                ||client::budget_left()>=FLOOR)
        }else{None};
        let useful=installed.map(|s|useful_at(s.at)).or_else(||enter_site.map(|s|useful_at(s.at))).unwrap_or(false);
        out.bunkers.push(g::BunkerActor{id,ty,at,hp,controllable,moving,target,destination,
            installed,enter_site,entry_available,useful,live_front});
    }
}
fn xy_post(x:u16,y:u16)->Post{mobility::post(Cell::at(x,y))}
fn wall_foundation(ty:i64)->Option<(u16,u16)>{
    let n=name(ty)?;let s=rule(&n,"Foundation")?.to_ascii_lowercase();
    if s.is_empty(){return None;}
    let (w,h)=s.split_once('x')?;let (w,h):(u16,u16)=(w.parse().ok()?,h.parse().ok()?);
    ((1..=4).contains(&w)&&(1..=4).contains(&h)).then_some((w,h))
}
fn wall_weapon_ranges(actor:Techno,ty:i64)->Option<Vec<(i32,i32)>>{
    let n=name(ty)?;let rank=client::get(actor,Prop::Rank).ok()?;let mut out=Vec::new();
    for (base,elite) in [("Primary","ElitePrimary"),("Secondary","EliteSecondary")]{
        let mut g=rule(&n,base)?;
        if rank==2{let e=rule(&n,elite)?;if !e.is_empty(){g=e;}}
        if g.is_empty()||flag(&g,"NeverUse")==Some(true){continue;}
        let Some(w)=aux_production::weapon(&g)else{continue;};
        if client::get(w,Prop::Damage).ok().unwrap_or(0)<=0{continue;}
        let wh=rule(&g,"Warhead")?;if wh.is_empty(){continue;}
        let wall=flag(&wh,"Wall")==Some(true)||flag(&wh,"WallAbsoluteDestroyer")==Some(true);
        if !wall{continue;}
        let range=i32::try_from(client::get(w,Prop::Range).ok().unwrap_or(0)).ok()?;
        if range<=0{continue;}
        let minimum=i32::try_from(client::get(w,Prop::MinimumRange).ok().unwrap_or(0).max(0)).ok()?;
        out.push((minimum,range));
    }
    Some(out)
}
fn within_wall_annulus(post:(u16,u16),wall:(u16,u16),minimum:i32,range:i32)->bool{
    if range<=0{return false;}
    let dx=i64::from(post.0)-i64::from(wall.0);let dy=i64::from(post.1)-i64::from(wall.1);
    let d=dx*dx*256*256+dy*dy*256*256;
    let inner=i64::from(minimum.max(0));let outer=i64::from(range);
    d>inner*inner&&d<=outer*outer
}
fn wall_post_known(actor_ty:i64,x:u16,y:u16)->bool{
    if client::budget_left()<FLOOR{return false;}
    let c=Cell::at(x,y);
    if crate::adapter_facts::is_cell_in_playfield(c)!=Ok(true)||client::get(c,Prop::Revealed)!=Ok(1){return false;}
    let Some((_z,pass))=front::ground(TypeRef(actor_ty))else{return false;};
    client::get(c,pass)==Ok(1)&&client::get(c,Prop::Passable_Foot)==Ok(1)
        &&client::get(c,Prop::Obstructed)==Ok(0)&&client::get(c,Prop::BridgeDeck)==Ok(0)
}
/// F16 visible wall breach projection. Requires adapter_facts wall_at available
/// (old Host false => Unknown/no plan), currently visible enemy building with
/// explicit Foundation rule, every immediate perimeter cell a currently visible
/// wall overlay (Err/HIDDEN aborts; no fog wall read), at least one non-own wall,
/// an own armed ground shooter with a Wall/WallAbsoluteDestroyer warhead whose
/// minimum/range leptons annulus contains a known visible walkable outside post,
/// positive reach (Host CanReachBy/Guest) and clear visible-threat risk. Fully
/// bounded; unknown cells never become walls, path or safe posts.
/// F23b ABI-431 wall upper-damage nibble gate. Only an available new Host,
/// a verified currently visible wall cell (WallAt true, legal WallOwner), and
/// exact 0..=15 stage is evidence; old Host/Unsupported/HIDDEN/Err/out-of-range
/// stays None (Unknown), never fabricated as 0 or progress. This is breach
/// progress only, never wall HP/max stage/hit guarantee.
fn wall_upper_damage_fact(visible_wall:bool,available:bool,budget_ok:bool,
    result:Result<u8,vera20k_sdk::Status>)->Option<u8>{
    if !visible_wall||!available||!budget_ok{return None;}
    match result{Ok(level) if level<=15=>Some(level),_=>None}
}
fn project_wall_breach(me:House,out:&mut g::Frame,front:&Front){
    if !crate::adapter_facts::wall_at_available()||client::budget_left()<FLOOR+120_000||!front.complete{return;}
    let mut targets:Vec<Contact>=front.contacts.iter().copied()
        .filter(|c|c.building&&c.target!=NO_HANDLE&&c.ty!=NO_HANDLE&&c.hp>0).collect();
    // Bounded target scan is not a complete absence proof when more than two
    // visible buildings exist: leave wall_breach_checked=false (Unknown).
    if targets.len()>2{return;}
    targets.sort_by_key(|c|(front.bases.iter().map(|&b|distance(b,c.xy)).min().unwrap_or(u16::MAX),c.target));
    // Every visible ground unit must be represented in out.actors so that an
    // empty shooter list is a complete proof only when no actor was omitted by
    // the bounded actor projection.
    if front.units.iter().filter(|u|front::ground(TypeRef(u.ty)).is_some())
        .any(|u|!out.actors.iter().any(|a|a.id==u.id&&a.ty==u.ty)){return;}
    let mut shooters:Vec<g::Actor>=out.actors.iter().copied().filter(|a|a.controllable
        &&!a.deployed&&!a.moving&&front::ground(TypeRef(a.ty)).is_some()).collect();
    if targets.is_empty()||shooters.is_empty(){out.wall_breach_checked=true;return;}
    shooters.sort_by_key(|a|(distance(a.at.xy,targets[0].xy),a.id));
    if shooters.len()>4{return;}
    let mut planned=false;
    for target in targets{
        // Missing explicit Foundation is Unknown geometry, not a negative wall fact.
        let Some(size)=wall_foundation(target.ty)else{return;};
        let origin=(target.xy.0,target.xy.1);
        let perimeter=skylyn::ra2::l0::walls::perimeter(origin,size);
        if perimeter.is_empty(){return;}
        let mut nonown=Vec::new();let mut closed=true;let mut uncertain=false;
        for &(x,y) in &perimeter{
            if client::budget_left()<FLOOR+80_000{return;}
            let c=Cell::at(x,y);
            let Ok(is_wall)=crate::adapter_facts::wall_at(c)else{uncertain=true;break;};
            if !is_wall{closed=false;break;}
            let Ok(owner)=crate::adapter_facts::wall_owner(c)else{uncertain=true;break;};
            let hostile=match owner{Some(h)=>h.0!=me.0,None=>true};
            if hostile{nonown.push((x,y));}
        }
        if uncertain{return;}
        if !closed||nonown.is_empty(){continue;}
        if nonown.len()>8{return;}
        nonown.sort_by_key(|&(x,y)|(skylyn::ra2::l0::walls::cell_distance(origin,(x,y)),(x,y)));
        shooters.sort_by_key(|a|(distance(a.at.xy,target.xy),a.id));
        let mut best:Option<((u16,u16,ActorId,(u16,u16),(u16,u16)),g::WallBreachPlan)>=None;
        let mut reach_calls=0usize;
        'shooters: for a in shooters.iter().take(4){
            let mut h=Vec::new();let mut hazard_unknown=false;
            for c in front.contacts.iter(){
                if client::budget_left()<FLOOR{return;}
                let mc=skylyn::ra2::runtime::mobility::Contact{id:c.target,ty:c.ty,
                    at:mobility::post(Cell::at(c.xy.0,c.xy.1)),hp:c.hp,
                    domain:skylyn::ra2::runtime::mobility::TargetDomain::Land,building:c.building};
                match mobility::danger(mc,a.ty,false){
                    Some(r) if r>0=>h.push((mobility::post(Cell::at(c.xy.0,c.xy.1)),r)),
                    Some(_)=>{},
                    None=>{hazard_unknown=true;break;}
                }
            }
            if hazard_unknown{return;}
            let Some(ranges)=wall_weapon_ranges(Techno(a.id.native),a.ty)else{return;};
            if ranges.is_empty(){continue;}
            'walls: for &(wx,wy) in &nonown{
                let wall_xy=(wx,wy);
                for radius in [1i32,2,3,4,6]{
                    for (dx,dy) in [(0i32,-1),(1,0),(0,1),(-1,0),(1,-1),(1,1),(-1,1),(-1,-1)]{
                        let (Ok(px),Ok(py))=(u16::try_from(i32::from(wx)+dx*radius),
                            u16::try_from(i32::from(wy)+dy*radius))else{continue;};
                        if client::budget_left()<FLOOR{return;}
                        if !wall_post_known(a.ty,px,py){continue;}
                        let post_xy=(px,py);
                        let Some(&(minimum,range))=ranges.iter().find(|&&(lo,hi)|
                            within_wall_annulus(post_xy,wall_xy,lo,hi))else{continue;};
                        let post=xy_post(px,py);
                        if !mobility::risk_clear(a.at,post,&h)||!mobility::risk_clear(post,post,&h){continue;}
                        if reach_calls>=12{return;}
                        if client::budget_left()<FLOOR+40_000{return;}
                        reach_calls+=1;
                        let reached=mobility::known_ground_reach_with_host(Techno(a.id.native),a.ty,
                            a.at.xy,post_xy,FLOOR+40_000);
                        match reached{
                            ReachResult::Reachable{..}=>{},
                            ReachResult::Unreachable=>continue,
                            ReachResult::Unknown(_)=>return,
                        }
                        let score=(distance(a.at.xy,post_xy),distance(post_xy,target.xy),a.id,wall_xy,post_xy);
                        let plan=g::WallBreachPlan{actor:a.id,ty:a.ty,at:a.at,target:target.target,
                            target_ty:target.ty,target_at:xy_post(target.xy.0,target.xy.1),
                            wall:xy_post(wx,wy),post,minimum_range:minimum,range,wall_damage:None};
                        if best.as_ref().is_none_or(|(old,_)|score<*old){best=Some((score,plan));}
                    }
                }
            }
            let _=reach_calls;
        }
        if let Some((_,mut plan))=best{
            // Read the damage nibble once for the chosen exact wall cell. Re-verify
            // current visible WallAt/WallOwner immediately before the read; any
            // failure/budget shortage/availability=false leaves None (Unknown).
            let cell=Cell::at(plan.wall.xy.0,plan.wall.xy.1);
            plan.wall_damage=if crate::adapter_facts::wall_upper_damage_available(){
                let budget_ok=client::budget_left()>=FLOOR+20_000;
                let wall_ok=budget_ok&&matches!(crate::adapter_facts::wall_at(cell),Ok(true));
                let owner_ok=wall_ok&&matches!(crate::adapter_facts::wall_owner(cell),
                    Ok(owner) if owner.is_none_or(|h|h.0!=me.0));
                if wall_ok&&owner_ok{wall_upper_damage_fact(true,true,budget_ok,
                    crate::adapter_facts::wall_upper_damage(cell))}else{None}
            }else{None};
            out.wall_breach.push(plan);planned=true;break;
        }
    }
    // A projected plan may leave another pending target unassessed in this
    // bounded scan; only a complete no-plan scan proves absence/removal.
    if !planned{out.wall_breach_checked=true;}
}
const RING_PERIMETER_STRUCTURES:usize=4;
/// F23 P2: ABI-417 query bounds the protected-structure viewpoint scan to 4;
/// any overflow marks RingClearFacts incomplete (never silent partial coverage).
fn ring_perimeter_truncated(structures:usize)->bool{structures>RING_PERIMETER_STRUCTURES}
/// Pure F21 ABI-417 reading outcome for own-building perimeter rows. Old Host
/// (availability=false) stays Unavailable so existing ring geometry remains;
/// Err/bounded-page failure is Incomplete (never absence); Complete carries
/// only positive visible walkable perimeter cells.
#[derive(Clone,Debug,PartialEq,Eq)]
enum PerimeterRowsRead{Unavailable,Incomplete,Complete(Vec<(u16,u16)>)}
fn perimeter_rows_read(available:bool,rows:Result<Vec<i64>,()>)->PerimeterRowsRead{
    if !available{return PerimeterRowsRead::Unavailable;}
    match rows{
        Err(_)=>PerimeterRowsRead::Incomplete,
        Ok(rows)=>PerimeterRowsRead::Complete(rows.into_iter().filter(|&r|r!=NO_HANDLE)
            .map(|r|{let c=Cell(r);(c.x(),c.y())}).collect()),
    }
}
/// Bounded ABI-417 query for one own live protected structure viewpoint;
/// returns partial/empty/Err as Incomplete, never as negative proof.
fn building_perimeter_cells(structure_raw:i64,origin:(u16,u16),floor:i32)->PerimeterRowsRead{
    let available=crate::adapter_facts::building_perimeter_rows_available();
    if !available{return PerimeterRowsRead::Unavailable;}
    if client::budget_left()<floor{return PerimeterRowsRead::Incomplete;}
    let query=Find::cells().near(Cell::at(origin.0,origin.1),8*256)
        .viewed_by_object(Techno(structure_raw)).building_perimeter_rows();
    let rows=pages::<32>(query,4).complete().map_err(|_| ());
    perimeter_rows_read(available,rows)
}
/// F18 own wall-ring clear projection. Protected own buildings (explicit
/// Foundation + ProtectWithWall rule) define planned_ring; own orderable ground
/// units standing on the ring are candidates; only local known visible
/// walkable/wall cells are projected (Unknown omitted, never invented).
fn project_ring_clear(me:House,grant:Delegation,out:&mut g::Frame,own:&[(ActorId,i64)],front:&Front){
    if !grant.forces||!crate::adapter_facts::wall_at_available()||client::budget_left()<FLOOR+100_000||!front.complete{return;}
    use skylyn::ra2::l0::plan_policy::BuildPlanItem as Item;
    let mut structures=Vec::new();let mut occupied_founds=std::collections::BTreeSet::new();
    let mut refineries=0usize;let mut harvesters=0usize;let mut occupied=std::collections::BTreeSet::new();
    for &(id,ty) in own.iter().take(48){
        if client::budget_left()<FLOOR{return;}
        let cat=client::get(TypeRef(ty),Prop::Category).ok();
        if cat==Some(Category::Building as i64){
            let u=Techno(id.native);
            if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1)||client::get(u,Prop::Type)!=Ok(ty){continue;}
            if !client::get(u,Prop::Health).is_ok_and(|h|h>0){continue;}
            let raw=client::get(u,Prop::Cell).ok().unwrap_or(NO_HANDLE);if raw==NO_HANDLE{continue;}
            let c=Cell(raw);let origin=(c.x(),c.y());
            occupied.insert(origin);
            let Some(size)=wall_foundation(ty)else{continue;};
            for dx in 0..size.0{for dy in 0..size.1{
                if let (Some(x),Some(y))=(origin.0.checked_add(dx),origin.1.checked_add(dy)){
                    occupied_founds.insert((x,y));occupied.insert((x,y));
                }
            }}
            if matches!(super::classify(TypeRef(ty)),Some(Role::Building(Item::Refinery))){refineries+=1;}
            let Some(n)=name(ty)else{continue;};
            if flag(&n,"ProtectWithWall")==Some(true){
                structures.push(skylyn::ra2::l0::walls::ProtectedStructure{entity:id.native as u64,
                    cell:origin,foundation:size,is_building:true,protect_with_wall:true});
            }
        }else if cat==Some(Category::Vehicle as i64){
            if let Some(n)=name(ty){
                if flag(&n,"Harvester")==Some(true)||flag(&n,"ResourceGatherer")==Some(true){harvesters+=1;}
            }
        }
    }
    let Some((centre,ring))=skylyn::ra2::l0::walls::planned_ring(&structures,&occupied_founds)else{return;};
    if ring.is_empty(){return;}
    let ring_set:std::collections::BTreeSet<_>=ring.iter().copied().collect();
    // F21 ABI-417: positive own-structure perimeter rows are an additional
    // visible-walkable witness only after the same wall/owner/passable/risk
    // rechecks below; old Host/Unavailable leaves the legacy scan untouched.
    let mut native_perimeter:Vec<(u16,u16)>=Vec::new();
    let mut perimeter_incomplete=false;
    if crate::adapter_facts::building_perimeter_rows_available(){
        if ring_perimeter_truncated(structures.len()){perimeter_incomplete=true;}
        for s in structures.iter().take(RING_PERIMETER_STRUCTURES){
            if client::budget_left()<FLOOR+40_000{perimeter_incomplete=true;break;}
            match building_perimeter_cells(s.entity as i64,s.cell,FLOOR+40_000){
                PerimeterRowsRead::Unavailable=>break,
                PerimeterRowsRead::Incomplete=>{perimeter_incomplete=true;break;}
                PerimeterRowsRead::Complete(cells)=>{
                    for cell in cells{
                        if ring_set.contains(&cell)&&!native_perimeter.contains(&cell){native_perimeter.push(cell);}
                    }
                }
            }
        }
    }
    for a in out.actors.iter(){occupied.insert(a.at.xy);}
    let mut units=Vec::new();let mut local_centers=Vec::new();
    for a in out.actors.iter().copied(){
        if !a.controllable||a.deployed||a.moving||a.target!=0||a.destination!=0
            ||a.irreplaceable||front::ground(TypeRef(a.ty)).is_none(){continue;}
        let Some(n)=name(a.ty)else{continue;};
        if flag(&n,"Harvester")==Some(true)||flag(&n,"ResourceGatherer")==Some(true){continue;}
        let eligible=ring_set.contains(&a.at.xy)&&a.mission!=g::Intent::Transition;
        units.push(g::RingClearUnit{entity:a.id.native as u64,actor:a.id,ty:a.ty,at:a.at,eligible});
        if eligible{local_centers.push(a.at.xy);}
    }
    if local_centers.is_empty(){return;}
    let map_size=match crate::adapter_facts::map_extent(){Ok((w,h)) if w>0&&h>0=>(w,h),_=>return};
    let truncated=local_centers.len()>2;
    let mut unknown_local=false;
    let mut wall_cells=std::collections::BTreeSet::new();let mut walkable=Vec::new();
    let mut wall_type_known=false;let mut emergency=false;
    if front.contacts.iter().any(|c|!c.building&&distance(c.xy,centre)<=12){emergency=true;}
    let mut seen=std::collections::BTreeSet::new();
    for center in local_centers.iter().take(2){
        for dy in -3i32..=3{for dx in -3i32..=3{
            if client::budget_left()<FLOOR+30_000{return;}
            let ix=i32::from(center.0)+dx;let iy=i32::from(center.1)+dy;
            if ix<0||iy<0||ix>=i32::from(map_size.0)||iy>=i32::from(map_size.1){continue;}
            let (Ok(x),Ok(y))=(u16::try_from(ix),u16::try_from(iy))else{unknown_local=true;continue;};
            if !seen.insert((x,y)){continue;}
            let c=Cell::at(x,y);
            match crate::adapter_facts::is_cell_in_playfield(c){
                Ok(true)=>{},
                Ok(false)=>continue,
                Err(_)=>{unknown_local=true;continue;},
            }
            let Ok(is_wall)=crate::adapter_facts::wall_at(c)else{unknown_local=true;continue;};
            if is_wall{
                match crate::adapter_facts::wall_owner(c){
                    Ok(owner)=>{
                        wall_cells.insert((x,y));
                        if owner.is_some_and(|h|h.0==me.0){wall_type_known=true;}
                    }
                    Err(_)=>{unknown_local=true;continue;},
                }
                continue;
            }
            if client::get(c,Prop::Revealed)==Ok(1)&&client::get(c,Prop::Passable_Foot)==Ok(1)
                &&client::get(c,Prop::Obstructed)==Ok(0)&&client::get(c,Prop::BridgeDeck)==Ok(0){
                walkable.push(xy_post(x,y));
            }else if client::get(c,Prop::Revealed)!=Ok(1){unknown_local=true;}
        }}
    }
    for (x,y) in native_perimeter.iter().copied(){
        if seen.contains(&(x,y)){continue;}
        if client::budget_left()<FLOOR+30_000{perimeter_incomplete=true;break;}
        seen.insert((x,y));
        let c=Cell::at(x,y);
        match crate::adapter_facts::is_cell_in_playfield(c){
            Ok(true)=>{},
            Ok(false)=>continue,
            Err(_)=>{perimeter_incomplete=true;continue;},
        }
        let is_wall=match crate::adapter_facts::wall_at(c){
            Ok(v)=>v,
            Err(_)=>{perimeter_incomplete=true;continue;},
        };
        if is_wall{
            match crate::adapter_facts::wall_owner(c){
                Ok(owner)=>{
                    wall_cells.insert((x,y));
                    if owner.is_some_and(|h|h.0==me.0){wall_type_known=true;}
                }
                Err(_)=>{perimeter_incomplete=true;},
            }
            continue;
        }
        if client::get(c,Prop::Revealed)==Ok(1)&&client::get(c,Prop::Passable_Foot)==Ok(1)
            &&client::get(c,Prop::Obstructed)==Ok(0)&&client::get(c,Prop::BridgeDeck)==Ok(0){
            walkable.push(xy_post(x,y));
        }else if client::get(c,Prop::Revealed)!=Ok(1){perimeter_incomplete=true;}
    }
    if !wall_type_known{
        let rows=pages::<32>(Find::types(TypeRef::any(NameKind::TechnoType)).seen_by(me)
            .where_prop(Prop::Category,Op::Eq,Category::Building as i64)
            .where_prop(Prop::Buildable,Op::Eq,1),2).complete();
        if let Ok(rows)=rows{
            for ty in rows.into_iter().take(32){
                if let Some(n)=name(ty){if flag(&n,"Wall")==Some(true){wall_type_known=true;break;}}
            }
        }
    }
    // Truthful completeness: map extent must be known/positive (early return
    // above), every local window center considered (no >2 truncation), and no
    // skipped/Err wall/playfield/local-window cell left Unknown.
    let complete=!truncated&&!unknown_local&&!perimeter_incomplete;
    let facts=g::RingClearFacts{complete,forces_enabled:grant.forces,centre:xy_post(centre.0,centre.1),
        ring:ring.iter().map(|&(x,y)|xy_post(x,y)).collect(),
        wall_cells:wall_cells.into_iter().map(|(x,y)|xy_post(x,y)).collect(),
        occupied:occupied.into_iter().map(|(x,y)|xy_post(x,y)).collect(),walkable,
        map_size,units,refineries,harvesters,own_units:own.len(),wall_type_known,emergency};
    out.ring_clear=Some(facts);
}
fn special_fact_bool(r:Result<bool,vera20k_sdk::Status>)->Fact<bool>{
    match r{Ok(true)=>Fact::Known(true),Ok(false)=>Fact::Known(false),Err(_)=>Fact::Unknown}
}
fn special_fact_i64(r:Result<i64,vera20k_sdk::Status>)->Fact<i64>{
    match r{Ok(v)=>Fact::Known(if v==NO_HANDLE{0}else{v}),Err(_)=>Fact::Unknown}
}
fn special_rule_bool(sec:&str,key:&str,default:bool)->Fact<bool>{
    match rule(sec,key){
        Some(s) if s.is_empty()=>Fact::Known(default),
        Some(s)=>Fact::Known(matches!(s.to_ascii_lowercase().as_str(),"yes"|"true"|"1")),
        None=>Fact::Unknown,
    }
}
fn special_control_fact(u:Techno,ty:i64)->Fact<bool>{
    let hand=match crate::adapter_facts::own_hand_control(u){
        Ok(h)=>Some(!h.selected&&h.group==-1&&!h.team_script_member),Err(_)=>None};
    let foreign=match crate::adapter_facts::controlled_by_foreign(u){Ok(v)=>Some(!v),Err(_)=>None};
    let ignore=client::get(u,Prop::IgnoreOrders).ok().map(|v|v==0);
    let handoff=match crate::adapter_facts::factory_handoff(u){Ok(v)=>Some(v.is_none()),Err(_)=>None};
    let spawned=name(ty).and_then(|n|flag(&n,"Spawned")).map(|b|!b);
    let vals=[hand,foreign,ignore,handoff,spawned];
    if vals.iter().any(|v|*v==Some(false)){Fact::Known(false)}
    else if vals.iter().all(|v|*v==Some(true)){Fact::Known(true)}
    else{Fact::Unknown}
}
fn special_clear_line(facts:(Prop,Prop,i64),from:Cell,to:Cell,memo:&mut std::collections::BTreeMap<i64,bool>,floor:i32)->bool{
    let dx=i32::from(to.x())-i32::from(from.x());
    let dy=i32::from(to.y())-i32::from(from.y());
    let len=dx.abs().max(dy.abs());
    if len<1||(dx!=0&&dy!=0&&dx.abs()!=dy.abs()){return false;}
    let (sx,sy)=(dx.signum(),dy.signum());
    let mut cur=from;let mut remaining=len;
    while remaining>0{
        let step=remaining.min(4);
        let (Ok(nx),Ok(ny))=(u16::try_from(i32::from(cur.x())+sx*step),
            u16::try_from(i32::from(cur.y())+sy*step))else{return false;};
        let next=Cell::at(nx,ny);
        if !engagement::clear_segment(facts,cur,next,memo,floor){return false;}
        cur=next;remaining-=step;
    }
    true
}
/// F16-SPECIAL-3: the special projection is bounded to the first
/// SPECIAL_MAX_UNITS own rows. More rows must mark the frame incomplete so
/// Runtime ignores the partial special frame and all actors stay on the
/// generic conservative path (never claim complete special coverage).
fn special_units_covered(total:usize)->bool{total<=g::SPECIAL_MAX_UNITS}

/// F16-SPECIAL Host projection. Only current visible hostile contacts and legal
/// own control/weapon facts are read. Old Host/Copilot/unsupported APIs leave
/// the frame absent or complete=false so prior behavior is unchanged; Unknown
/// individual facts remain Unknown and cannot authorize counter/crush/escape.
fn project_special(out:&mut g::Frame,own:&[(ActorId,i64)],f:&Front,now:u64){
    let new_own=crate::adapter_facts::mission_available()
        &&crate::adapter_facts::target_available()
        &&crate::adapter_facts::destination_available()
        &&crate::adapter_facts::is_deployed_available()
        &&crate::adapter_facts::can_hurt_by_available()
        &&crate::adapter_facts::can_fire_at_by_available();
    if !new_own{return;}
    let mut complete=true;
    let mut controllers=Vec::new();
    for c in f.contacts.iter().take(48){
        if !f.complete||c.target<=0||c.ty<=0||c.hp<=0{continue;}
        if client::budget_left()<FLOOR+20_000{complete=false;break;}
        let Some(reach)=super::engagement::public_controller_control_reach(c.target,&f.contacts) else{continue;};
        if reach<=0{continue;}
        if controllers.len()>=g::SPECIAL_MAX_CONTROLLERS{complete=false;break;}
        let category=client::get(TypeRef(c.ty),Prop::Category).ok();
        let mobile_target=matches!(category,Some(v) if v==Category::Infantry as i64
            ||v==Category::Vehicle as i64||v==Category::Aircraft as i64);
        let invulnerable=special_fact_bool(crate::adapter_facts::visible_enemy_invulnerable(Techno(c.target)));
        let controlled_friend=match crate::adapter_facts::liberation_target(Techno(c.target)){
            Ok(None)=>Fact::Known(false),Ok(Some(_))=>Fact::Known(true),Err(_)=>Fact::Unknown};
        let operational=if c.building{Fact::Unknown}else{Fact::Known(true)};
        controllers.push(g::SpecialController{raw:c.target,ty:c.ty,at:Post{cell:c.cell,xy:c.xy},
            reach:Fact::Known(u16::try_from(reach).unwrap_or(u16::MAX)),operational,
            mobile_target,invulnerable,controlled_friend});
    }
    let extent=crate::adapter_facts::map_extent().ok().filter(|(w,h)|*w>0&&*h>0);
    let mut units=Vec::new();
    if !special_units_covered(f.units.len()){complete=false;}
    for u in f.units.iter().take(g::SPECIAL_MAX_UNITS){
        if !own.iter().any(|(id,ty)|*id==u.id&&*ty==u.ty){continue;}
        if client::budget_left()<FLOOR+20_000{complete=false;break;}
        let raw=Techno(u.id.native);
        // F32: withheld actors get no ground special/crush/evade frame.
        if engagement::weapon_status_withholds(raw){continue;}
        let controllable=special_control_fact(raw,u.ty);
        let immune=special_fact_bool(crate::adapter_facts::control_immune(raw));
        let deployed=if crate::adapter_facts::is_deployed_available(){
            special_fact_bool(crate::adapter_facts::is_deployed(raw))}else{Fact::Unknown};
        let mission=if crate::adapter_facts::mission_available(){
            special_fact_i64(crate::adapter_facts::mission(raw))}else{Fact::Unknown};
        let target=if crate::adapter_facts::target_available(){
            special_fact_i64(crate::adapter_facts::target(raw))}else{Fact::Unknown};
        let destination=if crate::adapter_facts::destination_available(){
            special_fact_i64(crate::adapter_facts::destination(raw))}else{Fact::Unknown};
        let emergency_interrupt=match (&controllable,&deployed){
            (Fact::Known(false),_)|(_,Fact::Known(true))=>Fact::Known(false),
            (Fact::Known(true),Fact::Known(false)) if u.interruptible=>Fact::Known(true),
            _=>Fact::Unknown};
        let can_crush=name(u.ty).and_then(|n|Some(flag(&n,"Crusher")?||flag(&n,"OmniCrusher")?))
            .map_or(Fact::Unknown,|v|Fact::Known(v));
        let covered=controllers.iter().any(|c|{
            c.operational!=Fact::Known(false)&&c.controlled_friend!=Fact::Known(true)
                &&c.reach.known().is_some_and(|r|i32::from(distance(u.xy,c.at.xy))<=i32::from(*r)+1)});
        let mut posts=Vec::new();
        let mut stationary_counter=Vec::new();
        let mut crush=Vec::new();
        if covered&&immune!=Fact::Known(true){
            let slice=u.tactical.as_ref().filter(|s|s.current(now,u.cell));
            if let Some(slice)=slice{
                if let Some(native)=u.native{
                    for c in &controllers{
                        let Some(pair)=slice.pairs.iter().find(|p|
                            p.victim.contact.target==c.raw&&p.victim.ty==c.ty) else{continue;};
                        let ready=pair.ready(u.xy,native)&&(u.idle
                            ||(native.mission==skylyn::ra2::runtime::front::tactical::Mission::Attack&&native.target==c.raw));
                        let can_hurt=special_fact_bool(crate::adapter_facts::can_hurt_by(raw,Techno(c.raw)));
                        let can_fire=special_fact_bool(crate::adapter_facts::can_fire_at_by(raw,Techno(c.raw)));
                        let direct_reach=pair.answer.map_or(Fact::Unknown,|r|
                            Fact::Known(u16::try_from((r.maximum.max(0)+255)/256).unwrap_or(u16::MAX)));
                        let output_positive=Fact::Known(pair.answer.is_some_and(|r|r.rate90>0&&r.volley>0));
                        stationary_counter.push(g::SpecialCounter{controller:c.raw,
                            ready:Fact::Known(ready),can_hurt,can_fire,direct_reach,output_positive});
                    }
                }
            }
            if controllable==Fact::Known(true)&&deployed==Fact::Known(false)
                &&emergency_interrupt==Fact::Known(true){
                let from=Cell(u.cell.0);
                if let (Some((w,h)),Some(facts))=(extent,engagement::route_facts(TypeRef(u.ty),from)){
                    let mut memo=std::collections::BTreeMap::new();
                    'posts: for step in [6i32,8,10,12,14]{
                        for (dx,dy) in [(0,-1),(-1,0),(1,0),(0,1),(-1,-1),(1,-1),(-1,1),(1,1)]{
                            if posts.len()>=g::SPECIAL_MAX_POSTS{complete=false;break 'posts;}
                            if client::budget_left()<FLOOR+10_000{complete=false;break 'posts;}
                            let (Ok(x),Ok(y))=(u16::try_from(i32::from(u.xy.0)+step*dx),
                                u16::try_from(i32::from(u.xy.1)+step*dy))else{continue;};
                            if x>=w||y>=h{continue;}
                            if f.units.iter().any(|o|o.id!=u.id&&o.xy==(x,y))||f.bases.contains(&(x,y)){continue;}
                            let to=Cell::at(x,y);
                            if !special_clear_line(facts,from,to,&mut memo,FLOOR+10_000){continue;}
                            let safe=special_fact_bool(crate::adapter_facts::ground_walkable(to));
                            posts.push(g::SpecialPost{post:Post{cell:CellKey(to.0),xy:(x,y)},
                                reachable:Fact::Known(true),safe_destination:safe});
                        }
                    }
                }
            }

        }
        if can_crush==Fact::Known(true)&&deployed==Fact::Known(false){
            let from=Cell(u.cell.0);
            let route=engagement::route_facts(TypeRef(u.ty),from);
            let mut memo=std::collections::BTreeMap::new();
            for c in f.contacts.iter().take(12){
                if c.target<=0||c.hp<=0||c.building{continue;}
                if client::budget_left()<FLOOR+10_000{complete=false;break;}
                if client::get(TypeRef(c.ty),Prop::Category)!=Ok(Category::Infantry as i64){continue;}
                if distance(u.xy,c.xy)!=1||c.cell.0==u.cell.0{continue;}
                let crushable=match name(c.ty){Some(n)=>special_rule_bool(&n,"Crushable",true),None=>Fact::Unknown};
                let visible_cell=match client::get(Cell(c.cell.0),Prop::Revealed){
                    Ok(1)=>Fact::Known(true),Ok(_)=>Fact::Known(false),Err(_)=>Fact::Unknown};
                let walkable=special_fact_bool(crate::adapter_facts::ground_walkable(Cell(c.cell.0)));
                let reachable=route.map_or(Fact::Unknown,|facts|Fact::Known(
                    special_clear_line(facts,from,Cell(c.cell.0),&mut memo,FLOOR+10_000)));
                let safe_leg=Fact::Known(controllers.iter().all(|ctl|{
                    let Some(reach)=ctl.reach.known() else{return true;};
                    !skylyn::ra2::l0::site_risk::path_enters_control_box(u.xy,c.xy,ctl.at.xy,
                        i32::from(*reach).saturating_add(2))}));
                let invulnerable=special_fact_bool(crate::adapter_facts::visible_enemy_invulnerable(Techno(c.target)));
                let controlled_friend=match crate::adapter_facts::liberation_target(Techno(c.target)){
                    Ok(None)=>Fact::Known(false),Ok(Some(_))=>Fact::Known(true),Err(_)=>Fact::Unknown};
                let no_ally_in_cell=Fact::Known(!f.units.iter().any(|o|o.id!=u.id&&o.cell==c.cell)
                    &&!f.bases.contains(&c.xy));
                crush.push(g::SpecialCrush{target:c.target,target_ty:c.ty,
                    cell:Post{cell:c.cell,xy:c.xy},crushable,visible_cell,walkable,reachable,
                    safe_leg,invulnerable,controlled_friend,no_ally_in_cell});
            }
        }
        units.push(g::SpecialUnit{actor:u.id,ty:u.ty,at:Post{cell:u.cell,xy:u.xy},
            controllable,immune,deployed,mission,target,destination,emergency_interrupt,
            can_crush,posts,stationary_counter,crush});
    }
    if out.special.is_none(){
        out.special=Some(g::SpecialFrame{at:now,complete,controllers,units});
    }
}
/// First review the front's actual rotating first-attempt actor and other
/// currently sampled actors, then other front actors, then remaining census.
/// It uses the existing session-local cursor, not wall-clock modulo. The
/// cursor only advances on available tactical attempts; no fairness promise
/// under permanent budget starvation or a continually changing roster.
fn incoming_review_order(own:&[(ActorId,i64)],front_ids:&[ActorId],
    sampled:&[ActorId],first:Option<ActorId>)->Vec<(ActorId,i64)>{
    let front:std::collections::BTreeSet<_>=front_ids.iter().copied().collect();
    let sampled:std::collections::BTreeSet<_>=sampled.iter().copied().collect();
    let mut rows=own.to_vec();
    rows.sort_by_key(|&(id,_)|(
        !(first==Some(id)&&front.contains(&id)),
        !sampled.contains(&id),!front.contains(&id),id));
    rows
}

#[cfg(test)]
#[test]
fn incoming_review_priority_follows_front_attempt_not_raw_census_order(){
    let id=|native|ActorId{session:1,native,incarnation:1};
    let own=[(id(1),17),(id(2),17),(id(3),17),(id(4),17),(id(5),17)];
    let front=[id(3),id(4),id(5)];
    for first in front{
        let ordered=incoming_review_order(&own,&front,&[id(5)],Some(first));
        assert_eq!(ordered[0].0,first);
        assert_eq!(ordered.len(),own.len());
        assert!(ordered[..3].iter().all(|(a,_)|front.contains(a)));
        assert!(ordered[3..].iter().all(|(a,_)|!front.contains(a)));
    }
    assert_eq!(incoming_review_order(&own,&front,&[id(5)],Some(id(2)))[0].0,id(5));
}

pub(super) fn project(me:House,grant:Delegation,own:&[(ActorId,i64)],front:Option<&Front>,complete:bool,
    auth:&mut Authority,interests:&[g::PoseQuote],priority:&[ActorId],
    warnings:&maintenance::PublicStrikeScan,now:u64,first_front_attempt:Option<ActorId>)->g::Frame{
    let mut out=g::Frame{at:now,scene:front.is_some(),
        projectile_catalog_complete:front.map(|_|false),..Default::default()};
    // Pending observations are first and do not acquire new authority.
    for q in interests.iter().take(32){
        if client::budget_left()<MIN_BUDGET+25_000{break;}
        if let Some(&(id,ty))=own.iter().find(|(id,ty)|id.native==q.actor.native&&*ty==q.ty)
            &&let Some(a)=live_row(me,grant,id,ty){out.actors.push(a);}
    }
    let Some(f)=front else{return out;};
    project_strike_scan(&mut out,warnings);
    if !grant.forces||client::budget_left()<FLOOR{return out;}
    // Review current projectile presence before optional heal/site/bunker
    // work. Align first target reads with the front's rotating actor attempt
    // to avoid certifying low IDs while the tactical slot rotates away.
    let front_ids:Vec<_>=f.units.iter().map(|u|u.id).collect();
    let sampled:Vec<_>=f.units.iter().filter(|u|u.tactical.as_ref()
        .is_some_and(|slice|slice.current(now,u.cell))).map(|u|u.id).collect();
    let incoming_order=incoming_review_order(own,&front_ids,&sampled,first_front_attempt);
    project_projectiles(me,&incoming_order,&mut out);
    let mut units:Vec<&Unit>=f.units.iter().collect();
    units.sort_by_key(|u|(!priority.contains(&u.id),u.interruptible,u.tactical.is_none(),u.id));
    // Fixed reserve for priority plus rotating remainder, bounded to 12.
    let split=units.iter().take_while(|u|priority.contains(&u.id)||!u.interruptible).count().min(6);
    if units.len()>split{let len=units.len()-split;units[split..].rotate_left((now/30) as usize%len);}
    // The actor whose tuple is first in this callback also gets the first
    // live row/post-review opportunity when budget allows.
    if let Some(i)=units.iter().position(|u|Some(u.id)==first_front_attempt){
        let u=units.remove(i);units.insert(0,u);
    }
    for unit in units.iter().take(12){
        if client::budget_left()<FLOOR{break;}
        if let Some(row)=out.actors.iter_mut().find(|a|a.id==unit.id){add_scene(row,Some(f),complete);continue;}
        if let Some(mut row)=live_row(me,grant,unit.id,unit.ty){
            add_scene(&mut row,Some(f),complete);
            if row.controllable{auth.allowed.insert((row.id,Domain::Forces));}
            out.actors.push(row);
        }
    }
    // Merge the already-projected map-wide public warning catalog.
    apply_strike_actor_risk(&mut out);
    // W10: review visible projectiles against each own actor's host-vetted
    // posts. Posts/route facts are still obtained from the existing Front
    // reachability routine; no terrain, building or hidden enemy is guessed.
    if complete&&f.complete&&f.contacts.len()<=24&&!out.projectiles.is_empty()
        &&client::budget_left()>=FLOOR+60_000{
        // H-09 map extent bounds candidate cells; route_facts still proves reachability.
        let extent=crate::adapter_facts::map_extent().ok().filter(|(w,h)|*w>0&&*h>0)
            .unwrap_or((u16::MAX,u16::MAX));
        let mut plans=Vec::new();
        for u in units.iter().copied(){
            if plans.len()>=8||client::budget_left()<FLOOR+60_000{break;}
            let Some(row)=out.actor(u.id,u.ty)else{continue;};
            if !row.controllable||!out.ballistics_resolved_for(u.id,u.ty){continue;}
            if !out.projectiles.iter().any(|p|near_projectile(p,row.at.xy)){continue;}
            let speed=unit_speed(u.ty);
            let posts=if row.deployed||speed.is_none_or(|s|s<=0){Vec::new()}else{
                engagement::posts(u).into_iter().filter(|p|
                    p.xy!=row.at.xy&&!f.units.iter().any(|o|o.id!=u.id&&o.cell==p.cell)
                        &&!f.bases.contains(&p.xy)).collect::<Vec<_>>()};
            let cells:Vec<(u16,u16)>=posts.iter().map(|p|p.xy).collect();
            let plan=l0_tactical::projectile_plan(row.at.xy,speed,&out.projectiles,&cells,extent);
            if !(plan.covered||plan.unknown||plan.guided||plan.partial||plan.timing_unknown||plan.move_to.is_some()){continue;}
            let move_to=if row.deployed{None}else{plan.move_to.and_then(|xy|posts.iter().copied().find(|p|p.xy==xy))};
            plans.push(g::BallisticPlan{actor:u.id,ty:u.ty,at:row.at,covered:plan.covered,
                unknown:plan.unknown,partial:plan.partial,guided:plan.guided,
                timing_unknown:plan.timing_unknown,timely:plan.timely,deadline:plan.deadline,
                deployed:row.deployed,move_to});
        }
        out.ballistic=plans;
    }
    // Re-merge strike risk after the W10 projectile block replaced the plan
    // list: incomplete/Err scans must still mark every reviewed actor Unknown
    // and clear every speculative move_to, while known positive strike zones
    // keep covered+partial+timing_unknown semantics.
    apply_strike_actor_risk(&mut out);
    project_structures(&mut out,own);
    if complete&&f.complete&&f.contacts.len()<=24&&client::budget_left()>=FLOOR+40_000{
        project_asset_sites(me,&mut out,own,f);
        if client::budget_left()>=FLOOR+60_000{project_bunkers(me,grant,&mut out,own,f);}
        if client::budget_left()>=FLOOR+120_000{project_wall_breach(me,&mut out,f);}
        if client::budget_left()>=FLOOR+100_000{project_ring_clear(me,grant,&mut out,own,f);}
    }
    if complete&&f.complete&&f.contacts.len()<=24&&client::budget_left()>=FLOOR+120_000{
        project_special(&mut out,own,f,now);
    }
    // Optional heal review follows the ballistic escape posts, not before
    // them. Existing eligibility and minimum budget remain intact.
    if complete&&f.complete&&f.contacts.len()<=24&&client::budget_left()>=FLOOR+90_000{
        project_guard_heal(me,grant,&mut out,own,f,now);
    }
    if !complete||!f.complete||f.contacts.len()>24||client::budget_left()<FLOOR+20_000{return out;}
    let mut hazards=vec![];
    for &c in &f.contacts{
        if client::budget_left()<FLOOR{out.hazards_unknown=true;return out;}
        let Some(h)=envelope(c)else{out.hazards_unknown=true;return out;};
        if let Some(h)=h{hazards.push(h);}
    }
    if !hazards.iter().any(|h|h.special){return out;}
    // At most two local evasions reviewed per callback; no route if
    // unknown/missing contact, terrain or native actor state.
    for u in units.into_iter().filter(|u|u.interruptible).take(8){
        if out.danger.len()>=2||client::budget_left()<FLOOR{break;}
        let Some(row)=out.actor(u.id,u.ty)else{continue;};
        if !row.controllable||row.deployed||!hazards.iter().any(|h|h.special&&distance(row.at.xy,h.contact.xy)<=h.radius){continue;}
        let posts=engagement::posts(u);
        if posts.is_empty(){continue;}
        out.danger.push(g::DangerReview{actor:u.id,ty:u.ty,origin:row.at,hazards:hazards.clone(),posts});
    }
    out
}
fn same_native(a:g::Actor,b:g::Actor)->bool{
    a.id==b.id&&a.ty==b.ty&&a.at==b.at&&a.hp==b.hp&&a.mission==b.mission
        &&a.target==b.target&&a.destination==b.destination&&a.moving==b.moving
        &&a.deployed==b.deployed&&a.controllable==b.controllable&&a.pose_capable==b.pose_capable
}
pub(super) fn admit_pose(me:House,grant:Delegation,q:g::PoseQuote,frame:Option<&g::Frame>,front:Option<&Front>)->bool{
    let (Some(g),Some(f))=(frame,front)else{return false;};
    if g.at!=q.tick||u64::try_from(client::frame()).ok()!=Some(q.tick){return false;}
    let Some(row)=g.actor(q.actor,q.ty)else{return false;};
    let Some(mut fresh)=live_row(me,grant,q.actor,q.ty)else{return false;};
    if !same_native(row,fresh){return false;}
    // Quiet is a same-callback complete survey fact. Revalidate each
    // currently seen contact; never reinterpret an omitted scan as quiet.
    if q.desired(){
        let Some(v)=q.target else{return false;};
        if !f.contacts.contains(&v.contact)||!enemy_same(v.contact)
            ||!deployed_ring(fresh,v.contact).is_some_and(|r|r.contains(fresh.at.xy,v.contact.xy)){return false;}
        fresh.deploy_target=Some(v);
    }else{
        if !row.quiet||!f.complete||!f.contacts.iter().all(|c|enemy_same(*c)&&distance(fresh.at.xy,c.xy)>12){return false;}
        fresh.quiet=true;
    }
    q.consistent(row)&&q.consistent(fresh)
}
pub(super) fn admit_guard(me:House,grant:Delegation,id:ActorId,ty:i64,at:CellKey,before:g::Intent,target:i64,destination:i64,frame:Option<&g::Frame>,front:Option<&Front>)->bool{
    let (Some(f),Some(scene))=(frame,front)else{return false;};let Some(row)=f.actor(id,ty)else{return false;};
    u64::try_from(client::frame()).ok()==Some(f.at)&&row.at.cell==at&&row.mission==before&&row.target==target&&row.destination==destination
        &&f.scene&&scene.complete&&row.quiet&&scene.contacts.iter().all(|c|enemy_same(*c)&&distance(row.at.xy,c.xy)>12)
        &&row.guardable()&&live_row(me,grant,id,ty).is_some_and(|a|same_native(row,a)&&a.guardable())
        &&(row.mission!=g::Intent::Attack||client::get(Techno(id.native),Prop::CanFireAtTarget)==Ok(0))
}
pub(super) fn admit_evade(me:House,grant:Delegation,id:ActorId,ty:i64,at:CellKey,source:Contact,post:Post,
    frame:Option<&g::Frame>,front:Option<&Front>)->bool{
    let (Some(g),Some(f))=(frame,front)else{return false;};
    if u64::try_from(client::frame()).ok()!=Some(g.at)||!f.complete{return false;}
    let Some(row)=g.actor(id,ty)else{return false;};
    if row.at.cell!=at||!row.controllable||row.deployed||!live_row(me,grant,id,ty).is_some_and(|a|same_native(row,a)){return false;}
    if Cell::at(post.xy.0,post.xy.1).0!=post.cell.0||f.contacts.iter().any(|c|!enemy_same(*c)){return false;}
    let ballistic=source==g::projectile_source();
    if ballistic{
        let plan=g.ballistic.iter().find(|p|p.actor==id&&p.ty==ty&&p.at==row.at&&p.move_to==Some(post));
        if !ballistic_admit(g.ballistics_resolved_for(id,ty),plan,post,&f.bases,&g.projectiles){return false;}
    }else{
        let mut special_checked=false;
        if let Some(sp)=g.special.as_ref().filter(|s|s.at==g.at&&s.complete){
            if sp.controllers.iter().any(|c|c.raw==source.target){
                special_checked=true;
                let Some(unit)=sp.units.iter().find(|u|u.actor==id&&u.ty==ty&&u.at==row.at)else{return false;};
                if !f.contacts.contains(&source)
                    ||!special_evade_admitted(sp,unit,source.target,post){return false;}
            }
        }
        if !special_checked{
            let Some(review)=g.danger.iter().find(|d|d.actor==id&&d.ty==ty&&d.origin==row.at)else{return false;};
            if !review.legal(source,post)||!f.contacts.contains(&source){return false;}
        }
    }
    !f.units.iter().any(|a|a.id!=id&&a.cell==post.cell)
        &&(special_escape_source(g,source)||engagement::route_facts(TypeRef(ty),Cell(at.0)).is_some_and(|facts|
            engagement::clear_segment(facts,Cell(at.0),Cell(post.cell.0),&mut BTreeMap::new(),MIN_BUDGET+10_000)))
}
/// Shared late-admission wrapper used by admit_evade for psychic escape:
/// exact frame/unit/source membership plus projected post cell+xy and safe/
/// reachable/ray facts (identical to Runtime special_escape_admissible).
fn special_evade_admitted(sp:&g::SpecialFrame,unit:&g::SpecialUnit,source:i64,post:Post)->bool{
    g::special_escape_admissible(sp,unit,source,post)
}
fn special_escape_source(g:&g::Frame,source:Contact)->bool{
    !source.eq(&g::projectile_source())&&g.special.as_ref().is_some_and(|sp|
        sp.at==g.at&&sp.complete&&sp.controllers.iter().any(|c|c.raw==source.target))
}

/// Host-side late admission for a projectile-driven evacuation. Pure check
/// over the current frame: exact planned post, known non-deployed covering
/// shot, no known landing/blast cell, and never an own base/structure cell.
fn ballistic_admit(complete:bool,plan:Option<&g::BallisticPlan>,post:Post,bases:&[(u16,u16)],
    projectiles:&[g::ProjectileThreat])->bool{
    if !complete{return false;}
    let Some(plan)=plan else{return false;};
    if plan.move_to!=Some(post){return false;}
    if !plan.covered||plan.unknown||plan.partial||plan.timing_unknown||plan.deployed||plan.timely==Some(false){return false;}
    if bases.contains(&post.xy){return false;}
    // P1: only fully known non-guided blast facts may admit a move. An
    // unknown impact/spread/damage/frames or unknown homing projectile is
    // Unknown and blocks admission; unknown spread is never read as zero.
    !projectiles.iter().any(|p|{
        if p.homing==Some(true)||p.damage.is_some_and(|d|d<=0){return false;}
        let (Some(imp),Some(spread),Some(_damage),Some(_frames))=(p.impact,p.spread,p.damage,p.frames)
            else{return true;};
        if p.homing!=Some(false){return true;}
        distance(post.xy,imp)<=spread
    })
}

#[cfg(test)]
mod ballistic_admission_tests{
    use super::*;
    #[test]
    fn wall_upper_damage_nibble_gate_old_host_hidden_err_and_bounds_are_unknown(){
        use vera20k_sdk::Status;
        assert_eq!(wall_upper_damage_fact(true,true,true,Ok(0)),Some(0));
        assert_eq!(wall_upper_damage_fact(true,true,true,Ok(1)),Some(1));
        assert_eq!(wall_upper_damage_fact(true,true,true,Ok(15)),Some(15));
        assert_eq!(wall_upper_damage_fact(true,true,true,Ok(16)),None,"nibble >15 is unknown");
        assert_eq!(wall_upper_damage_fact(true,false,true,Ok(2)),None,"old Host unavailable");
        assert_eq!(wall_upper_damage_fact(false,true,true,Ok(2)),None,"hidden/no-wall cell never progress");
        assert_eq!(wall_upper_damage_fact(true,true,false,Ok(2)),None,"budget shortage is incomplete/Unknown");
        for e in [Status::Unsupported,Status::Refused,Status::Gone,Status::NotFound]{
            assert_eq!(wall_upper_damage_fact(true,true,true,Err(e)),None);
        }
    }
    use skylyn::core::ActorId;
    use skylyn::ra2::{CellKey,runtime::front::rotation::Post};
    fn post(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn plan(to:Post)->g::BallisticPlan{g::BallisticPlan{actor:ActorId{session:1,native:1,incarnation:1},
        ty:70,at:post(7,10),covered:true,unknown:false,partial:false,guided:false,
        timing_unknown:false,timely:None,deadline:None,deployed:false,move_to:Some(to)}}
    fn shell(impact:(u16,u16),spread:Option<u16>)->g::ProjectileThreat{g::ProjectileThreat{
        id:1,current:(9,10),impact:Some(impact),homing:Some(false),spread,frames:Some(20),damage:Some(100)}}
    #[test]
    fn incoming_availability_partial_exposure_is_incomplete_not_legacy(){
        assert_eq!(incoming_availability_gate(false,false,false,false,false,false,false,false),
            IncomingAvailability::Legacy,"old Host count unavailable keeps legacy");
        assert_eq!(incoming_availability_gate(false,true,true,true,true,true,true,true),
            IncomingAvailability::Legacy);
        assert_eq!(incoming_availability_gate(true,true,true,true,true,true,true,true),
            IncomingAvailability::Complete);
        for missing in 0..7{
            let mut flags=[true;7];flags[missing]=false;
            assert_eq!(incoming_availability_gate(true,flags[0],flags[1],flags[2],
                flags[3],flags[4],flags[5],flags[6]),IncomingAvailability::Incomplete,
                "Count available but field {missing} missing => incomplete, never silent legacy");
        }
    }
    fn incoming_primary(projectile:i64,min_frames:Option<i64>,damage:Option<i64>,
        spread:Option<u16>,impact:Option<(u16,u16)>,homing:Option<bool>)->IncomingShotRead{
        IncomingShotRead::Primary(IncomingShotCandidate{target_raw:20,target_ty:70,count:1,
            min_frames,damage,spread,impact,source:None,projectile:Some(projectile),homing})
    }
    #[test]
    fn incoming_shot_primary_enriches_timely_evade_and_guided_is_preserved(){
        let mut threats=vec![g::ProjectileThreat{id:1,current:(14,10),impact:Some((10,10)),
            homing:Some(false),spread:None,frames:None,damage:None}];
        let read=incoming_primary(1,Some(30),Some(100),Some(0),Some((10,10)),Some(false));
        assert!(apply_incoming_shot_read(&mut threats,&read));
        assert_eq!(threats[0].frames,Some(30));
        assert_eq!(threats[0].damage,Some(100));
        assert_eq!(threats[0].spread,Some(0));
        assert_eq!(threats[0].homing,Some(false));
        assert_eq!(threats[0].current,(14,10),"visible row current position is preserved");
        let plan=l0_tactical::projectile_plan((10,10),Some(25),&threats,&[(11,10),(12,10)],(64,64));
        assert!(plan.covered&&!plan.partial&&!plan.timing_unknown);
        assert_eq!(plan.timely,Some(true));
        let dest=plan.move_to.expect("timely evacuation post");
        let bp=g::BallisticPlan{actor:ActorId{session:1,native:20,incarnation:1},ty:70,at:post(10,10),
            covered:plan.covered,unknown:plan.unknown,partial:plan.partial,guided:plan.guided,
            timing_unknown:plan.timing_unknown,timely:plan.timely,deadline:plan.deadline,
            deployed:false,move_to:Some(post(dest.0,dest.1))};
        assert!(ballistic_admit(true,Some(&bp),post(dest.0,dest.1),&[(1,10)],&threats));
        // Homing=true from exact incoming prop fills homing and preserves guided.
        let mut guided=vec![g::ProjectileThreat{id:2,current:(14,10),impact:Some((10,10)),
            homing:None,spread:None,frames:None,damage:None}];
        assert!(apply_incoming_shot_read(&mut guided,&incoming_primary(2,Some(30),Some(100),
            Some(0),Some((10,10)),Some(true))));
        assert_eq!(guided[0].homing,Some(true));
        let gp=l0_tactical::projectile_plan((10,10),Some(25),&guided,&[(11,10),(12,10)],(64,64));
        assert!(gp.guided&&gp.move_to.is_none(),"guided shot never produces step dodge");
    }
    #[test]
    fn multiple_incoming_shots_keep_primary_but_not_complete(){
        let mut threats=vec![
            g::ProjectileThreat{id:1,current:(14,10),impact:Some((10,10)),
                homing:Some(false),spread:None,frames:None,damage:None},
            g::ProjectileThreat{id:2,current:(16,10),impact:Some((10,10)),
                homing:Some(false),spread:None,frames:None,damage:None},
        ];
        let IncomingShotRead::Primary(mut candidate)=incoming_primary(1,Some(30),Some(100),
            Some(0),Some((10,10)),Some(false)) else {panic!("primary fixture");};
        candidate.count=2;
        assert!(!apply_incoming_shot_read(&mut threats,&IncomingShotRead::Primary(candidate)));
        assert_eq!(threats[0].frames,Some(30));
        assert_eq!(threats[1].frames,None);
        assert_eq!(threats[1].damage,None);
    }
    #[test]
    fn incoming_shot_count_zero_unknown_warhead_or_inconsistent_stays_unknown(){
        let base=g::ProjectileThreat{id:1,current:(14,10),impact:Some((10,10)),
            homing:Some(false),spread:Some(0),frames:None,damage:None};
        // Count=0/Empty is not safety proof: existing unknown fields remain.
        let mut threats=vec![base];
        assert!(apply_incoming_shot_read(&mut threats,&IncomingShotRead::Empty));
        assert_eq!(threats[0].frames,None);
        assert_eq!(threats[0].damage,None);
        let p=l0_tactical::projectile_plan((10,10),Some(25),&threats,&[(11,10)],(64,64));
        assert!(p.partial&&p.timing_unknown&&p.timely.is_none()&&p.move_to.is_none());
        // Unknown warhead/spread or Unknown read/incomplete leaves fields absent.
        let mut threats=vec![base];
        assert!(!apply_incoming_shot_read(&mut threats,&incoming_primary(1,Some(30),Some(100),
            None,Some((10,10)),Some(false))));
        assert_eq!(threats[0].frames,None);assert_eq!(threats[0].damage,None);
        assert!(!apply_incoming_shot_read(&mut threats,&IncomingShotRead::Unknown));
        // Unassociable projectile raw never fabricates a current position; no
        // row is added and existing fields are unchanged.
        let before=threats.clone();
        assert!(!apply_incoming_shot_read(&mut threats,&incoming_primary(99,Some(30),Some(100),
            Some(0),Some((10,10)),Some(false))));
        assert_eq!(threats,before);
        // Exact row conflicting impact or homing is rejected without mutation.
        let mut exact=vec![base];let before=exact.clone();
        assert!(!apply_incoming_shot_read(&mut exact,&incoming_primary(1,Some(30),Some(100),
            Some(0),Some((11,10)),Some(false))));
        assert_eq!(exact,before);
        assert!(!apply_incoming_shot_read(&mut exact,&incoming_primary(1,Some(30),Some(100),
            Some(0),Some((10,10)),Some(true))));
        assert_eq!(exact,before);
        // Missing/negative ETA/damage/impact/homing are rejected, never zero.
        for read in [
            incoming_primary(1,None,Some(100),Some(0),Some((10,10)),Some(false)),
            incoming_primary(1,Some(-1),Some(100),Some(0),Some((10,10)),Some(false)),
            incoming_primary(1,Some(30),Some(-1),Some(0),Some((10,10)),Some(false)),
            incoming_primary(1,Some(30),Some(100),Some(0),None,Some(false)),
            incoming_primary(1,Some(30),Some(100),Some(0),Some((10,10)),None),
        ]{
            let mut t=vec![base];let before=t.clone();
            assert!(!apply_incoming_shot_read(&mut t,&read));
            assert_eq!(t,before);
        }
    }
    #[test]
    fn incoming_rule_spread_and_own_target_gate_are_conservative(){
        assert_eq!(parse_cell_spread(""),Some(0));
        assert_eq!(parse_cell_spread("1.9"),Some(1));
        for bad in ["-1","NaN","inf","65536","bad"]{
            assert_eq!(parse_cell_spread(bad),None);
        }
        use vera20k_sdk::Status;
        assert_eq!(incoming_target_gate(1,Ok(1),Ok(1),Ok(100)),IncomingTargetGate::OwnLive);
        assert_eq!(incoming_target_gate(1,Ok(2),Ok(1),Ok(100)),IncomingTargetGate::Skip,
            "foreign owner is skipped before any incoming property read");
        assert_eq!(incoming_target_gate(1,Ok(1),Ok(0),Ok(100)),IncomingTargetGate::Skip);
        assert_eq!(incoming_target_gate(1,Ok(1),Ok(1),Ok(0)),IncomingTargetGate::Skip);
        assert_eq!(incoming_target_gate(1,Err(Status::Unsupported),Ok(1),Ok(100)),
            IncomingTargetGate::Unknown);
        assert_eq!(incoming_target_gate(1,Ok(1),Ok(1),Err(Status::Gone)),
            IncomingTargetGate::Unknown);
        // Host hides foreign/allied source identity as HIDDEN/Refused: that is
        // a normal public foreign-source incoming shot and must still carry
        // its exact public primary fields (source None, not incomplete).
        assert_eq!(incoming_source_handle(Err(Status::Refused)),Ok(None));
        assert_eq!(incoming_source_handle(Ok(None)),Ok(None));
        assert_eq!(incoming_source_handle(Ok(Some(Techno(42)))),Ok(Some(42)));
        assert_eq!(incoming_source_handle(Err(Status::Unsupported)),Err(()));
        assert_eq!(incoming_source_handle(Err(Status::Gone)),Err(()));
        let source=incoming_source_handle(Err(Status::Refused)).expect("hidden source accepted");
        let mut threats=vec![g::ProjectileThreat{id:7,current:(14,10),impact:Some((10,10)),
            homing:Some(false),spread:None,frames:None,damage:None}];
        let read=IncomingShotRead::Primary(IncomingShotCandidate{target_raw:20,target_ty:70,count:1,
            min_frames:Some(30),damage:Some(100),spread:Some(0),impact:Some((10,10)),
            source,projectile:Some(7),homing:Some(false)});
        assert!(apply_incoming_shot_read(&mut threats,&read),"foreign source HIDDEN still enriches");
        assert_eq!(threats[0].frames,Some(30));
        assert_eq!(threats[0].damage,Some(100));
        assert_eq!(threats[0].spread,Some(0));
        let plan=l0_tactical::projectile_plan((10,10),Some(25),&threats,&[(11,10),(12,10)],(64,64));
        assert!(plan.covered&&!plan.partial&&!plan.timing_unknown);
        assert_eq!(plan.timely,Some(true));
        assert!(plan.move_to.is_some());
    }
    #[test]
    fn admission_accepts_only_the_planned_post_outside_known_landing_cells(){
        let p=plan(post(5,10));
        assert!(ballistic_admit(true,Some(&p),post(5,10),&[(1,10)],&[shell((7,10),Some(0))]));
        assert!(!ballistic_admit(false,Some(&p),post(5,10),&[(1,10)],&[]));
        assert!(!ballistic_admit(true,None,post(5,10),&[(1,10)],&[]));
        assert!(!ballistic_admit(true,Some(&p),post(6,10),&[(1,10)],&[]));
        assert!(!ballistic_admit(true,Some(&p),post(5,10),&[(5,10)],&[]));
        // A known landing/blast cell is never an evacuation destination.
        assert!(!ballistic_admit(true,Some(&p),post(5,10),&[],&[shell((5,10),Some(1))]));
        // A known harmless shot (damage<=0) or guided shot is not a blast hazard.
        let mut harmless=shell((5,10),Some(1));harmless.damage=Some(0);
        assert!(ballistic_admit(true,Some(&p),post(5,10),&[],&[harmless]));
        let mut guided=shell((5,10),Some(1));guided.homing=Some(true);
        assert!(ballistic_admit(true,Some(&p),post(5,10),&[],&[guided]));
    }
    #[test]
    fn admission_rejects_unknown_unknown_timing_false_and_deployed_plans(){
        let good=plan(post(5,10));
        let mut p=good;p.unknown=true;assert!(!ballistic_admit(true,Some(&p),post(5,10),&[],&[]));
        let mut p=good;p.partial=true;assert!(!ballistic_admit(true,Some(&p),post(5,10),&[],&[]));
        let mut p=good;p.timing_unknown=true;assert!(!ballistic_admit(true,Some(&p),post(5,10),&[],&[]));
        let mut p=good;p.covered=false;assert!(!ballistic_admit(true,Some(&p),post(5,10),&[],&[]));
        let mut p=good;p.timely=Some(false);assert!(!ballistic_admit(true,Some(&p),post(5,10),&[],&[]));
        let mut p=good;p.deployed=true;assert!(!ballistic_admit(true,Some(&p),post(5,10),&[],&[]));
    }
    #[test]
    fn admission_rejects_unknown_projectile_fields_instead_of_treating_as_safe(){
        let p=plan(post(5,10));
        let mut s=shell((7,10),None);assert!(!ballistic_admit(true,Some(&p),post(5,10),&[],&[s]));
        let mut s=shell((7,10),Some(0));s.damage=None;assert!(!ballistic_admit(true,Some(&p),post(5,10),&[],&[s]));
        let mut s=shell((7,10),Some(0));s.frames=None;assert!(!ballistic_admit(true,Some(&p),post(5,10),&[],&[s]));
        let mut s=shell((7,10),Some(0));s.impact=None;assert!(!ballistic_admit(true,Some(&p),post(5,10),&[],&[s]));
        let mut s=shell((7,10),Some(0));s.homing=None;assert!(!ballistic_admit(true,Some(&p),post(5,10),&[],&[s]));
    }
    #[test]
    fn strike_zone_uses_chebyshev_radius_and_unknown_scan_is_not_safe(){
        let z=g::StrikeZone{center:post(10,10),kinds:1,radius:2};
        assert!(z.covers(post(12,12)));
        assert!(z.covers(post(8,12)));
        assert!(!z.covers(post(13,10)));
        let mut frame=g::Frame{strikes_checked:true,strikes_complete:true,strikes:vec![z],..Default::default()};
        assert_eq!(strike_risk_at(&frame,post(12,12)),(true,true,false));
        assert_eq!(strike_risk_at(&frame,post(13,10)),(false,false,false));
        // Incomplete/Err scan: covered targets keep positive coverage but are
        // also Unknown; every non-covered reviewed target is Unknown, not safe.
        frame.strikes_complete=false;
        assert_eq!(strike_risk_at(&frame,post(12,12)),(true,true,true));
        assert_eq!(strike_risk_at(&frame,post(13,10)),(false,true,true));
        // No review means no strike claim (existing gates unchanged).
        frame.strikes_checked=false;
        assert_eq!(strike_risk_at(&frame,post(13,10)),(false,false,false));
    }
    #[test]
    fn strike_projection_clears_evasion_and_marks_actors_unknown_on_incomplete_scan(){
        let aid=ActorId{session:1,native:20,incarnation:20};
        let actor=g::Actor{id:aid,ty:70,at:post(7,10),hp:1000,mission:g::Intent::Guard,
            target:0,destination:0,moving:false,deployed:false,controllable:true,
            pose_capable:false,deploy_target:None,quiet:false,elite:false,irreplaceable:false};
        let mut p=plan(post(5,10));p.actor=aid;p.at=actor.at;
        // Complete positive warning covering the actor: evade move is cleared
        // and pose/engage consumer gates see covered+partial+timing_unknown.
        let mut frame=g::Frame{actors:vec![actor.clone()],ballistic:vec![p],
            strikes_checked:true,strikes_complete:true,
            strikes:vec![g::StrikeZone{center:post(8,10),kinds:2,radius:2}],..Default::default()};
        apply_strike_actor_risk(&mut frame);
        let q=&frame.ballistic[0];
        assert!(q.covered&&q.partial&&!q.unknown&&q.timing_unknown&&q.timely.is_none());
        assert!(q.move_to.is_none(),"warning zone must not produce a speculative move");
        // Complete no-warning review leaves the existing known projectile plan intact.
        let mut clean=g::Frame{actors:vec![actor.clone()],ballistic:vec![p],
            strikes_checked:true,strikes_complete:true,..Default::default()};
        apply_strike_actor_risk(&mut clean);
        assert_eq!(clean.ballistic[0].move_to,Some(post(5,10)));
        assert!(!clean.ballistic[0].unknown&&!clean.ballistic[0].partial);
        // Incomplete/Err scan with no positive zone: every reviewed actor is
        // Unknown and no speculative move survives.
        let mut unknown=g::Frame{actors:vec![actor],ballistic:vec![p],
            strikes_checked:true,strikes_complete:false,..Default::default()};
        apply_strike_actor_risk(&mut unknown);
        let q=&unknown.ballistic[0];
        assert!(q.unknown&&q.partial&&q.timing_unknown&&q.move_to.is_none());
    }
    #[test]
    fn strike_receiver_damage_keeps_zero_and_unknown_semantics(){
        use vera20k_sdk::Status;
        // Known zero is a known no-object-damage/invulnerable receiver, not Unknown.
        assert_eq!(strike_damage_outcome(Ok(Some(0))),(Some(0),false));
        assert_eq!(strike_damage_outcome(Ok(Some(125))),(Some(125),false));
        // Ok(None) is no centre-hit estimate for this kind; not an error.
        assert_eq!(strike_damage_outcome(Ok(None)),(None,false));
        // Err/HIDDEN/unsupported receiver or invalid negative stays Unknown.
        assert_eq!(strike_damage_outcome(Err(Status::Unsupported)),(None,true));
        assert_eq!(strike_damage_outcome(Err(Status::Refused)),(None,true));
        assert_eq!(strike_damage_outcome(Ok(Some(-1))),(None,true));
    }
    #[test]
    fn bunker_enter_site_uses_exact_positive_pairs_and_supports_multiple_own_sites(){
        let aid=|n:i64|ActorId{session:1,native:n,incarnation:1};
        let site=|n:i64,x:u16|g::BunkerSite{id:aid(n),ty:300,at:post(x,10),hp:900};
        let sites=[site(1,10),site(2,20),site(3,30)];
        // Old Host/unavailable pair: confirmed() would Err/Unsupported, never
        // reach this selector; even if called with all false, no site is guessed.
        assert_eq!(choose_bunker_enter_site(&sites,post(14,10),&|_|false,|_|false,||true),None);
        // Multiple own sites: only the exact Ok(true) pair candidates are
        // considered; remote site 3 confirmed positive is selected when 1/2 are
        // unknown/false (unknown/Err never turns into a negative or positive).
        let chosen=choose_bunker_enter_site(&sites,post(14,10),&|p|p.xy==(30,10),
            |s|s.id.native==3,||true).expect("positive site 3");
        assert_eq!(chosen.id.native,3);
        // Two positive sites: useful equipment first, then nearest to actor.
        let chosen=choose_bunker_enter_site(&sites,post(24,10),&|p|p.xy==(20,10),
            |s|s.id.native==1||s.id.native==2,||true).expect("useful/nearest positive site");
        assert_eq!(chosen.id.native,2);
        // Budget gate refuses confirmation: no guessed fallback to any site and
        // no pair callback is invoked when budget_ok is false.
        let mut calls=0;
        let chosen=choose_bunker_enter_site(&sites,post(24,10),&|_|true,
            |s|{calls+=1;s.id.native==3},||false);
        assert_eq!(chosen,None);
        assert_eq!(calls,0,"budget gate prevents any unconfirmed pair query");
    }
    #[test]
    fn special_unit_cap_marks_over_limit_incomplete_and_never_claims_coverage(){
        assert!(special_units_covered(0));
        assert!(special_units_covered(g::SPECIAL_MAX_UNITS));
        assert!(!special_units_covered(g::SPECIAL_MAX_UNITS+1));
        assert!(!special_units_covered(g::SPECIAL_MAX_UNITS*4));
        let over:Vec<usize>=(0..g::SPECIAL_MAX_UNITS+1).collect();
        assert_eq!(over.iter().take(g::SPECIAL_MAX_UNITS).count(),g::SPECIAL_MAX_UNITS);
        assert!(!special_units_covered(over.len()));
    }
    #[test]
    fn special_evade_late_admission_requires_exact_projected_safe_post(){
        use skylyn::core::Fact;
        let actor=ActorId{session:1,native:20,incarnation:1};
        let controller=g::SpecialController{raw:90,ty:900,at:post(10,10),
            reach:Fact::Known(5),operational:Fact::Known(true),mobile_target:true,
            invulnerable:Fact::Known(false),controlled_friend:Fact::Known(false)};
        let sp_post=|x:u16|g::SpecialPost{post:post(x,10),reachable:Fact::Known(true),
            safe_destination:Fact::Known(true)};
        let unit=g::SpecialUnit{actor,ty:70,at:post(15,10),controllable:Fact::Known(true),
            immune:Fact::Known(false),deployed:Fact::Known(false),mission:Fact::Known(0),
            target:Fact::Known(0),destination:Fact::Known(0),emergency_interrupt:Fact::Known(true),
            can_crush:Fact::Known(false),posts:vec![sp_post(21),sp_post(23)],
            stationary_counter:vec![],crush:vec![]};
        let sp=g::SpecialFrame{at:1,complete:true,controllers:vec![controller],units:vec![unit.clone()]};
        // Legal projected post passes Host late admission wrapper.
        assert!(special_evade_admitted(&sp,&unit,90,post(23,10)));
        // Unprojected post / wrong cell / wrong source / unknown safe/reachable /
        // incomplete frame / unit not in frame all stay false.
        assert!(!special_evade_admitted(&sp,&unit,90,post(27,10)));
        let mut wrong_cell=post(23,10);wrong_cell.cell=CellKey(999);
        assert!(!special_evade_admitted(&sp,&unit,90,wrong_cell));
        assert!(!special_evade_admitted(&sp,&unit,91,post(23,10)));
        let mut unknown_reach=unit.clone();unknown_reach.posts[1].reachable=Fact::Unknown;
        assert!(!special_evade_admitted(&sp,&unknown_reach,90,post(23,10)));
        let mut unknown_safe=unit.clone();unknown_safe.posts[1].safe_destination=Fact::Unknown;
        assert!(!special_evade_admitted(&sp,&unknown_safe,90,post(23,10)));
        let mut incomplete=sp.clone();incomplete.complete=false;
        assert!(!special_evade_admitted(&incomplete,&unit,90,post(23,10)));
        let mut other=unit.clone();other.actor=ActorId{session:1,native:21,incarnation:1};
        assert!(!special_evade_admitted(&sp,&other,90,post(23,10)));
    }
    #[test]
    fn perimeter_rows_read_is_positive_only_and_incomplete_on_error(){
        assert_eq!(perimeter_rows_read(false,Ok(vec![NO_HANDLE,Cell::at(20,21).0])),
            PerimeterRowsRead::Unavailable,"old Host keeps legacy path");
        assert_eq!(perimeter_rows_read(true,Ok(vec![NO_HANDLE,Cell::at(20,21).0])),
            PerimeterRowsRead::Complete(vec![(20,21)]));
        assert_eq!(perimeter_rows_read(true,Err(())),PerimeterRowsRead::Incomplete);
        assert_eq!(perimeter_rows_read(true,Ok(vec![])),PerimeterRowsRead::Complete(vec![]),
            "empty positive rows are not fabricated as cells and not absence proof");
        // F23 P2: >4 protected structures is truncated coverage => RingClearFacts.complete=false.
        assert!(!ring_perimeter_truncated(0));
        assert!(!ring_perimeter_truncated(4));
        assert!(ring_perimeter_truncated(5));
        assert!(ring_perimeter_truncated(16));
    }
}

#[cfg(test)]
mod round31_modifier_tests{
    use super::*;
    use vera20k_sdk::Status;
    #[test]
    fn deployed_ring_range_and_disable_use_base_ring_and_positive_module_block_only(){
        let ring=Ring{minimum:0,maximum:6*256,volley:5_000,rate90:1_500};
        assert_eq!(engagement::base_range_mods(),(vera20k_sdk::FIXED_ONE,0));
        assert_eq!(engagement::adjusted(ring,engagement::base_range_mods(),false),Some(ring));
        assert!(engagement::module_disable_blocks(Ok(1)));
        assert!(engagement::module_disable_blocks(Ok(-1)));
        assert!(!engagement::module_disable_blocks(Ok(0)),"zero module layer is not proof of effective enabled");
        assert!(!engagement::module_disable_blocks(Err(Status::Unsupported)),"old Host missing disable stays unknown, not positive block");
        assert!(!engagement::module_disable_blocks(Err(Status::Gone)));
    }
}


#[cfg(test)]
mod public_warning_projection_contract_tests {
    use super::*;
    use skylyn::ra2::l0::policy::asset_policy::StrikeWarning;
    #[test]
    fn map_wide_warning_projection_keeps_positive_remote_zone_and_partialness(){
        let mut frame=g::Frame::default();
        let remote=StrikeWarning{cell:(90,70),kinds:3,radius:5};
        project_strike_scan(&mut frame,&maintenance::PublicStrikeScan{
            warnings:vec![remote],complete:false});
        assert!(frame.strikes_checked&&!frame.strikes_complete);
        assert_eq!(frame.strikes.len(),1);
        assert_eq!(frame.strikes[0].center.xy,remote.cell);
        project_strike_scan(&mut frame,&maintenance::PublicStrikeScan{
            warnings:vec![],complete:true});
        assert!(frame.strikes_checked&&frame.strikes_complete&&frame.strikes.is_empty());
        project_strike_scan(&mut frame,&maintenance::PublicStrikeScan{
            warnings:(0..=STRIKE_MAX_ZONES).map(|x|StrikeWarning{cell:(x as u16,70),..remote}).collect(),
            complete:true});
        assert!(!frame.strikes_complete);
        assert_eq!(frame.strikes.len(),STRIKE_MAX_ZONES);
    }
}
