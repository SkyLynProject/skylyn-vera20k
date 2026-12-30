//! M08–M09 ordinary no-money paradrop or unarmed stock reconnaissance. The native launch remains the
//! authority for legal activation; a cleared apron is not a landing oracle.
use super::*;
use super::front;
use skylyn::ra2::runtime::{ability::{self as planner,Charge,ChronoMember,ChronoPlan,Frame,Quote,Kind,SuperOpsBuilding,SuperOpsEnemy,SuperOpsFrame,SuperOpsSource,SuperOpsUnit},theater::{Frame as Theater,Focus},mobility as m,front::rotation::Post};
use aux_production::{flag,integer};
use vera20k_sdk::{Layer,Relation};
const FLOOR:i32=270_000;
#[path="ability/area.rs"]
mod area;
use skylyn::ra2::runtime::ability::area as ar;
use std::collections::BTreeSet;
use skylyn::ra2::runtime::seat;
// The current Runtime still routes strategic launches through Domain::Abilities.
// Until the strategic domain is separated end-to-end, conservatively require
// both the ordinary ability and the native strategic super-weapon claim.
fn granted(me:House)->bool{client::get(me,Prop::ControlDomains).ok().and_then(seat::delegation).is_some_and(|g|g.abilities&&g.super_weapons)}
fn charge(me:House,raw:i64,ty:i64)->Option<Charge>{
    // Ref wrappers carry the raw tagged reference; Super is not an object.
    let r=Techno(raw);
    if client::get(r,Prop::Owner)!=Ok(me.0)||client::get(r,Prop::Type)!=Ok(ty){return None;}
    let ready=client::get(r,Prop::Ready).ok()?;
    let percent=client::get(r,Prop::ChargePercent).ok()?;
    if ![0,1].contains(&ready)||!(0..=100).contains(&percent){return None;}
    Some(Charge{raw,ty,ready:ready==1,percent})
}
fn name(ty:i64)->Option<String>{
    let mut b=[0;128];Some(client::name_of(NameKind::SuperWeapon,TypeRef(ty).id(),&mut b).ok()?.to_owned())
}
/// Pure 435 tri-state over positive/negative exact-cell query rows: positive
/// row => Some(true); an explicit Eq0 row => Some(false); missing/Err/HIDDEN/
/// Unsupported => None so callers keep the existing admission path instead
/// of treating Unsupported as 0/1.
fn super_target_cell_outcome(available:bool,budget_ok:bool,pos:Option<Vec<i64>>,
    neg:Option<Vec<i64>>,cell:i64)->Option<bool>{
    if !available||!budget_ok{return None;}
    let pos=pos?;
    if pos.iter().any(|&r|r==cell){return Some(true);}
    let neg=neg?;
    if neg.iter().any(|&r|r==cell){return Some(false);}
    None
}
/// Host 435 exact own-house SuperWeapon target-cell evidence (SeenBy me, exact
/// SuperWeapon TypeRef resolved from the source ty). Unavailable/old Host/
/// budget/fog/Unsupported/ambiguous => None fallback; never converts Err or
/// unsupported to a negative.
fn super_target_cell_admits(me:House,sw_ty:i64,cell_raw:i64)->Option<bool>{
    if !crate::adapter_facts::super_target_admits_available(){return None;}
    if client::budget_left()<FLOOR+35_000{return None;}
    let Some(n)=name(sw_ty)else{return None;};
    let Ok(sw_ref)=TypeRef::super_weapon(&n)else{return None;};
    if sw_ref.id()!=TypeRef(sw_ty).id(){return None;}
    let c=Cell(cell_raw);
    if Cell::at(c.x(),c.y()).0!=cell_raw{return None;}
    let query=|val:i64|->Option<Vec<i64>>{
        if client::budget_left()<FLOOR+15_000{return None;}
        let q=Find::cells().within(c,1,1).of_type(sw_ref).seen_by(me)
            .where_prop(Prop::SuperTargetAdmits,Op::Eq,val);
        pages::<8>(q,1).complete().ok()
    };
    let pos=query(1);
    let neg=if pos.as_ref().is_some_and(|v|v.iter().any(|&r|r==cell_raw)){None}else{query(0)};
    super_target_cell_outcome(true,true,pos,neg,cell_raw)
}
/// Bounded 436/437 Objects query for one exact SuperWeapon TypeRef. None on
/// unavailable/budget/read/truncation/Unsupported: callers leave tri-state
/// Unknown (never reject legal targets). Hidden/disguised objects never match
/// by Host seat gate; only observed own/visible enemy raws are marked.
fn super_weapon_object_query(me:House,sw_ref:TypeRef,prop:Prop,value:i64)->Option<Vec<i64>>{
    if client::budget_left()<FLOOR+30_000{return None;}
    let q=Find::objects().of_type(sw_ref).seen_by(me)
        .where_prop(prop,Op::Eq,value);
    pages::<64>(q,8).complete().ok()
}
/// Pure 436/437 marking: both Eq1 and Eq0 scans must complete; only observed
/// enemy rows appearing in positive or explicit-negative rows are recorded;
/// rows absent from both (hidden/disguised/Unsupported/foreign) stay Unknown.
fn super_weapon_enemy_marks(enemies:&[SuperOpsEnemy],sw_ty:i64,
    pos:Option<Vec<i64>>,neg:Option<Vec<i64>>)->Vec<(i64,i64,bool)>{
    let (Some(pos),Some(neg))=(pos,neg)else{return Vec::new();};
    let mut out=Vec::new();
    for e in enemies{
        if pos.iter().any(|&r|r==e.raw){out.push((sw_ty,e.raw,true));}
        else if neg.iter().any(|&r|r==e.raw){out.push((sw_ty,e.raw,false));}
    }
    out
}
fn recon_rules(n:&str)->bool{
    let configured=rule(n,"SpyPlane.Type");
    let count=rule(n,"SpyPlane.Count");
    let mission=rule(n,"SpyPlane.Mission");
    if !configured.is_some_and(|s|s.is_empty()||s.eq_ignore_ascii_case("SPYP"))
        ||!count.is_some_and(|s|s.is_empty()||s.parse::<u32>().ok()==Some(1))||!mission.is_some_and(|s|s.is_empty()){return false;}
    let Ok(id)=client::lookup(NameKind::TechnoType,"SPYP")else{return false;};
    let ty=TypeRef::new(NameKind::TechnoType,id);
    let Some(infantry)=rule("General","AllyParaDropInf")else{return false;};
    let Some(counts)=rule("General","AllyParaDropNum")else{return false;};
    let inf:Vec<_>=infantry.split(',').map(str::trim).collect();
    let nums:Vec<_>=counts.split(',').map(str::trim).collect();
    // Native stock SPYP uses its camera "weapon" Range and Damage as
    // distance and reveal radius, never as a fired attack in these missions.
    let Ok(camera_id)=client::lookup(NameKind::Weapon,"SpyCameraWeapon")else{return false;};
    let camera=TypeRef::new(NameKind::Weapon,camera_id);
    !infantry.is_empty()&&!counts.is_empty()&&inf.len()==nums.len()&&inf.iter().all(|s|!s.is_empty())
        &&nums.iter().all(|s|s.parse::<u32>().is_ok_and(|n|n>0))
        &&client::get(ty,Prop::Category)==Ok(Category::Aircraft as i64)
        &&rule("SPYP","Primary").is_some_and(|s|s.eq_ignore_ascii_case("SpyCameraWeapon"))
        &&client::get(camera,Prop::Range).is_ok_and(|r|r>0)
        &&client::get(camera,Prop::Damage).is_ok_and(|radius|(1..=20).contains(&radius))
        &&["Secondary","ElitePrimary","EliteSecondary"].into_iter().all(|k|rule("SPYP",k).is_some_and(|s|s.is_empty()||s.eq_ignore_ascii_case("none")))
        &&rule("SPYP","FlyBy").is_some_and(|s|matches!(s.to_ascii_lowercase().as_str(),"yes"|"true"|"1"))
        &&["Landable","Selectable"].into_iter().all(|k|rule("SPYP",k).is_some_and(|s|matches!(s.to_ascii_lowercase().as_str(),"no"|"false"|"0")))
}
fn recon_target(me:House,q:Quote)->bool{
    let u=Techno(q.threat.id);let c=Cell(q.target.cell.0);
    q.target==q.threat.at&&m::distance(q.core.at,q.target)<=18
        &&client::get(c,Prop::Revealed)==Ok(1)&&client::get(u,Prop::OnMap)==Ok(1)
        &&client::get(u,Prop::Type)==Ok(q.threat.ty)&&client::get(u,Prop::Cell)==Ok(q.target.cell.0)
        &&client::get(u,Prop::Owner).is_ok_and(|h|h!=me.0&&h!=NO_HANDLE)
        &&client::get(u,Prop::Health).is_ok_and(|hp|hp>0)
}
fn allowed(ty:i64)->Option<(String,Kind)>{
    let n=name(ty)?;
    let kind=match rule(&n,"Type")?.to_ascii_lowercase().as_str(){
        "paradrop"|"amerparadrop"=>Kind::Paradrop,
        "spyplane" if recon_rules(&n)=>Kind::Recon,
        _=>return None,
    };
    let money=rule(&n,"Money.Amount")?;
    if !money.is_empty()&&money.parse::<i64>().ok()!=Some(0){return None;}
    for k in ["UseWeeds","UseWeed","ManualControl","UseChargeDrain","PreClick","PostClick","SW.AutoFire","SW.UseAITargeting"]{
        if !matches!(rule(&n,k)?.to_ascii_lowercase().as_str(),""|"no"|"false"|"0"){return None;}
    }
    Some((n,kind))
}
fn controlled_by_foreign_state(fact:Result<bool,Status>)->bool{matches!(fact,Ok(true))}
fn foreign_controlled(u:Techno)->bool{
    controlled_by_foreign_state(crate::adapter_facts::controlled_by_foreign(u))
}
fn provider(me:House,grant:Delegation,raw:i64,ty:i64,n:&str)->bool{
    let u=Techno(raw);
    let Some(b)=aux_production::name(ty)else{return false;};
    if foreign_controlled(u){return false;}
    client::get(u,Prop::Owner)==Ok(me.0)&&client::get(u,Prop::Type)==Ok(ty)
        &&client::get(TypeRef(ty),Prop::Category)==Ok(Category::Building as i64)
        &&client::get(u,Prop::OnMap)==Ok(1)&&client::get(u,Prop::UnderConstruction)==Ok(0)
        &&client::get(u,Prop::HealthPercent).is_ok_and(|h|h>0)&&unselected(u)
        &&grant.allows_entity(Domain::Abilities,grouped(u))
        &&["SuperWeapon","SuperWeapon2"].into_iter().any(|k|rule(&b,k).is_some_and(|s|s.eq_ignore_ascii_case(n)))
}
/// Provider discovery is rule-driven over the current own roster, not the
/// limited economy Asset roles: a superweapon building can be Role::Other in
/// the production projection and still be the real native launcher.
fn find_provider(me:House,grant:Delegation,own:&[(ActorId,i64)],blocked:&BTreeSet<i64>,n:&str)->Option<(ActorId,i64)>{
    for &(id,ty) in own.iter().take(384){
        if client::budget_left()<FLOOR{return None;}
        if blocked.contains(&id.native)||client::get(TypeRef(ty),Prop::Category)!=Ok(Category::Building as i64){continue;}
        if provider(me,grant,id.native,ty,n){return Some((id,ty));}
    }
    None
}
fn offset(p:Post,dx:i32,dy:i32)->Option<Post>{
    Some(mobility::post(Cell::at(u16::try_from(i32::from(p.xy.0)+dx).ok()?,u16::try_from(i32::from(p.xy.1)+dy).ok()?)))
}
fn apron(p:Post)->bool{
    let id=client::get(Cell(p.cell.0),Prop::Zone_Infantry).ok();
    if !id.is_some_and(|z|z>0){return false;}
    (-1..=1).all(|dx|(-1..=1).all(|dy|offset(p,dx,dy).is_some_and(|q|{
        let c=Cell(q.cell.0);
        client::get(c,Prop::Revealed)==Ok(1)&&client::get(c,Prop::Obstructed)==Ok(0)
            &&client::get(c,Prop::BridgeDeck)==Ok(0)&&client::get(c,Prop::Passable_Foot)==Ok(1)
            &&client::get(c,Prop::Zone_Infantry).ok()==id
    })))
}
/// House-level aggregate power preflight for superweapon funding only. It is
/// NOT an individual building/unit operational fact: LowPower/PowerBlackout,
/// OnlineLatch/Derelict and Deactivation/PoweredBySource remain distinct;
/// individual powered facts are Unknown until Host-sdk exposes them.
fn funded(me:House)->bool{
    client::get(me,Prop::PowerOutput).ok().zip(client::get(me,Prop::PowerDrain).ok()).is_some_and(|(a,b)|a>=b)
}
fn chrono_flag_off(n:&str,k:&str)->bool{
    rule(n,k).is_some_and(|v|matches!(v.to_ascii_lowercase().as_str(),""|"no"|"false"|"0"))
}
fn chrono_zero_money(n:&str)->bool{
    rule(n,"Money.Amount").is_some_and(|v|v.is_empty()||v.parse::<i64>().ok()==Some(0))
}
fn chrono_defer_off(n:&str)->bool{
    rule(n,"SW.Deferment").is_some_and(|v|v.is_empty()||v.parse::<i64>().ok()==Some(0))
}
fn chrono_sphere_rules(n:&str)->bool{
    rule(n,"Type").is_some_and(|v|v.eq_ignore_ascii_case("ChronoSphere"))
        && rule(n,"PreClick").is_some_and(|v|matches!(v.to_ascii_lowercase().as_str(),"yes"|"true"|"1"))
        && ["PostClick","ManualControl","UseChargeDrain","SW.AutoFire","SW.UseAITargeting","UseWeeds","UseWeed","SW.VirtualCharge"]
            .into_iter().all(|k|chrono_flag_off(n,k))
        && chrono_zero_money(n)&&chrono_defer_off(n)
        && rule(n,"PreDependent").is_some_and(|v|v.is_empty())
}
fn chrono_warp_rules(n:&str,sphere_name:&str,sphere_id:i32)->bool{
    rule(n,"Type").is_some_and(|v|v.eq_ignore_ascii_case("ChronoWarp"))
        && rule(n,"PostClick").is_some_and(|v|matches!(v.to_ascii_lowercase().as_str(),"yes"|"true"|"1"))
        && ["PreClick","ManualControl","UseChargeDrain","SW.AutoFire","SW.UseAITargeting","UseWeeds","UseWeed","SW.VirtualCharge"]
            .into_iter().all(|k|chrono_flag_off(n,k))
        && chrono_zero_money(n)&&chrono_defer_off(n)
        && rule(n,"PreDependent").is_some_and(|v|v.is_empty()||v.eq_ignore_ascii_case(sphere_name)
            ||v.parse::<i32>().ok().is_some_and(|i|i==sphere_id||i<0))
}
/// Discover the PostClick partner by rules: Type=ChronoWarp, PostClick=yes,
/// and PreDependent matching the granted ChronoSphere type (name or index).
/// No hardcoded stock type name is assumed; the bounded walk covers every
/// [SuperWeaponTypes] position whose name the rules answer.
fn chrono_partner(sphere_name:&str,sphere_id:i32)->Option<(i32,String)>{
    let mut buf=[0u8;128];
    for index in 0..64i32{
        let Ok(text)=client::name_of(NameKind::SuperWeapon,index,&mut buf)else{break;};
        let n=text.to_owned();
        if chrono_warp_rules(&n,sphere_name,sphere_id){return Some((index,n));}
    }
    None
}
fn chrono_delay()->u64{
    match rule("General","ChronoDelay"){
        Some(v) if v.is_empty()=>60,
        Some(v)=>v.parse::<i64>().ok().filter(|d|(1..=300).contains(d)).map_or(0,|d|d as u64),
        None=>0,
    }
}
/// The granted ChronoSphere super reference owned by this house. A Ready
/// super is discovered with the native filter; the non-ready observation is
/// only used while the runtime has an exact pending two-stage obligation
/// (allow_warp), so an ordinary charging cooldown never pays for planning.
fn chrono_sphere_of(me:House,allow_warp:bool)->Option<(i64,i64,String,bool)>{
    let ready_rows=pages::<16>(Find::super_weapons().owned_by(me).where_prop(Prop::Ready,Op::Eq,1),1)
        .complete().ok()?;
    let mut inspect=|raw:i64,ready:bool|->Option<(i64,i64,String,bool)>{
        let ty=client::get(Techno(raw),Prop::Type).ok()?;
        let n=name(ty)?;
        if !chrono_sphere_rules(&n)||client::get(Techno(raw),Prop::Owner)!=Ok(me.0){return None;}
        Some((raw,ty,n,ready))
    };
    for raw in ready_rows{
        if client::budget_left()<FLOOR{return None;}
        if let Some(found)=inspect(raw,true){return Some(found);}
    }
    if !allow_warp{return None;}
    let rows=pages::<16>(Find::super_weapons().owned_by(me),1).complete().ok()?;
    for raw in rows{
        if client::budget_left()<FLOOR{return None;}
        if let Some((raw,ty,n,_))=inspect(raw,false){
            let ready=client::get(Techno(raw),Prop::Ready)==Ok(1)
                &&client::get(Techno(raw),Prop::ChargePercent)==Ok(100);
            return Some((raw,ty,n,ready));
        }
    }
    None
}
/// Positive own-only parasite or two-sided tank-bunker installation risk;
/// Err/Unsupported stays Unknown and does not block legacy fixtures.
fn risk_state(parasite:Result<bool,Status>,bunker:Result<Option<Techno>,Status>)->bool{
    matches!(parasite,Ok(true))||matches!(bunker,Ok(Some(_)))
}
fn risk_blocked(u:Techno)->bool{
    risk_state(crate::adapter_facts::has_parasite(u),
        crate::adapter_facts::own_tank_bunker(u))
}
fn chrono_member(me:House,grant:Delegation,id:ActorId,ty:i64)->Option<(Post,(Prop,Prop))>{
    if client::get(TypeRef(ty),Prop::Category)!=Ok(Category::Vehicle as i64){return None;}
    let u=Techno(id.native);
    if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::Type)!=Ok(ty)
        ||client::get(u,Prop::OnMap)!=Ok(1)||client::get(u,Prop::HealthPercent).ok()?<50{return None;}
    if !idle(u)||client::get(u,Prop::Target)!=Ok(NO_HANDLE)||client::get(u,Prop::Destination)!=Ok(NO_HANDLE)
        ||client::get(u,Prop::Transport)!=Ok(NO_HANDLE)||client::get(u,Prop::PassengerCount)!=Ok(0)
        ||client::get(u,Prop::Parasite)!=Ok(NO_HANDLE)||client::get(u,Prop::Deployed)!=Ok(0)
        ||risk_blocked(u)
        ||foreign_controlled(u)
        ||client::get(u,Prop::OnBridge)!=Ok(0)
        ||matches!(crate::adapter_facts::warping(u),Ok(true))
        ||!unselected(u){return None;}
    if AUTONOMOUS&&client::get(u,Prop::ServiceLinkClear)!=Ok(1){return None;}
    if !grant.allows_entity(Domain::Forces,grouped(u)){return None;}
    let layer=client::get(u,Prop::Layer).ok()?;
    if layer!=Layer::Ground as i64&&layer!=Layer::Surface as i64{return None;}
    let n=aux_production::name(ty)?;
    for k in ["Naval","Underwater","JumpJet","BalloonHover","Organic","Suicide","Harvester","ResourceGatherer"]{
        if flag(&n,k,false)?{return None;}
    }
    if integer(&n,"Speed",0)?<=0{return None;}
    if !rule(&n,"DeploysInto")?.is_empty()||!rule(&n,"Enslaves")?.is_empty()||!rule(&n,"Spawns")?.is_empty(){return None;}
    if rule(&n,"Primary")?.is_empty()&&rule(&n,"Secondary")?.is_empty(){return None;}
    let facts=front::ground(TypeRef(ty))?;
    let raw=client::get(u,Prop::Cell).ok()?;
    if raw==NO_HANDLE{return None;}
    Some((mobility::post(Cell(raw)),facts))
}
fn important_contact(ty:i64)->bool{
    matches!(classify(TypeRef(ty)),Some(Role::Yard|Role::Building(_)))
        ||aux_production::name(ty).is_some_and(|n|
            ["SuperWeapon","SuperWeapon2"].iter().any(|k|rule(&n,k).is_some_and(|v|!v.is_empty()))
            ||rule(&n,"Factory").is_some_and(|v|!v.is_empty()))
}
/// Bounded two-stage Chronosphere plan. The PreClick source is the 3x3 ground
/// cohort around an own mechanical vehicle cell; the destination is a visible
/// walkable offset from a currently visible enemy building translating every
/// member by its exact source offset. Terrain-only checks precede one
/// occupancy query; unknown terrain/visibility never becomes a candidate.
fn chrono_offer(me:House,grant:Delegation,t:&Theater,own:&[(ActorId,i64)],blocked:&BTreeSet<i64>,
    allow_warp:bool,now:u64)->Option<ChronoPlan>{
    if client::budget_left()<FLOOR+40_000{return None;}
    let (sphere_raw,sphere_ty,sphere_name,ready)=chrono_sphere_of(me,allow_warp)?;
    if !ready&&!allow_warp{return None;}
    let sphere_id=TypeRef(sphere_ty).id();
    let (warp_index,_warp_name)=chrono_partner(&sphere_name,sphere_id)?;
    let warp_ref=TypeRef::new(NameKind::SuperWeapon,warp_index);
    let delay=chrono_delay();
    if delay==0||!t.contacts_complete{return None;}
    let core=t.defense().and_then(|f|f.threatened)
        .or_else(||t.cores.iter().copied().find(|c|c.important()))?;
    let provider=find_provider(me,grant,own,blocked,&sphere_name)?;
    let mut eligible:Vec<(ActorId,i64,Post,(Prop,Prop))>=Vec::new();
    for &(id,ty) in own.iter().take(96){
        if eligible.len()>=12||client::budget_left()<FLOOR+30_000{break;}
        if blocked.contains(&id.native)||id.native==provider.0.native||id.native==sphere_raw{continue;}
        if let Some((at,facts))=chrono_member(me,grant,id,ty){eligible.push((id,ty,at,facts));}
    }
    if eligible.len()<2{return None;}
    eligible.sort_by_key(|(id,_,at,_)|(at.cell.0,*id));
    let mut targets:Vec<m::Contact>=t.contacts.iter().copied().filter(|c|c.building&&c.hp>0&&c.ty!=0&&c.id!=0
        &&!own.iter().any(|(id,_)|id.native==c.id)&&m::distance(core.at,c.at)<=48).collect();
    targets.sort_by_key(|c|(!important_contact(c.ty),m::distance(core.at,c.at),c.id));
    targets.truncate(3);
    if targets.is_empty(){return None;}
    let mut sources=BTreeSet::new();
    for (_,_,at,_) in eligible.iter(){
        if sources.len()>=4{break;}
        sources.insert(at.cell.0);
    }
    let offsets=[(8i32,0i32),(-8,0),(0,8),(0,-8),(8,8),(8,-8),(-8,8),(-8,-8),(12,0),(-12,0),(0,12),(0,-12)];
    let mut best:Option<((i64,usize,std::cmp::Reverse<i64>,std::cmp::Reverse<i64>),ChronoPlan)>=None;
    for &source_cell in &sources{
        if client::budget_left()<FLOOR+20_000{break;}
        let Some(source)=eligible.iter().find(|(_,_,at,_)|at.cell.0==source_cell).map(|(_,_,at,_)|*at)else{continue;};
        let cohort:Vec<_>=eligible.iter().filter(|(_,_,at,_)|m::distance(*at,source)<=1).copied().collect();
        if cohort.len()<2||cohort.len()>9
            ||cohort.iter().map(|(_,_,at,_)|at.cell).collect::<BTreeSet<_>>().len()!=cohort.len(){continue;}
        for &target in &targets{
            if client::budget_left()<FLOOR+10_000{break;}
            if m::distance(source,target.at)<=1{continue;}
            let mut found=false;
            for &(dx,dy) in &offsets{
                if client::budget_left()<FLOOR+10_000{break;}
                let (Ok(x),Ok(y))=(u16::try_from(i32::from(target.at.xy.0)+dx),
                    u16::try_from(i32::from(target.at.xy.1)+dy))else{continue;};
                let dest=mobility::post(Cell::at(x,y));
                if dest==source||dest.cell.0==0{continue;}
                if client::get(Cell(dest.cell.0),Prop::Revealed)!=Ok(1){continue;}
                let mut members=Vec::with_capacity(cohort.len());
                let mut landings=BTreeSet::new();
                let mut saved=0i64;
                let mut ok=true;
                for &(id,ty,origin,facts) in &cohort{
                    let (Ok(lx),Ok(ly))=(u16::try_from(i32::from(dest.xy.0)+i32::from(origin.xy.0)-i32::from(source.xy.0)),
                        u16::try_from(i32::from(dest.xy.1)+i32::from(origin.xy.1)-i32::from(source.xy.1)))else{ok=false;break;};
                    let landing=mobility::post(Cell::at(lx,ly));
                    if landing.cell.0==0||landing==origin||!landings.insert(landing.cell){ok=false;break;}
                    let c=Cell(landing.cell.0);
                    if client::get(c,Prop::Revealed)!=Ok(1)||client::get(c,facts.1)!=Ok(1)
                        ||client::get(c,Prop::Obstructed)!=Ok(0)||client::get(c,Prop::BridgeDeck)!=Ok(0){ok=false;break;}
                    let before=i64::from(m::distance(origin,target.at));
                    let after=i64::from(m::distance(landing,target.at));
                    if after>=before{ok=false;break;}
                    saved=saved.saturating_add(before-after);
                    members.push(ChronoMember{raw:id.native,ty,origin,landing});
                }
                if !ok||saved<i64::try_from(members.len()).ok()?.saturating_mul(12){continue;}
                if client::budget_left()<FIND_RESERVE+30_000{continue;}
                let Ok(rows)=pages::<32>(Find::objects().seen_by(me).where_prop(Prop::Visible,Op::Eq,1)
                    .where_prop(Prop::OnMap,Op::Eq,1).near(Cell(dest.cell.0),5*256),1).complete()else{continue;};
                let mut clear=true;
                for raw in rows{
                    if client::budget_left()<FLOOR{clear=false;break;}
                    if raw==0{continue;}
                    let Ok(c)=client::get(Techno(raw),Prop::Cell)else{clear=false;break;};
                    if landings.contains(&CellKey(c)){clear=false;break;}
                }
                if !clear{continue;}
                let plan=ChronoPlan{at:now,provider:provider.0,provider_ty:provider.1,sphere_raw,sphere_ty,
                    sphere_type_id:sphere_id,warp_ty:warp_ref.0,warp_type_id:warp_index,core,threat:target,
                    source,destination:dest,members:members.clone(),select_ready:ready,warp_ready:!ready,
                    warp_delay:delay};
                let key=(saved,members.len(),std::cmp::Reverse(i64::from(source.cell.0)),
                    std::cmp::Reverse(i64::from(dest.cell.0)));
                if best.as_ref().is_none_or(|(old,_)|key>*old){best=Some((key,plan));}
                found=true;
                break;
            }
            if found&&best.is_some()&&client::budget_left()<FLOOR+15_000{break;}
        }
    }
    best.map(|(_,p)|p)
}
fn super_ops_stock_offsets()->Vec<(i32,i32)>{
    (-1..=1).flat_map(|dy|(-1..=1).map(move |dx|(dx,dy))).collect()
}
fn super_ops_combat(n:&str)->Option<bool>{
    let mut any=false;
    for slot in ["Primary","Secondary"]{
        let w=rule(n,slot)?;
        if w.is_empty(){continue;}
        let wid=client::lookup(NameKind::Weapon,&w).ok()?;
        if client::get(TypeRef::new(NameKind::Weapon,wid),Prop::Damage).ok()? > 0{any=true;}
    }
    Some(any)
}
/// Rule-verified source shape for W14 super_ops: stock 3x3 footprint for
/// Curtain/Shield/ChronoSphere and stock area kinds, Dominator radius from
/// General.DominatorCaptureRange, duration from area::profile hold (or
/// ChronoDelay for ChronoSphere). Unknown/unsupported shapes are omitted.
fn super_ops_source_shape(ty:i64)->Option<(Kind,Vec<(i32,i32)>,u64,bool,bool)>{
    let n=name(ty)?;
    if chrono_sphere_rules(&n){
        let delay=chrono_delay();
        if delay==0{return None;}
        return Some((Kind::Chrono,super_ops_stock_offsets(),delay,true,true));
    }
    if let Some((_pn,p))=area::profile(ty){
        let offsets=match p.kind{
            Kind::Dominator=>{
                let r=integer("General","DominatorCaptureRange",2)?;
                if !(1..=10).contains(&r){return None;}
                (-r..=r).flat_map(|dy|(-r..=r).map(move |dx|(dx,dy))).collect()
            }
            _=>super_ops_stock_offsets(),
        };
        return Some((p.kind,offsets,p.hold,p.debit>=0,false));
    }
    if let Some((_n,k))=allowed(ty){
        // Non-area stock kinds have no native muster footprint; expose only
        // their rule-verified kind/ETA/money with an empty footprint so they
        // can never authorize muster seat selection.
        return Some((k,Vec::new(),0,true,false));
    }
    None
}
fn super_ops_cheb(a:(u16,u16),b:(u16,u16))->i32{
    i32::from(a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)))
}
/// Own/current activity projection: idle missions are Guard/AreaGuard/Sleep
/// (or native 255) with no target and no destination; every other mission or
/// any current target/destination is an active command. Missing mission is
/// unknown -> false (old Host/no-field conservative).
fn super_ops_ordered(mission:Option<i64>,target:Option<i64>,
    destination:Option<(u16,u16)>)->bool{
    match mission{
        Some(m) if matches!(m,x if x==Mission::Guard as i64||x==Mission::AreaGuard as i64
            ||x==Mission::Sleep as i64||x==255)=>target.is_some()||destination.is_some(),
        Some(_)=>true,
        None=>false,
    }
}
/// Host has no Guest manual-hold list; hold-like own-only facts are player
/// hand control (selected/group/team-script), foreign control and
/// IgnoreOrders!=0. All false means controllable own; unknown keeps caller's
/// conservative false when facts unavailable.
fn super_ops_held(hand_ok:bool,foreign_controlled:bool,ignore_orders_ok:bool)->bool{
    !hand_ok||foreign_controlled||!ignore_orders_ok
}
/// Bounded anchor selection for visible-walkable scanning: up to max unique
/// own unit cells, preferring controllable ground vehicles; >max units do
/// not make the whole SuperOpsFrame incomplete, their uncovered safe/reset
/// facts simply stay unknown locally.
fn super_ops_walk_anchors(units:&[SuperOpsUnit],max:usize)->Vec<(u16,u16)>{
    let mut ranked:Vec<(bool,bool,u16,u16)>=units.iter().map(|u|{
        let preferred=u.controllable&&u.vehicle&&!u.inside_transport;
        let restricted=u.naval||u.jumpjet||u.balloon_hover;
        (!preferred,restricted,u.cell.1,u.cell.0)
    }).collect();
    ranked.sort();
    let mut seen=BTreeSet::new();let mut out=Vec::new();
    for (_,_,y,x) in ranked{
        if seen.insert((x,y)){out.push((x,y));if out.len()>=max{break;}}
    }
    out
}
/// Conservative safe cell: currently visible, positively ground-walkable,
/// unobstructed/non-bridge and no currently visible enemy (any class) within
/// 12 cells. Unknown/Unsupported cell reads are never safe.
fn super_ops_safe_cell(cell:(u16,u16),visible_enemies:&[(u16,u16)])->bool{
    let raw=Cell::at(cell.0,cell.1).0;
    if client::get(Cell(raw),Prop::Revealed)!=Ok(1){return false;}
    if crate::adapter_facts::ground_walkable(Cell(raw))!=Ok(true){return false;}
    if client::get(Cell(raw),Prop::Obstructed)!=Ok(0)||client::get(Cell(raw),Prop::BridgeDeck)!=Ok(0){
        return false;
    }
    !visible_enemies.iter().any(|e|super_ops_cheb(*e,cell)<=12)
}
/// DR-12H-01 W14 Host projection. Own-only facts/props, legal visible enemy
/// objects and visible passable cells; old Host (OwnSuperEta unavailable),
/// budget exhaustion, incomplete scans or unreadable required facts set
/// complete=false (or None) so unknown never authorizes. No hidden enemy,
/// occupant, inventory or civilian state is read.
fn super_ops_projection_gate(eta_available:bool,budget_left:i32)->Option<()>{
    if !eta_available||budget_left<FLOOR+80_000{None}else{Some(())}
}
/// Pure OwnSuperEta/Charge fusion: ready+100% is ETA0; otherwise only a
/// positive/zero OwnSuperEta fact yields ETA. Unavailable/None/Err/negative
/// or inconsistent ready-vs-eta keep complete=false (unknown never admits).
fn super_ops_source_eta(ready:bool,percent:i64,eta_available:bool,
    eta_fact:Result<Option<i64>,Status>)->(Option<u64>,bool){
    if !eta_available||(ready&&percent!=100){return (None,false);}
    let eta=if ready{0u64}else{match eta_fact{Ok(Some(v)) if v>=0=>v as u64,_=>return (None,false)}};
    if (eta==0)!=ready{return (None,false);}
    (Some(eta),true)
}
fn super_ops_unit_controllable(hand_ok:bool,foreign:bool,ignore_ok:bool,
    spawned:bool,handoff:bool,authorized:bool)->bool{
    hand_ok&&!foreign&&ignore_ok&&!spawned&&!handoff&&authorized
}
/// Only visible on-map living hostile non-own objects may enter SuperOpsEnemy.
fn super_ops_enemy_listed(visible:bool,on_map:bool,health:i64,is_enemy:bool,is_own:bool)->bool{
    visible&&on_map&&health>0&&is_enemy&&!is_own
}
/// Unknown/Err VisibleEnemyInvulnerable(376) is conservatively invulnerable
/// (never authorizes a target) and marks the projection incomplete.
fn super_ops_enemy_invulnerable(fact:Result<bool,Status>)->(bool,bool){
    match fact{
        Ok(true)=>(true,true),
        Ok(false)=>(false,true),
        Err(_)=>(true,false),
    }
}
fn project_super_ops(me:House,grant:Delegation,own:&[(ActorId,i64)],blocked:&BTreeSet<i64>,now:u64)->Option<SuperOpsFrame>{
    if super_ops_projection_gate(crate::adapter_facts::own_super_eta_available(),client::budget_left()).is_none(){return None;}
    let mut f=SuperOpsFrame{at:now,complete:true,..Default::default()};
    // Own mobile units (Infantry/Vehicle/Aircraft; buildings are not units).
    let mut actors:Vec<ActorId>=Vec::new();
    for &(id,ty) in own.iter().take(128){
        if client::budget_left()<FLOOR+35_000{f.complete=false;break;}
        let u=Techno(id.native);
        let Ok(cat)=client::get(u,Prop::Category)else{f.complete=false;continue;};
        if cat==Category::Projectile as i64{continue;}
        if cat==Category::Building as i64{
            if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::Type)!=Ok(ty)
                ||client::get(u,Prop::OnMap)!=Ok(1){continue;}
            let Ok(raw_cell)=client::get(u,Prop::Cell)else{f.complete=false;continue;};
            if raw_cell==NO_HANDLE{continue;}
            let (Ok(hp),Ok(strength))=(client::get(u,Prop::Health),client::get(u,Prop::Strength))else{f.complete=false;continue;};
            if hp<=0||strength<=0||hp>strength{continue;}
            let Some(n)=aux_production::name(ty)else{f.complete=false;continue;};
            let Some(construction_yard)=flag(&n,"ConstructionYard",false)else{f.complete=false;continue;};
            let Some(refinery)=flag(&n,"Refinery",false)else{f.complete=false;continue;};
            let Some(power)=integer(&n,"Power",0)else{f.complete=false;continue;};
            let Some(base_defense)=flag(&n,"IsBaseDefense",false)else{f.complete=false;continue;};
            let factory=match rule(&n,"Factory"){Some(v)=>!v.is_empty()&&!v.eq_ignore_ascii_case("none"),
                None=>{f.complete=false;false}};
            let Some(build_const_eligible)=flag(&n,"BuildConst",false)else{f.complete=false;continue;};
            let Some(resource_destination)=flag(&n,"ResourceDestination",false)else{f.complete=false;continue;};
            let cost=client::get(TypeRef(ty),Prop::Cost).ok().unwrap_or(0);
            if client::get(TypeRef(ty),Prop::Cost).is_err(){f.complete=false;}
            let c=Cell(raw_cell);
            f.own_buildings.push(SuperOpsBuilding{raw:id.native,ty,cell:(c.x(),c.y()),hp,strength,
                construction_yard,refinery,power:i64::from(power),base_defense,factory,resource_destination,
                build_const_eligible,cost});
            if f.own_buildings.len()>=64{f.complete=false;break;}
            continue;
        }
        if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::Type)!=Ok(ty){continue;}
        if client::get(u,Prop::OnMap)!=Ok(1){continue;}
        let Ok(raw_cell)=client::get(u,Prop::Cell)else{f.complete=false;continue;};
        if raw_cell==NO_HANDLE{continue;}
        let (Ok(hp),Ok(strength))=(client::get(u,Prop::Health),client::get(u,Prop::Strength))else{f.complete=false;continue;};
        if hp<=0||strength<=0||hp>strength{continue;}
        let Some(n)=aux_production::name(ty)else{f.complete=false;continue;};
        let speed=integer(&n,"Speed",0)?;
        let points=integer(&n,"Points",0)?;
        let combat=super_ops_combat(&n)?;
        let cargo=integer(&n,"Passengers",0)?;
        let spawned=flag(&n,"Spawned",false)?;
        let harvester=flag(&n,"Harvester",false)?;
        let resource_gatherer=flag(&n,"ResourceGatherer",false)?;
        let engineer=flag(&n,"Engineer",false)?;
        let spy=flag(&n,"Agent",false)?;
        let suicide=flag(&n,"Suicide",false)?;
        let organic=flag(&n,"Organic",false)?;
        let naval=flag(&n,"Naval",false)?||flag(&n,"Underwater",false)?;
        let jumpjet=flag(&n,"JumpJet",false)?;
        let balloon_hover=flag(&n,"BalloonHover",false)?;
        let yard_maker=!rule(&n,"DeploysInto")?.is_empty();
        let carries=integer(&n,"Passengers",0)? > 0||!rule(&n,"Enslaves")?.is_empty();
        let hand=crate::adapter_facts::own_hand_control(u);
        let hand_ok=match hand{Ok(h)=>!h.selected&&h.group==-1&&!h.team_script_member,Err(_)=>{f.complete=false;false}};
        let foreign=match crate::adapter_facts::controlled_by_foreign(u){Ok(v)=>v,Err(_)=>{f.complete=false;false}};
        let ignore=match client::get(u,Prop::IgnoreOrders){Ok(v)=>v==0,Err(_)=>{f.complete=false;false}};
        let handoff=match crate::adapter_facts::factory_handoff(u){Ok(v)=>v.is_some(),Err(_)=>{f.complete=false;true}};
        let controllable=super_ops_unit_controllable(hand_ok,foreign,ignore,spawned,
            handoff,grant.allows_entity(Domain::Forces,grouped(u)));
        let mission=client::get(u,Prop::Mission);
        if mission.is_err(){f.complete=false;}
        let in_service=mission.ok().is_some_and(|m|m==Mission::Capture as i64
            ||m==Mission::Enter as i64||m==Mission::Eaten as i64
            ||m==Mission::Repair as i64||m==Mission::Sabotage as i64);
        let transport=client::get(u,Prop::Transport);
        if transport.is_err(){f.complete=false;}
        let inside_transport=transport.ok().is_none_or(|t|t!=NO_HANDLE);
        let passengers=match client::get(u,Prop::PassengerCount){Ok(v)=>u16::try_from(v.max(0)).unwrap_or(u16::MAX),Err(_)=>{f.complete=false;0}};
        let target=match client::get(u,Prop::Target){Ok(v)=>if v==NO_HANDLE||v==0{None}else{Some(v)},Err(_)=>{f.complete=false;None}};
        let destination=match client::get(u,Prop::Destination){
            Ok(v)=>if v==NO_HANDLE||v==0{None}else{let c=Cell(v);Some((c.x(),c.y()))},
            Err(_)=>{f.complete=false;None}
        };
        let invulnerable_left=match crate::adapter_facts::invulnerability_left(u){Ok(v)=>v,Err(_)=>{f.complete=false;0}};
        let warping=match crate::adapter_facts::warping(u){Ok(v)=>v,Err(_)=>{f.complete=false;false}};
        let health_permille=u16::try_from((hp.saturating_mul(1000)/strength).clamp(0,1000)).unwrap_or(1000);
        let ordered=super_ops_ordered(mission.ok(),target,destination);
        let held=super_ops_held(hand_ok,foreign,ignore);
        let c=Cell(raw_cell);
        f.units.push(SuperOpsUnit{raw:id.native,ty,cell:(c.x(),c.y()),
            speed:u32::try_from(speed.max(0)).unwrap_or(0),
            vehicle:cat==Category::Vehicle as i64,controllable,in_service,combat,
            harvester,yard_maker,carries,suicide,points,
            health_permille,ordered,held,tracked_task:false,
            attack_target:target,destination,factory_handoff:handoff,
            invulnerable_left,warping,organic,naval,jumpjet,balloon_hover,
            passengers,inside_transport,chrono_eligible:false,
            safe_here:false,withdrawal_dest_safe:false,reset_post:None,
            safety_reserved:blocked.contains(&id.native)});
        actors.push(id);
        if f.units.len()>=96{f.complete=false;break;}
    }
    f.home=f.own_buildings.iter().filter(|b|b.construction_yard)
        .min_by_key(|b|b.raw).or_else(||f.own_buildings.iter().min_by_key(|b|b.raw))
        .map(|b|b.cell);
    // Own superweapon sources: exact owned_by(me) rows + OwnSuperEta/Charge.
    let rows=pages::<16>(Find::super_weapons().owned_by(me),2).complete();
    let rows=match rows{Ok(v)=>v,Err(_)=>{f.complete=false;Vec::new()}};
    let mut chrono_raw:Option<i64>=None;
    for raw in rows.into_iter().take(24){
        if client::budget_left()<FLOOR+25_000{f.complete=false;break;}
        let u=Techno(raw);
        let Ok(ty)=client::get(u,Prop::Type)else{f.complete=false;continue;};
        let Some(shape)=super_ops_source_shape(ty)else{f.complete=false;continue;};
        let (kind,offsets,duration,money_ok,_custom)=shape;
        let Some(c)=charge(me,raw,ty)else{f.complete=false;continue;};
        let (eta_owned,eta_ok)=super_ops_source_eta(c.ready,c.percent,true,
            crate::adapter_facts::own_super_eta(raw));
        if !eta_ok{f.complete=false;continue;}
        let Some(eta)=eta_owned else{f.complete=false;continue;};
        let source_cell=if kind==Kind::Chrono{
            if !crate::adapter_facts::chrono_source_cell_available(){f.complete=false;None}
            else{match crate::adapter_facts::chrono_source_cell(raw){
                Ok(cell)=>Some((cell.x(),cell.y())),
                Err(_)=>{f.complete=false;None}
            }}
        }else{None};
        if kind==Kind::Chrono&&chrono_raw.is_none(){chrono_raw=Some(raw);}
        f.sources.push(SuperOpsSource{raw,ty,type_id:TypeRef(ty).id(),kind,
            ready:eta==0,eta,percent:c.percent,offsets,
            iron_curtain_duration:duration,money_ok,source_cell});
    }
    // OwnChronoEligible(398) pair fact for the first ChronoSphere source.
    if let Some(sw)=chrono_raw{
        if !crate::adapter_facts::own_chrono_eligible_available(){f.complete=false;}
        else{
            for i in 0..f.units.len(){
                if i>=24||client::budget_left()<FLOOR+45_000{f.complete=false;break;}
                let raw=f.units[i].raw;
                match crate::adapter_facts::own_chrono_eligible_by(Techno(raw),sw){
                    Ok(true)=>f.units[i].chrono_eligible=true,
                    Ok(false)=>{},
                    Err(_)=>{f.complete=false;}
                }
            }
        }
    }
    // Legal visible enemy objects (seen_by own + visible/on-map/health>0/enemy).
    let scan=pages::<24>(Find::objects().seen_by(me)
        .where_prop(Prop::OnMap,Op::Eq,1).where_prop(Prop::Visible,Op::Eq,1)
        .where_prop(Prop::HealthPercent,Op::Gt,0)
        .where_prop(Prop::Relation,Op::Eq,Relation::Enemy as i64),2);
    if scan.incomplete.is_some(){f.complete=false;}
    for raw in scan.handles.into_iter().take(48){
        if client::budget_left()<FLOOR+25_000{f.complete=false;break;}
        if own.iter().any(|(id,_)|id.native==raw){continue;}
        let e=Techno(raw);
        let Ok(cat)=client::get(e,Prop::Category)else{f.complete=false;continue;};
        let Ok(ty)=client::get(e,Prop::Type)else{f.complete=false;continue;};
        let Ok(raw_cell)=client::get(e,Prop::Cell)else{f.complete=false;continue;};
        if raw_cell==NO_HANDLE{continue;}
        let Ok(hp)=client::get(e,Prop::Health)else{f.complete=false;continue;};
        let visible=match client::get(e,Prop::Visible){Ok(1)=>true,Ok(_)=>false,Err(_)=>{f.complete=false;false}};
        let on_map=match client::get(e,Prop::OnMap){Ok(1)=>true,Ok(_)=>false,Err(_)=>{f.complete=false;false}};
        let is_enemy=match client::get(e,Prop::Relation){Ok(v)=>v==Relation::Enemy as i64,Err(_)=>{f.complete=false;false}};
        if !super_ops_enemy_listed(visible,on_map,hp,is_enemy,false){continue;}
        let Some(n)=aux_production::name(ty)else{f.complete=false;continue;};
        let building=cat==Category::Building as i64;
        let flag_building=|k:&str,complete:&mut bool|->bool{
            if !building{return false;}
            match flag(&n,k,false){Some(v)=>v,None=>{*complete=false;false}}
        };
        let base_defense=flag_building("IsBaseDefense",&mut f.complete);
        let factory=if building{match rule(&n,"Factory"){
            Some(v)=>!v.is_empty()&&!v.eq_ignore_ascii_case("none"),
            None=>{f.complete=false;false}}}else{false};
        let build_const_eligible=flag_building("BuildConst",&mut f.complete);
        let resource_destination=flag_building("ResourceDestination",&mut f.complete);
        let (invulnerable,inv_ok)=super_ops_enemy_invulnerable(
            crate::adapter_facts::visible_enemy_invulnerable(e));
        if !inv_ok{f.complete=false;}
        let cost=client::get(TypeRef(ty),Prop::Cost).ok().unwrap_or(0);
        if client::get(TypeRef(ty),Prop::Cost).is_err(){f.complete=false;}
        let power=if building{match integer(&n,"Power",0){Some(v)=>v,None=>{f.complete=false;0}}}else{0};
        let operational=if building{match client::get(e,Prop::UnderConstruction){
            Ok(0)=>true,Ok(_)=>false,Err(_)=>{f.complete=false;false}}}else{true};
        // Visible foreign target is HIDDEN/own-only per Host-sdk contract;
        // never read foreign TarCom or forge an enemy->own attack target.
        let target:Option<i64>=None;
        let c=Cell(raw_cell);
        f.enemies.push(SuperOpsEnemy{raw,ty,cell:(c.x(),c.y()),building,
            base_defense,factory,build_const_eligible,resource_destination,
            hp,invulnerable,visible:true,cost,power:i64::from(power),target,operational,
            infantry:cat==Category::Infantry as i64,vehicle:cat==Category::Vehicle as i64});
        if f.enemies.len()>=48{f.complete=false;break;}
    }
    // Round29 436/437: per own source SuperWeapon TypeRef, mark observed
    // visible enemy raws affected/capture-eligible only when the public
    // wrappers are available and both positive/negative bounded scans complete.
    // Missing/old Host/Unsupported/budget/hidden/disguised rows stay Unknown
    // (never reject a legal target and never set f.complete=false for this
    // optional precision evidence).
    let affected_available=crate::adapter_facts::super_affected_available();
    let capture_available=crate::adapter_facts::super_capture_eligible_available();
    if (affected_available||capture_available)&&!f.sources.is_empty(){
        let mut seen_types=BTreeSet::new();
        let source_types:Vec<i64>=f.sources.iter().map(|s|s.ty)
            .filter(|ty|seen_types.insert(*ty)).collect();
        for sw_ty in source_types{
            if client::budget_left()<FLOOR+35_000{break;}
            let Some(sw_name)=name(sw_ty)else{continue;};
            let Ok(sw_ref)=TypeRef::super_weapon(&sw_name)else{continue;};
            if sw_ref.id()!=TypeRef(sw_ty).id(){continue;}
            if affected_available&&client::budget_left()>=FLOOR+25_000{
                let pos=super_weapon_object_query(me,sw_ref,Prop::SuperAffected,1);
                let neg=if pos.is_some(){
                    super_weapon_object_query(me,sw_ref,Prop::SuperAffected,0)}else{None};
                let marks=super_weapon_enemy_marks(&f.enemies,sw_ty,pos,neg);
                f.super_affected.extend(marks);
            }
            if capture_available&&client::budget_left()>=FLOOR+25_000{
                let pos=super_weapon_object_query(me,sw_ref,Prop::SuperCaptureEligible,1);
                let neg=if pos.is_some(){
                    super_weapon_object_query(me,sw_ref,Prop::SuperCaptureEligible,0)}else{None};
                let marks=super_weapon_enemy_marks(&f.enemies,sw_ty,pos,neg);
                f.super_capture_eligible.extend(marks);
            }
        }
    }
    // Visible walkable ground cells around bounded own anchors. Coverage caps
    // are local unknown (uncovered units keep safe/reset unknown) and never
    // disable the whole frame; only budget/read errors keep complete=false.
    let anchors=super_ops_walk_anchors(&f.units,8);
    let mut walk=BTreeSet::new();
    for (x,y) in anchors{
        if walk.len()>=512{break;}
        walk.insert((x,y));
        if client::budget_left()<FLOOR+20_000{f.complete=false;break;}
        let scan=pages::<64>(Find::cells().near(Cell::at(x,y),12*256).seen_by(me)
            .where_prop(Prop::Revealed,Op::Eq,1).where_prop(Prop::Obstructed,Op::Eq,0)
            .where_prop(Prop::BridgeDeck,Op::Eq,0),2);
        for raw in scan.handles{
            if walk.len()>=512{break;}
            if client::budget_left()<FLOOR+10_000{f.complete=false;break;}
            let c=Cell(raw);
            let foot=client::get(c,Prop::Passable_Foot);
            let track=client::get(c,Prop::Passable_Track);
            let wheel=client::get(c,Prop::Passable_Wheel);
            if foot.is_err()&&track.is_err()&&wheel.is_err(){f.complete=false;continue;}
            if foot==Ok(1)||track==Ok(1)||wheel==Ok(1){walk.insert((c.x(),c.y()));}
        }
    }
    f.walkable=walk.into_iter().collect();
    // W14 withdrawal/safe-arrival projection from legal own/current facts.
    // safe_here/reset_post/withdrawal_dest_safe are conservative; ordered/
    // held/tracked_task stay false because Host has no Guest-hold/L2 fact
    // (Runtime overlays its L2 holder/task state). Unknown/budget-limited
    // cells are never promoted to safe.
    let visible_cells:Vec<(u16,u16)>=f.enemies.iter().filter(|e|e.visible)
        .map(|e|e.cell).collect();
    let own_cells:BTreeSet<(u16,u16)>=f.own_buildings.iter().map(|b|b.cell).collect();
    let unit_cells:BTreeSet<(u16,u16)>=f.units.iter().map(|u|u.cell).collect();
    let mut safe_dests:BTreeSet<(u16,u16)>=BTreeSet::new();
    for cell in &f.walkable{
        if client::budget_left()<FLOOR+10_000{f.complete=false;break;}
        if own_cells.contains(cell)||unit_cells.contains(cell){continue;}
        if super_ops_safe_cell(*cell,&visible_cells){safe_dests.insert(*cell);}
    }
    let home=f.home;
    for i in 0..f.units.len(){
        if client::budget_left()<FLOOR+15_000{f.complete=false;break;}
        let (cell,ty,dest,naval,jumpjet,balloon,inside)=(f.units[i].cell,f.units[i].ty,
            f.units[i].destination,f.units[i].naval,f.units[i].jumpjet,f.units[i].balloon_hover,
            f.units[i].inside_transport);
        let safe_here=!naval&&!jumpjet&&!balloon&&!inside
            &&super_ops_safe_cell(cell,&visible_cells);
        let destination_safe=dest.is_some_and(|d|safe_dests.contains(&d));
        let mut reset=None;
        if !safe_here&&!safe_dests.is_empty(){
            let mut cands:Vec<(u16,u16)>=safe_dests.iter().copied().collect();
            cands.sort_by_key(|p|(super_ops_cheb(cell,*p),
                home.map_or(i32::MAX,|h|super_ops_cheb(h,*p)),*p));
            for candidate in cands.into_iter().take(12){
                if client::budget_left()<FLOOR+25_000{f.complete=false;break;}
                use skylyn::ra2::runtime::mobility::reach::ReachResult;
                match super::mobility::known_ground_reach(ty,cell,candidate,FLOOR+20_000){
                    ReachResult::Reachable{..}=>{reset=Some(candidate);break;}
                    ReachResult::Unknown(_)=>continue,
                    ReachResult::Unreachable=>continue,
                }
            }
        }
        let u=&mut f.units[i];
        u.safe_here=safe_here;u.reset_post=reset;u.withdrawal_dest_safe=destination_safe;
        // ordered/held were projected from own current mission/hand facts above;
        // tracked_task remains false (Runtime overlays its L2 task state).
        u.tracked_task=false;
    }
    Some(f)
}
pub(super) fn project(me:House,grant:Delegation,_assets:&[Asset],auth:&mut Authority,theater:Option<&Theater>,
    own:&[(ActorId,i64)],interest:Option<(i64,i64)>,watches:&[ar::WatchRequest],blocked:&BTreeSet<i64>,hazards:&[ar::Hazard],
    recon_avoid:&[Post],enabled:bool,now:u64)->Option<Frame>{
    let mut f=Frame{at:now,..Default::default()};
    let t=theater.filter(|t|t.at==now&&t.contacts_complete);
    let mut pending_interest=false;
    let mut chrono_interest=false;
    if let Some((raw,ty))=interest{
        if let Some(c)=charge(me,raw,ty){f.charge.push(c);}
        pending_interest=true;
        chrono_interest=name(ty).is_some_and(|n|chrono_sphere_rules(&n))
            &&client::get(Techno(raw),Prop::Owner)==Ok(me.0);
    }
    f.samples=area::samples(me,own,t,watches,now);
    if let Some(t)=t{f.core_health=area::health(me,t);}
    if grant.abilities&&grant.super_weapons&&granted(me)&&enabled
        &&client::budget_left()>=FLOOR+200_000{
        f.super_ops=project_super_ops(me,grant,own,blocked,now);
    }
    // Preserve samples even when no enabled ability or current target exists.
    if !grant.abilities||!grant.super_weapons||!granted(me)||!enabled{return (!watches.is_empty()).then_some(f);}
    if pending_interest&&!chrono_interest{return Some(f);}
    let Some(t)=t else{return (!watches.is_empty()).then_some(f);};
    if client::budget_left()<FLOOR+50_000||!funded(me){return Some(f);}
    f.chrono=chrono_offer(me,grant,t,own,blocked,chrono_interest,now);
    if pending_interest{return Some(f);}
    let Ok(rows)=pages::<16>(Find::super_weapons().owned_by(me).where_prop(Prop::Ready,Op::Eq,1),2).complete()else{return Some(f);};
    let mut best:Option<(i64,Quote,Charge,Option<ar::Proof>)>=None;
    for raw in rows{
        if client::budget_left()<FLOOR{break;}
        let Ok(ty)=client::get(Techno(raw),Prop::Type)else{continue;};
        let Some(c)=charge(me,raw,ty).filter(|c|c.ready&&c.percent==100)else{continue;};
        if let Some((n,p))=area::profile(ty){
            let Some((a,aty))=find_provider(me,grant,own,blocked,&n)else{continue;};
            if let Some((score,q,proof))=area::candidate(me,grant,t,own,blocked,&f.core_health,a,aty,c,p,now,f.super_ops.as_ref()){
                if q.kind==Kind::Reveal&&!proof.unseen.iter().any(|&p|!skylyn::ra2::runtime::long_game::near(recon_avoid,p)){continue;}
                if hazards.iter().any(|h|m::distance(h.center,q.target)<=h.radius.saturating_add(if q.kind.destructive(){proof.profile.guard}else{0})){continue;}
                if best.as_ref().is_none_or(|(s,_,_,_)|score>*s){best=Some((score,q,c,Some(proof)));}
            }
            continue;
        }
        let Some((n,kind))=allowed(ty)else{continue;};
        let Some(Focus{target:threat,threatened:Some(core)})=t.defense()else{continue;};
        let Some((a,aty))=find_provider(me,grant,own,blocked,&n)else{continue;};
        let mut q=Quote{kind,at:now,provider:a,provider_ty:aty,raw,ty,type_id:TypeRef(ty).id(),core,threat,target:threat.at};
        let score=if kind==Kind::Recon{
            if let Some(so)=f.super_ops.as_ref(){
                if so.at!=now||!so.complete{continue;}
                if !planner::super_ops_quote_target_ok_typed(so,kind,(q.target.xy.0,q.target.xy.1),
                    q.threat.id,None,Some(q.ty)){continue;}
            }
            if !recon_target(me,q){continue;}350
        }else{
            let target=if let Some(so)=f.super_ops.as_ref(){
                if so.at!=now||!so.complete{continue;}
                let Some(cell)=planner::safe_paradrop_cell(so)else{continue;};
                let target=mobility::post(Cell::at(cell.0,cell.1));
                if !t.contacts.iter().all(|c|m::distance(c.at,target)>8)||!apron(target){continue;}
                target
            }else{
                let Some(target)=[(-8,0),(8,0),(0,-8),(0,8),(-8,-8),(-8,8),(8,-8),(8,8)].into_iter().filter_map(|(dx,dy)|offset(core.at,dx,dy))
                    .find(|p|client::budget_left()>=FLOOR&&t.contacts.iter().all(|c|m::distance(c.at,*p)>8)
                        &&hazards.iter().all(|h|m::distance(h.center,*p)>h.radius)&&apron(*p))else{continue;};
                target
            };
            q.target=target;10_000
        };
        if super_target_cell_admits(me,q.ty,q.target.cell.0)==Some(false){continue;}
        if hazards.iter().any(|h|m::distance(h.center,q.target)<=h.radius){continue;}
        if best.as_ref().is_none_or(|(s,_,_,_)|score>*s){best=Some((score,q,c,None));}
    }
    if let Some((_,q,c,proof))=best{
        if matches!(q.kind,Kind::Delivery|Kind::Paradrop){
            // Include limbo/cargo too; a previously owned off-map passenger
            // returning is not a newly delivered object.
            if client::budget_left()>=FIND_RESERVE+30_000{
                f.arrival_baseline=pages::<128>(Find::objects().owned_by(me),4).complete().ok()
                    .filter(|v|own.iter().all(|(id,_)|v.contains(&id.native)));
            }
            if q.kind==Kind::Delivery&&f.arrival_baseline.is_none(){return Some(f);}
        }
        if q.kind==Kind::Recon{
            f.reveal_probe=area::unseen(q.target,3);
            if !f.reveal_probe.is_empty()&&f.reveal_probe.iter().all(|&p|skylyn::ra2::runtime::long_game::near(recon_avoid,p)){
                f.reveal_probe.clear();return Some(f);
            }
        }
        auth.allowed.insert((q.provider,Domain::Abilities));
        if q.kind==Kind::Curtain{if let Some(p)=&proof{
            for r in p.rows.iter().filter(|r|m::distance(r.at,q.target)<=1&&r.mech){
                if let Some(id)=r.own{auth.allowed.insert((id,Domain::Forces));}
            }
        }}
        f.charge.push(c);f.quote=Some(q);f.proof=proof;
    }
    Some(f)
}
pub(super) fn debit(q:Quote,frame:Option<&Frame>)->Option<i64>{
    let f=frame.filter(|f|f.at==q.at)?;
    if q.kind==Kind::Chrono{
        // Two-stage Chronosphere carries no Money.Amount debit (rejected in
        // rules validation); the gate only proves this exact offer/phase.
        let p=f.chrono.as_ref().filter(|p|p.at==q.at&&p.provider==q.provider
            &&p.provider_ty==q.provider_ty&&p.sphere_raw==q.raw)?;
        let select=q.ty==p.sphere_ty&&q.type_id==p.sphere_type_id&&q.target==p.source
            &&p.select_ready&&!p.warp_ready;
        let warp=q.ty==p.warp_ty&&q.type_id==p.warp_type_id&&q.target==p.destination
            &&!p.select_ready&&p.warp_ready;
        return (select||warp).then_some(0);
    }
    let f=frame.filter(|f|f.at==q.at&&f.quote==Some(q))?;
    if q.kind.area(){f.proof.as_ref().filter(|p|p.profile.kind==q.kind&&p.profile.valid()).map(|p|p.profile.debit)}else{Some(0)}
}
fn chrono_admit(me:House,grant:Delegation,q:Quote,f:&Frame,t:&Theater,blocked:&BTreeSet<i64>)->bool{
    let Some(p)=f.chrono.as_ref().filter(|p|p.at==q.at&&p.provider==q.provider
        &&p.provider_ty==q.provider_ty&&p.sphere_raw==q.raw&&p.core==q.core
        &&p.threat==q.threat)else{return false;};
    if !t.contacts_complete||!t.contacts.contains(&q.threat)||blocked.contains(&q.provider.native){return false;}
    let Ok(sphere_ty)=client::get(Techno(q.raw),Prop::Type)else{return false;};
    let Some(sphere_name)=name(sphere_ty)else{return false;};
    if !chrono_sphere_rules(&sphere_name)
        ||!provider(me,grant,q.provider.native,q.provider_ty,&sphere_name){return false;}
    let Some(c)=charge(me,p.sphere_raw,p.sphere_ty)else{return false;};
    let select=q.ty==p.sphere_ty&&q.type_id==p.sphere_type_id&&q.target==p.source
        &&p.select_ready&&!p.warp_ready;
    let warp=q.ty==p.warp_ty&&q.type_id==p.warp_type_id&&q.target==p.destination
        &&!p.select_ready&&p.warp_ready;
    if !(select||warp){return false;}
    if select&&(c.ready!=true||c.percent!=100){return false;}
    if warp&&(c.ready||p.sphere_raw!=q.raw){return false;}
    if p.sphere_raw==0||p.members.len()<2||p.members.len()>9||p.warp_delay==0
        ||p.source==p.destination||p.source.cell.0==0||p.destination.cell.0==0{return false;}
    let target=Techno(q.threat.id);
    if client::get(target,Prop::OnMap)!=Ok(1)||client::get(target,Prop::Type)!=Ok(q.threat.ty)
        ||client::get(target,Prop::Cell)!=Ok(q.threat.at.cell.0)
        ||client::get(target,Prop::Health).ok().is_none_or(|h|h<=0)
        ||!matches!(client::get(target,Prop::Owner),Ok(h) if h!=me.0&&h!=NO_HANDLE){return false;}
    let mut seen=BTreeSet::new();
    let mut landings=BTreeSet::new();
    for m in &p.members{
        if client::budget_left()<MIN_BUDGET{return false;}
        if m.raw==0||m.raw==q.provider.native||!seen.insert(m.raw){return false;}
        let Some(facts)=front::ground(TypeRef(m.ty))else{return false;};
        let u=Techno(m.raw);
        if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::Type)!=Ok(m.ty)
            ||client::get(u,Prop::OnMap)!=Ok(1)||client::get(u,Prop::Cell)!=Ok(m.origin.cell.0)
            ||client::get(u,Prop::HealthPercent).ok().is_none_or(|hp|hp<50)
            ||!idle(u)||client::get(u,Prop::Target)!=Ok(NO_HANDLE)
            ||client::get(u,Prop::Destination)!=Ok(NO_HANDLE)
            ||client::get(u,Prop::Transport)!=Ok(NO_HANDLE)||client::get(u,Prop::PassengerCount)!=Ok(0)
            ||client::get(u,Prop::Parasite)!=Ok(NO_HANDLE)||client::get(u,Prop::Deployed)!=Ok(0)
            ||client::get(u,Prop::OnBridge)!=Ok(0)
            ||matches!(crate::adapter_facts::warping(u),Ok(true))
            ||!unselected(u)||!grant.allows_entity(Domain::Forces,grouped(u)){return false;}
        let c=Cell(m.landing.cell.0);
        if m.landing.cell.0==0||!landings.insert(m.landing.cell)
            ||m::distance(m.origin,p.source)>1||m::distance(m.landing,p.destination)>1
            ||m.origin.cell==m.landing.cell
            ||client::get(c,Prop::Revealed)!=Ok(1)||client::get(c,facts.1)!=Ok(1)
            ||client::get(c,Prop::Obstructed)!=Ok(0)||client::get(c,Prop::BridgeDeck)!=Ok(0)
            ||m::distance(m.landing,q.threat.at)>=m::distance(m.origin,q.threat.at){return false;}
    }
    if select{q.target==p.source}else{q.target==p.destination}
}
pub(super) fn admit(me:House,grant:Delegation,q:Quote,frame:Option<&Frame>,t:Option<&Theater>,blocked:&BTreeSet<i64>)->bool{
    if !grant.abilities||!grant.super_weapons||!granted(me)||!funded(me)||blocked.contains(&q.provider.native){return false;}
    let Some(f)=frame.filter(|f|f.at==q.at&&u64::try_from(client::frame()).ok()==Some(q.at))else{return false;};
    let Some(t)=t.filter(|t|t.at==q.at&&t.contacts_complete)else{return false;};
    if super_target_cell_admits(me,q.ty,q.target.cell.0)==Some(false){return false;}
    if q.kind==Kind::Chrono{return chrono_admit(me,grant,q,f,t,blocked);}
    if f.quote!=Some(q){return false;}
    let ready=Charge{raw:q.raw,ty:q.ty,ready:true,percent:100};
    if !f.charge.contains(&ready)||charge(me,q.raw,q.ty)!=Some(ready)
        ||client::get(Techno(q.core.id.native),Prop::Owner)!=Ok(me.0)
        ||client::get(Techno(q.core.id.native),Prop::Type)!=Ok(q.core.ty)
        ||client::get(Techno(q.core.id.native),Prop::Cell)!=Ok(q.core.at.cell.0)
        ||client::get(Techno(q.core.id.native),Prop::UnderConstruction)!=Ok(0)
        ||client::get(Techno(q.core.id.native),Prop::Health).ok().is_none_or(|hp|hp<=0){return false;}
    if q.kind.area(){return (q.kind!=Kind::Delivery||f.arrival_baseline.is_some())&&area::admit(me,grant,q,f,t,blocked);}
    let Some((n,kind))=allowed(q.ty)else{return false;};
    kind==q.kind&&provider(me,grant,q.provider.native,q.provider_ty,&n)
        &&t.defense()==Some(Focus{target:q.threat,threatened:Some(q.core)})
        &&match kind{Kind::Paradrop=>t.contacts.iter().all(|c|m::distance(c.at,q.target)>8)&&apron(q.target),
            Kind::Recon=>recon_target(me,q),_=>false}
}

fn super_ops_dest_walkable(so:&SuperOpsFrame,cell:skylyn::ra2::CellKey)->Option<(u16,u16)>{
    if cell.0==0{return None;}
    let c=Cell(cell.0);let xy=(c.x(),c.y());
    if skylyn::ra2::CellKey::at(xy.0,xy.1).0!=cell.0{return None;}
    if !so.walkable.contains(&xy){return None;}
    if crate::adapter_facts::ground_walkable(Cell(cell.0))!=Ok(true){return None;}
    if client::get(Cell(cell.0),Prop::Revealed)!=Ok(1){return None;}
    if client::get(Cell(cell.0),Prop::Obstructed)!=Ok(0)
        ||client::get(Cell(cell.0),Prop::BridgeDeck)!=Ok(0){return None;}
    Some(xy)
}
/// Pure W14/Curtain Shield order admission over projected own/visible facts.
/// `dest_ok` is supplied by Host late-check (current walkable/visible proof)
/// or by tests; non-W14 orders return true so callers may use it as a guard.
fn super_ops_order_admit_pure(actor:ActorId,ty:i64,at:skylyn::ra2::CellKey,
    cmd:&skylyn::ra2::runtime::Order,so:&SuperOpsFrame,
    dest_ok:impl Fn(skylyn::ra2::CellKey)->bool)->bool{
    let cell_xy=|cell:skylyn::ra2::CellKey|->Option<(u16,u16)>{
        if cell.0==0{return None;}
        let c=Cell(cell.0);let xy=(c.x(),c.y());
        (skylyn::ra2::CellKey::at(xy.0,xy.1).0==cell.0).then_some(xy)
    };
    let Some(at_xy)=cell_xy(at)else{return false;};
    let Some(unit)=so.units.iter().find(|u|u.raw==actor.native&&u.ty==ty&&u.cell==at_xy)
        else{return false;};
    match cmd{
        skylyn::ra2::runtime::Order::MusterMove{ty:oty,at:oa,cell}=>{
            if *oty!=ty||*oa!=at{return false;}
            if !unit.controllable||!unit.vehicle||unit.in_service||unit.inside_transport
                ||unit.harvester||unit.yard_maker||unit.carries||unit.suicide
                ||unit.health_permille<500||unit.safety_reserved||unit.ordered||unit.held
                ||unit.tracked_task{return false;}
            let Some(_)=cell_xy(*cell)else{return false;};
            if *cell==at||!dest_ok(*cell){return false;}
            if !so.sources.iter().any(|s|matches!(s.kind,Kind::Curtain|Kind::Shield)
                &&s.money_ok&&s.eta<=450){return false;}
            true
        }
        skylyn::ra2::runtime::Order::WithdrawalMove{ty:oty,at:oa,cell}=>{
            if *oty!=ty||*oa!=at{return false;}
            if !unit.controllable||!unit.vehicle||unit.in_service||unit.inside_transport{return false;}
            let Some(xy)=cell_xy(*cell)else{return false;};
            if *cell==at||!dest_ok(*cell){return false;}
            unit.invulnerable_left>0
                ||(unit.destination==Some(xy)&&unit.withdrawal_dest_safe)
                ||unit.reset_post==Some(xy)
        }
        skylyn::ra2::runtime::Order::WithdrawalStop{ty:oty,at:oa}=>{
            if *oty!=ty||*oa!=at{return false;}
            if !unit.controllable||!unit.vehicle||unit.in_service||unit.inside_transport{return false;}
            unit.safe_here
        }
        skylyn::ra2::runtime::Order::ProtectedStrike{ty:oty,at:oa,target}=>{
            if *oty!=ty||*oa!=at{return false;}
            if !unit.controllable||unit.in_service||unit.inside_transport
                ||unit.ordered||unit.held||unit.tracked_task||unit.invulnerable_left<=90
                ||unit.naval||unit.jumpjet||unit.balloon_hover{return false;}
            so.enemies.iter().any(|e|e.raw==*target&&e.visible&&!e.invulnerable&&e.hp>0)
        }
        _=>true,
    }
}
/// Host admission entrypoint for Lead's host.rs Port/Request guard.
/// Re-reads own current actor facts and uses current projected SuperOpsFrame;
/// old Host/missing frame/unknown destination/hidden target reject. Non-W14
/// commands return true so the caller may invoke unconditionally after block.
pub(super) fn super_ops_order_admit(me:House,grant:Delegation,actor:ActorId,
    cmd:&skylyn::ra2::runtime::Order,frame:Option<&Frame>,
    blocked:&BTreeSet<i64>)->bool{
    let (ty,at,target)=match cmd{
        skylyn::ra2::runtime::Order::MusterMove{ty,at,..}
        |skylyn::ra2::runtime::Order::WithdrawalMove{ty,at,..}
        |skylyn::ra2::runtime::Order::WithdrawalStop{ty,at,..}=>(*ty,*at,0i64),
        skylyn::ra2::runtime::Order::ProtectedStrike{ty,at,target}=>(*ty,*at,*target),
        _=>return true,
    };
    if blocked.contains(&actor.native){return false;}
    let u=Techno(actor.native);
    if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::Type)!=Ok(ty)
        ||client::get(u,Prop::OnMap)!=Ok(1)
        ||client::get(u,Prop::Health).ok().is_none_or(|h|h<=0)
        ||!grant.allows_entity(Domain::Forces,grouped(u)){return false;}
    let Some(now)=u64::try_from(client::frame()).ok()else{return false;};
    let Some(frame)=frame.filter(|f|f.at==now)else{return false;};
    let Some(so)=frame.super_ops.as_ref().filter(|s|s.at==now&&s.complete)else{return false;};
    if !super_ops_order_admit_pure(actor,ty,at,cmd,so,|cell|super_ops_dest_walkable(so,cell).is_some()){
        return false;
    }
    if let skylyn::ra2::runtime::Order::ProtectedStrike{..}=cmd{
        let t=Techno(target);
        if target<=0||client::get(t,Prop::Visible)!=Ok(1)
            ||client::get(t,Prop::OnMap)!=Ok(1)
            ||client::get(t,Prop::Health).ok().is_none_or(|h|h<=0)
            ||!matches!(client::get(t,Prop::Owner),Ok(h) if h!=me.0&&h!=NO_HANDLE)
            ||crate::adapter_facts::visible_enemy_invulnerable(t)!=Ok(false){return false;}
    }
    true
}
/// Advisory exclusion for new native commands. Existing autonomous movement,
/// pathfinder detours and hidden hazards cannot be controlled by this filter.
pub(super) fn avoids(hazards:&[ar::Hazard],u:Techno,cmd:Request)->bool{
    if hazards.is_empty(){return true;}
    let cell=|c:CellKey|mobility::post(Cell(c.0));
    let from=match client::get(u,Prop::Cell){Ok(r) if r!=NO_HANDLE=>mobility::post(Cell(r)),_=>return false};
    use skylyn::ra2::runtime::{mobility::Action as M,specialist::Action as S};
    let mut attack=false;
    let to=match cmd{
        Request::Advance{goal,..}|Request::Attack{goal,..}=>{attack=true;cell(goal.cell)}
        Request::Engage{victim,..}=>{attack=true;cell(victim.contact.cell)}
        Request::Mobility{action,..}=>match action{
            M::Fire{target}|M::Launch{target,..}=>{attack=true;target.at},
            M::Sail{target,post}=>{
                if hazards.iter().any(|h|m::distance(h.center,target.at)<=h.radius){return false;}post
            }
            M::Recover{pad}=>pad.at,
            M::Patrol{post,..}|M::Escort{post,..}|M::Ferry{post,..}=>post,
        },
        Request::CombatMove{post,victim,..}=>{
            if hazards.iter().any(|h|m::distance(h.center,cell(victim.contact.cell))<=h.radius){return false;}post
        }
        Request::FallBack{post,..}|Request::EvadeGround{post,..}|Request::ReconMove{post,..}=>post,
        Request::Scout{cell:c,..}|Request::Harvest{cell:c,..}|Request::RecoverHarvest{cell:c,..}=>cell(c),
        Request::Expansion{a}=>{if a.post.is_none(){attack=true;}a.post.unwrap_or(a.plot.goal)},
        Request::Hospital{q}=>q.location,
        Request::HospitalApproach{a}=>a.q.from,
        Request::RepairVehicle{q}=>q.location,
        Request::RegionalSupport{s}=>s.post,
        Request::Regroup{q}=>q.post,
        Request::Specialist{action,..}=>match action{
            S::Stage{post,..}=>post,S::Capture{target}|S::Repair{target}|S::Infiltrate{target}=>{attack=true;target.at},
            S::Board{anchor,..}|S::Unload{anchor,..}=>{attack=true;anchor.at},
            S::GroupBoard{q}|S::GroupUnload{q}=>{attack=true;q.site.at},
            S::Attack{target}|S::PlantC4{target}=>{attack=true;target.at},
        },
        Request::Place(_,c)|Request::PlaceDefense(_,c)|Request::Deploy{at:c,..}=>{
            // Placement may cover multiple cells around the anchor.
            return hazards.iter().all(|h|m::distance(h.center,cell(c))>h.radius.saturating_add(4));
        }
        Request::Ability{q}=>return hazards.iter().all(|h|m::distance(h.center,q.target)>h.radius),
        Request::GuardGround{..}|Request::InfantryPose{..}=>return hazards.iter().all(|h|m::distance(h.center,from)>h.radius),
        Request::Queue(_)|Request::QueueDefense(_)|Request::Train(..)|Request::Collect(..)=>return true,
        // Crate moves are advisory-checked against their exact destination;
        // Stop only cancels the current route and never moves into a hazard.
        Request::CrateMove{cell:target,..}=>cell(target),
        // Explicit ClientCopilot manual move: advisory geometry uses its exact
        // destination cell; actual admission remains Port::submit/authority.
        Request::ManualMove{cell:target,..}=>cell(target),
        Request::CrateStop{..}=>return true,
        // Asset disposal/repair commands are intercepted by Port::submit before
        // this advisory hazard filter; keep the match exhaustive and admit no
        // hidden-state read here.
        Request::Asset{..}=>return true,
        // Round18 local/own-building actions: exact-cell moves/attacks use
        // the same advisory hazard geometry; unknown target cells are
        // conservative and never enter a visible hazard.
        Request::ForceAttackCell{cell:c,..}=>{attack=true;cell(c)}
        Request::FortificationMove{cell:c,..}|Request::MusterMove{cell:c,..}
        |Request::WithdrawalMove{cell:c,..}=>cell(c),
        Request::WithdrawalStop{..}=>return true,
        Request::PackYard{at,..}|Request::TogglePrimaryFactory{at,..}=>
            return hazards.iter().all(|h|m::distance(h.center,cell(at))>h.radius.saturating_add(4)),
        Request::Grind{..}|Request::NeutralControl{..}|Request::Bunker{..}
        |Request::ProtectedStrike{..}|Request::PlantC4{..}=>return false,
    };
    hazards.iter().all(|h|!(attack&&m::distance(h.center,from)<=h.radius)&&!h.conflicts(from,to))
}

#[cfg(test)]
mod own_risk_tests{
    use super::*;
    #[test]
    fn foreign_controlled_state_is_positive_only_for_own_current_control(){
        assert!(controlled_by_foreign_state(Ok(true)));
        assert!(!controlled_by_foreign_state(Ok(false)));
        assert!(!controlled_by_foreign_state(Err(Status::Unsupported)));
        assert!(!controlled_by_foreign_state(Err(Status::Gone)));
        assert!(!controlled_by_foreign_state(Err(Status::Refused)));
    }
    #[test]
    fn parasite_and_tank_bunker_risk_evidence_is_positive_only(){
        assert!(risk_state(Ok(true),Ok(None)));
        assert!(risk_state(Ok(false),Ok(Some(Techno(6)))));
        assert!(!risk_state(Ok(false),Ok(None)));
        assert!(!risk_state(Err(Status::Unsupported),Err(Status::Gone)));
    }
}

#[cfg(test)]
mod super_ops_host_tests{
    use super::*;
    use skylyn::core::Tick;
    #[test]
    fn projection_gate_old_host_and_budget_incomplete_return_none(){
        assert_eq!(super_ops_projection_gate(true,FLOOR+80_000),Some(()));
        assert_eq!(super_ops_projection_gate(false,FLOOR+500_000),None,"old Host eta wrapper unavailable");
        assert_eq!(super_ops_projection_gate(true,FLOOR+79_999),None,"budget incomplete");
    }
    #[test]
    fn own_super_eta_fusion_requires_confirmed_ready_or_positive_eta(){
        assert_eq!(super_ops_source_eta(true,100,true,Ok(Some(0))),(Some(0),true));
        assert_eq!(super_ops_source_eta(false,10,true,Ok(Some(240))),(Some(240),true));
        let cases=[
            (false,10,true,Ok(None)),(false,10,false,Ok(Some(120))),
            (false,10,true,Ok(Some(-1))),(false,10,true,Err(Status::Unsupported)),
            (false,10,true,Err(Status::Refused)),(false,10,true,Ok(Some(0))),
            (true,99,true,Ok(Some(0))),
        ];
        for (ready,pct,avail,fact) in cases{
            assert_eq!(super_ops_source_eta(ready,pct,avail,fact),(None,false));
        }
        // A confirmed Ready+100% charge is ETA0 even when the separate OwnSuperEta read is absent.
        assert_eq!(super_ops_source_eta(true,100,true,Err(Status::Unsupported)),(Some(0),true));
    }
    #[test]
    fn only_visible_living_hostile_non_own_objects_enter_enemy_projection(){
        assert!(super_ops_enemy_listed(true,true,100,true,false));
        assert!(!super_ops_enemy_listed(false,true,100,true,false),"hidden enemy omitted");
        assert!(!super_ops_enemy_listed(true,false,100,true,false),"off-map omitted");
        assert!(!super_ops_enemy_listed(true,true,0,true,false),"dead omitted");
        assert!(!super_ops_enemy_listed(true,true,100,false,false),"neutral/ally omitted");
        assert!(!super_ops_enemy_listed(true,true,100,true,true),"own omitted");
    }
    #[test]
    fn unknown_enemy_invulnerability_is_conservative_and_marks_incomplete(){
        assert_eq!(super_ops_enemy_invulnerable(Ok(true)),(true,true));
        assert_eq!(super_ops_enemy_invulnerable(Ok(false)),(false,true));
        for e in [Status::Unsupported,Status::Gone,Status::Refused,Status::NotFound]{
            assert_eq!(super_ops_enemy_invulnerable(Err(e)),(true,false));
        }
    }
    #[test]
    fn legal_own_hand_control_and_stock_footprint_are_bounded(){
        assert!(super_ops_unit_controllable(true,false,true,false,false,true));
        assert!(!super_ops_unit_controllable(false,false,true,false,false,true));
        assert!(!super_ops_unit_controllable(true,true,true,false,false,true));
        assert!(!super_ops_unit_controllable(true,false,false,false,false,true));
        assert!(!super_ops_unit_controllable(true,false,true,true,false,true));
        assert!(!super_ops_unit_controllable(true,false,true,false,true,true));
        assert!(!super_ops_unit_controllable(true,false,true,false,false,false));
        let offsets=super_ops_stock_offsets();
        assert_eq!(offsets.len(),9);
        assert!(offsets.contains(&(0,0)));
        assert!(offsets.iter().all(|(x,y)|(*x).abs()<=1&&(*y).abs()<=1));
        let unique:std::collections::BTreeSet<_>=offsets.iter().copied().collect();
        assert_eq!(unique.len(),9);
    }
}

#[cfg(test)]
mod super_ops_order_admit_tests{
    use super::*;
    use skylyn::core::ActorId;
    use skylyn::core::Tick;
    use skylyn::ra2::CellKey;
    use skylyn::ra2::runtime::Order;
    fn actor(raw:i64)->ActorId{ActorId{session:1,native:raw,incarnation:1}}
    fn unit(raw:i64,ty:i64,cell:(u16,u16))->SuperOpsUnit{
        SuperOpsUnit{raw,ty,cell,speed:10,vehicle:true,controllable:true,in_service:false,
            combat:true,harvester:false,yard_maker:false,carries:false,suicide:false,points:10,
            health_permille:800,ordered:false,held:false,tracked_task:false,
            attack_target:None,destination:None,factory_handoff:false,
            invulnerable_left:0,warping:false,organic:false,naval:false,jumpjet:false,
            balloon_hover:false,passengers:0,inside_transport:false,chrono_eligible:false,
            safe_here:false,withdrawal_dest_safe:false,reset_post:None,safety_reserved:false}
    }
    fn enemy(raw:i64,cell:(u16,u16))->SuperOpsEnemy{
        SuperOpsEnemy{raw,ty:191,cell,building:true,base_defense:false,factory:false,
            build_const_eligible:false,resource_destination:false,hp:500,invulnerable:false,
            visible:true,cost:800,power:0,target:None,operational:true,infantry:false,vehicle:false}
    }
    fn source(kind:Kind,eta:Tick,money_ok:bool)->SuperOpsSource{
        SuperOpsSource{raw:999,ty:300,type_id:4,kind,ready:eta==0,eta,percent:100,
            offsets:vec![(0,0)],iron_curtain_duration:300,money_ok,source_cell:None}
    }
    fn frame(u:SuperOpsUnit,sources:Vec<SuperOpsSource>,enemies:Vec<SuperOpsEnemy>)->SuperOpsFrame{
        SuperOpsFrame{at:30,complete:true,units:vec![u],sources,enemies,
            walkable:vec![(10,10),(12,10)],..Default::default()}
    }
    #[test]
    fn muster_move_requires_own_vehicle_curtain_source_and_walkable_destination(){
        let a=actor(2);let at=CellKey::at(10,10);
        let order=Order::MusterMove{ty:102,at,cell:CellKey::at(12,10)};
        let so=frame(unit(2,102,(10,10)),vec![source(Kind::Curtain,0,true)],vec![]);
        assert!(super_ops_order_admit_pure(a,102,at,&order,&so,|c|c==CellKey::at(12,10)));
        assert!(!super_ops_order_admit_pure(a,102,at,&order,&so,|_|false),"unknown/non-walkable dest rejected");
        let no_money=frame(unit(2,102,(10,10)),vec![source(Kind::Curtain,0,false)],vec![]);
        assert!(!super_ops_order_admit_pure(a,102,at,&order,&no_money,|_|true));
        let no_source=frame(unit(2,102,(10,10)),vec![],vec![]);
        assert!(!super_ops_order_admit_pure(a,102,at,&order,&no_source,|_|true));
        let mut bad=unit(2,102,(10,10));bad.controllable=false;
        let so2=frame(bad,vec![source(Kind::Shield,100,true)],vec![]);
        assert!(!super_ops_order_admit_pure(a,102,at,&order,&so2,|_|true));
        let wrong_at=CellKey::at(11,10);
        assert!(!super_ops_order_admit_pure(a,102,wrong_at,&order,&so,|_|true));
    }
    #[test]
    fn withdrawal_move_stop_and_safe_arrival_require_projected_safe_fields(){
        let a=actor(2);let at=CellKey::at(10,10);
        let move_order=Order::WithdrawalMove{ty:102,at,cell:CellKey::at(12,10)};
        let mut u=unit(2,102,(10,10));u.reset_post=Some((12,10));
        let so=frame(u,vec![],vec![]);
        assert!(super_ops_order_admit_pure(a,102,at,&move_order,&so,|c|c==CellKey::at(12,10)));
        assert!(!super_ops_order_admit_pure(a,102,at,&move_order,&so,|_|false));
        // Old Host/unknown fields all false/None: Move false, Stop false.
        let old=frame(unit(2,102,(10,10)),vec![],vec![]);
        assert!(!super_ops_order_admit_pure(a,102,at,&move_order,&old,|_|true));
        let stop_order=Order::WithdrawalStop{ty:102,at};
        assert!(!super_ops_order_admit_pure(a,102,at,&stop_order,&old,|_|true));
        let mut safe=unit(2,102,(10,10));safe.safe_here=true;
        let safe_so=frame(safe,vec![],vec![]);
        assert!(super_ops_order_admit_pure(a,102,at,&stop_order,&safe_so,|_|true));
    }
    #[test]
    fn protected_strike_requires_invulnerability_and_visible_live_target(){
        let a=actor(2);let at=CellKey::at(10,10);
        let order=Order::ProtectedStrike{ty:102,at,target:90};
        let mut u=unit(2,102,(10,10));u.invulnerable_left=95;
        let so=frame(u.clone(),vec![],vec![enemy(90,(20,20))]);
        assert!(super_ops_order_admit_pure(a,102,at,&order,&so,|_|true));
        u.invulnerable_left=90;
        assert!(!super_ops_order_admit_pure(a,102,at,&order,&frame(u.clone(),vec![],vec![enemy(90,(20,20))]),|_|true));
        let mut inv=enemy(90,(20,20));inv.invulnerable=true;
        assert!(!super_ops_order_admit_pure(a,102,at,&order,&frame(u.clone(),vec![],vec![inv]),|_|true));
        let mut hidden=enemy(90,(20,20));hidden.visible=false;
        assert!(!super_ops_order_admit_pure(a,102,at,&order,&frame(u.clone(),vec![],vec![hidden]),|_|true));
        let mut dead=enemy(90,(20,20));dead.hp=0;
        assert!(!super_ops_order_admit_pure(a,102,at,&order,&frame(u,vec![],vec![dead]),|_|true));
    }
    #[test]
    fn over_four_units_keep_frame_complete_and_skip_uncovered_locally(){
        let mut units=Vec::new();
        for i in 0..6i64{units.push(unit(10+i,102,(10+(i as u16)*2,10)));}
        let anchors=super_ops_walk_anchors(&units,8);
        assert_eq!(anchors.len(),6,"all six unique anchors considered");
        assert_eq!(super_ops_walk_anchors(&units,2).len(),2,"anchor cap stays local");
        let so=SuperOpsFrame{at:30,complete:true,units:units.clone(),
            sources:vec![source(Kind::Curtain,0,true)],enemies:vec![],
            walkable:vec![(10,10),(12,10)],..Default::default()};
        assert!(so.complete);
        let covered=Order::MusterMove{ty:102,at:CellKey::at(10,10),cell:CellKey::at(12,10)};
        assert!(super_ops_order_admit_pure(actor(10),102,CellKey::at(10,10),&covered,&so,
            |c|c==CellKey::at(12,10)));
        let uncovered=Order::MusterMove{ty:102,at:CellKey::at(20,10),cell:CellKey::at(22,10)};
        assert!(!super_ops_order_admit_pure(actor(15),102,CellKey::at(20,10),&uncovered,&so,
            |_|false),"uncovered unit skipped locally");
        assert!(so.complete,"frame remains complete for covered units");
        let mut wunits=units.clone();wunits[0].reset_post=Some((12,10));
        let wso=SuperOpsFrame{at:30,complete:true,units:wunits,sources:vec![],
            enemies:vec![],walkable:vec![(10,10),(12,10)],..Default::default()};
        let wmove=Order::WithdrawalMove{ty:102,at:CellKey::at(10,10),cell:CellKey::at(12,10)};
        assert!(super_ops_order_admit_pure(actor(10),102,CellKey::at(10,10),&wmove,&wso,
            |c|c==CellKey::at(12,10)));
        assert!(!super_ops_order_admit_pure(actor(15),102,CellKey::at(20,10),&wmove,&wso,
            |_|false));
    }
    #[test]
    fn ordered_and_held_projection_uses_own_current_facts(){
        assert!(!super_ops_ordered(Some(Mission::Sleep as i64),None,None));
        assert!(!super_ops_ordered(Some(Mission::Guard as i64),None,None));
        assert!(!super_ops_ordered(Some(Mission::AreaGuard as i64),None,None));
        assert!(!super_ops_ordered(Some(255),None,None));
        assert!(super_ops_ordered(Some(Mission::Move as i64),None,None));
        assert!(super_ops_ordered(Some(Mission::Attack as i64),None,None));
        assert!(super_ops_ordered(Some(Mission::Guard as i64),None,Some((9,9))));
        assert!(super_ops_ordered(Some(Mission::Sleep as i64),Some(77),None));
        assert!(!super_ops_ordered(None,None,None),"missing mission/old Host conservative false");
        assert!(!super_ops_held(true,false,true));
        assert!(super_ops_held(false,false,true));
        assert!(super_ops_held(true,true,true));
        assert!(super_ops_held(true,false,false));
    }
    #[test]
    fn super_target_435_outcome_is_tristate_and_unsupported_is_unknown(){
        let cell=Cell::at(10,10).0;
        assert_eq!(super_target_cell_outcome(false,true,Some(vec![cell]),Some(vec![]),cell),None,"old Host") ;
        assert_eq!(super_target_cell_outcome(true,false,Some(vec![cell]),Some(vec![]),cell),None,"budget");
        assert_eq!(super_target_cell_outcome(true,true,Some(vec![cell]),None,cell),Some(true),"positive row confirms");
        assert_eq!(super_target_cell_outcome(true,true,Some(vec![]),Some(vec![cell]),cell),Some(false),"explicit Eq0 row rejects");
        assert_eq!(super_target_cell_outcome(true,true,None,Some(vec![cell]),cell),None,"hidden/Unsupported/read Err stays Unknown");
        assert_eq!(super_target_cell_outcome(true,true,Some(vec![]),None,cell),None,"absent negative query stays Unknown");
        assert_eq!(super_target_cell_outcome(true,true,Some(vec![]),Some(vec![]),cell),None,"Unsupported/offmap row neither 0 nor 1");
    }
    #[test]
    fn super_weapon_436_437_marks_only_observed_explicit_rows(){
        let enemies=vec![enemy(90,(10,10)),enemy(91,(11,10)),enemy(92,(12,10))];
        let marks=super_weapon_enemy_marks(&enemies,300,Some(vec![90,999]),Some(vec![91]));
        assert_eq!(marks,vec![(300,90,true),(300,91,false)],
            "hidden/foreign/unobserved rows remain Unknown; foreign raw 999 ignored");
        assert!(super_weapon_enemy_marks(&enemies,300,Some(vec![90]),None).is_empty(),
            "incomplete positive/negative scan cannot create known marks");
        assert!(super_weapon_enemy_marks(&enemies,300,None,Some(vec![91])).is_empty());
        assert!(super_weapon_enemy_marks(&enemies,300,Some(vec![]),Some(vec![])).is_empty());
    }
}
