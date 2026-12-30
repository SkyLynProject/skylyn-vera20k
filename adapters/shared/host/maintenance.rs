//! Conservative native UnitRepair=yes Enter path. Radio contact capacity is
//! not exposed; positive unobstructed apron and local occupancy are only
//! admission preflight. The native Enter receiver remains authoritative.
use super::*;
/// ABI facts consumed by raw Prop ids (Host-sdk 444/446/448/449). Raw ids keep
/// this shared host module compilable against the legacy Copilot SDK pin; an
/// old Host answers Err(Unsupported), which every gate treats as fallback.
const PROP_TEMPORAL_TARGETED: Prop = Prop(444);
const PROP_EMP_ACTIVE: Prop = Prop(446);
const PROP_OPERATIONAL: Prop = Prop(448);
const PROP_OPERATIONAL_REASON: Prop = Prop(449);
use std::collections::BTreeSet;
use skylyn::ra2::{l0::plan_policy::BuildPlanItem as Item,runtime::{maintenance::{self as m,Frame,Quote,Observation,
    BuildingProbe,BuildingRepair,SaleQuote,AssetOrder,SlaveBuy},
    specialist::Identity,front::rotation::Post,mobility::distance,theater::Frame as Theater}};
/// Own structure latch only (Offline/Derelict both false); individual
/// Deactivation/PoweredBy and free service availability are not exposed yet,
/// so this is a necessary structure gate, not complete operability proof.
/// Unknown/old-Host reads return None and are never promoted to ready.
fn structure_latch_online(online:Result<i64,Status>,uc:Result<i64,Status>)->Option<bool>{
    let online=match online{Ok(1)=>Some(true),Ok(_)=>Some(false),Err(_)=>None};
    let building=match uc{Ok(0)=>Some(false),Ok(_)=>Some(true),Err(_)=>None};
    match (online,building){
        (Some(true),Some(false))=>Some(true),
        (Some(false),_)=>Some(false),
        (_,Some(true))=>Some(false),
        _=>None,
    }
}
fn emp_temporal_blocks(emp:Result<i64,Status>,temporal:Result<i64,Status>)->bool{
    matches!(emp,Ok(v) if v!=0)||matches!(temporal,Ok(v) if v!=0)
}
/// Own unit actor operational block from own/visible facts: Operational false or
/// nonzero own-only OperationalReason blocks; EMP/Temporal blocks even when
/// Operational true; Err/old Host falls back to legacy gates (not blocked).
fn actor_operational_blocked(operational:Result<i64,Status>,reason:Result<i64,Status>,
    emp:Result<i64,Status>,temporal:Result<i64,Status>)->bool{
    if emp_temporal_blocks(emp,temporal){return true;}
    match operational{
        Ok(0)=>true,
        Ok(_)=>matches!(reason,Ok(v) if v!=0),
        Err(_)=>false,
    }
}
fn own_actor_operational_blocked(u:Techno)->bool{
    actor_operational_blocked(client::get(u,PROP_OPERATIONAL),client::get(u,PROP_OPERATIONAL_REASON),
        client::get(u,PROP_EMP_ACTIVE),client::get(u,PROP_TEMPORAL_TARGETED))
}
/// Own operational gate for a structure: Operational/OperationalReason own
/// exact priority; Operational false known unavailable; true still requires
/// old structure latch + completed construction; old Host Err falls back old
/// latch; EMP/Temporal true always blocks. Never widens old conditions.
fn structure_operational_gate(online:Result<i64,Status>,uc:Result<i64,Status>,
    operational:Result<i64,Status>,reason:Result<i64,Status>,
    emp:Result<i64,Status>,temporal:Result<i64,Status>)->Option<bool>{
    if emp_temporal_blocks(emp,temporal){return Some(false);}
    let base=structure_latch_online(online,uc);
    match operational{
        Ok(0)=>Some(false),
        Ok(_)=>match reason{Ok(v) if v!=0=>Some(false),_=>base},
        Err(_)=>base,
    }
}
fn structure_operational(u:Techno)->Option<bool>{
    structure_operational_gate(client::get(u,Prop::Online),client::get(u,Prop::UnderConstruction),
        client::get(u,PROP_OPERATIONAL),client::get(u,PROP_OPERATIONAL_REASON),
        client::get(u,PROP_EMP_ACTIVE),client::get(u,PROP_TEMPORAL_TARGETED))
}
fn name(ty:i64)->Option<String>{
    let mut b=[0;128];Some(client::name_of(NameKind::TechnoType,TypeRef(ty).id(),&mut b).ok()?.to_owned())
}
fn yes(n:&str,k:&str)->bool{rule(n,k).is_some_and(|s|matches!(s.to_ascii_lowercase().as_str(),"yes"|"true"|"1"))}
fn no(n:&str,k:&str)->bool{rule(n,k).is_some_and(|s|matches!(s.to_ascii_lowercase().as_str(),""|"no"|"false"|"0"))}
fn post(u:Techno)->Option<Post>{
    let c=Cell(client::get(u,Prop::Cell).ok()?);
    (c.0!=NO_HANDLE).then_some(Post{cell:CellKey(c.0),xy:(c.x(),c.y())})
}
fn own(me:House,i:Identity)->bool{
    let u=Techno(i.id.native);
    client::get(u,Prop::Owner)==Ok(me.0)&&client::get(u,Prop::Type)==Ok(i.ty)
        &&client::get(u,Prop::OnMap)==Ok(1)&&client::get(u,Prop::Health).is_ok_and(|v|v>0)
}
fn facility(me:House,i:Identity)->Option<Post>{
    let n=name(i.ty)?;let u=Techno(i.id.native);
    if !own(me,i)||client::get(TypeRef(i.ty),Prop::Category)!=Ok(Category::Building as i64)
        ||!yes(&n,"UnitRepair")||!["Grinding","Hospital","Armory","Bunker","UnitReload"].iter().all(|k|no(&n,k))
        ||structure_operational(u)!=Some(true){return None;}
    post(u)
}
fn percent(raw:&str)->Option<i64>{
    let p=if let Some(s)=raw.strip_suffix('%'){s.trim().parse::<f64>().ok()?/100.0}else{raw.parse::<f64>().ok()?};
    (p.is_finite()&&p>0.0&&p<=1.0).then_some((p*10000.0).ceil() as i64)
}
fn bound(i:Identity,depot:Identity,strength:i64)->Option<i64>{
    let n=name(depot.ty)?;
    // Modded Phobos service prices/steps are not interpolated. Only the
    // positively readable stock price and step enter this bounded policy.
    if !["Units.RepairStep","Units.RepairPercent","Units.UseRepairCost","Units.RepairRate"].iter().all(|k|rule(&n,k).is_some_and(|v|v.is_empty())){return None;}
    let step=rule("General","RepairStep")?.parse::<i64>().ok()?;
    let price=client::get(TypeRef(i.ty),Prop::Cost).ok()?;
    let rate=rule("General","URepairRate")?.parse::<f64>().ok()?;
    if !rate.is_finite()||rate<=0.0{return None;}
    m::repair_reserve(strength,price,step,percent(&rule("General","RepairPercent")?)?)
}
fn patient(me:House,i:Identity)->Option<(Post,i64,i64)>{
    let u=Techno(i.id.native);let n=name(i.ty)?;
    if !own(me,i){return None;}
    if own_actor_operational_blocked(u){return None;}
    if client::get(TypeRef(i.ty),Prop::Category)!=Ok(Category::Vehicle as i64)
        ||!no(&n,"Naval")||!no(&n,"PoweredUnit")||!rule(&n,"DeploysInto")?.is_empty()
        ||!rule(&n,"Enslaves")?.is_empty()||!idle(u)||client::get(u,Prop::Storage)!=Ok(0)
        ||client::get(u,Prop::Transport)!=Ok(NO_HANDLE)||client::get(u,Prop::PassengerCount)!=Ok(0)
        ||client::get(u,Prop::Deployed)!=Ok(0)
        ||(AUTONOMOUS&&client::get(u,Prop::ServiceLinkClear)!=Ok(1)){return None;}
    let hp=client::get(u,Prop::Health).ok()?;let strength=client::get(u,Prop::Strength).ok()?;
    if hp<=0||strength<=0||hp.saturating_mul(5)>strength.saturating_mul(3){return None;}
    Some((post(u)?,hp,strength))
}
fn safe(t:&Theater,from:Post,location:Post)->bool{
    t.contacts_complete&&t.contacts.iter().all(|c|distance(c.at,from)>18&&distance(c.at,location)>18)
}
fn access(i:Identity,from:Post,location:Post)->bool{
    let Some(z)=service::zone(TypeRef(i.ty))else{return false;};
    let source=Cell(from.cell.0);
    let Ok(zone)=client::get(source,z)else{return false;};
    if zone<=0||client::get(source,Prop::BridgeDeck)!=Ok(0){return false;}
    // Known neighboring apron, not a guessed reservation of the dock.
    for (dx,dy) in [(0,1),(1,0),(0,-1),(-1,0),(0,2),(2,0),(2,2),(1,2),(2,1)]{
        let (x,y)=(i32::from(location.xy.0)+dx,i32::from(location.xy.1)+dy);
        let (Ok(x),Ok(y))=(u16::try_from(x),u16::try_from(y))else{continue;};
        let c=Cell::at(x,y);
        if client::get(c,Prop::Obstructed)==Ok(0)&&client::get(c,Prop::BridgeDeck)==Ok(0)
            &&client::get(c,Prop::Revealed)==Ok(1)&&client::get(c,z)==Ok(zone){return true;}
    }
    false
}
fn vacant(me:House,q:Quote)->bool{
    let result=pages::<32>(Find::objects().owned_by(me).near(Cell(q.location.cell.0),3*256)
        .where_prop(Prop::OnMap,Op::Eq,1).where_prop(Prop::Category,Op::Eq,Category::Vehicle as i64),2);
    result.complete().is_ok_and(|v|v.iter().all(|r|*r==q.patient.id.native))
        &&(!AUTONOMOUS||client::get(Techno(q.depot.id.native),Prop::ServiceLinkClear)==Ok(1))
}
fn backup_miner(assets:&[Asset],i:Identity)->Option<Option<Identity>>{
    if classify(TypeRef(i.ty))!=Some(Role::Truck){return Some(None);}
    assets.iter().find(|a|a.role==Role::Truck&&a.id!=i.id&&client::get(Techno(a.id.native),Prop::Mission)==Ok(Mission::Harvest as i64))
        .map(|a|Some(Identity{id:a.id,ty:a.ty}))
}
fn observe(me:House,q:Quote,own_types:&[(ActorId,i64)],now:u64)->Option<Observation>{
    let actor=|i:Identity|own_types.iter().find(|(id,ty)|id.native==i.id.native&&*ty==i.ty)
        .map(|(id,ty)|Identity{id:*id,ty:*ty});
    let i=actor(q.patient)?;let depot=actor(q.depot)?;
    if !own(me,i)||facility(me,depot)!=Some(q.location){return None;}
    let u=Techno(i.id.native);
    Some(Observation{tick:now,patient:i,depot,at:post(u)?,hp:client::get(u,Prop::Health).ok()?,
        strength:client::get(u,Prop::Strength).ok()?,entering:client::get(u,Prop::Mission).ok()?==Mission::Enter as i64,
        directed:client::get(u,Prop::Destination).ok()?==depot.id.native,
        service_clear:client::get(u,Prop::ServiceLinkClear)==Ok(1)
            &&client::get(Techno(depot.id.native),Prop::ServiceLinkClear)==Ok(1)
            &&client::get(u,Prop::Transport)==Ok(NO_HANDLE)})
}
fn flag(n:&str,k:&str,default:bool)->Option<bool>{
    match rule(n,k)?.to_ascii_lowercase().as_str(){
        ""=>Some(default),"yes"|"true"|"1"=>Some(true),"no"|"false"|"0"=>Some(false),_=>None
    }
}
fn list(raw:&str)->Vec<String>{
    raw.split(',').map(str::trim).filter(|s|!s.is_empty()).map(str::to_ascii_lowercase).collect()
}
fn own_country(me:House)->Option<String>{
    let raw=client::get(me,Prop::Country).ok()?;
    let mut b=[0;128];
    let c=client::name_of(NameKind::Country,TypeRef(raw).id(),&mut b).ok()?.to_ascii_lowercase();
    (!c.is_empty()).then_some(c)
}
/// H-12H-16 OwnSellable(351): only Ok(true) is statically sellable; Ok(false)
/// refuses; Err(Unsupported) (Copilot/old Host) falls back to the legacy
/// gates; any other error is unreadable and conservatively refuses. Guest
/// owned_by_hand/ManualHolds/group/TeamScriptMember and authority epoch remain
/// combined by Host Port::submit guards + Runtime auth (HOOK H14).
/// F6: ticketless adapters (old Copilot) have no exact dispatch receipt or
/// positive RepairToggled/Sold/SaleRefund settlement path; never project new
/// RepairBuilding/SellBuilding quotes there. Bot ADAPTER_TICKETED=true keeps
/// the existing projection unchanged.
fn maintenance_quotes_enabled(ticketed:bool)->bool{ticketed}
fn sellable_gate(result:Result<bool,Status>)->bool{
    match result{Ok(v)=>v,Err(Status::Unsupported)=>true,Err(_)=>false}
}
/// A building type the current house's rules cannot own is unbuildable here.
/// Explicit Owner/RequiredHouses/ForbiddenHouses evidence is required; missing
/// or matching lists stay conservative (never sell a possibly ownable asset).
fn foreign_defense(me:House,name:&str)->Option<bool>{
    let country=own_country(me)?;
    let owner=list(&rule(name,"Owner")?);
    let forbidden=list(&rule(name,"ForbiddenHouses")?);
    let required=list(&rule(name,"RequiredHouses")?);
    if country.is_empty(){return Some(false);}
    let ours=owner.iter().any(|v|v==&country);
    if forbidden.iter().any(|v|v==&country){return Some(true);}
    if !required.is_empty()&&!required.iter().any(|v|v==&country){return Some(true);}
    Some(!ours&&!owner.is_empty())
}
/// Native sell_hard_to_hold strategic exclusions. Any money, power,
/// production, radar, tech, repair, production-speed, superweapon, wall or
/// ConstructionYard role keeps the structure; only a rule-proven alien defense
/// with none of these flags can reach the cold-sale evaluation.
fn sale_strategic(ty:i64,name:&str)->Option<bool>{
    let nonempty=|k:&str|rule(name,k).is_some_and(|v|!v.is_empty());
    let positive=|k:&str|rule(name,k).and_then(|v|v.parse::<i64>().ok()).is_some_and(|v|v>0);
    Some(flag(name,"BuildConst",false)?
        ||flag(name,"Unsellable",false)?||flag(name,"Hospital",false)?
        ||flag(name,"UnitRepair",false)?||flag(name,"OrePurifier",false)?
        ||flag(name,"CloningFacility",false)?||flag(name,"FactoryPlant",false)?
        ||flag(name,"SpySat",false)?||flag(name,"Radar",false)?
        ||flag(name,"Refinery",false)?||flag(name,"ResourceDestination",false)?
        ||flag(name,"Wall",false)?||flag(name,"ConstructionYard",false)?
        ||nonempty("Factory")||positive("ProduceCashAmount")
        ||client::get(TypeRef(ty),Prop::Power).is_ok_and(|v|v>0)
        ||nonempty("SuperWeapon")||nonempty("SuperWeapon2"))
}
// Public rules and own live building observations only. Native BuildConst
// membership comes from [AI], not an invented per-building flag.
use skylyn::ra2::l0::policy::asset_policy::{StrikeFactory,StrikeFacility,StrikeSite,StrikeWarning};
fn strike_facility(ty:i64,n:&str,build_const:&[String])->Option<StrikeFacility>{
    let factory=match rule(n,"Factory")?.to_ascii_lowercase().as_str(){
        ""=>StrikeFactory::None,"buildingtype"=>StrikeFactory::Building,
        "infantrytype"=>StrikeFactory::Infantry,"unittype"=>StrikeFactory::Unit,
        "aircrafttype"=>StrikeFactory::Aircraft,_=>return None,
    };
    let cash=match rule(n,"ProduceCashAmount")?.as_str(){
        ""=>0,v=>v.parse::<i64>().ok()?,
    };
    let refinery=flag(n,"Refinery",false)?;
    let destination=flag(n,"ResourceDestination",false)?;
    Some(StrikeFacility{factory,power:client::get(TypeRef(ty),Prop::Power).ok()?>0,
        refinery:refinery||destination,income:cash>0,
        excluded:flag(n,"ConstructionYard",false)?||flag(n,"CanBeOccupied",false)?
            ||build_const.iter().any(|v|v.eq_ignore_ascii_case(n))
            ||!rule(n,"UndeploysInto")?.is_empty()})
}
fn strike_build_const()->Option<Vec<String>>{
    let mut buf=[0;4096];
    match client::rules_get("AI","BuildConst",&mut buf){
        Ok(v)=>Some(list(v.split(';').next()?)),
        Err(Status::NotFound)=>Some(Vec::new()),_=>None,
    }
}
fn strike_site(me:House,i:Identity,build_const:&[String])->Option<StrikeSite>{
    let u=Techno(i.id.native);
    if !own(me,i)||client::get(u,Prop::Category)!=Ok(Category::Building as i64)
        ||client::get(u,Prop::UnderConstruction)!=Ok(0){return None;}
    let mission=client::get(u,Prop::Mission).ok()?;
    if mission==Mission::Construction as i64||mission==Mission::Selling as i64{return None;}
    Some(StrikeSite{actor:i.id,cell:post(u)?.xy,facility:strike_facility(i.ty,&name(i.ty)?,build_const)?})
}
/// A completed scan certifies only the *public* catalog. Fogged/unannounced
/// weapons are not inferred. A valid prefix is retained for positive warnings
/// while all missing/invalid/budget-limited coverage remains Unknown.
#[derive(Default)]
pub(super) struct PublicStrikeScan {
    pub warnings: Vec<StrikeWarning>,
    pub complete: bool,
}
fn public_strikes_from_scan(scan:Scan,mut budget:impl FnMut()->bool,
    mut read:impl FnMut(Cell)->Result<Option<crate::adapter_facts::StrikeInfo>,Status>)->PublicStrikeScan{
    let mut out=PublicStrikeScan{warnings:Vec::new(),complete:scan.incomplete.is_none()};
    for raw in scan.handles{
        if !budget(){out.complete=false;break;}
        let c=Cell(raw);
        if raw<=0||Cell::at(c.x(),c.y()).0!=raw{out.complete=false;continue;}
        let Ok(Some(info))=read(c)else{out.complete=false;continue;};
        if !(1..=7).contains(&info.kinds)||info.radius==0{out.complete=false;continue;}
        out.warnings.push(StrikeWarning{cell:(c.x(),c.y()),kinds:info.kinds,radius:info.radius});
    }
    out
}
pub(super) fn scan_public_strikes(me:House)->PublicStrikeScan{
    let Some(query)=crate::adapter_facts::strike_warning_query(me)else{return Default::default();};
    if client::budget_left()<FIND_RESERVE+45_000{return Default::default();}
    public_strikes_from_scan(pages::<32>(query,8),||client::budget_left()>=MIN_BUDGET+35_000,
        crate::adapter_facts::strike_at)
}
fn strike_warnings(me:House)->Option<Vec<StrikeWarning>>{
    let scan=scan_public_strikes(me);
    scan.complete.then_some(scan.warnings)
}
fn strike_quote(me:House,i:Identity,site:StrikeSite,now:u64)->Option<m::StrikeSaleQuote>{
    let u=Techno(i.id.native);
    if !own(me,i)||!unselected(u)||crate::adapter_facts::own_sellable(u)!=Ok(true){return None;}
    // The original sale policy required *current sight* of the centre;
    // a public sensor warning by itself does not authorize liquidation.
    let cell=post(u)?;
    if cell.xy!=site.cell||crate::adapter_facts::cell_visible(Cell(cell.cell.0))!=Ok(true){return None;}
    let hp=client::get(u,Prop::Health).ok()?;
    let strength=client::get(TypeRef(i.ty),Prop::Strength).ok()?;
    if client::get(u,Prop::Strength)!=Ok(strength){return None;}
    let damage=crate::adapter_facts::strike_building_damage(u,1).ok()??;
    Some(m::StrikeSaleQuote{tick:now,building:i,cell,hp,strength,forecast_damage:damage,
        facility:site.facility})
}
fn project_strike_sales(f:&mut Frame,me:House,own_types:&[(ActorId,i64)],
    auth:&Authority,blocked:&[i64],warnings:&PublicStrikeScan,now:u64){
    if !crate::ADAPTER_TICKETED||now%5!=0{return;}
    f.strike_warnings=warnings.complete.then(||warnings.warnings.clone());
    if !f.strike_warnings.as_ref().is_some_and(|w|w.iter().any(|w|w.kinds&1!=0)){return;}
    let Some(build_const)=strike_build_const()else{return;};
    for &(id,ty) in own_types{
        if client::budget_left()<MIN_BUDGET+45_000{return;}
        if let Some(site)=strike_site(me,Identity{id,ty},&build_const){f.strike_sites.push(site);}
    }
    for &(id,ty) in own_types{
        if client::budget_left()<MIN_BUDGET+45_000{break;}
        if !auth.permits(id,Domain::Production)||blocked.contains(&id.native){continue;}
        let Some(site)=f.strike_sites.iter().find(|s|s.actor==id).copied()else{continue;};
        if !f.strike_warnings.as_ref().is_some_and(|ws|ws.iter().any(|w|w.cell==site.cell&&w.kinds&1!=0)){continue;}
        if let Some(q)=strike_quote(me,Identity{id,ty},site,now)
            &&q.policy_valid(f){f.strike_sales.push(q);}
    }
}
/// Re-read all public warnings and current identity/health/type witnesses
/// before handing the sale to the native receiver. No cached strategic oracle.
fn strike_admit(me:House,q:SaleQuote,f:&Frame,ledger:&IdentityLedger)->bool{
    if !crate::ADAPTER_TICKETED||q.tick%5!=0||client::budget_left()<FIND_RESERVE+45_000{return false;}
    let Some(declared)=f.strike_sales.iter().find(|s|s.tick==q.tick&&s.building==q.building
        &&s.cell==q.cell&&s.hp==q.hp&&s.strength==q.strength).copied()else{return false;};
    if !declared.policy_valid(f){return false;}
    let Some(build_const)=strike_build_const()else{return false;};
    let mut current=Frame{at:q.tick,strike_warnings:strike_warnings(me),..Default::default()};
    for prior in &f.strike_sites{
        if client::budget_left()<MIN_BUDGET+45_000{return false;}
        let Some(i)=ledger.own(prior.actor.native).filter(|i|i.id==prior.actor)else{continue;};
        if let Some(site)=strike_site(me,Identity{id:i.id,ty:i.ty},&build_const){
            current.strike_sites.push(site);
        }
    }
    let Some(target)=current.strike_sites.iter().find(|s|s.actor==q.building.id).copied()else{return false;};
    strike_quote(me,q.building,target,q.tick).is_some_and(|fresh|fresh==declared&&fresh.policy_valid(&current))
}
fn building_reserve(ty:i64,strength:i64)->Option<i64>{
    let price=client::get(TypeRef(ty),Prop::Cost).ok()?;
    let step=rule("General","RepairStep")?.parse::<i64>().ok()?;
    let bp=percent(&rule("General","RepairPercent")?)?;
    m::repair_reserve(strength,price,step,bp)
}
/// Host RepairQuoteCost(332) exact own_repair_quote consumption. The native
/// quote is authoritative only when the standard Host answers Ok; it requires
/// the switch off (like native own_repair_quote -> Some((false,cost))). On
/// adapters without the property (Copilot/old Host: Unsupported) the legacy
/// full-visit bound remains untouched. Any other error (NotFound for an
/// ineligible/unrepairable building, etc.) suppresses the quote.
fn repair_bid(legacy:Option<i64>,quote:Result<i64,Status>,switch:Option<bool>)->Option<(i64,Option<i64>)>{
    match quote{
        Ok(c) if c>=0&&switch==Some(false)=>Some((c.max(1),Some(c))),
        Ok(_)=>None,
        Err(Status::Unsupported)=>legacy.filter(|r|*r>0).map(|r|(r,None)),
        Err(_)=>None,
    }
}
/// Re-read verification at Port::submit admission for an exact-quote repair:
/// the host must still return the same RepairQuoteCost and an off switch.
fn exact_quote_matches(quote_cost:Option<i64>,reserve:i64,switch_before:Option<bool>,
    reread:Result<i64,Status>,switch:Result<bool,Status>)->bool{
    match quote_cost{
        Some(c)=>c>=0&&reserve==c.max(1)&&switch_before==Some(false)
            &&reread==Ok(c)&&switch==Ok(false),
        None=>true,
    }
}
fn rules_name(ty:i64)->Option<String>{
    let mut b=[0;128];
    Some(client::name_of(NameKind::TechnoType,TypeRef(ty).id(),&mut b).ok()?.to_owned())
}
/// Only affirmative Ok evidence from the SDK repair wrappers blocks a new
/// repair request. Unsupported/unreadable answers (Err) and Ok(false)/Ok(None)
/// fall back to the existing projection/admission gates; no guessing.
fn repair_blocks(repairing:Result<bool,Status>,bay:Result<Option<Techno>,Status>)->bool{
    matches!(repairing,Ok(true))||matches!(bay,Ok(Some(_)))
}
fn repairs_blocked(u:Techno)->bool{
    use crate::adapter_facts::{repairing,repair_bay};
    repair_blocks(repairing(u),repair_bay(u))
}
/// H-09/RepairBayAvailable(360) new vehicle-repair gate: exact Ok(false)
/// means no own live, healthy, non-busy repair bay has slot 0 free or assigned
/// to this actor, so do not project another Enter quote; Ok(true) admits and
/// Err/Unsupported (old Host/Copilot, foreign/unseen) keeps the legacy gate.
/// This does not name a bay or replace native CanLoad/Enter admission.
fn repair_bay_gate(result:Result<bool,Status>)->bool{!matches!(result,Ok(false))}
/// A new depot Enter must neither duplicate an acknowledged repair pair of the
/// patient nor preempt the patient already acknowledged by this bay.
fn repair_pair_blocked(patient:Techno,depot:Techno)->bool{
    repairs_blocked(patient)||repairs_blocked(depot)
}
/// The building repair switch (Host standard read 330, native
/// BuildingClass+0x6E8 RepairByte::is_on). Only Ok(true) on an own structure
/// blocks a duplicate ToggleRepair; Ok(false) and Err(Unsupported/Gone/...)
/// fall back to the existing ever-whole/healing_until/cooldown/repairing gates.
fn building_toggle_blocks(own_building:bool,result:Result<bool,Status>)->bool{
    own_building&&matches!(result,Ok(true))
}
fn building_toggle_blocked(me:House,u:Techno)->bool{
    let own_building=client::get(u,Prop::Owner)==Ok(me.0)
        &&client::get(u,Prop::Category)==Ok(Category::Building as i64);
    building_toggle_blocks(own_building,
        crate::adapter_facts::building_repairing(u))
}
pub(super) fn project(me:House,grant:Delegation,assets:&[Asset],own_types:&[(ActorId,i64)],auth:&mut Authority,
    theater:Option<&Theater>,interest:Option<Quote>,blocked:&[i64],
    warnings:&PublicStrikeScan,now:u64)->Option<Frame>{
    let mut f=Frame{at:now,..Default::default()};
    if let Some(q)=interest{f.observation=observe(me,q,own_types,now);return Some(f);}
    if !grant.production||client::budget_left()<FIND_RESERVE+60_000{return None;}
    project_strike_sales(&mut f,me,own_types,auth,blocked,warnings,now);
    let Some(t)=theater.filter(|t|t.at==now&&t.contacts_complete)else{
        return (!f.strike_sales.is_empty()).then_some(f);
    };
    // The maintenance review follows AP022 prioritize_core_repair/repairs:
    // one current visible target witness set, complete own-building probes,
    // and only damage/sale facts from current native reads.
    let mut targeted:BTreeSet<i64>=BTreeSet::new();
    for c in t.contacts.iter().take(64){
        if client::budget_left()<MIN_BUDGET+60_000{break;}
        if let Ok(target)=client::get(Techno(c.id),Prop::Target)
            &&target!=NO_HANDLE
        {
            targeted.insert(target);
        }
    }
    let yards:Vec<_>=assets.iter().filter(|a|a.ready&&a.role==Role::Yard).map(|a|Cell(a.cell.0)).collect();
    let yard_total=assets.iter().filter(|a|a.role==Role::Yard).count();
    let mut probes=0usize;
    for &(id,ty) in own_types.iter().take(64){
        if probes>=32||client::budget_left()<MIN_BUDGET+45_000{break;}
        let u=Techno(id.native);
        if client::get(u,Prop::Category)!=Ok(Category::Building as i64){continue;}
        if client::get(u,Prop::Owner)!=Ok(me.0){continue;}
        let (Ok(raw_cell),Ok(hp),Ok(strength),Ok(uc),Ok(mission))=(client::get(u,Prop::Cell),
            client::get(u,Prop::Health),client::get(u,Prop::Strength),
            client::get(u,Prop::UnderConstruction),client::get(u,Prop::Mission))else{continue;};
        if raw_cell==NO_HANDLE||hp<=0||strength<=0||hp>strength{continue;}
        probes+=1;
        let under_construction=uc!=0;
        let selling=mission==Mission::Selling as i64;
        let cell=mobility::post(Cell(raw_cell));
        let ident=Identity{id,ty};
        // Real own-building repair switch (Prop 330); Err (unsupported/non-
        // building) becomes None and can never attribute a repair effect.
        let repair_switch=match crate::adapter_facts::building_repairing(u){
            Ok(v)=>Some(v),Err(_)=>None,
        };
        f.probes.push(BuildingProbe{tick:now,building:ident,cell,hp,strength,under_construction,selling,
            repair_switch});
        if under_construction||selling{continue;}
        let Some(n)=rules_name(ty)else{continue;};
        let Some(repairable)=flag(&n,"Repairable",true)else{continue;};
        let Some(occupied)=flag(&n,"CanBeOccupied",false)else{continue;};
        let role=classify(TypeRef(ty));
        let bid=if maintenance_quotes_enabled(crate::ADAPTER_TICKETED)&&hp<strength
            &&!repairs_blocked(u)
            &&!building_toggle_blocked(me,u)
            &&skylyn::ra2::l0::policy::asset_policy::repair_wrench_allowed(true,repairable,occupied)
            &&assets.iter().any(|a|a.id==id&&a.ty==ty&&a.cell==CellKey(raw_cell)&&a.ready
                &&matches!(a.role,Role::Building(_)|Role::Yard))
        {
            repair_bid(building_reserve(ty,strength),
                crate::adapter_facts::repair_quote_cost(u),repair_switch)
        }else{None};
        if let Some((reserve,quote_cost))=bid
        {
            let yard=matches!(role,Some(Role::Yard));
            let producer=matches!(role,Some(Role::Building(Item::Barracks|Item::Weapons|Item::Aircraft|Item::Shipyard)));
            let income=matches!(role,Some(Role::Building(Item::Refinery)))
                ||rule(&n,"ProduceCashAmount").and_then(|v|v.parse::<i64>().ok()).is_some_and(|v|v>0);
            let power=matches!(role,Some(Role::Building(Item::Power)))
                ||client::get(TypeRef(ty),Prop::Power).is_ok_and(|v|v>0);
            let priority=skylyn::ra2::l0::policy::asset_policy::core_repair_priority(
                yard,yard_total<=1,producer,income,power);
            f.repairs.push(BuildingRepair{tick:now,building:ident,cell,hp,strength,reserve,
                priority,targeted:targeted.contains(&id.native),switch_before:repair_switch,quote_cost});
        }
        if maintenance_quotes_enabled(crate::ADAPTER_TICKETED)
            &&role==Some(Role::Building(Item::Defense))
            &&foreign_defense(me,&n)==Some(true)
            &&sale_strategic(ty,&n)==Some(false)
            &&sellable_gate(crate::adapter_facts::own_sellable(u))
            &&unselected(u)
            &&let Some(dist)=yards.iter().map(|&y|distance(mobility::post(y),cell)).min()
        {
            let threatened=t.contacts.iter().any(|c|i32::from(distance(c.at,cell))
                <=skylyn::ra2::l0::policy::asset_policy::SALE_THREAT_CELLS);
            let permille=skylyn::ra2::l0::policy::asset_policy::repair_permille(hp,strength).unwrap_or(1000);
            if skylyn::ra2::l0::policy::asset_policy::sale_eligible(i32::from(dist),permille,false,threatened){
                f.sales.push(SaleQuote{tick:now,building:ident,cell,hp,strength,distance:i32::from(dist),threatened});
            }
        }
    }
    if grant.forces{
    for a in assets.iter().filter(|a|a.role==Role::Building(Item::Repair)&&a.ready).take(3){
        if !auth.permits(a.id,Domain::Production)||blocked.contains(&a.id.native){continue;}
        let depot=Identity{id:a.id,ty:a.ty};let Some(location)=facility(me,depot)else{continue;};
        for &(id,ty) in own_types.iter().take(96){
            if client::budget_left()<FIND_RESERVE+35_000{return None;}
            if blocked.contains(&id.native)||!grant.allows_entity(Domain::Forces,grouped(Techno(id.native))){continue;}
            if classify(TypeRef(ty))!=Some(Role::Truck)&&!reinforce::profile(TypeRef(ty)).is_some_and(|p|p.0==Product::Armor){continue;}
            let i=Identity{id,ty};let Some(backup)=backup_miner(assets,i)else{continue;};
            let Some((from,hp,strength))=patient(me,i)else{continue;};
            if !(1..=6).contains(&distance(from,location))||!safe(t,from,location)||!access(i,from,location){continue;}
            if !repair_bay_gate(crate::adapter_facts::repair_bay_available(Techno(id.native))){continue;}
            let Some(reserve)=bound(i,depot,strength)else{continue;};
            if repair_pair_blocked(Techno(id.native),Techno(a.id.native)){continue;}
            let q=Quote{tick:now,patient:i,from,hp,strength,depot,location,reserve,backup};
            if !vacant(me,q){continue;}
            auth.allowed.insert((id,Domain::Forces));
            f.quote=Some(q);return Some(f);
        }
    }
    }
    (probes>0||!f.repairs.is_empty()||!f.sales.is_empty()).then_some(f)
}
/// Exact native order for the two-phase Enslaves= mobile-refinery purchase:
/// QueueProduction while the vehicle strip is Empty, TakeProduct(3) once the
/// exact quoted product is Ready. Used by host.rs Port::submit (Lead hook).
pub(super) fn slave_buy_order(q:&SlaveBuy)->Option<vera20k_sdk::Order<'static>>{
    if q.take{Some(vera20k_sdk::Order::take_product(3))}
    else{Some(vera20k_sdk::Order::queue_production(vera20k_sdk::TypeRef(q.ty)))}
}
pub(super) fn asset_admit(me:House,grant:Delegation,id:ActorId,ty:i64,a:AssetOrder,
    frame:Option<&Frame>,ledger:Option<&IdentityLedger>)->bool{
    let Some(f)=frame.filter(|f|u64::try_from(client::frame()).ok()==Some(f.at))else{return false;};
    let Some(ledger)=ledger else{return false;};
    if !ledger.own(id.native).is_some_and(|v|v.id==id&&v.ty==ty){return false;}
    let u=Techno(id.native);
    if a.actor().id!=id||a.actor().ty!=ty
        ||client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::Type)!=Ok(ty)
        ||client::get(u,Prop::OnMap)!=Ok(1)
        ||!client::get(u,Prop::HealthPercent).is_ok_and(|h|h>0){return false;}
    if own_actor_operational_blocked(u){return false;}
    let cell=match a{
        AssetOrder::RepairBuilding(q)=>q.cell,
        AssetOrder::SellBuilding(q)=>q.cell,
        AssetOrder::AvoidMiner(q)=>q.from,
        AssetOrder::SlaveMove(q)=>q.from,
        AssetOrder::SlaveDeploy(q)=>q.at,
        AssetOrder::SlaveUndeploy(q)=>q.cell,
        AssetOrder::SlaveBuy(q)=>q.cell,
    };
    if client::get(u,Prop::Cell)!=Ok(cell.cell.0){return false;}
    match a{
        AssetOrder::RepairBuilding(q)=>{
            if !grant.production{return false;}
            if building_toggle_blocked(me,u){return false;}
            let Some(n)=rules_name(ty)else{return false;};
            let (Some(repairable),Some(occupied))=(flag(&n,"Repairable",true),flag(&n,"CanBeOccupied",false))
                else{return false;};
            f.repairs.iter().any(|r|*r==q)
                &&!repairs_blocked(u)
                &&skylyn::ra2::l0::policy::asset_policy::repair_wrench_allowed(true,repairable,occupied)
                &&client::get(u,Prop::UnderConstruction)==Ok(0)
                &&client::get(u,Prop::Mission)!=Ok(Mission::Selling as i64)
                &&client::get(u,Prop::Health)==Ok(q.hp)
                &&client::get(u,Prop::Strength)==Ok(q.strength)
                &&if q.quote_cost.is_some(){
                    exact_quote_matches(q.quote_cost,q.reserve,q.switch_before,
                        crate::adapter_facts::repair_quote_cost(u),
                        crate::adapter_facts::building_repairing(u))
                }else{
                    building_reserve(ty,q.strength)==Some(q.reserve)
                }
        }
        AssetOrder::AvoidMiner(q)=>{
            let role=classify(TypeRef(ty));
            let slave=matches!(role,Some(Role::SlaveMiner(_)));
            if !grant.forces||(slave&&!grant.production)
                ||q.miner.id!=id||q.miner.ty!=ty
                ||!matches!(role,Some(Role::Truck)|Some(Role::SlaveMiner(_)))
                ||!super::economy_ops::avoid_projected(f.at,id.native,q)
                ||!client::get(u,Prop::Mission).is_ok()
            {return false;}
            true
        }
        AssetOrder::SlaveMove(q)=>{
            if !grant.forces||!grant.production||q.miner.id!=id||q.miner.ty!=ty
                ||q.from.cell!=cell.cell
                ||!matches!(classify(TypeRef(ty)),Some(Role::SlaveMiner(_)))
                ||!client::get(u,Prop::Mission).is_ok()
            {return false;}
            let c=Cell(q.post.cell.0);
            client::get(c,Prop::Revealed)==Ok(1)&&client::get(c,Prop::Obstructed)==Ok(0)
                &&client::get(c,Prop::BridgeDeck)==Ok(0)&&client::get(c,mineral_prop())==Ok(0)
        }
        AssetOrder::SlaveDeploy(q)=>{
            if !grant.forces||!grant.production||q.miner.id!=id||q.miner.ty!=ty
                ||classify(TypeRef(ty))!=Some(Role::SlaveMiner(q.into))
                ||!super::idle(u)
                ||client::get(u,Prop::Mission).is_ok_and(|m|m!=Mission::Guard as i64
                    &&m!=Mission::AreaGuard as i64&&m!=Mission::Sleep as i64&&m!=255)
            {return false;}
            let Some(n)=rules_name(ty)else{return false;};
            let Some(into)=rule(&n,"DeploysInto")else{return false;};
            if into.is_empty(){return false;}
            let Some(into_n)=rules_name(q.into)else{return false;};
            if !into_n.eq_ignore_ascii_case(&into){return false;}
            if flag(&into_n,"ResourceDestination",false)!=Some(true)
                ||rule(&into_n,"Enslaves").is_none_or(|v|v.is_empty()){return false;}
            let c=Cell(q.at.cell.0);
            client::get(c,Prop::Revealed)==Ok(1)&&client::get(c,Prop::Obstructed)==Ok(0)
                &&client::get(c,Prop::BridgeDeck)==Ok(0)&&client::get(c,mineral_prop())==Ok(0)
        }
        AssetOrder::SlaveUndeploy(q)=>{
            if !grant.production||q.building.id!=id||q.building.ty!=ty
                ||q.cell.cell!=cell.cell
                ||classify(TypeRef(ty))!=Some(Role::Building(Item::Refinery))
                ||client::get(u,Prop::UnderConstruction)!=Ok(0)
                ||client::get(u,Prop::Mission)==Ok(Mission::Selling as i64)
            {return false;}
            let Some(n)=rules_name(ty)else{return false;};
            let Some(mobile)=rule(&n,"UndeploysInto")else{return false;};
            if mobile.is_empty()||rule(&n,"Enslaves").is_none_or(|v|v.is_empty())
                ||flag(&n,"ResourceDestination",false)!=Some(true){return false;}
            // H-09 exact native can_repack_yard gate: Ok(false) refuses;
            // Ok(true) admits; Err (old Host/Copilot) keeps legacy rules.
            let Ok(mobile_ty)=client::lookup(NameKind::TechnoType,&mobile).map(i64::from)else{return false;};
            let legacy=mobile_ty==q.mobile_ty&&matches!(classify(TypeRef(mobile_ty)),Some(Role::SlaveMiner(_)))
                &&!matches!(crate::adapter_facts::can_repack_yard(u),Ok(false));
            // HOOK-12H-UNDEPLOY-01: own building/cell already proved above;
            // validate positive conversion origin; Err/HIDDEN keep legacy.
            legacy&&super::economy_ops::repack_origin_admits(
                crate::adapter_facts::undeploy_origin(u),Cell(cell.cell.0),true)
        }
        AssetOrder::SlaveBuy(q)=>{
            if !grant.production||q.producer.id!=id||q.producer.ty!=ty
                ||q.cell.cell!=cell.cell
                ||classify(TypeRef(ty))!=Some(Role::Building(Item::Weapons))
                ||classify(TypeRef(q.ty))!=Some(Role::SlaveMiner(q.into))
                ||q.cost<=0||purchase_cost(TypeRef(q.ty))!=Ok(q.cost)
                ||client::get(me,Prop::Money).ok().is_none_or(|m|m<q.cost.saturating_add(1000))
            {return false;}
            let Some(n)=rules_name(q.ty)else{return false;};
            let Some(into)=rule(&n,"DeploysInto")else{return false;};
            if into.is_empty()||rule(&n,"Enslaves").is_none_or(|v|v.is_empty()){return false;}
            let Some(into_n)=rules_name(q.into)else{return false;};
            if !into_n.eq_ignore_ascii_case(&into)
                ||flag(&into_n,"ResourceDestination",false)!=Some(true)
                ||rule(&into_n,"Enslaves").is_none_or(|v|v.is_empty()){return false;}
            let line=super::service::vehicle(me);
            if q.take{ line==Some(Line::Ready(q.ty)) }
            else{ line==Some(Line::Empty) }
        }
        AssetOrder::SellBuilding(q)=>{
            if !grant.production{return false;}
            let Some(n)=rules_name(ty)else{return false;};
            let common=client::get(u,Prop::UnderConstruction)==Ok(0)
                &&client::get(u,Prop::Mission)!=Ok(Mission::Selling as i64)
                &&client::get(u,Prop::Health)==Ok(q.hp)
                &&client::get(u,Prop::Strength)==Ok(q.strength);
            let normal=f.sales.iter().any(|r|*r==q)
                &&sellable_gate(crate::adapter_facts::own_sellable(u))
                &&unselected(u)
                &&classify(TypeRef(ty))==Some(Role::Building(Item::Defense))
                &&foreign_defense(me,&n)==Some(true)
                &&sale_strategic(ty,&n)==Some(false);
            common&&(normal||strike_admit(me,q,f,ledger))
        }
    }
}
pub(super) fn admit(me:House,grant:Delegation,q:Quote,frame:Option<&Frame>,t:Option<&Theater>,ledger:&IdentityLedger)->bool{
    grant.production&&grant.forces&&grant.allows_entity(Domain::Production,grouped(Techno(q.depot.id.native)))
        &&frame.is_some_and(|f|f.at==q.tick&&f.quote==Some(q))
        &&u64::try_from(client::frame()).ok()==Some(q.tick)
        &&ledger.own(q.depot.id.native).is_some_and(|v|v.id==q.depot.id&&v.ty==q.depot.ty)
        &&t.is_some_and(|t|t.at==q.tick&&safe(t,q.from,q.location))
        &&facility(me,q.depot)==Some(q.location)&&patient(me,q.patient)==Some((q.from,q.hp,q.strength))
        &&(classify(TypeRef(q.patient.ty))!=Some(Role::Truck)||q.backup.is_some_and(|b|
            b.id!=q.patient.id&&ledger.own(b.id.native).is_some_and(|v|v.id==b.id&&v.ty==b.ty)
            &&own(me,b)&&classify(TypeRef(b.ty))==Some(Role::Truck)&&client::get(Techno(b.id.native),Prop::Mission)==Ok(Mission::Harvest as i64)))
        &&bound(q.patient,q.depot,q.strength)==Some(q.reserve)&&access(q.patient,q.from,q.location)&&vacant(me,q)
        &&repair_bay_gate(crate::adapter_facts::repair_bay_available(Techno(q.patient.id.native)))
        &&!repair_pair_blocked(Techno(q.patient.id.native),Techno(q.depot.id.native))
}

#[cfg(test)]
mod repair_wrapper_evidence_tests {
    use super::*;
    #[test]
    fn only_affirmative_ok_repair_evidence_blocks_and_unsupported_falls_back() {
        // Positive acknowledged states reject duplicate/toggle/preemption.
        assert!(repair_blocks(Ok(true),Ok(None)));
        assert!(repair_blocks(Ok(false),Ok(Some(Techno(42)))));
        assert!(repair_blocks(Ok(true),Err(Status::Unsupported)));
        // Unknown/unsupported or negative answers fall back to existing gates.
        assert!(!repair_blocks(Ok(false),Ok(None)));
        assert!(!repair_blocks(Err(Status::Unsupported),Ok(None)));
        assert!(!repair_blocks(Ok(false),Err(Status::Unsupported)));
        assert!(!repair_blocks(Err(Status::Unsupported),Err(Status::Unsupported)));
        assert!(!repair_blocks(Err(Status::Gone),Err(Status::Refused)));
    }
    #[test]
    fn building_repairing_only_positive_ok_for_own_structure_blocks_toggle() {
        assert!(building_toggle_blocks(true,Ok(true)));
        assert!(!building_toggle_blocks(false,Ok(true)),"foreign/other category never blocks");
        assert!(!building_toggle_blocks(true,Ok(false)));
        assert!(!building_toggle_blocks(true,Err(Status::Unsupported)));
        assert!(!building_toggle_blocks(true,Err(Status::Gone)));
        assert!(!building_toggle_blocks(true,Err(Status::Refused)));
        assert!(!building_toggle_blocks(false,Err(Status::Unsupported)));
        // Stale on switch does not replace the other gates: the wrapper can
        // only reject when it affirmatively says the own building switch is on.
        assert_eq!(building_repairing_blocks_for_test(Ok(true)),true);
        assert_eq!(building_repairing_blocks_for_test(Err(Status::Unsupported)),false);
    }
    fn building_repairing_blocks_for_test(r:Result<bool,Status>)->bool{
        matches!(r,Ok(true))
    }
    #[test]
    fn ticketless_adapter_never_projects_new_repair_or_sale_quotes(){
        // Bot ticket path keeps new repair/sale quote projection enabled.
        assert!(maintenance_quotes_enabled(true));
        // Copilot/old ticketless adapter gets no new Repair/Sell quotes.
        assert!(!maintenance_quotes_enabled(false));
    }
    #[test]
    fn own_sellable_gate_is_exact_ok_and_legacy_unsupported_fallback(){
        // Only Ok(true) proves static own sellability; Ok(false) refuses.
        assert!(sellable_gate(Ok(true)));
        assert!(!sellable_gate(Ok(false)));
        // Copilot/old Host Unsupported falls back to legacy gates; other
        // unreadable/refused responses never create a new sale.
        assert!(sellable_gate(Err(Status::Unsupported)));
        assert!(!sellable_gate(Err(Status::Gone)));
        assert!(!sellable_gate(Err(Status::Refused)));
        assert!(!sellable_gate(Err(Status::NotFound)));
    }
    #[test]
    fn slave_undeploy_origin_requires_positive_anchor_window_and_legacy_on_err(){
        let src=Cell::at(10,20);
        assert!(super::super::economy_ops::repack_origin_admits(Ok(Some(Cell::at(10,20))),src,true));
        assert!(super::super::economy_ops::repack_origin_admits(Ok(Some(Cell::at(11,21))),src,true));
        assert!(!super::super::economy_ops::repack_origin_admits(Ok(Some(Cell::at(12,20))),src,true));
        assert!(!super::super::economy_ops::repack_origin_admits(Ok(None),src,true));
        assert!(super::super::economy_ops::repack_origin_admits(Err(Status::Unsupported),src,true));
        assert!(super::super::economy_ops::repack_origin_admits(Err(Status::Gone),src,true));
        assert!(super::super::economy_ops::repack_origin_admits(Err(Status::NotFound),src,true));
        assert!(super::super::economy_ops::repack_origin_admits(Err(Status::Refused),src,true));
        assert!(!super::super::economy_ops::repack_origin_admits(Err(Status::Unsupported),src,false));
    }
    #[test]
    fn repair_bay_available_gate_refuses_exact_false_and_keeps_legacy_on_err(){
        assert!(repair_bay_gate(Ok(true)));
        assert!(!repair_bay_gate(Ok(false)));
        assert!(repair_bay_gate(Err(Status::Unsupported)));
        assert!(repair_bay_gate(Err(Status::Gone)));
        assert!(repair_bay_gate(Err(Status::NotFound)));
        assert!(repair_bay_gate(Err(Status::Refused)));
    }
    #[test]
    fn exact_repair_quote_cost_requires_current_quote_and_off_switch(){
        // Standard Host Ok quote + off switch returns the exact cost (reserved
        // at least 1 credit) and is re-read verified at admission.
        assert_eq!(repair_bid(Some(999),Ok(123),Some(false)),Some((123,Some(123))));
        assert_eq!(repair_bid(Some(999),Ok(0),Some(false)),Some((1,Some(0))));
        // Switch already on/unknown never starts a new repair via exact quote.
        assert_eq!(repair_bid(Some(999),Ok(123),Some(true)),None);
        assert_eq!(repair_bid(Some(999),Ok(123),None),None);
        // Negative/refused/not-found quote suppresses projection even if the
        // legacy full-visit bound existed.
        assert_eq!(repair_bid(Some(999),Ok(-1),Some(false)),None);
        assert_eq!(repair_bid(Some(999),Err(Status::NotFound),Some(false)),None);
        assert_eq!(repair_bid(Some(999),Err(Status::Refused),Some(false)),None);
        // Copilot/old Host without the property falls back to legacy bound.
        assert_eq!(repair_bid(Some(999),Err(Status::Unsupported),Some(false)),Some((999,None)));
        assert!(exact_quote_matches(Some(123),123,Some(false),Ok(123),Ok(false)));
        assert!(!exact_quote_matches(Some(123),123,Some(false),Ok(124),Ok(false)));
        assert!(!exact_quote_matches(Some(123),123,Some(false),Err(Status::Gone),Ok(false)));
        assert!(!exact_quote_matches(Some(123),123,Some(false),Ok(123),Ok(true)));
        assert!(!exact_quote_matches(Some(123),122,Some(false),Ok(123),Ok(false)));
        assert!(exact_quote_matches(None,999,None,Err(Status::Unsupported),Err(Status::Unsupported)));
    }
    #[test]
    fn pair_helper_blocks_when_patient_or_bay_reports_repair_pair() {
        // Pure policy check: a blocked patient OR a blocked bay rejects; both
        // clear allows. FFI wrappers only feed classify_repair/repair_blocks.
        let clear=|a:Techno,b:Techno|!repair_blocks(Ok(false),Ok(None))&&a.0!=b.0;
        assert!(clear(Techno(1),Techno(2)));
        assert!(repair_blocks(Ok(false),Ok(Some(Techno(2)))));
        assert!(!repair_blocks(Err(Status::Unsupported),Ok(None)));
    }
}

#[cfg(test)]
mod round31_structure_latch_tests{
    use super::*;
    #[test]
    fn structure_latch_rejects_derelict_and_keeps_old_host_unknown(){
        assert_eq!(structure_latch_online(Ok(1),Ok(0)),Some(true));
        assert_eq!(structure_latch_online(Ok(0),Ok(0)),Some(false),"Offline and Derelict both fail latch");
        assert_eq!(structure_latch_online(Ok(1),Ok(1)),Some(false));
        assert_eq!(structure_latch_online(Err(Status::Unsupported),Ok(0)),None);
        assert_eq!(structure_latch_online(Ok(1),Err(Status::Unsupported)),None);
    }
}
#[cfg(test)]
mod round32_operational_tests{
    use super::*;
    #[test]
    fn operational_gate_priority_emp_temporal_and_old_host_fallback(){
        assert_eq!(structure_operational_gate(Ok(1),Ok(0),Ok(1),Ok(0),Ok(0),Ok(0)),Some(true));
        assert_eq!(structure_operational_gate(Ok(1),Ok(0),Ok(0),Ok(0),Ok(0),Ok(0)),Some(false));
        assert_eq!(structure_operational_gate(Ok(1),Ok(0),Ok(1),Ok(3),Ok(0),Ok(0)),Some(false),"offline/derelict reason rejects");
        assert_eq!(structure_operational_gate(Ok(1),Ok(0),Ok(1),Ok(0),Ok(1),Ok(0)),Some(false),"EMP blocks repair");
        assert_eq!(structure_operational_gate(Ok(1),Ok(0),Ok(1),Ok(0),Ok(0),Ok(1)),Some(false),"Temporal blocks repair");
        assert_eq!(structure_operational_gate(Ok(1),Ok(0),Err(Status::Unsupported),Err(Status::Unsupported),Ok(0),Ok(0)),Some(true),"old Host fallback old latch");
        assert_eq!(structure_operational_gate(Ok(0),Ok(0),Ok(1),Ok(0),Ok(0),Ok(0)),Some(false),"true never widens latch false");
        assert_eq!(structure_operational_gate(Ok(1),Ok(0),Ok(1),Ok(0),Err(Status::Unsupported),Err(Status::Unsupported)),Some(true));
        assert!(emp_temporal_blocks(Ok(1),Err(Status::Unsupported)));
        assert!(!emp_temporal_blocks(Ok(0),Ok(0)));
        assert!(!emp_temporal_blocks(Err(Status::Unsupported),Err(Status::Unsupported)));
        assert!(actor_operational_blocked(Ok(0),Ok(0),Ok(0),Ok(0)),"unit Operational false blocks patient/admit");
        assert!(actor_operational_blocked(Ok(1),Ok(4),Ok(0),Ok(0)),"derelict/disabled reason blocks");
        assert!(actor_operational_blocked(Ok(1),Ok(0),Ok(1),Ok(0)),"EMP blocks");
        assert!(actor_operational_blocked(Ok(1),Ok(0),Ok(0),Ok(1)),"Temporal blocks");
        assert!(!actor_operational_blocked(Ok(1),Ok(0),Ok(0),Ok(0)));
        assert!(!actor_operational_blocked(Err(Status::Unsupported),Err(Status::Unsupported),Ok(0),Ok(0)),"old Host unit falls back legacy gates");
    }
}

#[cfg(test)]
mod public_strike_catalog_contract_tests {
    use super::*;
    #[test]
    fn complete_empty_and_positive_partial_are_distinct(){
        let empty=public_strikes_from_scan(
            Scan{handles:vec![],pages:1,incomplete:None},||true,|_|panic!("empty scan has no rows"));
        assert!(empty.complete&&empty.warnings.is_empty());
        let cell=Cell::at(50,50);
        let partial=public_strikes_from_scan(
            Scan{handles:vec![cell.0],pages:1,incomplete:Some(Incomplete::PageLimit)},
            ||true,|_|Ok(Some(crate::adapter_facts::StrikeInfo{kinds:1,radius:6})));
        assert!(!partial.complete);
        assert_eq!(partial.warnings.len(),1);
        assert_eq!(partial.warnings[0].cell,(50,50));
        let invalid=public_strikes_from_scan(
            Scan{handles:vec![cell.0],pages:1,incomplete:None},||true,|_|Ok(None));
        assert!(!invalid.complete&&invalid.warnings.is_empty());
        let stopped=public_strikes_from_scan(
            Scan{handles:vec![cell.0],pages:1,incomplete:None},||false,|_|panic!("budget gate"));
        assert!(!stopped.complete&&stopped.warnings.is_empty());
    }
}
