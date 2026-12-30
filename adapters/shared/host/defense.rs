//! Defense facts from the native SDK. Unknown rule/scan inputs are not
//! promoted to empty defenses. No strategy priority table in the adapter.
use super::*;
/// ABI facts consumed by raw Prop ids (Host-sdk 444/446/448/449). Raw ids keep
/// this shared host module compilable against the legacy Copilot SDK pin; an
/// old Host answers Err(Unsupported), which every gate treats as fallback.
const PROP_TEMPORAL_TARGETED: Prop = Prop(444);
const PROP_EMP_ACTIVE: Prop = Prop(446);
const PROP_OPERATIONAL: Prop = Prop(448);
const PROP_OPERATIONAL_REASON: Prop = Prop(449);
use std::collections::BTreeSet;
use skylyn::ra2::{
    l0::{defense as policy, plan_policy::BuildPlanItem as Item,
        fortification::{self,FortificationContext,FortificationSite,ThreatenedAsset}},
    runtime::defense::{CoreDefenseCandidate,CoreDefenseFrame,CoreIncomingShot,Counts,FortificationFrame,Frame,Grid,
        Quote,SiegeDefenseFrame,SiegeUnitFact},
};

thread_local! {
    static ARMED: std::cell::RefCell<BTreeMap<i64,policy::Armed>> = Default::default();
    /// F18: site chosen by the Host fortification construction projection,
    /// consumed by the later Ready PlaceDefense frame for that same product.
    static FORTIFICATION_SITE: std::cell::RefCell<BTreeMap<i64,(u64,CellKey)>> = Default::default();
}
pub(super) fn invalidate() {
    ARMED.with(|c| c.borrow_mut().clear());
    FORTIFICATION_SITE.with(|c| c.borrow_mut().clear());
}
fn flag(s: &str, default: bool) -> Option<bool> {
    match s.to_ascii_lowercase().as_str() {
        "" => Some(default),
        "yes" | "true" | "1" => Some(true),
        "no" | "false" | "0" => Some(false),
        _ => None,
    }
}
fn weapon(name: &str) -> Option<policy::WeaponProjection> {
    let id = client::lookup(NameKind::Weapon,name).ok()?;
    let range = i32::try_from(client::get(TypeRef::new(NameKind::Weapon,id),Prop::Range).ok()?).ok()?;
    let never_use = flag(&rule(name,"NeverUse")?,false)?;
    let projectile = rule(name,"Projectile")?;
    let (aa,ag) = if projectile.is_empty() || projectile.eq_ignore_ascii_case("none") {
        (None,None)
    } else {
        client::lookup(NameKind::Projectile,&projectile).ok()?;
        (Some(flag(&rule(&projectile,"AA")?,false)?),
         Some(flag(&rule(&projectile,"AG")?,true)?))
    };
    Some(policy::WeaponProjection {
        never_use,range_leptons:range,projectile_aa:aa,projectile_ag:ag
    })
}
fn compute_armed(ty:i64) -> Option<policy::Armed> {
    let mut buf=[0;128];
    let name=client::name_of(NameKind::TechnoType,TypeRef(ty).id(),&mut buf).ok()?;
    let turret=rule(name,"TurretCount")?;
    let count=if turret.is_empty() { 0 } else { turret.parse::<usize>().ok()? };
    let extended=rule(name,"WeaponCount")?;
    // Do not truncate an unknown modded weapon array and call it complete.
    if !extended.is_empty() && extended.parse::<usize>().ok()? > 2 || count>2 { return None; }
    let keys=if count>0 { ["Weapon1","Weapon2"] } else { ["Primary","Secondary"] };
    let mut weapons=Vec::new();
    for key in keys {
        let w=rule(name,key)?;
        if !w.is_empty() && !w.eq_ignore_ascii_case("none") {
            weapons.push(weapon(&w)?);
        }
    }
    Some(policy::armament(&weapons,256))
}
fn armed(ty:i64) -> Option<policy::Armed> {
    if let Some(a)=ARMED.with(|c|c.borrow().get(&ty).copied()) { return Some(a); }
    let a=compute_armed(ty)?;
    ARMED.with(|c| { let mut c=c.borrow_mut(); if c.len()<1024 { c.insert(ty,a); } });
    Some(a)
}
fn base_list(me:House) -> Option<(String,Vec<String>)> {
    let t=TypeRef(client::get(me,Prop::Country).ok()?);
    let mut buf=[0;128];
    let country=client::name_of(NameKind::Country,t.id(),&mut buf).ok()?;
    let side=rule(country,"Side")?;
    // Only the retail side aliases with an explicit mapping. Ares/custom
    // side overrides cannot be resolved through the pinned SDK projection.
    let key=match side.to_ascii_lowercase().as_str() {
        "gdi" | "allied" => "AlliedBaseDefenses",
        "nod" | "soviet" => "SovietBaseDefenses",
        "thirdside" | "yuri" => "ThirdBaseDefenses",
        _ => return None,
    };
    Some((country.to_owned(),tokens(&rule("AI",key)?)))
}
fn tokens(s:&str)->Vec<String> {
    s.split(',').map(str::trim).filter(|s|!s.is_empty()).map(str::to_owned).collect()
}
/// Pure F18 ABI-421 row witness: a single-cell positive `PlacementAdmits`
/// row confirms the candidate cell; empty/other rows are not a positive proof.
fn placement_admits_row(rows:&[i64],raw:i64)->bool{rows.iter().any(|&r|r==raw)}
/// F21 ABI-419 WallSiteAdmits exact positive row witness (wall/fortification
/// placement preview; empty/other/unknown rows never confirm).
fn wall_site_admits_row(rows:&[i64],raw:i64)->bool{rows.iter().any(|&r|r==raw)}
/// F18 conservative placement confirmation. None means ABI 421 unavailable or
/// the bounded read failed (caller keeps the legacy 416 KnownPlaceable path).
/// Some(true) is a positive 421 row; Some(false) means the new Host answered
/// without this cell (reject the candidate rather than widening placement).
fn fort_site_placement_confirmed(me:House,ty:i64,site:CellKey)->Option<bool>{
    if !crate::adapter_facts::placement_admits_available(){return None;}
    if client::budget_left()<MIN_BUDGET+25_000{return None;}
    let mut q=Find::cells().within(Cell(site.0),1,1).of_type(TypeRef(ty)).seen_by(me)
        .placement_admits();
    let mut page=[NO_HANDLE;4];
    let (n,_)=read_page(&mut q,&mut page,0).ok()?;
    Some(placement_admits_row(page.get(..n)?,site.0))
}
/// F21 conservative ABI-419 wall-site preview confirmation. None means
/// unavailable/read failure (caller keeps legacy 416/421 path); Some(true)
/// is an exact positive wall-site row; Some(false) rejects on a new Host.
fn fort_site_wall_confirmed(me:House,ty:i64,site:CellKey)->Option<bool>{
    if !crate::adapter_facts::wall_site_admits_available(){return None;}
    if client::budget_left()<MIN_BUDGET+25_000{return None;}
    let mut q=Find::cells().within(Cell(site.0),1,1).of_type(TypeRef(ty)).seen_by(me)
        .wall_site_admits();
    let mut page=[NO_HANDLE;4];
    let (n,_)=read_page(&mut q,&mut page,0).ok()?;
    Some(wall_site_admits_row(page.get(..n)?,site.0))
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum PreviewDecision{Legacy,Accept,Reject}
fn placement_preview_decision(p421:Option<bool>,p419:Option<bool>)->PreviewDecision{
    match(p421,p419){
        (Some(false),_)|(_,Some(false))=>PreviewDecision::Reject,
        (Some(true),_)|(_,Some(true))=>PreviewDecision::Accept,
        (None,None)=>PreviewDecision::Legacy,
    }
}
fn bounded_site(me:House,ty:i64,base:Cell)->Option<CellKey> {
    if !crate::adapter_facts::known_placeable_available(){return None;}
    let mut q=Find::cells().near(base,14*256).of_type(TypeRef(ty)).seen_by(me)
        .known_placeable();
    let mut page=[NO_HANDLE;32];
    let (n,_)=read_page(&mut q,&mut page,0).ok()?;
    let mut candidates:Vec<i64>=page.get(..n)?.iter().copied().filter(|&c|c!=NO_HANDLE).collect();
    candidates.sort_by_key(|&c| {let c=Cell(c);(c.x().abs_diff(base.x()).max(c.y().abs_diff(base.y())),c.0)});
    for raw in candidates{
        // ABI 421 (PlacementAdmits) is a safe visible-footprint preview with
        // own/visible allied build-area check; never a full admission. Keep the
        // legacy 416 path on old Hosts/Unavailable, but on a new Host require a
        // positive 421 row for the candidate chosen by 416.
        // On Hosts exposing both 421 PlacementAdmits and 419 WallSiteAdmits,
        // require both new previews (known negative in either rejects); when
        // only one is available require that one; old Host (both None) keeps
        // the legacy 416 path exactly.
        let decision=placement_preview_decision(fort_site_placement_confirmed(me,ty,CellKey(raw)),
            fort_site_wall_confirmed(me,ty,CellKey(raw)));
        match decision{
            PreviewDecision::Reject=>continue,
            PreviewDecision::Accept|PreviewDecision::Legacy=>return Some(CellKey(raw)),
        }
    }
    None
}
fn ready_yard<'a>(assets:&'a[Asset],auth:&Authority) -> Option<&'a Asset> {
    assets.iter().filter(|a|a.role==Role::Yard && a.ready
        && auth.permits(a.id,Domain::Production)).min_by_key(|a|a.id)
}
fn quote(me:House,ty:i64,base:Cell) -> Option<Quote> {
    if client::budget_left()<FIND_RESERVE.saturating_add(100_000) { return None; }
    let t=TypeRef(ty);
    let cost=purchase_cost(t).ok()?;
    let power=client::get(t,Prop::Power).ok()?;
    let plot=bounded_site(me,ty,base)?;
    Some(Quote{offer:Offer{item:Item::Defense,product:ty,cost,power},site:plot})
}
/// Include products already in either construction strip. Incomplete or
/// contested strips cannot prove a safe consumer purchase. `PowerOutput`/
/// `PowerDrain` are house-level aggregates used for construction budgeting;
/// they do not prove any individual building's OnlineLatch/Derelict or
/// Deactivation/PoweredBySource operability, and LowPower/PowerBlackout are
/// not substituted for an individual power gate (HOOK-12H-M02).
pub(super) fn grid(me:House,building:Line,defense:Line)->Option<Grid> {
    let mut output=i32::try_from(client::get(me,Prop::PowerOutput).ok()?).ok()?;
    let live_drain=i32::try_from(client::get(me,Prop::PowerDrain).ok()?).ok()?;
    let mut drain=live_drain;
    for line in [building,defense] {
        match line {
            Line::Busy(ty) | Line::Ready(ty) => {
                let power=i32::try_from(client::get(TypeRef(ty),Prop::Power).ok()?).ok()?;
                output=output.saturating_add(power.max(0));
                drain=drain.saturating_add(power.saturating_neg().max(0));
            }
            Line::Contested | Line::OpaqueDebt => return None,
            Line::Empty => {}
        }
    }
    Some(Grid{output,drain,live_drain})
}
fn fort_cheb(a:(u16,u16),b:(u16,u16))->i32{i32::from(a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)))}
fn weapon_range_cells(name:&str)->Option<i32>{
    let id=client::lookup(NameKind::Weapon,name).ok()?;
    let t=TypeRef::new(NameKind::Weapon,id);
    let range=client::get(t,Prop::Range).ok()?;
    let damage=client::get(t,Prop::Damage).ok()?;
    (range>0&&damage>0).then(||i32::try_from(((range+255)/256).max(1)).ok()).flatten()
}
#[derive(Clone,Copy,Debug)]
struct FortTypeFacts{building:bool,fort:bool,bunker:bool,occupiable:bool,protect:bool,role:Option<Role>,
    vehicle:bool,infantry:bool,bunker_unit:bool,occupier_unit:bool,reach:Option<i32>,combat:bool,
    siege_unit:bool}
fn fort_type_facts(ty:i64)->Option<FortTypeFacts>{
    let category=client::get(TypeRef(ty),Prop::Category).ok()?;
    let mut buf=[0u8;128];
    let name=client::name_of(NameKind::TechnoType,TypeRef(ty).id(),&mut buf).ok()?;
    let building=category==Category::Building as i64;
    let vehicle=category==Category::Vehicle as i64;
    let infantry=category==Category::Infantry as i64;
    let mut out=FortTypeFacts{building,fort:false,bunker:false,occupiable:false,protect:false,
        role:if building{classify(TypeRef(ty))}else{None},vehicle,infantry,
        bunker_unit:false,occupier_unit:false,reach:None,combat:false,siege_unit:false};
    if building{
        let bunker=flag(&rule(name,"Bunker").unwrap_or_default(),false)?;
        let occ=flag(&rule(name,"CanBeOccupied").unwrap_or_default(),false)?;
        let wall=flag(&rule(name,"Wall").unwrap_or_default(),false)?;
        out.bunker=bunker;out.occupiable=occ;out.fort=(bunker||occ)&&!wall;
        out.protect=bunker||occ||matches!(out.role,Some(Role::Yard|Role::Building(Item::Refinery)
            |Role::Building(Item::Tech)|Role::Other));
    }
    if vehicle{
        let bunkerable=flag(&rule(name,"Bunkerable").unwrap_or_default(),true)?;
        let harvester=flag(&rule(name,"Harvester").unwrap_or_default(),false)?;
        let gatherer=flag(&rule(name,"ResourceGatherer").unwrap_or_default(),false)?;
        let deployer=flag(&rule(name,"Deployer").unwrap_or_default(),false)?;
        let spawned=flag(&rule(name,"Spawned").unwrap_or_default(),false)?;
        let mut reach=None;
        for slot in ["Primary","Secondary"]{
            let w=rule(name,slot).unwrap_or_default();
            if w.is_empty()||w.eq_ignore_ascii_case("none"){continue;}
            if let Some(r)=weapon_range_cells(&w){reach=Some(reach.map_or(r,|b:i32|b.max(r)));}
        }
        let turret=rule(name,"TurretCount").and_then(|v|v.trim().parse::<i32>().ok()).unwrap_or(0);
        out.reach=reach;out.combat=reach.is_some();
        out.bunker_unit=bunkerable&&!harvester&&!gatherer&&!deployer&&!spawned
            &&reach.is_some()&&(turret>0||rule(name,"Primary").is_some_and(|w|!w.is_empty()));
        let simple=flag(&rule(name,"IsSimpleDeployer").unwrap_or_default(),false)?;
        let to_land=flag(&rule(name,"DeployToLand").unwrap_or_default(),false)?;
        out.siege_unit=simple&&to_land&&!deployer;
    }
    if infantry{
        let occ=flag(&rule(name,"Occupier").unwrap_or_default(),false)?;
        let w=rule(name,"OccupyWeapon").unwrap_or_default();
        let reach=if occ&&!w.is_empty()&&!w.eq_ignore_ascii_case("none"){weapon_range_cells(&w)}else{None};
        out.reach=reach;out.combat=reach.is_some();out.occupier_unit=occ&&reach.is_some();
    }
    Some(out)
}
#[derive(Clone,Copy,Debug)]
struct FortMobile{raw:i64,ty:i64,cell:(u16,u16),bunker:bool,occupier:bool,reach:Option<i32>,
    combat:bool,health_percent:u16,siege:bool,deployed:bool}
#[derive(Clone,Copy,Debug)]
struct FortBuilding{raw:i64,cell:(u16,u16),fort:bool,protect:bool,role:Option<Role>,
    health_percent:u16}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum FortInstalled{No,Yes,Unknown}
fn fort_installed_state(fact:Result<Option<Techno>,Status>)->FortInstalled{
    match fact{Ok(Some(_))=>FortInstalled::Yes,Ok(None)=>FortInstalled::No,Err(_)=>FortInstalled::Unknown}
}
/// Pure F10 incoming-shot projection: own live building checked by caller,
/// all required public wrappers available, legal primary ETA/damage/impact.
/// Count=0/Err is not evidence (never proof of safety); foreign/allied hidden
/// source is Host HIDDEN/Refused (`Err(Status::Refused)`) or `Ok(None)` and is
/// accepted as source-unknown without inventing an attacker identity; own
/// source `Ok(Some(_))` is excluded; other source Err is unknown and rejected.
/// F23b P1: Host hides foreign/allied source identities on own targets as
/// HIDDEN=(0, Status::Refused) (standard_reads.rs 1888-1896). Treat that exact
/// Refused as no source identity so ETA/damage/impact/homing remain usable;
/// any other Err stays unknown and is rejected by core_incoming_from_reads.
fn core_incoming_source(result:Result<Option<Techno>,Status>)->Result<Option<Techno>,Status>{
    match result{
        Err(Status::Refused)=>Ok(None),
        other=>other,
    }
}
#[allow(clippy::too_many_arguments)]
fn core_incoming_from_reads(available:bool,budget_ok:bool,live_own_building:bool,
    count:Result<i64,Status>,min_frames:Result<Option<i64>,Status>,
    damage:Result<Option<i64>,Status>,impact:Result<Option<Cell>,Status>,
    impact_playfield:Result<bool,Status>,source:Result<Option<Techno>,Status>,
    homing:Result<Option<bool>,Status>)->Option<CoreIncomingShot>{
    if !available||!budget_ok||!live_own_building{return None;}
    let count=match count{Ok(v) if v>0=>u32::try_from(v).ok()?,_=>return None};
    let min_frames=match min_frames{Ok(Some(v)) if v>=0=>u32::try_from(v).ok()?,_=>return None};
    let damage=match damage{Ok(Some(v)) if v>=0=>v,_=>return None};
    let cell=match impact{Ok(Some(c))=>c,_=>return None};
    if !matches!(impact_playfield,Ok(true)){return None;}
    match core_incoming_source(source){
        Ok(None)=>{/* foreign/allied source HIDDEN/Refused or gone: no attacker id */}
        Ok(Some(_))=>return None,
        Err(_)=>return None,
    }
    let homing=homing.ok().flatten();
    Some(CoreIncomingShot{count,min_frames,damage,impact_cell:(cell.x(),cell.y()),homing})
}
/// F10 Host projection of own core/yard public incoming shots using wrappers
/// 422..429. Own live building exact read first; old Host/Unavailable/budget/
/// read errors (except foreign/allied source HIDDEN/Refused mapped to None), zero,
/// own-source/illegal primary fields return None (fallback to the existing
/// visible-contact core source, never claiming safety).
fn project_core_incoming(me:House,raw:i64,core_cell:(u16,u16))->Option<CoreIncomingShot>{
    let available=crate::adapter_facts::incoming_shot_count_available()
        &&crate::adapter_facts::incoming_shot_min_frames_available()
        &&crate::adapter_facts::incoming_shot_damage_available()
        &&crate::adapter_facts::incoming_shot_impact_cell_available()
        &&crate::adapter_facts::incoming_shot_source_available();
    if !available{return None;}
    if client::budget_left()<MIN_BUDGET+70_000{return None;}
    let u=Techno(raw);
    let live=client::get(u,Prop::Owner)==Ok(me.0)
        &&client::get(u,Prop::Category)==Ok(Category::Building as i64)
        &&client::get(u,Prop::OnMap)==Ok(1)
        &&client::get(u,Prop::UnderConstruction)==Ok(0)
        &&client::get(u,Prop::Health).is_ok_and(|hp|hp>0)
        &&client::get(u,Prop::Cell).is_ok_and(|raw_cell|{
            if raw_cell==NO_HANDLE{return false;}
            let c=Cell(raw_cell);(c.x(),c.y())==core_cell
        });
    if !live{return None;}
    let count=crate::adapter_facts::incoming_shot_count(u);
    if !matches!(count,Ok(v) if v>0){return None;}
    if client::budget_left()<MIN_BUDGET+45_000{return None;}
    let min_frames=crate::adapter_facts::incoming_shot_min_frames(u);
    let damage=crate::adapter_facts::incoming_shot_damage(u);
    let impact=crate::adapter_facts::incoming_shot_impact_cell(u);
    let impact_playfield=match impact{Ok(Some(c))=>crate::adapter_facts::is_cell_in_playfield(c),
        _=>Err(Status::Unsupported)};
    let source=core_incoming_source(crate::adapter_facts::incoming_shot_source(u));
    let homing=if crate::adapter_facts::incoming_shot_homing_available(){
        crate::adapter_facts::incoming_shot_homing(u)
    }else{Ok(None)};
    core_incoming_from_reads(true,true,live,count,min_frames,damage,impact,impact_playfield,source,homing)
}
/// Own building operational priority for fortification projection: Operational
/// false or nonzero own-only OperationalReason rejects; EMP/Temporal active
/// blocks even when Operational true; true preserves the existing legacy base
/// (UnderConstruction) and never widens it; Err/old Host returns None so the
/// caller falls back to the legacy base.
fn defense_operational_on_base(base:bool,operational:Result<i64,Status>,
    reason:Result<i64,Status>,emp:Result<i64,Status>,temporal:Result<i64,Status>)->Option<bool>{
    if matches!(emp,Ok(v) if v!=0)||matches!(temporal,Ok(v) if v!=0){return Some(false);}
    match operational{
        Ok(0)=>Some(false),
        Ok(_)=>match reason{Ok(v) if v!=0=>Some(false),_=>Some(base)},
        Err(_)=>None
    }
}
/// F18 Host projection: own buildings/mobile units + current visible ground
/// contacts + offers/rules/Placeable cells only. Missing/truncated facts
/// return complete=false or None; no hidden units/terrain are read.
fn project_fortification(me:House,assets:&[Asset],auth:&Authority,rows:&[(i64,i64)],
    offers:&[Offer],grid:Grid,free:i64)->Option<(FortificationFrame,Option<Quote>,CoreDefenseFrame,SiegeDefenseFrame)>{
    if client::budget_left()<FIND_RESERVE.saturating_add(220_000){return None;}
    let at=u64::try_from(client::frame()).ok()?;
    if rows.len()>160{return None;}
    let mut cache:BTreeMap<i64,FortTypeFacts>=BTreeMap::new();
    let mut mobiles=Vec::new();let mut buildings=Vec::new();let mut installed=BTreeSet::new();
    let mut installed_known=true;
    for &(raw,ty) in rows{
        if client::budget_left()<MIN_BUDGET+45_000{return None;}
        let tf=match cache.get(&ty).copied(){Some(v)=>v,None=>{let v=fort_type_facts(ty)?;cache.insert(ty,v);v}};
        if tf.building{
            let u=Techno(raw);
            if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1)
                ||client::get(u,Prop::HealthPercent).is_ok_and(|h|h<=0){continue;}
            let Ok(raw_cell)=client::get(u,Prop::Cell)else{return None;};
            if raw_cell==NO_HANDLE{continue;}
            let c=Cell(raw_cell);
            let legacy_orderable=client::get(u,Prop::UnderConstruction)==Ok(0);
            let orderable=defense_operational_on_base(legacy_orderable,
                client::get(u,PROP_OPERATIONAL),client::get(u,PROP_OPERATIONAL_REASON),
                client::get(u,PROP_EMP_ACTIVE),client::get(u,PROP_TEMPORAL_TARGETED))
                .unwrap_or(legacy_orderable);
            let bh=u16::try_from(client::get(u,Prop::HealthPercent).ok()?.clamp(0,100)).unwrap_or(0);
            buildings.push(FortBuilding{raw,cell:(c.x(),c.y()),fort:tf.fort&&orderable,
                protect:tf.protect,role:tf.role,health_percent:bh});
        }else if tf.vehicle||tf.infantry{
            let u=Techno(raw);
            if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1){continue;}
            let Ok(hp)=client::get(u,Prop::HealthPercent)else{return None;};
            if hp<=0{continue;}
            let Ok(raw_cell)=client::get(u,Prop::Cell)else{return None;};
            if raw_cell==NO_HANDLE{continue;}
            let c=Cell(raw_cell);
            // F18: installed tank-bunker occupants are not available ground
            // fighters/personnel/siege units. Err/old Host is Unknown, never
            // treated as "empty installed set".
            let installed_fact=if tf.vehicle||tf.infantry{
                crate::adapter_facts::own_tank_bunker(u)
            }else{Ok(None)};
            match fort_installed_state(installed_fact){
                FortInstalled::Yes=>{let Ok(raw)=u64::try_from(raw)else{installed_known=false;continue;};
                    installed.insert(raw);continue;}
                FortInstalled::No=>{}
                FortInstalled::Unknown=>{installed_known=false;continue;}
            }
            let deployed=if tf.siege_unit{
                client::get(u,Prop::Deployed).map(|v|v!=0).unwrap_or(false)
            }else{false};
            let hp16=u16::try_from(hp.clamp(0,100)).unwrap_or(0);
            mobiles.push(FortMobile{raw,ty,cell:(c.x(),c.y()),bunker:tf.bunker_unit,
                occupier:tf.occupier_unit,reach:tf.reach,combat:tf.combat,health_percent:hp16,
                siege:tf.siege_unit,deployed});
        }
    }
    if !installed_known{
        return Some((FortificationFrame{at,complete:false,..Default::default()},None,
            CoreDefenseFrame{at,complete:false,..Default::default()},
            SiegeDefenseFrame{at,complete:false,..Default::default()}));
    }
    let Some((ground,complete,_,_))=super::front::contacts(me)else{return None;};
    if !complete{return Some((FortificationFrame{at,complete:false,..Default::default()},None,
        CoreDefenseFrame{at,complete:false,..Default::default()},
        SiegeDefenseFrame{at,complete:false,..Default::default()}));}
    let visible:Vec<(u16,u16)>=ground.iter().filter(|c|!c.building).map(|c|(c.xy.0,c.xy.1)).collect();
    let mut threatened=Vec::new();
    for b in &buildings{
        if !b.protect{continue;}
        if !visible.iter().any(|e|fort_cheb(b.cell,*e)<=18){continue;}
        let existing=buildings.iter().any(|f|f.fort&&f.raw!=b.raw
            &&fort_cheb(f.cell,b.cell)<=8&&visible.iter().any(|e|fort_cheb(f.cell,*e)<=8));
        let personnel=mobiles.iter().any(|u|fort_cheb(u.cell,b.cell)<=24&&(u.bunker||u.occupier));
        threatened.push(ThreatenedAsset{entity:u64::try_from(b.raw).unwrap_or(0),cell:b.cell,
            has_existing_useful_fortification:existing,has_reachable_personnel:personnel});
    }
    let mut sites=Vec::new();
    for offer in offers.iter().filter(|o|o.item==Item::Defense&&o.cost>0&&o.cost<=free
        &&!grid.breaks_reserve(o.power)){
        if client::budget_left()<MIN_BUDGET+50_000{return None;}
        let tf=match cache.get(&offer.product).copied(){Some(v)=>v,None=>{let v=fort_type_facts(offer.product)?;cache.insert(offer.product,v);v}};
        if !tf.building||!tf.fort{continue;}
        let bunker=tf.bunker;
        for asset in &threatened{
            if asset.has_existing_useful_fortification{continue;}
            let compatible:Vec<&FortMobile>=mobiles.iter().filter(|u|fort_cheb(u.cell,asset.cell)<=24
                &&if bunker{u.bunker}else{u.occupier}).collect();
            if compatible.is_empty(){continue;}
            let Some(sitekey)=bounded_site(me,offer.product,Cell::at(asset.cell.0,asset.cell.1))else{continue;};
            let sc=Cell(sitekey.0);let sxy=(sc.x(),sc.y());
            if fort_cheb(asset.cell,sxy)>8{continue;}
            if client::get(Cell(sitekey.0),Prop::Revealed)!=Ok(1){continue;}
            let nearest=compatible.iter().map(|u|fort_cheb(u.cell,sxy)).min().unwrap_or(i32::MAX);
            let reach=compatible.iter().filter_map(|u|u.reach).max().unwrap_or(0);
            let useful=visible.iter().filter(|e|fort_cheb(sxy,**e)<=reach).count();
            sites.push(FortificationSite{asset:asset.entity,type_id:offer.product,
                cost:offer.cost.clamp(0,i32::MAX as i64) as i32,eligible:useful>0,
                useful_contacts:useful,
                nearest_personnel_distance:u32::try_from(nearest).unwrap_or(u32::MAX),
                site:Some(sxy)});
        }
    }
    let forces_enabled=auth.allowed.iter().any(|(_,d)|*d==Domain::Forces);
    let yards=buildings.iter().filter(|b|matches!(b.role,Some(Role::Yard))).count();
    let available_ground_fighters=mobiles.iter().filter(|u|u.combat).count();
    let reserve=skylyn::ra2::l0::policy::orders_policy::defence_mobile_reserve(
        available_ground_fighters,visible.len(),0,false);
    let context=FortificationContext{forces_enabled,yards,mobilizing:false,
        recovering_income:false,recovering_under_fire:false,power_blackout:false,
        visible_enemies:ground.len(),available_ground_fighters,
        mobile_defense_reserve:reserve,free_budget:free.clamp(0,i32::MAX as i64) as i32};
    let choice=fortification::construction_choice(context,&threatened,&sites);
    let mut quote=None;
    if let Some(choice)=choice{
        if let Some(offer)=offers.iter().find(|o|o.item==Item::Defense&&o.product==choice.type_id
            &&o.cost>0&&o.cost<=free&&!grid.breaks_reserve(o.power)){
            let site=CellKey::at(choice.site.0,choice.site.1);
            FORTIFICATION_SITE.with(|c|{c.borrow_mut().insert(choice.type_id,(at,site));});
            quote=Some(Quote{offer:Offer{item:Item::Defense,product:choice.type_id,
                cost:offer.cost,power:offer.power},site});
        }
    }
    let frame=FortificationFrame{at,complete:true,context,assets:threatened,sites,
        installed,scheduled_release:BTreeSet::new(),quote};
    let core_building=buildings.iter().filter(|b|matches!(b.role,Some(Role::Yard)))
        .min_by_key(|b|b.raw).copied();
    let core_cell=core_building.map(|b|(b.cell,b.health_percent));
    let core_incoming=core_building.and_then(|b|project_core_incoming(me,b.raw,b.cell));
    let visible_core_alert=core_cell.is_some_and(|(cell,_)|visible.iter().any(|e|fort_cheb(cell,*e)<=17));
    let core_alert=visible_core_alert||core_incoming.is_some();
    let mut core_candidates:Vec<CoreDefenseCandidate>=Vec::new();
    if let Some((ccell,_))=core_cell{
        for u in mobiles.iter().filter(|u|u.combat&&fort_cheb(u.cell,ccell)<=18){
            core_candidates.push(CoreDefenseCandidate{actor:u.raw,ty:u.ty,cell:u.cell,
                distance:fort_cheb(u.cell,ccell),health_permille:u.health_percent.saturating_mul(10)});
        }
    }
    core_candidates.sort_by_key(|c|(c.distance,std::cmp::Reverse(c.health_permille),c.actor));
    core_candidates.truncate(12);
    let core_defense=CoreDefenseFrame{at,complete:true,core_alert,threats:visible.len(),
        core_cell:core_cell.map(|(c,_)|c),core_hp:core_cell.map(|(_,hp)|hp.saturating_mul(10)),
        incoming:core_incoming,candidates:core_candidates};
    let all_contacts:Vec<((u16,u16),bool)>=ground.iter().map(|c|((c.xy.0,c.xy.1),c.building)).collect();
    let sq=|a:(u16,u16),b:(u16,u16)|->i64{let dx=i64::from(a.0.abs_diff(b.0));
        let dy=i64::from(a.1.abs_diff(b.1));dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))};
    let mut siege_units=Vec::new();
    for u in mobiles.iter().filter(|u|u.siege){
        let danger=all_contacts.iter().any(|(c,_)|sq(u.cell,*c)<=4*4);
        let objective=all_contacts.iter().any(|(c,building)|*building&&sq(u.cell,*c)<=12*12);
        siege_units.push(SiegeUnitFact{actor:u.raw,ty:u.ty,cell:u.cell,deployed:u.deployed,
            danger,objective});
    }
    let siege=SiegeDefenseFrame{at,complete:true,units:siege_units};
    Some((frame,quote,core_defense,siege))
}
pub(super) fn project(me:House, assets:&[Asset], auth:&Authority, rows:&[(i64,i64)],
    line:Line, building:Line, cash:i64, build_frame:bool, offers:&[Offer], approaching_air:usize, free:i64) -> Frame {
    let mut f=Frame::default();
    f.grid=grid(me,building,line);
    let Some(yard)=ready_yard(assets,auth) else { return f; };
    if let Line::Ready(ty)=line {
        if defense_line_type(TypeRef(ty)) && client::budget_left()>=FIND_RESERVE {
            let now=u64::try_from(client::frame()).unwrap_or(0);
            let stored=FORTIFICATION_SITE.with(|c|c.borrow().get(&ty).copied());
            let valid=stored.filter(|(at,site)|now>=*at&&now.saturating_sub(*at)<=900
                &&super::placeable(me,ty,*site)).map(|(_,site)|site);
            if valid.is_some(){FORTIFICATION_SITE.with(|c|{c.borrow_mut().remove(&ty);});}
            f.ready_site=valid.or_else(||bounded_site(me,ty,Cell(yard.cell.0)));
        }
        return f;
    }
    // Avoid a second expensive type scan on every tactical callback. Candidate
    // quotes are shared with the complete native BuildingTypes survey.
    if !build_frame || line!=Line::Empty || (cash<2800 && approaching_air==0) || offers.is_empty()
        || client::budget_left()<FIND_RESERVE.saturating_add(100_000) { return f; }
    if f.grid.is_none() { return f; }
    if build_frame&&line==Line::Empty{
        if let Some((ff,quote,core,siege))=project_fortification(me,assets,auth,rows,offers,f.grid.unwrap(),free){
            f.fortification=Some(ff);
            f.core_defense=Some(core);
            f.siege=Some(siege);
            if let Some(q)=quote{f.ring=Some(q);return f;}
        }
    }
    let Some((country,list))=base_list(me) else { return f; };
    let named:Vec<i64>=list.iter().filter_map(|name|client::lookup(NameKind::TechnoType,name).ok())
        .map(|id|TypeRef::new(NameKind::TechnoType,id).0).collect();
    let types:std::collections::BTreeSet<_>=rows.iter().map(|(_,ty)|*ty).collect();
    let mut counts=Counts::default();
    for ty in types {
        if client::budget_left()<MIN_BUDGET { return Frame::default(); }
        let Ok(category)=client::get(TypeRef(ty),Prop::Category) else { return f; };
        if category!=Category::Building as i64 { continue; }
        let n=rows.iter().filter(|(_,t)|*t==ty).count();
        if named.contains(&ty) { counts.plan_count+=n; }
        if classify(TypeRef(ty))==Some(Role::Yard) { continue; }
        let Some(a)=armed(ty) else { return f; };
        if a.range_cells<=0 { continue; }
        if list.is_empty() { counts.plan_count+=n; }
        counts.ring+=n;
        if a.anti_air { counts.air+=n; }
        if a.anti_ground { counts.ground+=n; }
    }
    let mut class=Vec::new();
    for offer in offers.iter().filter(|o|o.item==Item::Defense) {
        if client::budget_left()<MIN_BUDGET { return f; }
        let ty=offer.product;
        let Some(a)=armed(ty) else { return f; };
        let Ok(cost)=i32::try_from(offer.cost) else { return f; };
        if cost<=0 { continue; }
        let mut buf=[0;128];
        let Ok(name)=client::name_of(NameKind::TechnoType,TypeRef(ty).id(),&mut buf) else {return f;};
        let (Some(owner),Some(required),Some(base))=(rule(name,"Owner"),rule(name,"RequiredHouses"),rule(name,"IsBaseDefense")) else {return f;};
        let is_country_special=flag(&base,false)==Some(true)
            && skylyn::ra2::l0::facility_policy::country_special_tokens(&tokens(&owner),&tokens(&required),&country);
        class.push(policy::DefensePolicyCandidate {type_id:ty,armed:a,cost,eligible:true,is_country_special,
            owned_count:rows.iter().filter(|(_,t)|*t==ty).count()});
    }
    // Explicit list order; only an empty native list opens the class fallback.
    let selected:Vec<_>=if list.is_empty() {class.clone()} else {
        named.iter().filter_map(|ty|class.iter().find(|c|c.type_id==*ty).copied()).collect()
    };
    f.counts=Some(counts);
    let refineries=assets.iter().filter(|a|a.ready && a.role==Role::Building(Item::Refinery)).count();
    let harvesters=assets.iter().filter(|a|a.role==Role::Truck).count();
    let civ=|v:i64|v.clamp(0,i32::MAX as i64) as i32;
    // Choose only which candidate deserves the bounded preflight. Runtime
    // repeats the budget/director gates using its current commitments.
    let plan=policy::parallel_defense_plan(policy::ParallelDefenseFacts{
        approaching_aircraft:approaching_air,anti_air_towers:counts.air,
        defensive_ring:counts.ring,anti_ground_towers:counts.ground,
        refineries,harvesters,free_credits:civ(free),credits:civ(cash),
        director_admits_defense:true,..Default::default()
    });
    let need=plan.and_then(|p|p.preferred_need);
    if let Some(need)=need {
        if let Some(ty)=policy::specialized_defense_choice(&selected,need==policy::DefenseNeed::AntiAir) {
            let q=quote(me,ty,Cell(yard.cell.0));
            match need {policy::DefenseNeed::AntiAir=>f.air=q,policy::DefenseNeed::AntiGround=>f.ground=q}
            // A selected specialist with no legal site must wait; do not
            // replace it with a different product just to fill the strip.
            return f;
        }
    }
    if let Some(ty)=policy::defense_building_choice(&selected,&class,policy::DefensePolicyContext{
        anti_air_towers:counts.air,ring:counts.ring,refineries,harvesters,
        enemy_air:approaching_air>0,country_available:true
    }) {
        f.ring=quote(me,ty,Cell(yard.cell.0));
    }
    f
}

#[cfg(test)]
mod f18_installed_state_tests{
    use super::*;
    #[test]
    fn installed_wrapper_ok_some_excludes_ok_none_includes_and_err_is_unknown(){
        assert_eq!(fort_installed_state(Ok(Some(Techno(42)))),FortInstalled::Yes);
        assert_eq!(fort_installed_state(Ok(None)),FortInstalled::No);
        for e in [Status::Unsupported,Status::Gone,Status::Refused,Status::NotFound]{
            assert_eq!(fort_installed_state(Err(e)),FortInstalled::Unknown);
        }
    }
    #[test]
    fn placement_admits_row_requires_exact_positive_cell(){
        assert!(placement_admits_row(&[77,88],88));
        assert!(!placement_admits_row(&[],88),"empty page is not a positive row");
        assert!(!placement_admits_row(&[77,NO_HANDLE],88),"other/empty rows never confirm");
    }
    #[test]
    fn wall_site_admits_row_requires_exact_positive_cell(){
        assert!(wall_site_admits_row(&[77,88],88));
        assert!(!wall_site_admits_row(&[],88),"empty page is not positive");
        assert!(!wall_site_admits_row(&[77,NO_HANDLE],88),"other/empty rows never confirm");
    }
    #[test]
    fn placement_preview_decision_old_host_positive_negative_and_unknown(){
        assert_eq!(placement_preview_decision(None,None),PreviewDecision::Legacy);
        assert_eq!(placement_preview_decision(Some(true),None),PreviewDecision::Accept);
        assert_eq!(placement_preview_decision(None,Some(true)),PreviewDecision::Accept);
        assert_eq!(placement_preview_decision(Some(true),Some(true)),PreviewDecision::Accept);
        assert_eq!(placement_preview_decision(Some(false),None),PreviewDecision::Reject);
        assert_eq!(placement_preview_decision(Some(true),Some(false)),PreviewDecision::Reject);
        assert_eq!(placement_preview_decision(None,Some(false)),PreviewDecision::Reject);
    }
    #[test]
    fn core_incoming_reads_require_legal_primary_and_hide_source_identity(){
        let c=Cell::at(10,10);
        let positive=||core_incoming_from_reads(true,true,true,Ok(3),Ok(Some(12)),
            Ok(Some(250)),Ok(Some(c)),Ok(true),Ok(None),Ok(Some(false)));
        let s=positive().expect("legal public incoming shot");
        assert_eq!((s.count,s.min_frames,s.damage,s.impact_cell,s.homing),
            (3,12,250,(10,10),Some(false)));
        // Foreign/allied HIDDEN source (Host Err(Refused)) is a public shot risk
        // with no attacker id and must still yield CoreIncomingShot; Ok(None) likewise.
        assert_eq!(core_incoming_source(Err(Status::Refused)),Ok(None));
        assert_eq!(core_incoming_source(Err(Status::Unsupported)),Err(Status::Unsupported));
        let foreign=core_incoming_from_reads(true,true,true,Ok(1),Ok(Some(5)),Ok(Some(10)),
            Ok(Some(c)),Ok(true),Err(Status::Refused),Ok(Some(false)))
            .expect("foreign source HIDDEN/Refused still yields core incoming shot");
        assert_eq!((foreign.count,foreign.min_frames,foreign.damage,foreign.impact_cell,foreign.homing),
            (1,5,10,(10,10),Some(false)));
        // Own source Ok(Some) is excluded; other source Err is unknown/rejected.
        assert!(core_incoming_from_reads(true,true,true,Ok(1),Ok(Some(5)),Ok(Some(10)),
            Ok(Some(c)),Ok(true),Ok(Some(Techno(77))),Ok(None)).is_none());
        assert!(core_incoming_from_reads(true,true,true,Ok(1),Ok(Some(5)),Ok(Some(10)),
            Ok(Some(c)),Ok(true),Ok(None),Err(Status::Unsupported)).is_some(),
            "homing optional unknown does not fabricate damage/attacker");
        let neg=vec![
            core_incoming_from_reads(false,true,true,Ok(1),Ok(Some(5)),Ok(Some(10)),Ok(Some(c)),Ok(true),Ok(None),Ok(None)),
            core_incoming_from_reads(true,false,true,Ok(1),Ok(Some(5)),Ok(Some(10)),Ok(Some(c)),Ok(true),Ok(None),Ok(None)),
            core_incoming_from_reads(true,true,false,Ok(1),Ok(Some(5)),Ok(Some(10)),Ok(Some(c)),Ok(true),Ok(None),Ok(None)),
            core_incoming_from_reads(true,true,true,Ok(0),Ok(Some(5)),Ok(Some(10)),Ok(Some(c)),Ok(true),Ok(None),Ok(None)),
            core_incoming_from_reads(true,true,true,Err(Status::Unsupported),Ok(Some(5)),Ok(Some(10)),Ok(Some(c)),Ok(true),Ok(None),Ok(None)),
            core_incoming_from_reads(true,true,true,Ok(1),Ok(None),Ok(Some(10)),Ok(Some(c)),Ok(true),Ok(None),Ok(None)),
            core_incoming_from_reads(true,true,true,Ok(1),Ok(Some(-1)),Ok(Some(10)),Ok(Some(c)),Ok(true),Ok(None),Ok(None)),
            core_incoming_from_reads(true,true,true,Ok(1),Ok(Some(5)),Ok(None),Ok(Some(c)),Ok(true),Ok(None),Ok(None)),
            core_incoming_from_reads(true,true,true,Ok(1),Ok(Some(5)),Ok(Some(-1)),Ok(Some(c)),Ok(true),Ok(None),Ok(None)),
            core_incoming_from_reads(true,true,true,Ok(1),Ok(Some(5)),Ok(Some(10)),Ok(None),Ok(true),Ok(None),Ok(None)),
            core_incoming_from_reads(true,true,true,Ok(1),Ok(Some(5)),Ok(Some(10)),Ok(Some(c)),Ok(false),Ok(None),Ok(None)),
            core_incoming_from_reads(true,true,true,Ok(1),Ok(Some(5)),Ok(Some(10)),Ok(Some(c)),Err(Status::Unsupported),Ok(None),Ok(None)),
            core_incoming_from_reads(true,true,true,Ok(1),Ok(Some(5)),Ok(Some(10)),Ok(Some(c)),Ok(true),Err(Status::Unsupported),Ok(None)),
            core_incoming_from_reads(true,true,true,Ok(1),Ok(Some(5)),Ok(Some(10)),Ok(Some(c)),Ok(true),Err(Status::Gone),Ok(None)),
        ];
        for (i,got) in neg.into_iter().enumerate(){assert!(got.is_none(),"negative case {i}");}
    }
    #[test]
    fn core_incoming_refused_source_is_hidden_foreign_and_other_err_stays_unknown(){
        // Same public-source normalization as Front ground_ops: only HIDDEN/Refused
        // maps to unknown source (Ok(None)); own source handle preserved; other Err
        // remains unknown/rejected.
        assert_eq!(core_incoming_source(Err(Status::Refused)),Ok(None));
        assert_eq!(core_incoming_source(Ok(None)),Ok(None));
        assert_eq!(core_incoming_source(Ok(Some(Techno(42)))),Ok(Some(Techno(42))));
        assert_eq!(core_incoming_source(Err(Status::Unsupported)),Err(Status::Unsupported));
        assert_eq!(core_incoming_source(Err(Status::Gone)),Err(Status::Gone));
        let c=Cell::at(10,10);
        let s=core_incoming_from_reads(true,true,true,Ok(1),Ok(Some(5)),Ok(Some(100)),
            Ok(Some(c)),Ok(true),Err(Status::Refused),Ok(None))
            .expect("enemy/public foreign HIDDEN(Refused) source must still produce CoreIncomingShot");
        assert_eq!((s.count,s.min_frames,s.damage,s.impact_cell,s.homing),
            (1,5,100,(10,10),None));
        // project_core_incoming calls this normalization before the pure projection:
        // once Refused is normalized to Ok(None), the public shot is consumed; other Err rejects.
        let normalized=core_incoming_source(Err(Status::Refused));
        assert!(core_incoming_from_reads(true,true,true,Ok(1),Ok(Some(5)),Ok(Some(100)),
            Ok(Some(c)),Ok(true),normalized,Ok(None)).is_some());
        assert!(core_incoming_from_reads(true,true,true,Ok(1),Ok(Some(5)),Ok(Some(100)),
            Ok(Some(c)),Ok(true),core_incoming_source(Err(Status::Unsupported)),Ok(None)).is_none());
        assert!(core_incoming_from_reads(true,true,true,Ok(1),Ok(Some(5)),Ok(Some(100)),
            Ok(Some(c)),Ok(true),core_incoming_source(Err(Status::Gone)),Ok(None)).is_none());
    }
}

#[cfg(test)]
mod round32_operational_tests{
    use super::*;
    #[test]
    fn fort_operational_priority_emp_temporal_and_old_host_fallback(){
        assert_eq!(defense_operational_on_base(true,Ok(1),Ok(0),Ok(0),Ok(0)),Some(true));
        assert_eq!(defense_operational_on_base(true,Ok(0),Ok(0),Ok(0),Ok(0)),Some(false),"Operational false rejects fort");
        assert_eq!(defense_operational_on_base(true,Ok(1),Ok(3),Ok(0),Ok(0)),Some(false),"offline reason rejects");
        assert_eq!(defense_operational_on_base(true,Ok(1),Ok(0),Ok(1),Ok(0)),Some(false),"EMP rejects fort");
        assert_eq!(defense_operational_on_base(true,Ok(1),Ok(0),Ok(0),Ok(1)),Some(false),"Temporal rejects fort");
        assert_eq!(defense_operational_on_base(false,Ok(1),Ok(0),Ok(0),Ok(0)),Some(false),"true never widens base false");
        assert_eq!(defense_operational_on_base(true,Err(Status::Unsupported),Err(Status::Unsupported),Ok(0),Ok(0)),None,"old Host falls back legacy base");
        assert_eq!(defense_operational_on_base(true,Ok(1),Ok(0),Err(Status::Unsupported),Err(Status::Unsupported)),Some(true),"old EMP/Temporal fallback");
    }
}
