//! M08 native theater projection. Current contacts are shared with M05-07;
//! no new enemy/hidden-handle enumeration. Model cohort, not entire engine army.
use super::*;
use super::aux_production::{name,flag};
use skylyn::ra2::runtime::{theater::{self as t,Core,Fighter,Frame,Support},mobility::{self as m,TargetDomain,Contact,Kind},front::rotation::Post};
use vera20k_sdk::Relation;
use skylyn::ra2::runtime::front::crate_ops::CrateFrame;
use skylyn::ra2::runtime::mobility::reach::ReachResult;
use skylyn::core::CrateUnit;
const FLOOR:i32=290_000;
const LIMIT:usize=96;
const TYPE_LIMIT:usize=48;
const CRATE_UNIT_LIMIT:usize=48;
const CRATE_CANDIDATE_LIMIT:usize=32;
const CRATE_SCAN_PROBES:usize=384;
const CRATE_SCAN_CENTERS:usize=16;
/// Native convergence.rs: a passive enemy miner is an economic target, not
/// a base alarm. Reuse the campaign projection's rule classification.
fn passive(c:Contact)->bool{
    !c.building&&matches!(campaign::classified(c),
        skylyn::ra2::runtime::campaign::Kind::Miner|skylyn::ra2::runtime::campaign::Kind::Passive)
}
pub(super) fn domain(ty:i64)->Option<TargetDomain>{
    if reinforce::profile(TypeRef(ty)).is_some()&&front::ground(TypeRef(ty)).is_some(){return Some(TargetDomain::Land);}
    match mobility::mode(ty)?{Kind::Sea=>Some(TargetDomain::Sea),Kind::Sortie=>Some(TargetDomain::Air),Kind::Ferry=>None}
}
pub(super) fn fighter(me:House,id:ActorId,ty:i64,domain:TargetDomain)->Option<Fighter>{
    let u=Techno(id.native);
    if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::Type)!=Ok(ty)||client::get(u,Prop::OnMap)!=Ok(1){return None;}
    // FACTS-02 positive own-only risk is not a joint/relief fighter; Err stays Unknown.
    if matches!(crate::adapter_facts::has_parasite(u),Ok(true))
        ||matches!(crate::adapter_facts::own_tank_bunker(u),Ok(Some(_))){return None;}
    let hp=client::get(u,Prop::Health).ok()?;
    let strength=i32::try_from(client::get(TypeRef(ty),Prop::Strength).ok()?).ok()?;
    let cost=client::get(TypeRef(ty),Prop::Cost).ok()?;
    let at=mobility::post(Cell(client::get(u,Prop::Cell).ok()?));
    if hp<=0||strength<=0||cost<=0||at.cell.0==NO_HANDLE{return None;}
    let mission=client::get(u,Prop::Mission).ok()?;
    let free=idle(u)&&unselected(u)&&client::get(u,Prop::Target)==Ok(NO_HANDLE)
        &&client::get(u,Prop::PassengerCount)==Ok(0)&&client::get(u,Prop::Transport)==Ok(NO_HANDLE)
        &&client::get(u,Prop::Parasite)==Ok(NO_HANDLE)&&client::get(u,Prop::OnBridge)==Ok(0)
        &&client::get(u,Prop::Deployed)==Ok(0);
    Some(Fighter{id,ty,at,domain,hp:(hp.saturating_mul(1000)/i64::from(strength)).clamp(1,1000) as u16,cost,strength,
        idle:free,attacking:unselected(u)&&(mission==Mission::Attack as i64||mission==Mission::AttackMove as i64)})
}
pub(super) fn core_live(me:House,c:Core)->bool{
    let u=Techno(c.id.native);
    client::get(u,Prop::Owner)==Ok(me.0)&&client::get(u,Prop::Type)==Ok(c.ty)&&client::get(u,Prop::OnMap)==Ok(1)
        &&client::get(u,Prop::UnderConstruction)==Ok(0)&&client::get(u,Prop::HealthPercent).is_ok_and(|h|h>0)
        &&client::get(u,Prop::Cell)==Ok(c.at.cell.0)&&classify(TypeRef(c.ty))==Some(c.role)
}
pub(super) fn hazard_rows(frame:&Frame,ty:i64,floor:i32)->Option<Vec<(Post,i32)>>{
    if !frame.contacts_complete{return None;}
    let mut h=vec![];
    for &c in &frame.contacts{
        if client::budget_left()<floor{return None;}
        let r=mobility::danger(c,ty,false)?;
        if r>0{h.push((c.at,r));}
    }
    Some(h)
}
pub(super) fn route(ty:i64,from:Post)->Option<(Prop,Prop,i64)>{
    let (zone,pass)=front::ground(TypeRef(ty))?;
    let c=Cell(from.cell.0);let id=client::get(c,zone).ok()?;
    (id>0&&client::get(c,Prop::BridgeDeck)==Ok(0)&&client::get(c,Prop::Revealed)==Ok(1)).then_some((zone,pass,id))
}
pub(super) fn step(frame:&Frame,u:Fighter,d:Core,floor:i32)->Option<Post>{
    let facts=route(u.ty,u.at)?;let h=hazard_rows(frame,u.ty,floor)?;
    let mut memo=BTreeMap::new(); let mut posts=vec![];
    for (dx,dy) in [(-1,-1),(-1,0),(-1,1),(0,-1),(0,1),(1,-1),(1,0),(1,1)]{
        for n in [4,2,1]{
            if let (Ok(x),Ok(y))=(u16::try_from(i32::from(u.at.xy.0)+dx*n),u16::try_from(i32::from(u.at.xy.1)+dy*n)){
                let p=mobility::post(Cell::at(x,y));
                if m::distance(p,d.at)<m::distance(u.at,d.at){posts.push(p);}
            }
        }
    }
    posts.sort_by_key(|&p|(m::distance(p,d.at),p.cell.0));
    posts.into_iter().find(|&p|client::budget_left()>=floor
        &&mobility::risk_clear(u.at,p,&h)&&engagement::clear_segment(facts,Cell(u.at.cell.0),Cell(p.cell.0),&mut memo,floor))
}
/// Neutral capture-prize rule gate (public rules only): capturable, not an
/// occupiable building, not a bridge-repair hut. Missing/Unknown rules fail
/// closed so an old/modded prize never receives a forged access fact.
fn neutral_capture_rule(capturable:Option<bool>,can_be_occupied:Option<bool>,
    bridge_repair_hut:Option<bool>)->bool{
    capturable==Some(true)&&can_be_occupied==Some(false)&&bridge_repair_hut==Some(false)
}
/// Bounded Enemy + legal visible neutral capture-target merge (each source up
/// to `each_cap`; duplicates by (id,ty) collapse; sorted deterministically).
fn capture_access_targets(enemy:&[Contact],neutral:&[Contact],each_cap:usize)->Vec<Contact>{
    let mut out:Vec<Contact>=enemy.iter().copied()
        .filter(|c|c.building&&c.hp>0&&c.id>0&&c.ty>0).take(each_cap).collect();
    for c in neutral.iter().copied()
        .filter(|c|c.building&&c.hp>0&&c.id>0&&c.ty>0).take(each_cap){
        if !out.iter().any(|old|old.id==c.id&&old.ty==c.ty&&old.at==c.at){out.push(c);}
    }
    out.sort_by_key(|c|(c.id,c.ty));out
}
/// Currently visible legal neutral capture-prize buildings (public/current
/// facts only): Relation::Neutral + Category Building + Visible/OnMap/health
/// query, exact live Type/Cell/Owner/Health/UnderConstruction reads, and
/// capturable/non-occupiable/non-bridge-hut rules. Unknown/Err rows omitted;
/// never claims a neutral prize is absent when scan/budget is incomplete.
/// Pure completeness truth table for neutral-prize projection: any page limit,
/// truncation (>8 rows), budget exhaustion, or unknown/Err field/rule read
/// makes the projection incomplete (never silent empty/safe).
fn neutral_projection_complete(scan_complete:bool,truncated:bool,budget_ok:bool,unknown_fields:bool)->bool{
    scan_complete&&!truncated&&budget_ok&&!unknown_fields
}
fn visible_neutral_prizes(me:House,floor:i32)->(Vec<Contact>,bool){
    let scan=pages::<16>(Find::objects().seen_by(me)
        .where_prop(Prop::Category,Op::Eq,Category::Building as i64)
        .where_prop(Prop::Relation,Op::Eq,Relation::Neutral as i64)
        .where_prop(Prop::Visible,Op::Eq,1)
        .where_prop(Prop::OnMap,Op::Eq,1)
        .where_prop(Prop::HealthPercent,Op::Gt,0),1);
    let truncated=scan.handles.len()>8;
    let mut out=Vec::new();
    let mut budget_ok=true;
    let mut unknown_fields=scan.incomplete.is_some();
    for raw in scan.handles.into_iter().take(8){
        if client::budget_left()<floor{budget_ok=false;break;}
        let t=Techno(raw);
        let fields=(client::get(t,Prop::Type),client::get(t,Prop::Cell),client::get(t,Prop::Category),
            client::get(t,Prop::Owner),client::get(t,Prop::Health),client::get(t,Prop::OnMap),
            client::get(t,Prop::UnderConstruction));
        let (Ok(ty),Ok(cell_raw),Ok(cat),Ok(owner),Ok(hp),Ok(on_map),Ok(under))=fields else{
            unknown_fields=true;continue;
        };
        if ty==NO_HANDLE||cell_raw==NO_HANDLE||cat!=Category::Building as i64
            ||owner==0||owner==me.0||hp<=0||on_map!=1||under!=0{continue;}
        let Some(nm)=name(ty)else{unknown_fields=true;continue;};
        let (capturable,occupied,bridge)=(flag(&nm,"Capturable",false),
            flag(&nm,"CanBeOccupied",false),flag(&nm,"BridgeRepairHut",false));
        if capturable.is_none()||occupied.is_none()||bridge.is_none(){unknown_fields=true;continue;}
        if !neutral_capture_rule(capturable,occupied,bridge){continue;}
        let c=Cell(cell_raw);
        out.push(Contact{id:raw,ty,hp,at:Post{cell:CellKey(c.0),xy:(c.x(),c.y())},
            domain:TargetDomain::Land,building:true});
    }
    let complete=neutral_projection_complete(scan.incomplete.is_none(),truncated,budget_ok,unknown_fields);
    (out,complete)
}
/// F16-b legal Host capture access projection. Only current visible enemy
/// building contacts (validated Owner/OnMap/Type/Cell/Health), own live
/// Engineer rule actors, and visible wall_at/wall_owner/ground_walkable facts
/// are used. Missing wall_at/GroundWalkable/pair capability, Err/HIDDEN cells,
/// out-of-sight walls or non-adjacent open perimeter cells stay Unknown/None
/// and never produce a Blocked fact (so joint never force-attacks in fog).
fn capture_foundation(ty:i64)->Option<(u16,u16)> {
    let n=name(ty)?; let s=rule(&n,"Foundation")?.to_ascii_lowercase();
    if s.is_empty(){return None;}
    let (w,h)=s.split_once('x')?; let (w,h):(u16,u16)=(w.parse().ok()?,h.parse().ok()?);
    ((1..=4).contains(&w)&&(1..=4).contains(&h)).then_some((w,h))
}
fn capture_access_projection(me:House, own:&[(ActorId,i64)], contacts:&[Contact],
    neutral_prizes:&[Contact], floor:i32)
    ->Vec<skylyn::ra2::l0::capture_access::CaptureAccessFact>
{
    use skylyn::ra2::l0::capture_access::CaptureAccessFact;
    use skylyn::ra2::l0::walls::perimeter;
    let mut out=Vec::new();
    if (contacts.is_empty()&&neutral_prizes.is_empty())||!crate::adapter_facts::wall_at_available(){return out;}
    let pair_available=crate::adapter_facts::pair_can_take_building_available();
    let gw_available=crate::adapter_facts::ground_walkable_available();
    // Bounded own engineer viewpoints (rule Engineer=yes; live own actor on map).
    let mut engineers:Vec<(Techno,Post)>=Vec::new();
    for &(id,ty) in own.iter().take(32){
        if engineers.len()>=4||client::budget_left()<floor{break;}
        let Some(n)=name(ty)else{continue;};
        if flag(&n,"Engineer",false)!=Some(true){continue;}
        let u=Techno(id.native);
        if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1)
            ||client::get(u,Prop::Type)!=Ok(ty)||!client::get(u,Prop::HealthPercent).is_ok_and(|h|h>0){continue;}
        let Ok(raw)=client::get(u,Prop::Cell)else{continue;};
        if raw==NO_HANDLE{continue;}
        let cell=Cell(raw);engineers.push((u,mobility::post(Cell::at(cell.x(),cell.y()))));
    }
    if engineers.is_empty(){return out;}
    let targets:Vec<Contact>=capture_access_targets(contacts,neutral_prizes,4);
    #[derive(Clone,Copy)] enum CellFact{Wall,OpenWalkable(u16,u16),Blocked,Unknown}
    for target in targets{
        if client::budget_left()<floor{break;}
        let t=Techno(target.id);
        let live=match (client::get(t,Prop::Owner),client::get(t,Prop::OnMap),client::get(t,Prop::Type),
            client::get(t,Prop::Cell),client::get(t,Prop::HealthPercent)){
            (Ok(owner),Ok(1),Ok(ty),Ok(raw),Ok(hp))=>owner!=0&&owner!=me.0&&raw==target.at.cell.0&&ty==target.ty&&hp>0,_=>false};
        if !live{continue;}
        let Some(size)=capture_foundation(target.ty)else{continue;};
        let cells_perim=perimeter((target.at.xy.0,target.at.xy.1),size);
        if cells_perim.is_empty(){continue;}
        let mut cells:Vec<CellFact>=Vec::with_capacity(cells_perim.len());
        let mut uncertain=false;
        for (x,y) in cells_perim{
            if client::budget_left()<floor{uncertain=true;break;}
            let c=Cell::at(x,y);
            let fact=match crate::adapter_facts::wall_at(c){
                Err(_)=>{uncertain=true;CellFact::Unknown},
                Ok(true)=>match crate::adapter_facts::wall_owner(c){
                    Ok(Some(h)) if h.0==me.0=>CellFact::Blocked,
                    Ok(_)=>CellFact::Wall,
                    Err(_)=>{uncertain=true;CellFact::Unknown},
                },
                Ok(false)=>if gw_available{match crate::adapter_facts::ground_walkable(c){
                    Ok(true)=>CellFact::OpenWalkable(x,y),
                    Ok(false)=>CellFact::Blocked,
                    Err(_)=>{uncertain=true;CellFact::Unknown},
                }}else{uncertain=true;CellFact::Unknown},
            };
            cells.push(fact);
        }
        let Ok(target_u64)=u64::try_from(target.id)else{continue;};
        if uncertain{
            if pair_available{for (u,_) in &engineers{
                if client::budget_left()<floor{break;}
                let Ok(eng_raw)=u64::try_from(u.0)else{continue;};
                if crate::adapter_facts::pair_can_take_building(*u,t)==Ok(true){
                    out.push(CaptureAccessFact{engineer:eng_raw,target:target_u64,visible_prize:true,
                        engineer_eligible:true,ready:None,entrances:vec![None],breach_open:None,walled:None});
                }
            }}
            continue;
        }
        let hostile_wall=cells.iter().any(|f|matches!(f,CellFact::Wall));
        for (u,at) in &engineers{
            if client::budget_left()<floor{break;}
            let Ok(eng_raw)=u64::try_from(u.0)else{continue;};
            if !pair_available{continue;}
            let eligible=crate::adapter_facts::pair_can_take_building(*u,t)==Ok(true);
            if !eligible{
                out.push(CaptureAccessFact{engineer:eng_raw,target:target_u64,visible_prize:true,
                    engineer_eligible:false,ready:None,entrances:Vec::new(),breach_open:None,walled:None});
                continue;
            }
            let mut entrances=Vec::with_capacity(cells.len());
            let mut any_open=false;let mut all_closed=true;
            for f in &cells{
                let e=match f{
                    CellFact::Wall|CellFact::Blocked=>Some(false),
                    CellFact::OpenWalkable(x,y)=>{
                        let d=i32::from(at.xy.0.abs_diff(*x)).max(i32::from(at.xy.1.abs_diff(*y)));
                        if d<=1{Some(true)}else{None}
                    }
                    CellFact::Unknown=>None,
                };
                if e==Some(true){any_open=true;}
                if e!=Some(false){all_closed=false;}
                entrances.push(e);
            }
            let walled=Some(hostile_wall&&!any_open);
            let breach_open=if any_open{Some(true)}else if walled==Some(true){Some(false)}
                else if !hostile_wall{Some(false)}else{None};
            let ready=if any_open{Some(true)}else if all_closed{Some(false)}else{None};
            out.push(CaptureAccessFact{engineer:eng_raw,target:target_u64,visible_prize:true,
                engineer_eligible:true,ready,entrances,breach_open,walled});
        }
    }
    out
}
pub(super) fn project(me:House,grant:Delegation,assets:&[Asset],own:&[(ActorId,i64)],auth:&mut Authority,
    scan:&(Vec<skylyn::ra2::runtime::front::Contact>,bool,Vec<Contact>,Vec<skylyn::ra2::runtime::aux_production::Contact>),
    now:u64,review:bool,priority:&[ActorId],relief:Option<t::Relief>)->Frame{
    use skylyn::ra2::l0::plan_policy::BuildPlanItem as Item;
    let (land,complete,air,sea)=scan;
    let mut f=Frame{at:now,contacts_complete:*complete,relief,..Default::default()};
    f.contacts.extend(land.iter().map(|c|Contact{id:c.target,ty:c.ty,hp:c.hp,at:Post{cell:c.cell,xy:c.xy},domain:TargetDomain::Land,building:c.building}));
    f.contacts.extend(air.iter().copied());
    f.contacts.extend(sea.iter().filter(|c|c.seen==now).map(|c|Contact{id:c.id,ty:c.ty,hp:i64::try_from(c.hp).unwrap_or(i64::MAX),
        at:Post{cell:c.cell,xy:c.xy},domain:TargetDomain::Sea,building:false}));
    f.contacts.sort_by_key(|c|(c.id,c.ty));f.contacts.dedup_by_key(|c|(c.id,c.ty));
    f.cores=assets.iter().filter(|a|a.ready&&matches!(a.role,Role::Yard|Role::Building(Item::Refinery|Item::Weapons)))
        .map(|a|Core{id:a.id,ty:a.ty,at:mobility::post(Cell(a.cell.0)),role:a.role}).collect();
    // W10/core_contact_rank: lawful positive Prop::Target read on current
    // visible contacts (same seat-visible property precedent as host maintenance).
    // Only a target equal to one of our projected live core assets is recorded;
    // Err/NO_HANDLE/foreign target simply does not create a direct-core claim.
    if *complete {
        for c in f.contacts.iter().take(32) {
            if client::budget_left()<FLOOR { break; }
            if let Ok(target)=client::get(Techno(c.id),Prop::Target)
                && target!=NO_HANDLE
                && f.cores.iter().any(|core|core.id.native==target)
            {
                f.core_contacts.insert(c.id);
            }
        }
    }
    if *complete && client::budget_left()>=FLOOR+160_000{
        let (neutral,neutral_complete)=visible_neutral_prizes(me,FLOOR+80_000);
        f.neutral_prizes=neutral;
        f.neutral_prizes_complete=neutral_complete;
        // Incomplete neutral scan: keep positive diagnostics but never emit
        // neutral capture facts that could be treated as complete/known.
        let neutral_facts:&[Contact]=if neutral_complete{&f.neutral_prizes}else{&[]};
        if !f.contacts.is_empty()||!neutral_facts.is_empty(){
            f.capture_access=capture_access_projection(me,own,&f.contacts,neutral_facts,FLOOR+80_000);
        }
    }
    if !review&&priority.is_empty(){return f;}
    let mut rows=own.to_vec();rows.sort_by_key(|(id,_)|(!priority.contains(id),*id));
    let mut types=BTreeMap::new();let mut complete=true;
    for (id,ty) in rows{
        if client::budget_left()<FLOOR||f.fighters.len()>=LIMIT{complete=false;break;}
        if !types.contains_key(&ty){
            if types.len()>=TYPE_LIMIT{complete=false;break;}
            if reinforce::profile_fact(TypeRef(ty)).is_none(){
                complete=false;
            }
            types.insert(ty,domain(ty));
        }
        let Some(kind)=types[&ty]else{continue;};
        let Some(u)=fighter(me,id,ty,kind)else{complete=false;continue;};
        if grant.allows_entity(Domain::Forces,grouped(Techno(id.native))){auth.allowed.insert((id,Domain::Forces));}
        f.fighters.push(u);
    }
    f.fighters_complete=complete;
    // Bounded current-visible crate projection (VisibleCrate Ok(true)/Ok(false) only).
    // Err/HIDDEN/unscanned cells are omitted and stay Unknown to CrateAssist;
    // an older/unsupported Host reports available=false and runtime skips.
    if client::budget_left()>=FLOOR+120_000{
        f.crates=Some(crate_projection(me,grant,now,&f));
    }
    if let Some(t::Focus{target,threatened:Some(destination)})=f.defense_filtered(&passive){
        for (donor,actor) in f.donors(destination).into_iter().filter(|(_,u)|auth.permits(u.id,Domain::Forces)).take(3){
            if client::budget_left()<FLOOR{break;}
            if let Some(post)=step(&f,actor,destination,FLOOR){
                f.support.push(Support{actor,donor,destination,threat:target,post});break;
            }
        }
    }
    f
}

fn crate_unit_mobile_aa(n:&str)->Option<bool>{
    for slot in [0usize,1]{
        let base=if slot==0{"Primary"}else{"Secondary"};
        let gun_name=rule(n,base)?;
        if gun_name.is_empty(){continue;}
        if aux_production::flag(&gun_name,"NeverUse",false)?{continue;}
        let w=aux_production::weapon(&gun_name)?;
        if client::get(w,Prop::Range).ok().unwrap_or(0)<=0||client::get(w,Prop::Damage).ok().unwrap_or(0)<=0{continue;}
        let projectile=rule(&gun_name,"Projectile")?;
        if projectile.is_empty(){continue;}
        if aux_production::flag(&projectile,"AA",false)?{return Some(true);}
    }
    Some(false)
}
fn crate_cell_distance(a:(u16,u16),b:(u16,u16))->i32{i32::from(a.0.abs_diff(b.0)).max(i32::from(a.1.abs_diff(b.1)))}
fn crate_return_candidate_ok(is_crate:bool,is_base:bool,dist:u16,remote:bool)->bool{
    if is_crate{
        remote||dist<=skylyn::core::crate_assist::CRATE_SEEK_CELLS as u16
    }else{
        is_base||dist<=skylyn::core::crate_assist::CRATE_RETURN_NEAR_COMBAT as u16
    }
}
fn crate_unit(grant:Delegation,fighter:&Fighter,frame:&Frame,cell_keys:&mut BTreeMap<(u16,u16),CellKey>)->Option<CrateUnit>{
    if fighter.domain!=TargetDomain::Land{return None;}
    let ty=fighter.ty;
    let u=Techno(fighter.id.native);
    let n=aux_production::name(ty)?;
    let cat=client::get(TypeRef(ty),Prop::Category).ok()?;
    if cat!=Category::Infantry as i64&&cat!=Category::Vehicle as i64{return None;}
    let speed=i32::try_from(aux_production::integer(&n,"Speed",0)?).ok()?;
    if speed<=0{return None;}
    let flag=|k:&str|aux_production::flag(&n,k,false);
    if flag("Spawned")?||flag("Engineer")?||flag("Agent")?||flag("ResourceGatherer")?
        ||flag("JumpJet")?||flag("BalloonHover")?{return None;}
    let mz=rule(&n,"MovementZone")?;let loco=rule(&n,"Locomotor")?;
    if ["fly","jumpjet","rocket","teleport"].iter().any(|x|
        mz.eq_ignore_ascii_case(x)||loco.eq_ignore_ascii_case(x)){return None;}
    let build_limit=rule(&n,"BuildLimit")?;
    let irreplaceable=if build_limit.is_empty(){false}else{build_limit.parse::<i32>().ok()?==1};
    let rank=client::get(u,Prop::Rank).ok()?;
    if !(0..=2).contains(&rank){return None;}
    let elite=rank==2;
    let yard_maker=matches!(classify(TypeRef(ty)),Some(Role::Maker(_)));
    let destination=match client::get(u,Prop::Destination){
        Ok(raw) if raw==NO_HANDLE=>None,
        Ok(raw)=>{let c=Cell(raw);let xy=(c.x(),c.y());cell_keys.insert(xy,CellKey(raw));Some(xy)},
        Err(_)=>return None,
    };
    let held=match client::get(u,Prop::Transport){Ok(raw)=>raw!=NO_HANDLE,Err(_)=>return None};
    let controllable=grant.allows_entity(Domain::Forces,grouped(u))&&unselected(u);
    let mission=client::get(u,Prop::Mission).ok()?;
    let target=client::get(u,Prop::Target).ok()?;
    let passengers=client::get(u,Prop::PassengerCount).ok()?;
    let scout=flag("NotHuman")?&&flag("Natural")?;
    let mobile_aa=crate_unit_mobile_aa(&n)?;
    let air_near=frame.contacts.iter().any(|c|c.domain==TargetDomain::Air
        &&crate_cell_distance(c.at.xy,fighter.at.xy)<=32||c.domain==TargetDomain::Air
        &&frame.cores.iter().any(|core|crate_cell_distance(core.at.xy,c.at.xy)<=44));
    let air_needed=mobile_aa&&air_near;
    let under_attack=frame.contacts.iter().any(|c|c.domain!=TargetDomain::Air
        &&crate_cell_distance(c.at.xy,fighter.at.xy)<=10);
    let home_guard=frame.cores.iter().any(|core|crate_cell_distance(core.at.xy,fighter.at.xy)<=12);
    let in_service=matches!(mission,x if x==Mission::Enter as i64||x==Mission::Unload as i64
        ||x==Mission::Repair as i64||x==Mission::Capture as i64||x==Mission::Sabotage as i64
        ||x==Mission::Construction as i64||x==Mission::Selling as i64||x==Mission::Missile as i64
        ||x==Mission::ParadropApproach as i64||x==Mission::ParadropOverfly as i64);
    let asset_guard=matches!(mission,x if x==Mission::Guard as i64||x==Mission::AreaGuard as i64);
    let firing=fighter.attacking||matches!(mission,x if x==Mission::Attack as i64||x==Mission::AttackMove as i64);
    Some(CrateUnit{actor:fighter.id,cell:fighter.at.xy,speed,scout,combat:true,
        yard_maker,irreplaceable,health_permille:i32::from(fighter.hp),controllable,
        in_service,collector:true,held,asset_guard,
        shuttle_busy:passengers>0,
        repair_busy:matches!(crate::adapter_facts::repairing(u),Ok(true)),
        air_needed,under_attack,mobile_aa,home_guard,
        attack_squad:fighter.attacking,joint_reserved:false,holds_or_fights:!fighter.idle||firing,
        has_attack_target:fighter.attacking||target!=NO_HANDLE,destination,firing,elite})
}

fn crate_projection(me:House,grant:Delegation,now:u64,f:&Frame)->CrateFrame{
    let mut out=CrateFrame{at:now,available:false,..Default::default()};
    if !crate::adapter_facts::visible_crate_available(){return out;}
    let Some(center)=f.cores.first().map(|c|c.at.xy).or_else(||f.fighters.first().map(|u|u.at.xy))else{return out;};
    if client::budget_left()<FIND_RESERVE+100_000{return out;}
    out.available=true;
    let mut centers=Vec::new();
    for core in f.cores.iter().take(4){centers.push(core.at.xy);}
    for fighter in f.fighters.iter().take(CRATE_SCAN_CENTERS){
        if !centers.contains(&fighter.at.xy){centers.push(fighter.at.xy);}
    }
    centers.truncate(CRATE_SCAN_CENTERS);
    if centers.is_empty(){centers.push(center);}
    let mut probes=0usize;
    // Scan legal current-sight cells around cores and own land fighters (26
    // cells covers the native regroup radius and all cells a unit can see);
    // visible_crate returns HIDDEN outside current sight and is never stored
    // as visible_empty, so hidden crates/units are not disclosed.
    for center in centers{
        if probes>=CRATE_SCAN_PROBES||client::budget_left()<FLOOR+40_000{break;}
        let scan=pages::<64>(Find::cells().near(Cell::at(center.0,center.1),26*256).seen_by(me),4);
        for raw in scan.handles{
            if probes>=CRATE_SCAN_PROBES||client::budget_left()<FLOOR+40_000{break;}
            if raw<=0{continue;}
            let c=Cell(raw);let (x,y)=(c.x(),c.y());
            if x.abs_diff(center.0).max(y.abs_diff(center.1))>26{continue;}
            if out.visible_crates.contains(&(x,y))||out.visible_empty.contains(&(x,y)){continue;}
            probes+=1;
            out.cell_keys.insert((x,y),CellKey(raw));
            match crate::adapter_facts::visible_crate(c){
                Ok(true)=>{out.visible_crates.insert((x,y));}
                Ok(false)=>{out.visible_empty.insert((x,y));}
                Err(_)=>{ }
            }
        }
    }
    out.rally_or_base=f.cores.iter().find(|c|c.role==Role::Yard).or_else(||f.cores.first()).map(|c|c.at.xy);
    // Bounded raw cell handles for the exact cells crate actions may target:
    // cores, current own fighter cells, scanned cells and observed destinations.
    for core in f.cores.iter().take(16){out.cell_keys.insert(core.at.xy,core.at.cell);}
    for fighter in f.fighters.iter().take(LIMIT){out.cell_keys.insert(fighter.at.xy,fighter.at.cell);}
    for fighter in f.fighters.iter().take(CRATE_UNIT_LIMIT){
        if client::budget_left()<FLOOR+60_000{break;}
        if let Some(u)=crate_unit(grant,fighter,f,&mut out.cell_keys){out.units.push(u);}
    }
    for unit in out.units.clone().iter().take(CRATE_CANDIDATE_LIMIT){
        if client::budget_left()<FLOOR+30_000{break;}
        let Some(fighter)=f.fighters.iter().find(|x|x.id==unit.actor)else{continue;};
        let Some(h)=hazard_rows(f,fighter.ty,FLOOR+20_000)else{continue;};
        let Some(facts)=route(fighter.ty,fighter.at)else{continue;};
        let remote=skylyn::core::crate_assist::remote_crate_runner(unit.scout,unit.speed,
            unit.has_attack_target||unit.firing);
        let from=Cell::at(unit.cell.0,unit.cell.1);
        let from_post=mobility::post(from);
        let mut memo=BTreeMap::new();
        let mut candidates:Vec<((u16,u16),bool,bool)>=out.visible_crates.iter().take(64).map(|c|(*c,true,false)).collect();
        candidates.extend(f.fighters.iter().filter(|x|x.id!=fighter.id).take(32).map(|x|(x.at.xy,false,false)));
        if let Some(base)=out.rally_or_base{candidates.push((base,false,true));}
        for (cell,is_crate,is_base) in candidates{
            if client::budget_left()<FLOOR+25_000{break;}
            let dist=unit.cell.0.abs_diff(cell.0).max(unit.cell.1.abs_diff(cell.1));
            if dist==0||!crate_return_candidate_ok(is_crate,is_base,dist,remote){continue;}
            let to=Cell::at(cell.0,cell.1);
            let reachable=if dist<=4{
                engagement::clear_segment(facts,from,to,&mut memo,FLOOR+20_000)
            }else if dist<=8&&{
                let dx=i32::from(cell.0)-i32::from(unit.cell.0);
                let dy=i32::from(cell.1)-i32::from(unit.cell.1);
                dx==0||dy==0||dx.abs()==dy.abs()
            }{
                // Return-to-formation only: a return post must be farther than
                // four cells from the unit, so witness a bounded straight/
                // diagonal route as two clear <=4-cell segments through a
                // positively routed midpoint. Nothing beyond 8 cells is claimed.
                let dx=i32::from(cell.0)-i32::from(unit.cell.0);
                let dy=i32::from(cell.1)-i32::from(unit.cell.1);
                if dx!=0&&dy!=0&&dx.abs()!=dy.abs(){continue;}
                let first=dist-4;
                let sx=dx.signum();let sy=dy.signum();
                let (Ok(mx),Ok(my))=(u16::try_from(i32::from(unit.cell.0)+sx*i32::from(first)),
                    u16::try_from(i32::from(unit.cell.1)+sy*i32::from(first)))else{continue;};
                let mid=Cell::at(mx,my);
                if !engagement::clear_segment(facts,from,mid,&mut memo,FLOOR+20_000){continue;}
                let Some(mid_facts)=route(fighter.ty,Post{cell:CellKey(mid.0),xy:(mx,my)})else{continue;};
                engagement::clear_segment(mid_facts,mid,to,&mut memo,FLOOR+20_000)
            }else{
                // Longer returns use the legal DR-12H-04 known-ground
                // reachability projection (Revealed/in-sight passability only;
                // hidden/unknown cells stay Unknown and never prove a path).
                client::budget_left()>=FLOOR+40_000
                    &&matches!(mobility::known_ground_reach_with_host(Techno(fighter.id.native),fighter.ty,unit.cell,cell,FLOOR+40_000),
                        ReachResult::Reachable{..})
            };
            if !reachable{continue;}
            let to_post=mobility::post(to);
            out.reachable.insert((unit.actor,cell));
            if !mobility::risk_clear(from_post,to_post,&h)||!mobility::risk_clear(to_post,to_post,&h){continue;}
            if is_crate{
                out.safe_legs.insert((unit.actor,cell));
            }else{
                out.safe_posts.insert((unit.actor,cell));
                if dist<=4{out.safe_legs.insert((unit.actor,cell));}
            }
        }
    }
    out
}
pub(super) fn admit(me:House,grant:Delegation,ledger:&IdentityLedger,s:Support,frame:Option<&Frame>)->bool{
    let Some(f)=frame.filter(|f|u64::try_from(client::frame()).ok()==Some(f.at)&&f.support.contains(&s)&&f.admits_filtered(s,&passive))else{return false;};
    if ![s.donor,s.destination].into_iter().all(|c|core_live(me,c)&&ledger.own(c.id.native).is_some_and(|a|a.id==c.id&&a.ty==c.ty)){return false;}
    let u=Techno(s.actor.id.native);
    if !grant.allows_entity(Domain::Forces,grouped(u))||fighter(me,s.actor.id,s.actor.ty,TargetDomain::Land)!=Some(s.actor)
        ||domain(s.actor.ty)!=Some(TargetDomain::Land){return false;}
    // Re-witness at least two independent idle reserves at the donor.
    let reserves=f.fighters.iter().filter(|a|a.id!=s.actor.id&&a.domain==TargetDomain::Land&&a.hp>=800&&a.idle
            &&m::distance(a.at,s.donor.at)<=12&&m::distance(a.at,s.destination.at)>18)
        .filter(|a|client::budget_left()>=MIN_BUDGET+20_000&&ledger.own(a.id.native).is_some_and(|r|r.id==a.id&&r.ty==a.ty)
            &&fighter(me,a.id,a.ty,TargetDomain::Land)==Some(**a)).take(2).count();
    if reserves<2{return false;}
    // Current contact snapshot same native tick; no read of a hidden handle.
    let facts=match route(s.actor.ty,s.actor.at){Some(r)=>r,None=>return false};
    let Some(h)=hazard_rows(f,s.actor.ty,MIN_BUDGET+20_000)else{return false;};
    mobility::risk_clear(s.actor.at,s.post,&h)
        &&engagement::clear_segment(facts,Cell(s.actor.at.cell.0),Cell(s.post.cell.0),&mut BTreeMap::new(),MIN_BUDGET+20_000)
}

#[cfg(test)]
mod crate_projection_tests{
    use super::*;
    #[test]
    fn crate_range_policy_keeps_native_detour_regroup_and_remote_thresholds(){
        // Ordinary crate detour is 8 cells; remote (scout or Speed>=9 non-attack)
        // is allowed beyond that and bounded by the legal Host reach witness.
        assert!(crate_return_candidate_ok(true,false,8,false));
        assert!(!crate_return_candidate_ok(true,false,9,false));
        assert!(crate_return_candidate_ok(true,false,40,true));
        // Nearby friendly regroup posts are <=26 cells; base fallback remains
        // a legal farther return target.
        assert!(crate_return_candidate_ok(false,false,26,false));
        assert!(!crate_return_candidate_ok(false,false,27,false));
        assert!(crate_return_candidate_ok(false,true,80,false));
        // Remote runner predicate mirrors CRATE_REMOTE_SPEED=9 and no attack.
        assert!(skylyn::core::crate_assist::remote_crate_runner(true,4,true));
        assert!(skylyn::core::crate_assist::remote_crate_runner(false,9,false));
        assert!(!skylyn::core::crate_assist::remote_crate_runner(false,9,true));
        assert!(!skylyn::core::crate_assist::remote_crate_runner(false,8,false));
    }
    #[test]
    fn neutral_capture_merge_is_bounded_visible_rule_gated_and_deduped(){
        use skylyn::ra2::runtime::mobility::{Contact,TargetDomain};
        use skylyn::ra2::runtime::front::rotation::Post;
        let post=|x:u16,y:u16|Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)};
        let c=|id:i64,ty:i64,x:u16,y:u16,building:bool,hp:i64|Contact{id,ty,hp,at:post(x,y),
            domain:TargetDomain::Land,building};
        let enemy=vec![c(90,900,10,10,true,500),c(91,901,11,10,false,100),c(92,902,12,10,true,0)];
        let neutral=vec![c(80,800,20,10,true,500),c(80,800,20,10,true,500),c(81,801,21,10,false,100)];
        let merged=capture_access_targets(&enemy,&neutral,4);
        assert_eq!(merged.iter().map(|c|(c.id,c.ty)).collect::<Vec<_>>(),
            vec![(80,800),(90,900)],"neutral prize merged with enemy, nonbuilding/dead/dup filtered");
        // Both sources are independently bounded to 4 building targets.
        let enemy5:Vec<_>=(0..5).map(|i|c(100+i,900,10,10,true,100)).collect();
        let neutral5:Vec<_>=(0..5).map(|i|c(200+i,800,20,10,true,100)).collect();
        let capped=capture_access_targets(&enemy5,&neutral5,4);
        assert_eq!(capped.len(),8);
        assert!(capped.iter().all(|c|c.building&&c.hp>0));
        // Neutral rule gate fails closed on Unknown/modded rules/occupiable/hut.
        assert!(neutral_capture_rule(Some(true),Some(false),Some(false)));
        assert!(!neutral_capture_rule(None,Some(false),Some(false)));
        assert!(!neutral_capture_rule(Some(true),None,Some(false)));
        assert!(!neutral_capture_rule(Some(true),Some(false),None));
        assert!(!neutral_capture_rule(Some(true),Some(true),Some(false)));
        assert!(!neutral_capture_rule(Some(true),Some(false),Some(true)));
        assert!(!neutral_capture_rule(Some(false),Some(false),Some(false)));
    }
    #[test]
    fn neutral_projection_completeness_marks_incomplete_budget_page_truncation_unknown(){
        assert!(neutral_projection_complete(true,false,true,false));
        assert!(!neutral_projection_complete(false,false,true,false),"scan incomplete");
        assert!(!neutral_projection_complete(true,true,true,false),"row truncation >8");
        assert!(!neutral_projection_complete(true,false,false,false),"budget exhausted");
        assert!(!neutral_projection_complete(true,false,true,true),"unknown field/rule");
        assert!(!neutral_projection_complete(false,true,false,true));
    }
}
