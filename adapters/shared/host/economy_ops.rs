//! Native only: bounded positive economy facts, not synthetic receipts.
use super::*;
/// ABI facts consumed by raw Prop ids (Host-sdk 444/446/448/449). Raw ids keep
/// this shared host module compilable against the legacy Copilot SDK pin; an
/// old Host answers Err(Unsupported), which every gate treats as fallback.
const PROP_TEMPORAL_TARGETED: Prop = Prop(444);
const PROP_EMP_ACTIVE: Prop = Prop(446);
const PROP_OPERATIONAL: Prop = Prop(448);
const PROP_OPERATIONAL_REASON: Prop = Prop(449);
use std::collections::BTreeSet;
use vera20k_sdk::Relation;
use skylyn::core::CommandScope;
use skylyn::ra2::runtime::production::{RegionalCombatRoute,RegionalEngineerRoute,RegionalFrontTarget,RegionalProducerFact,RegionalProductionFrame,RegionalTypePolicy};
use skylyn::ra2::{l0::{mining,policy::recycle_policy::RecycleCategory,plan_policy::BuildPlanItem as Item},runtime::{
    economy_ops::{Frame,MinerSample,MinerThreat,StandbyPost,SlaveFrame,SlaveMobileFact,
        SlaveDeployedFact,SlavePatchFact,SlaveSiteFact,SlavePurchaseFact,
        GrinderFrame,GrinderQuoteFact,RaidReviewFrame,
    GrinderRecycleFrame,GrinderRecyclePairFact,GrinderRecycleSiteFact,GrinderRecycleUnitFact,
        NeutralControlFrame,NeutralControlPairFact},
    expansion::{YardPackFact,YardPackFrame},
    maintenance::MinerAvoid,specialist::Identity,front::rotation::Post}};
thread_local! {
    // Exact same-frame projected escape quotes for Port::submit admission.
    // Keyed by miner raw id; stale ticks never match.
    static AVOIDS:std::cell::RefCell<BTreeMap<i64,(u64,Vec<MinerAvoid>)>>=Default::default();
}
pub(super) fn avoid_projected(now:u64,miner:i64,q:MinerAvoid)->bool{
    AVOIDS.with(|c|c.borrow().get(&miner).is_some_and(|(at,v)|*at==now&&v.iter().any(|x|*x==q)))
}
fn yes(n:&str,k:&str)->bool{rule(n,k).is_some_and(|v|matches!(v.to_ascii_lowercase().as_str(),"yes"|"true"|"1"))}
fn name(ty:i64)->Option<String>{
    let mut b=[0;128];Some(client::name_of(NameKind::TechnoType,TypeRef(ty).id(),&mut b).ok()?.to_owned())
}
/// Own structure-latch helper: `Online` is the structure latch (Offline and
/// Derelict both read false), not an individual Deactivation/PoweredBy or
/// free-service fact. Some(true) only when both UnderConstruction==0 and
/// Online==1 are positively observed; Some(false) for a known not-online or
/// under-construction building; None for old Host/Unsupported/unknown.
fn own_structure_latch_online(online:Result<i64,Status>,
    under_construction:Result<i64,Status>)->Option<bool>{
    let online=match online{Ok(1)=>Some(true),Ok(_)=>Some(false),Err(_)=>None};
    let building=match under_construction{Ok(0)=>Some(false),Ok(_)=>Some(true),Err(_)=>None};
    match (online,building){
        (Some(true),Some(false))=>Some(true),
        (Some(false),_)=>Some(false),
        (_,Some(true))=>Some(false),
        _=>None,
    }
}
/// EMP/Temporal active on an own actor blocks economic/service actions
/// regardless of Operational (those transient states are not in Operational).
/// Old Host/Unsupported reads are false so the prior gates remain authoritative.
fn emp_temporal_blocks(emp:Result<i64,Status>,temporal:Result<i64,Status>)->bool{
    matches!(emp,Ok(v) if v!=0)||matches!(temporal,Ok(v) if v!=0)
}
/// Unit/miner/slave actor operational block from own/visible facts. Operational
/// false or nonzero own-only OperationalReason blocks; EMP/Temporal blocks even
/// when Operational true; Err/old Host falls back to legacy gates (not blocked).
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
/// Apply Operational/Reason/EMP/Temporal priority on top of an existing legacy
/// base (never widens it). Err/old Host returns None so caller uses legacy base.
fn operational_on_base(base:bool,operational:Result<i64,Status>,reason:Result<i64,Status>,
    emp:Result<i64,Status>,temporal:Result<i64,Status>)->Option<bool>{
    if emp_temporal_blocks(emp,temporal){return Some(false);}
    match operational{
        Ok(0)=>Some(false),
        Ok(_)=>match reason{Ok(v) if v!=0=>Some(false),_=>Some(base)},
        Err(_)=>None
    }
}
/// Own operational gate: Operational/OperationalReason own exact facts take
/// priority; Operational false is known unavailable; true still requires the
/// old structure latch/UnderConstruction combination (never widens it); old
/// Host/Unsupported Operational Err falls back to old latch. EMP/Temporal true
/// always blocks. Operational alone is not a complete effective capability.
fn own_operational_gate(online:Result<i64,Status>,uc:Result<i64,Status>,
    operational:Result<i64,Status>,reason:Result<i64,Status>,
    emp:Result<i64,Status>,temporal:Result<i64,Status>)->Option<bool>{
    if emp_temporal_blocks(emp,temporal){return Some(false);}
    let base=own_structure_latch_online(online,uc);
    match operational{
        Ok(0)=>Some(false),
        Ok(_)=>match reason{Ok(v) if v!=0=>Some(false),_=>base},
        Err(_)=>base, // old Host/Unsupported fallback
    }
}
pub(super) fn stalled(u:Techno,at:CellKey)->bool{
    if !native_mineral_view_available() { return false; }
    at.0!=NO_HANDLE&&client::get(u,Prop::Cell)==Ok(at.0)
        &&client::get(u,Prop::Mission)==Ok(Mission::Harvest as i64)
        &&client::get(u,Prop::Moving)==Ok(0)&&client::get(u,Prop::Destination)==Ok(NO_HANDLE)
        &&client::get(u,Prop::Storage)==Ok(0)&&client::get(u,Prop::Deployed)==Ok(0)
        &&client::get(Cell(at.0),mineral_prop())==Ok(0)
}
fn robot_target(me:House,ty:i64)->Option<i64>{
    let n=name(ty)?;
    let powered=rule(&n,"PowersUnit")?;
    if powered.is_empty()||!yes(&powered,"PoweredUnit"){return None;}
    let target=TypeRef::new(NameKind::TechnoType,client::lookup(NameKind::TechnoType,&powered).ok()?);
    if client::get(target,Prop::Category)!=Ok(Category::Vehicle as i64){return None;}
    let country=TypeRef(client::get(me,Prop::Country).ok()?);
    let mut b=[0;128];let country=client::name_of(NameKind::Country,country.id(),&mut b).ok()?;
    let includes=|k:&str|rule(&powered,k).map(|s|s.split(',').any(|v|v.trim().eq_ignore_ascii_case(country)));
    // An explicit exact Owner match is a conservative subset of native
    // ownability (DoubleOwned and side aliases still need a native reader).
    if includes("Owner")!=Some(true)||includes("ForbiddenHouses")!=Some(false){return None;}
    let required=rule(&powered,"RequiredHouses")?;
    if !required.is_empty()&&!required.split(',').any(|s|s.trim().eq_ignore_ascii_case(country)){return None;}
    Some(target.0)
}
pub(super) fn facility_admit(me:House,ty:i64,item:Item,_own:&[(ActorId,i64)])->bool{
    item!=Item::RobotControl||robot_target(me,ty).is_some()
}
pub(super) fn offer_admit(me:House,ty:i64)->bool{
    match classify(TypeRef(ty)){
        Some(Role::Building(Item::RobotControl))=>robot_target(me,ty).is_some(),
        Some(_)=>true,
        None=>false,
    }
}
fn rule_i32(sec:&str,key:&str)->Option<i32>{
    let raw=rule(sec,key)?;
    let raw=raw.trim();
    if let Some(hex)=raw.strip_prefix("0x").or_else(||raw.strip_prefix("0X")){
        i32::from_str_radix(hex,16).ok()
    }else{raw.parse::<i32>().ok()}
}
/// H-09 exact repack gate: Ok(v) authoritative; Err (old Host/Copilot)
/// falls back to the legacy rule-derived orderable flag.
/// Legal broad upper-bound firing reach (cells) for a currently visible
/// enemy from its rule weapon slots. ObservedWeaponRange(352/353) is own-only
/// (foreign HIDDEN), so raid review must not call it on enemies; static rule
/// slots (Primary/Secondary or Weapon1..N, skipping NeverUse) give a public
/// conservative envelope. Unknown rule/weapon reads return None and make the
/// caller keep complete=false.
fn visible_enemy_reach_cells(ty:i64)->Option<i32>{
    let n=name(ty)?;
    let turrets=super::aux_production::integer(&n,"TurretCount",0)?;
    let slots=if turrets>0{turrets.clamp(1,16)}else{2};
    let mut max_reach=0i32;
    for slot in 0..slots{
        let key=if turrets>0{format!("Weapon{}",slot+1)}
            else if slot==0{"Primary".to_owned()}else{"Secondary".to_owned()};
        let w=rule(&n,&key)?;
        if w.is_empty(){continue;}
        if super::aux_production::flag(&w,"NeverUse",false)?{continue;}
        let wt=super::aux_production::weapon(&w)?;
        let r=client::get(wt,Prop::Range).ok()?;
        if r>0{
            let cells=i32::try_from(r).unwrap_or(i32::MAX).saturating_add(255)/256;
            max_reach=max_reach.max(cells);
        }
    }
    Some(max_reach.max(8))
}
/// F6: ticketless adapters (old Copilot) lack authenticated Birth/dispatch
/// witnesses required to settle a new SlaveBuy; do not project purchase quotes
/// there. Bot ADAPTER_TICKETED=true keeps the existing quote path unchanged.
fn slave_purchase_quotes_enabled(ticketed:bool)->bool{ticketed}
fn repack_allowed_from(r:Result<bool,Status>,legacy:bool)->bool{
    match r{Ok(v)=>v,Err(_)=>legacy}
}
/// Native UndeployOrigin(361): own `UndeploysInto=` foundation conversion
/// origin only proves the prospective mobile origin cell. For a known
/// undeployable own building it must be a real positive cell at the source
/// footprint origin or the native (+1,+1) large-foundation origin. Ok(None)
/// contradicts the rules-declared conversion; Err/HIDDEN/old Host keep the
/// legacy gate. This never replaces placement/footprint/CanLoad admission.
pub(super) fn repack_origin_admits(origin:Result<Option<Cell>,Status>,source:Cell,legacy:bool)->bool{
    match origin{
        Ok(Some(cell))=>cell.0!=0
            &&cell.x()>=source.x()&&cell.x()<=source.x().saturating_add(1)
            &&cell.y()>=source.y()&&cell.y()<=source.y().saturating_add(1),
        Ok(None)=>false,
        Err(_)=>legacy,
    }
}
/// Yard foundation measurement witness: when Host reports a conversion
/// origin it must match the native (w>2||h>2 -> +1,+1 else +0,+0) anchor.
/// None/Err/old Host preserve the legacy foundation scan.
pub(super) fn foundation_origin_matches(origin:Result<Option<Cell>,Status>,expected:(u16,u16))->bool{
    match origin{
        Ok(Some(cell))=>cell.0!=0&&(cell.x(),cell.y())==expected,
        Ok(None)|Err(_)=>true,
    }
}
/// H-09 playfield boundary fact only (not path reachability): exact Ok(false)
/// rejects; Err keeps the legacy revealed/clear cell checks.
fn playfield_allows(r:Result<bool,Status>)->bool{
    match r{Ok(v)=>v,Err(_)=>true}
}
/// E-01 SlaveMiner projection: rule-derived capabilities only (Enslaves= /
/// ResourceDestination= / DeploysInto= / UndeploysInto=, never type names).
/// Emits legal current facts for owned mobile mines, deployed Enslaves=
/// refineries, visible ore patches/sites, and a rule-gated purchase quote.
fn project_slave(me:House,assets:&[Asset],own:&[(ActorId,i64)],now:u64,
    contacts:&[skylyn::ra2::runtime::front::Contact],complete:bool,
    threats:&[MinerThreat])->Option<SlaveFrame>
{
    if !complete { return None; }
    let scan=mining::slave_scan_cells(rule_i32("General","SlaveMinerSlaveScan"));
    let mut f=SlaveFrame{at:now,scan,..Default::default()};
    let mut mobile_types:Vec<(i64,i64)>=Vec::new();
    // Deployed Enslaves= refineries: ResourceDestination + Enslaves + UndeploysInto
    // resolving to a classified mobile slave refinery vehicle.
    for &(id,ty) in own.iter().take(96){
        if client::budget_left()<MIN_BUDGET+45_000{break;}
        let Some(n)=name(ty)else{continue;};
        let Some(cat)=client::get(TypeRef(ty),Prop::Category).ok()else{continue;};
        if cat!=Category::Vehicle as i64{continue;}
        let Some(into)=classify(TypeRef(ty))else{continue;};
        let Role::SlaveMiner(into_ty)=into else{continue;};
        let u=Techno(id.native);
        let (Ok(raw),Ok(mission))=(client::get(u,Prop::Cell),client::get(u,Prop::Mission))else{continue;};
        if raw==NO_HANDLE{continue;}
        let c=Cell(raw);
        let ok_owner=client::get(u,Prop::Owner)==Ok(me.0);
        let OnMap=client::get(u,Prop::OnMap)==Ok(1);
        if !ok_owner||!OnMap||client::get(u,Prop::HealthPercent).is_ok_and(|h|h<=0){continue;}
        if own_actor_operational_blocked(u){continue;}
        let dest=client::get(u,Prop::Destination).ok().filter(|d|*d!=NO_HANDLE);
        let dest_xy=dest.and_then(|d|{let dc=Cell(d);
            (Cell::at(dc.x(),dc.y()).0==d).then_some((dc.x(),dc.y()))});
        let avoid=threats.iter().any(|t|mining::miner_in_danger(
            mining::MinerThreat{id:t.id,xy:t.xy,harms:true},(c.x(),c.y())));
        let _=mission;
        f.mobiles.push(SlaveMobileFact{id,ty,into:into_ty,at:CellKey(raw),
            xy:(c.x(),c.y()),destination:dest.map(CellKey),destination_xy:dest_xy,
            avoid,ordered:false});
        if !mobile_types.iter().any(|(t,_)|*t==ty){mobile_types.push((ty,into_ty));}
    }
    for &(id,ty) in own.iter().take(96){
        if client::budget_left()<MIN_BUDGET+45_000{break;}
        let Some(n)=name(ty)else{continue;};
        let (Some(ens),Some(res),Some(und))=(rule(&n,"Enslaves"),rule(&n,"ResourceDestination"),
            rule(&n,"UndeploysInto"))else{continue;};
        if ens.is_empty()||res.is_empty()||und.is_empty(){continue;}
        if client::get(TypeRef(ty),Prop::Category)!=Ok(Category::Building as i64){continue;}
        let Some(mobile_ty)=client::lookup(NameKind::TechnoType,&und).ok().map(i64::from)else{continue;};
        if!matches!(classify(TypeRef(mobile_ty)),Some(Role::SlaveMiner(_))){continue;}
        let u=Techno(id.native);
        if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1){continue;}
        if own_actor_operational_blocked(u){continue;}
        let (Ok(raw),Ok(uc),Ok(online),Ok(mission))=(client::get(u,Prop::Cell),
            client::get(u,Prop::UnderConstruction),client::get(u,Prop::Online),
            client::get(u,Prop::Mission))else{continue;};
        if raw==NO_HANDLE{continue;}
        let c=Cell(raw);
        let orderable=own_operational_gate(Ok(online),Ok(uc),
            client::get(u,PROP_OPERATIONAL),client::get(u,PROP_OPERATIONAL_REASON),
            client::get(u,PROP_EMP_ACTIVE),client::get(u,PROP_TEMPORAL_TARGETED))==Some(true)
            &&mission!=Mission::Selling as i64;
        // H-09 can_repack_yard: Ok(false) is an exact refusal; Ok(true) admits;
        // Err (old Host/Copilot) falls back to the legacy orderable rule.
        let legacy=repack_allowed_from(crate::adapter_facts::can_repack_yard(u),orderable);
        // HOOK-12H-UNDEPLOY-01: consume own UndeployOrigin(361) only after
        // own/OnMap/type rules proved; unknown/Err/HIDDEN keep legacy gate.
        let can_repack=legacy&&repack_origin_admits(crate::adapter_facts::undeploy_origin(u),c,legacy);
        f.deployed.push(SlaveDeployedFact{id,ty,at:CellKey(raw),xy:(c.x(),c.y()),
            mobile_ty,orderable,can_repack});
        f.serviced.push((c.x(),c.y()));
    }
    // Patches around owned refinery/yard anchors (visible current ore only).
    let anchors:Vec<Cell>=assets.iter().filter(|a|a.ready
        &&matches!(a.role,Role::Building(Item::Refinery)|Role::Yard))
        .map(|a|Cell(a.cell.0)).take(3).collect();
    if !anchors.is_empty()&&client::budget_left()>=FIND_RESERVE.saturating_add(120_000){
        let base=anchors[0];
        let rows=pages::<64>(Find::cells().near(base,20*256).seen_by(me)
            .where_prop(mineral_prop(),Op::Gt,0),2);
        let mut buckets:BTreeMap<(u16,u16),(u16,u16,u32)>=BTreeMap::new();
        for raw in rows.handles{
            if client::budget_left()<MIN_BUDGET+45_000{break;}
            let c=Cell(raw);
            let Ok(units)=client::get(c,mineral_prop())else{continue;};
            if units<=0{continue;}
            let b=(c.x()/8*8+4,c.y()/8*8+4);
            let e=buckets.entry(b).or_insert((c.x(),c.y(),0));
            e.2=e.2.saturating_add(units as u32);
        }
        let mut buckets:Vec<_>=buckets.into_iter().collect();
        buckets.sort_by_key(|(_,(x,y,stock))|            (base.x().abs_diff(*x).max(base.y().abs_diff(*y)),std::cmp::Reverse(*stock)));
        let total_buckets=buckets.len();
        f.sites_complete=true;
        if total_buckets>12 { f.sites_complete=false; }
        // Real movement-zone props for the currently owned mobile slave types,
        // keyed by the value observed on each mobile's own cell. Unknown zone
        // reads never authorize a candidate.
        let mut zones:Vec<(Prop,i64)>=Vec::new();
        for m in f.mobiles.iter().take(3){
            let Some(z)=super::service::zone(TypeRef(m.ty)) else {continue;};
            let mc=Cell(m.at.0);
            let Ok(v)=client::get(mc,z) else {continue;};
            if v<=0 {continue;}
            if !zones.iter().any(|(p,vv)|*p==z&&*vv==v){zones.push((z,v));}
        }
        let enemy_xy:Vec<(u16,u16)>=contacts.iter().map(|c|c.xy).take(24).collect();
        'patches: for (_,(px,py,stock)) in buckets.into_iter().take(12){
            let patch_cell=Cell::at(px,py);
            if !playfield_allows(crate::adapter_facts::is_cell_in_playfield(patch_cell)){continue;}
            let revealed=client::get(patch_cell,Prop::Revealed)==Ok(1);
            let clear=client::get(patch_cell,Prop::Obstructed)==Ok(0)
                &&client::get(patch_cell,Prop::BridgeDeck)==Ok(0);
            let enemy=contacts.iter().any(|c|
                c.xy.0.abs_diff(px).max(c.xy.1.abs_diff(py))<=mining::SLAVE_ENEMY_CLEAR_CELLS as u16);
            f.patches.push(SlavePatchFact{cell:(px,py),stock,
                buildable:revealed&&clear,hostile:enemy,enemy_clear:!enemy});
            if !revealed||!clear {continue;}
            // Full Chebyshev ring 0..=scan around this patch, with every emitted
            // cell carrying real current preflight facts (no sampling cap of 8,
            // no unconditional walkable/deploy_admits/route_safe flags). The
            // native CanDeploy admission remains the final authority.
            for (x,y) in mining::slave_ring_cells((px,py),scan){
                if f.sites.len()>=256||client::budget_left()<MIN_BUDGET+45_000{
                    f.sites_complete=false;
                    break 'patches;
                }
                let c=Cell::at(x,y);
                if !playfield_allows(crate::adapter_facts::is_cell_in_playfield(c)){continue;}
                if client::get(c,Prop::Revealed)!=Ok(1)||client::get(c,Prop::Obstructed)!=Ok(0)
                    ||client::get(c,Prop::BridgeDeck)!=Ok(0)||client::get(c,mineral_prop())!=Ok(0)
                {continue;}
                // Another owned structure/unit occupying this footprint blocks.
                // An owned mobile slave at the candidate itself is the unit that
                // would deploy here and is not treated as an obstacle.
                if assets.iter().any(|a|{let ac=Cell(a.cell.0);
                    ac.x().abs_diff(x)<=2&&ac.y().abs_diff(y)<=2
                        &&!matches!(a.role,Role::SlaveMiner(_))}){continue;}
                let threat_near=threats.iter().any(|t|mining::miner_in_danger(
                    mining::MinerThreat{id:t.id,xy:t.xy,harms:true},(x,y)));
                if threat_near{continue;}
                let enemy_near=contacts.iter().any(|ct|
                    ct.xy.0.abs_diff(x).max(ct.xy.1.abs_diff(y))<=mining::SLAVE_ENEMY_CLEAR_CELLS as u16);
                if enemy_near {continue;}
                let walkable=!zones.is_empty()
                    &&zones.iter().all(|&(p,v)|client::get(c,p)==Ok(v));
                if !walkable {continue;}
                let route_safe=!f.mobiles.is_empty()&&f.mobiles.iter().all(|m|
                    mining::slave_route_clear(m.xy,(x,y),&enemy_xy,
                        mining::SLAVE_ENEMY_CLEAR_CELLS));
                if !route_safe {continue;}
                f.sites.push(SlaveSiteFact{cell:(x,y),buildable:true,walkable:true,
                    deploy_admits:true,route_safe:true,enemy_clear:true});
            }
        }
    }
    // Rule/ore/refinery-derived total slave-miner target. Deployed Enslaves=
    // buildings are included in owned refinery-role assets, so subtract the
    // serviced/deployed cells to avoid counting them twice as ordinary bays.
    let ordinary_refineries=assets.iter().filter(|a|a.role==Role::Building(Item::Refinery)
        &&!f.serviced.iter().any(|&(x,y)|a.cell.0==Cell::at(x,y).0)).count();
    let patches:Vec<mining::SlavePatch>=f.patches.iter().map(|p|mining::SlavePatch{
        cell:p.cell,stock:p.stock,buildable:p.buildable,hostile:p.hostile,enemy_clear:p.enemy_clear,
    }).collect();
    f.target=mining::slave_miner_target(scan,&patches,&f.serviced,
        ordinary_refineries,f.deployed.len(),f.mobiles.len());
    // Rule-gated purchase quote: buildable Vehicle type classified as an
    // Enslaves= mobile refinery, ready own Weapons factory, ore seam exists.
    let line=super::service::vehicle(me);
    f.vehicle_empty=matches!(line,Some(Line::Empty));
    f.vehicle_ready=match line{Some(Line::Ready(ty))=>Some(ty),_=>None};
    let slave_active=f.mobiles.len().saturating_add(f.deployed.len());
    if slave_purchase_quotes_enabled(crate::ADAPTER_TICKETED)
        &&slave_active<f.target&&f.vehicle_ready.is_none()&&f.vehicle_empty
        &&client::get(me,Prop::Money).is_ok()
        &&client::budget_left()>=FIND_RESERVE.saturating_add(120_000)
        &&f.patches.iter().any(|p|p.stock>=6)
    {
        let source=assets.iter().find(|a|a.ready&&a.role==Role::Building(Item::Weapons));
        if let Some(source)=source{
            let types=pages::<32>(Find::types(TypeRef::any(NameKind::TechnoType))
                .seen_by(me).where_prop(Prop::Buildable,Op::Eq,1)
                .where_prop(Prop::Category,Op::Eq,Category::Vehicle as i64),2);
            for ty in types.handles.into_iter().take(24){
                if client::budget_left()<MIN_BUDGET+45_000{break;}
                let Some(Role::SlaveMiner(into))=classify(TypeRef(ty))else{continue;};
                let Ok(cost)=purchase_cost(TypeRef(ty))else{continue;};
                let cash=client::get(me,Prop::Money).unwrap_or(0);
                let facts=mining::SlavePurchaseFacts{mobile_slave_refinery:true,
                    native_can_build:true,producer_available:true,cost,
                    ore_patch_stock_at_least_6:true,has_vehicle_factory:true,
                    free_credits_after_commitments:cash,reserve_required:2000};
                if mining::slave_miner_purchase_admitted(facts){
                    let sc=Cell(source.cell.0);
                    f.purchase=Some(SlavePurchaseFact{producer:source.id,
                        producer_ty:source.ty,cell:source.cell,xy:(sc.x(),sc.y()),
                        ty,into,cost});
                    break;
                }
            }
        }
    }
    Some(f)
}
/// Rule-derived combat flag: any Primary/Secondary weapon with Damage>0.
/// None means a rule read failed (caller treats as fighter conservatively).
fn arm_positive(n:&str)->Option<bool>{
    let mut any=false;
    for slot in ["Primary","Secondary"]{
        let w=rule(n,slot)?;
        if w.is_empty(){continue;}
        let wid=client::lookup(NameKind::Weapon,&w).ok()?;
        if client::get(TypeRef::new(NameKind::Weapon,wid),Prop::Damage).ok()? > 0 {any=true;}
    }
    Some(any)
}
/// True when a Primary/Secondary weapon warhead has MindControl=yes.
/// None means an unknown read (caller keeps valuable_role conservatively).
fn mind_control_armed(n:&str)->Option<bool>{
    for slot in ["Primary","Secondary"]{
        let w=rule(n,slot)?;
        if w.is_empty(){continue;}
        let wh=rule(&w,"Warhead")?;
        if !wh.is_empty()&&super::aux_production::flag(&wh,"MindControl",false)?{
            return Some(true);
        }
    }
    Some(false)
}
/// Conservative rule-derived static recycle traits:
/// (not statically excluded, fighter, valuable_role). Unknown trait reads
/// exclude/keep (never authorize recycling on unknown rules).
fn grinder_static_traits(n:&str)->(bool,bool,bool){
    let flag=|k:&str|super::aux_production::flag(n,k,false).unwrap_or(true);
    let excluded=flag("Harvester")||flag("ResourceGatherer")||flag("Engineer")
        ||flag("Agent")||flag("Spawned")
        ||rule(n,"DeploysInto").is_none_or(|v|!v.is_empty());
    let fighter=arm_positive(n).unwrap_or(true);
    let passengers=rule(n,"Passengers").and_then(|v|v.trim().parse::<i32>().ok())
        .is_some_and(|v|v>0);
    let valuable=passengers||mind_control_armed(n).unwrap_or(true);
    (!excluded,fighter,valuable)
}
/// Exact own GrinderRefund(331) quote projection for current own units plus
/// rule-derived static recycle traits. Quote only: no grinder admission or
/// command is inferred; missing/error quotes stay absent (unknown).
fn project_grinder(own:&[(ActorId,i64)],now:u64)->Option<GrinderFrame>{
    if client::budget_left()<MIN_BUDGET+40_000{return None;}
    let mut g=GrinderFrame{at:now,..Default::default()};
    for &(id,ty) in own.iter().take(64){
        if g.quotes.len()>=24||client::budget_left()<MIN_BUDGET+25_000{break;}
        let u=Techno(id.native);
        let Ok(cat)=client::get(u,Prop::Category) else{continue;};
        let category=if cat==Category::Infantry as i64{RecycleCategory::Infantry}
            else if cat==Category::Vehicle as i64{RecycleCategory::Vehicle}
            else{continue;};
        let Some(n)=name(ty)else{continue;};
        let controlled_by_own=crate::adapter_facts::controlled_by_own(u).unwrap_or(false);
        let (Ok(hp),Ok(strength))=(client::get(u,Prop::Health),client::get(u,Prop::Strength)) else{continue;};
        if hp<=0||strength<=0||hp>strength{continue;}
        let health_permille=u16::try_from((hp.saturating_mul(1000)/strength).clamp(0,1000)).unwrap_or(1000);
        let Ok(refund)=crate::adapter_facts::grinder_refund(u)else{continue;};
        if refund<0{continue;}
        let (static_eligible,fighter,valuable_role)=grinder_static_traits(&n);
        g.quotes.push(GrinderQuoteFact{id,ty,refund,controlled_by_own,category,fighter,
            health_permille,valuable_role,static_eligible});
    }
    Some(g)
}
fn grinder_xy_dist_sq(a:(u16,u16),b:(u16,u16))->u64{
    let dx=u64::from(a.0.abs_diff(b.0));
    let dy=u64::from(a.1.abs_diff(b.1));
    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
}
/// Conservative visible-post safety for the native unsafe_post gate: reject
/// any visible enemy within 9 cells and any visible enemy building whose
/// rule-derived static weapon envelope [+1] reaches the site. Controller
/// covering / psychic-immune / exact actor-category reach remain a precise
/// HOOK; no hidden object or unprojected weapon fact is read.
fn grinder_post_safe(enemies:&[((u16,u16),bool,Option<i32>)],post:(u16,u16))->bool{
    for &(xy,building,reach) in enemies{
        let d=grinder_xy_dist_sq(xy,post);
        if d<=81{return false;}
        if building{
            let Some(r)=reach else{return false;};
            let lim=u64::try_from(r.max(0).saturating_add(1)).unwrap_or(u64::MAX);
            if d<=lim.saturating_mul(lim){return false;}
        }
    }
    true
}
/// DR-12H-01 controlled-prize recycle projection (native recycle.rs). Host
/// only projects legal own-object/rule facts and exact GrinderAcceptBy(382)
/// pair answers; GrinderEnterAvailable(377) is never used as a specific
/// admission. Old Host/Copilot Unsupported => native_accept_by None.
fn project_grinder_recycle(me:House,own:&[(ActorId,i64)],now:u64)->Option<GrinderRecycleFrame>{
    if client::budget_left()<MIN_BUDGET+120_000{return None;}
    let mut f=GrinderRecycleFrame{at:now,complete:true,..Default::default()};
    // Own healthy rule-Grinding buildings (original recycle.rs take(12)).
    for &(id,ty) in own.iter().take(96){
        if f.sites.len()>=12{break;}
        if client::budget_left()<MIN_BUDGET+30_000{f.complete=false;break;}
        let u=Techno(id.native);
        let Ok(cat)=client::get(u,Prop::Category)else{f.complete=false;continue;};
        if cat!=Category::Building as i64{continue;}
        if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1){continue;}
        let Ok(ty_on)=client::get(u,Prop::Type)else{f.complete=false;continue;};
        if ty_on!=ty{continue;}
        let Ok(raw)=client::get(u,Prop::Cell)else{f.complete=false;continue;};
        if raw==NO_HANDLE{continue;}
        let Ok(hp)=client::get(u,Prop::Health)else{f.complete=false;continue;};
        if hp<=0{continue;}
        let Some(n)=name(ty)else{f.complete=false;continue;};
        let Some(grinding)=super::aux_production::flag(&n,"Grinding",false)else{f.complete=false;continue;};
        if !grinding{continue;}
        let Ok(uc)=client::get(u,Prop::UnderConstruction)else{f.complete=false;continue;};
        let Ok(mission)=client::get(u,Prop::Mission)else{f.complete=false;continue;};
        let legacy_orderable=uc==0&&mission!=Mission::Selling as i64;
        let orderable=operational_on_base(legacy_orderable,
            client::get(u,PROP_OPERATIONAL),client::get(u,PROP_OPERATIONAL_REASON),
            client::get(u,PROP_EMP_ACTIVE),client::get(u,PROP_TEMPORAL_TARGETED))
            .unwrap_or(legacy_orderable);
        let c=Cell(raw);
        f.sites.push(GrinderRecycleSiteFact{id,ty,cell:CellKey(raw),xy:(c.x(),c.y()),
            orderable,grinding:true});
    }
    if f.sites.is_empty(){return Some(f);}
    // Own controlled/eligible units: exact 331 quote plus legal rule traits.
    for &(id,ty) in own.iter().take(64){
        if client::budget_left()<MIN_BUDGET+40_000{f.complete=false;break;}
        let u=Techno(id.native);
        let Ok(cat)=client::get(u,Prop::Category)else{f.complete=false;continue;};
        let category=if cat==Category::Infantry as i64{RecycleCategory::Infantry}
            else if cat==Category::Vehicle as i64{RecycleCategory::Vehicle}else{continue;};
        if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1){continue;}
        let Ok(ty_on)=client::get(u,Prop::Type)else{f.complete=false;continue;};
        if ty_on!=ty{continue;}
        let Ok(raw)=client::get(u,Prop::Cell)else{f.complete=false;continue;};
        if raw==NO_HANDLE{continue;}
        let (Ok(hp),Ok(strength))=(client::get(u,Prop::Health),client::get(u,Prop::Strength))else{f.complete=false;continue;};
        if hp<=0||strength<=0||hp>strength{continue;}
        let Some(n)=name(ty)else{f.complete=false;continue;};
        let Ok(refund)=crate::adapter_facts::grinder_refund(u)else{continue;};
        if refund<0{continue;}
        if f.units.len()>=24{f.complete=false;break;}
        let controlled_by_own=crate::adapter_facts::controlled_by_own(u).unwrap_or(false);
        let mission=client::get(u,Prop::Mission);
        if mission.is_err(){f.complete=false;}
        let in_service=mission.ok().is_some_and(|m|m==Mission::Capture as i64
            ||m==Mission::Enter as i64||m==Mission::Eaten as i64
            ||m==Mission::Repair as i64||m==Mission::Sabotage as i64);
        let transport=client::get(u,Prop::Transport);
        if transport.is_err(){f.complete=false;}
        let inside_transport=transport.ok().is_none_or(|t|t!=NO_HANDLE);
        let ignore=client::get(u,Prop::IgnoreOrders);
        if ignore.is_err(){f.complete=false;}
        let controllable=ignore==Ok(0)
            &&matches!(crate::adapter_facts::factory_handoff(u),Ok(None));
        let exclusion=|k:&str|super::aux_production::flag(&n,k,false).unwrap_or(true);
        let yard_maker=rule(&n,"DeploysInto").is_none_or(|v|!v.is_empty());
        let (static_eligible,fighter,valuable_role)=grinder_static_traits(&n);
        let harvester=exclusion("Harvester");
        let engineer=exclusion("Engineer");
        let spy=exclusion("Agent");
        let resource_gatherer=exclusion("ResourceGatherer");
        let spawned=exclusion("Spawned");
        let _=(static_eligible,valuable_role);
        let health_permille=u16::try_from((hp.saturating_mul(1000)/strength).clamp(0,1000)).unwrap_or(1000);
        let c=Cell(raw);
        f.units.push(GrinderRecycleUnitFact{id,ty,cell:CellKey(raw),xy:(c.x(),c.y()),
            refund,category,controllable,in_service,inside_transport,yard_maker,
            harvester,engineer,spy,resource_gatherer,spawned,controlled_by_own,
            fighter,health_permille,valuable_role});
    }
    if f.units.is_empty(){return Some(f);}
    // Complete visible-enemy scan for 9-cell safety (legal visible props only).
    let scan=pages::<24>(Find::objects().seen_by(me)
        .where_prop(Prop::OnMap,Op::Eq,1).where_prop(Prop::Visible,Op::Eq,1)
        .where_prop(Prop::HealthPercent,Op::Gt,0)
        .where_prop(Prop::Relation,Op::Eq,Relation::Enemy as i64),2);
    let mut enemies=Vec::new();
    if scan.incomplete.is_some(){f.complete=false;}
    for raw in scan.handles{
        if client::budget_left()<MIN_BUDGET+25_000{f.complete=false;break;}
        let e=Techno(raw);
        let Ok(cat)=client::get(e,Prop::Category)else{f.complete=false;continue;};
        let Ok(ty)=client::get(e,Prop::Type)else{f.complete=false;continue;};
        let Ok(raw_cell)=client::get(e,Prop::Cell)else{f.complete=false;continue;};
        if raw_cell==NO_HANDLE{continue;}
        let c=Cell(raw_cell);
        let building=cat==Category::Building as i64;
        let reach=if building{visible_enemy_reach_cells(ty)}else{None};
        if building&&reach.is_none(){f.complete=false;}
        enemies.push(((c.x(),c.y()),building,reach));
    }
    if !f.complete{return Some(f);}
    let mut candidates:Vec<(u64,i64,usize,usize)>=Vec::new();
    for (ui,u) in f.units.iter().enumerate(){
        if !u.controllable||u.in_service||u.inside_transport||u.yard_maker
            ||u.harvester||u.engineer||u.spy||u.resource_gatherer||u.spawned
            ||!u.controlled_by_own||u.refund<80
            ||u.valuable_role||(u.fighter&&u.health_permille>300){continue;}
        for (si,s) in f.sites.iter().enumerate(){
            if !s.grinding||!s.orderable{continue;}
            let d=grinder_xy_dist_sq(u.xy,s.xy);
            if d>1936{continue;}
            candidates.push((d,u.refund,ui,si));
        }
    }
    candidates.sort_by_key(|&(d,refund,ui,si)|(d,std::cmp::Reverse(refund),
        f.units[ui].id.native,f.sites[si].id.native));
    if candidates.len()>8{f.complete=false;}
    for (d,refund,ui,si) in candidates.into_iter().take(8){
        if client::budget_left()<MIN_BUDGET+90_000{f.complete=false;break;}
        let u=f.units[ui];let s=f.sites[si];
        let reachable=super::mobility::known_ground_reach_with_host(
            Techno(u.id.native),u.ty,u.xy,s.xy,MIN_BUDGET+40_000).known()==Some(true);
        let native_accept_by=if crate::adapter_facts::grinder_accept_by_available(){
            if client::budget_left()<MIN_BUDGET+10_000{f.complete=false;break;}
            match crate::adapter_facts::grinder_accept_by(Techno(u.id.native),Techno(s.id.native)){
                Ok(v)=>Some(v),Err(_)=>None}
        }else{None};
        let near=|p:(u16,u16)|enemies.iter().any(|&(xy,_,_)|grinder_xy_dist_sq(xy,p)<=81);
        let enemy_near_unit=near(u.xy);
        let enemy_near_grinder=near(s.xy);
        let safe_post=grinder_post_safe(&enemies,s.xy);
        f.pairs.push(GrinderRecyclePairFact{unit:u.id,unit_ty:u.ty,
            grinder:s.id,grinder_ty:s.ty,distance_squared:d,reachable,native_accept_by,
            safe_post,enemy_near_unit,enemy_near_grinder});
        let _=refund;
    }
    Some(f)
}
/// Rule-derived mind-control reach in cells for Primary/Secondary weapons
/// whose warhead has MindControl=yes. None = no supported controller/unknown.
fn mind_control_reach_cells(n:&str)->Option<i32>{
    for slot in ["Primary","Secondary"]{
        let Some(w)=rule(n,slot)else{continue;};
        if w.is_empty(){continue;}
        let Some(wh)=rule(&w,"Warhead")else{continue;};
        if !super::aux_production::flag(&wh,"MindControl",false)?{continue;}
        let wt=super::aux_production::weapon(&w)?;
        let r=client::get(wt,Prop::Range).ok()?;
        if r<=0{return None;}
        return Some(i32::try_from(r.saturating_add(255)/256).unwrap_or(i32::MAX));
    }
    None
}
/// DR-12H-01 optional visible-neutral mind-control projection (native
/// recycle.rs L46-74): only at tick%240, max 24 visible neutral vehicles, own
/// controllable controllers with rule mind-control warhead, distance<=min(
/// reach,10)^2, legal visible enemy safety, and exact CanControlNeutralBy(383)
/// pair answer. Old Host/Copilot Unsupported => complete=false (Unknown).
fn project_neutral_control(me:House,own:&[(ActorId,i64)],now:u64)->Option<NeutralControlFrame>{
    use skylyn::ra2::l0::policy::recycle_policy::CONTROL_RETRY_FRAMES;
    if now%CONTROL_RETRY_FRAMES!=0{return None;}
    if client::budget_left()<MIN_BUDGET+120_000{return None;}
    let mut f=NeutralControlFrame{at:now,complete:true,pairs:vec![]};
    if !crate::adapter_facts::can_control_neutral_by_available(){
        f.complete=false;return Some(f);
    }
    let mut controllers=Vec::new();
    for &(id,ty) in own.iter().take(64){
        if client::budget_left()<MIN_BUDGET+35_000{f.complete=false;break;}
        let u=Techno(id.native);
        let Ok(cat)=client::get(u,Prop::Category)else{f.complete=false;continue;};
        if cat!=Category::Vehicle as i64&&cat!=Category::Infantry as i64{continue;}
        if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1){continue;}
        if client::get(u,Prop::Type)!=Ok(ty){continue;}
        let Ok(raw)=client::get(u,Prop::Cell)else{f.complete=false;continue;};
        if raw==NO_HANDLE{continue;}
        let Ok(hp)=client::get(u,Prop::Health)else{f.complete=false;continue;};
        if hp<=0{continue;}
        let Some(n)=name(ty)else{f.complete=false;continue;};
        let Some(reach)=mind_control_reach_cells(&n)else{continue;};
        if reach<=0{continue;}
        let mission=client::get(u,Prop::Mission);
        if mission.is_err(){f.complete=false;}
        let in_service=mission.ok().is_some_and(|m|m==Mission::Capture as i64
            ||m==Mission::Enter as i64||m==Mission::Eaten as i64
            ||m==Mission::Repair as i64||m==Mission::Sabotage as i64);
        let ignore=client::get(u,Prop::IgnoreOrders);
        if ignore.is_err(){f.complete=false;}
        let spawned=super::aux_production::flag(&n,"Spawned",false).unwrap_or(true);
        let controllable=ignore==Ok(0)&&!spawned
            &&matches!(crate::adapter_facts::factory_handoff(u),Ok(None));
        let current_attack=client::get(u,Prop::Target).is_ok_and(|t|t!=NO_HANDLE&&t!=0);
        let c=Cell(raw);
        controllers.push((id,ty,c,(c.x(),c.y()),reach,controllable,in_service,current_attack));
    }
    if controllers.is_empty(){return Some(f);}
    // Legal visible neutral vehicles (seen_by own + visible/live/relation).
    let scan=pages::<24>(Find::objects().seen_by(me)
        .where_prop(Prop::OnMap,Op::Eq,1).where_prop(Prop::Visible,Op::Eq,1)
        .where_prop(Prop::HealthPercent,Op::Gt,0)
        .where_prop(Prop::Relation,Op::Eq,Relation::Neutral as i64),2);
    if scan.incomplete.is_some(){f.complete=false;}
    let mut targets=Vec::new();
    for raw in scan.handles.into_iter().take(24){
        if client::budget_left()<MIN_BUDGET+25_000{f.complete=false;break;}
        let t=Techno(raw);
        let Ok(cat)=client::get(t,Prop::Category)else{f.complete=false;continue;};
        if cat!=Category::Vehicle as i64{continue;}
        let Ok(ty)=client::get(t,Prop::Type)else{f.complete=false;continue;};
        let Ok(cell)=client::get(t,Prop::Cell)else{f.complete=false;continue;};
        if cell==NO_HANDLE{continue;}
        let c=Cell(cell);
        targets.push((raw,ty,CellKey(cell),(c.x(),c.y())));
    }
    if targets.is_empty(){return Some(f);}
    // Visible enemies for nearest_visible_enemy(10) and conservative post safety.
    let escan=pages::<24>(Find::objects().seen_by(me)
        .where_prop(Prop::OnMap,Op::Eq,1).where_prop(Prop::Visible,Op::Eq,1)
        .where_prop(Prop::HealthPercent,Op::Gt,0)
        .where_prop(Prop::Relation,Op::Eq,Relation::Enemy as i64),2);
    if escan.incomplete.is_some(){f.complete=false;}
    let mut enemies=Vec::new();
    for raw in escan.handles{
        if client::budget_left()<MIN_BUDGET+25_000{f.complete=false;break;}
        let e=Techno(raw);
        let Ok(cat)=client::get(e,Prop::Category)else{f.complete=false;continue;};
        let Ok(ty)=client::get(e,Prop::Type)else{f.complete=false;continue;};
        let Ok(raw_cell)=client::get(e,Prop::Cell)else{f.complete=false;continue;};
        if raw_cell==NO_HANDLE{continue;}
        let c=Cell(raw_cell);
        let building=cat==Category::Building as i64;
        let reach=if building{visible_enemy_reach_cells(ty)}else{None};
        if building&&reach.is_none(){f.complete=false;}
        enemies.push(((c.x(),c.y()),building,reach));
    }
    if !f.complete{return Some(f);}
    let mut candidates:Vec<(usize,u64,i64,usize)>=Vec::new();
    for (ci,c) in controllers.iter().enumerate(){
        if !c.5||c.6||c.7{continue;}
        let bound=u64::try_from(c.4.min(10).max(0)).unwrap_or(0);
        for (ti,t) in targets.iter().enumerate(){
            let d=grinder_xy_dist_sq(c.3,t.3);
            if d>bound.saturating_mul(bound){continue;}
            if enemies.iter().any(|&(xy,_,_)|grinder_xy_dist_sq(xy,t.3)<=100){continue;}
            if !grinder_post_safe(&enemies,t.3){continue;}
            candidates.push((ci,d,t.0,ti));
        }
    }
    candidates.sort_by_key(|&(ci,d,target,ti)|(ci,d,target,targets[ti].3));
    if candidates.len()>8{f.complete=false;}
    for (ci,d,target_raw,ti) in candidates.into_iter().take(8){
        if client::budget_left()<MIN_BUDGET+90_000{f.complete=false;break;}
        let c=controllers[ci];let t=targets[ti];
        let native_can_control=match crate::adapter_facts::can_control_neutral_by(
            Techno(c.0.native),Techno(target_raw)){
            Ok(v)=>Some(v),Err(_)=>None};
        let enemy_near_target=enemies.iter().any(|&(xy,_,_)|grinder_xy_dist_sq(xy,t.3)<=100);
        let safe_post=grinder_post_safe(&enemies,t.3);
        f.pairs.push(NeutralControlPairFact{controller:c.0,controller_ty:c.1,
            from:CellKey(c.2.0),from_xy:c.3,target:t.0,target_ty:t.1,
            target_cell:t.2,target_xy:t.3,distance_squared:d,
            controllable:c.5,in_service:c.6,current_attack:c.7,
            visible_neutral_vehicle:true,mind_control_reach_cells:Some(c.4),
            safe_post,enemy_near_target,native_can_control});
    }
    Some(f)
}
fn yard_cell_dist(a:(u16,u16),b:(u16,u16))->i32{
    i32::from(a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)))
}
/// F19: legal own-yard emergency packing facts. Current visible contacts
/// are the only attacker source; no hidden objects or capture provenance are
/// read. `complete=true` requires every own yard/building and enemy reach
/// read to be present. Exit posts are searched only for remote damaged
/// isolated yards using legal known-ground reach and static visible enemy
/// weapon envelopes (conservative path safety; exact native path risk HOOK).
/// Pure F19 perimeter row parser: filters NO_HANDLE and preserves cell coords.
fn pack_perimeter_row_cells(rows:&[i64])->Vec<(u16,u16)>{
    let mut out=Vec::new();
    for &raw in rows{
        if raw==NO_HANDLE{continue;}
        let c=Cell(raw);out.push((c.x(),c.y()));
    }
    out
}
/// Pure F19 perimeter witness rule: old Host (None) keeps the previous
/// origin->post proof; a new Host (Some rows) must witness at least one
/// perimeter cell with a safe maker leg to the candidate post.
fn pack_exit_perimeter_witness(perimeter:Option<&[(u16,u16)]>,
    mut leg_ok:impl FnMut((u16,u16))->bool)->bool{
    match perimeter{
        None=>true,
        Some(cells)=>cells.iter().copied().any(&mut leg_ok),
    }
}
/// F19 ABI-417 own-building perimeter rows for the pinned anchor yard.
/// None on old Host/Unavailable/bounded scan failure/empty rows; callers
/// treat Some(empty) as no witness and stay conservative.
fn pack_anchor_perimeter(anchor_raw:i64,anchor_cell:(u16,u16))->Option<Vec<(u16,u16)>>{
    if !crate::adapter_facts::building_perimeter_rows_available(){return None;}
    if client::budget_left()<MIN_BUDGET+40_000{return None;}
    let query=Find::cells().near(Cell::at(anchor_cell.0,anchor_cell.1),8*256)
        .viewed_by_object(Techno(anchor_raw)).building_perimeter_rows();
    let rows=pages::<32>(query,4).complete().ok()?;
    let cells=pack_perimeter_row_cells(&rows);
    if cells.is_empty(){None}else{Some(cells)}
}
fn project_yard_pack(me:House,assets:&[Asset],own:&[(ActorId,i64)],
    contacts:&[(i64,(u16,u16),i64)],complete:bool,now:u64)->Option<YardPackFrame>{
    if !complete||own.len()>384||client::budget_left()<MIN_BUDGET+140_000{return None;}
    let yard_assets:Vec<&Asset>=assets.iter().filter(|a|a.role==Role::Yard&&a.ready).collect();
    if yard_assets.len()>16{return None;}
    let mut building_cells:Vec<(i64,(u16,u16))>=Vec::new();
    for &(id,ty) in own{
        if client::budget_left()<MIN_BUDGET+110_000{return None;}
        if client::get(TypeRef(ty),Prop::Category)!=Ok(Category::Building as i64){continue;}
        let u=Techno(id.native);
        if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1){continue;}
        if own_actor_operational_blocked(u){continue;}
        let Ok(hp)=client::get(u,Prop::HealthPercent)else{return None;};
        if hp<=0{continue;}
        let Ok(raw)=client::get(u,Prop::Cell)else{return None;};
        if raw==NO_HANDLE{continue;}
        if building_cells.len()>=96{return None;}
        let c=Cell(raw);building_cells.push((id.native,(c.x(),c.y())));
    }
    let mut facts=Vec::with_capacity(yard_assets.len());
    for a in &yard_assets{
        if client::budget_left()<MIN_BUDGET+95_000{return None;}
        let u=Techno(a.id.native);
        if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::Type)!=Ok(a.ty)
            ||client::get(u,Prop::OnMap)!=Ok(1){return None;}
        let Ok(raw)=client::get(u,Prop::Cell)else{return None;};
        if raw!=a.cell.0{return None;}
        let Ok(hp)=client::get(u,Prop::Health)else{return None;};
        let Ok(strength)=client::get(u,Prop::Strength)else{return None;};
        if hp<=0||strength<=0||hp>strength{return None;}
        let health_permille=u16::try_from((hp.saturating_mul(1000)/strength).clamp(0,1000)).unwrap_or(1000);
        let Ok(uc)=client::get(u,Prop::UnderConstruction)else{return None;};
        let Ok(mission)=client::get(u,Prop::Mission)else{return None;};
        let legacy_orderable=uc==0&&mission!=Mission::Selling as i64;
        let orderable=operational_on_base(legacy_orderable,
            client::get(u,PROP_OPERATIONAL),client::get(u,PROP_OPERATIONAL_REASON),
            client::get(u,PROP_EMP_ACTIVE),client::get(u,PROP_TEMPORAL_TARGETED))
            .unwrap_or(legacy_orderable);
        let Ok(hand)=crate::adapter_facts::own_hand_control(u)else{return None;};
        let hand_controlled=hand.selected||(0..=9).contains(&hand.group)||hand.team_script_member
            ||matches!(crate::adapter_facts::controlled_by_foreign(u),Ok(true));
        let n=name(a.ty)?;
        let construction_yard=yes(&n,"ConstructionYard");
        let legacy=orderable;
        let can_repack_yard=repack_allowed_from(crate::adapter_facts::can_repack_yard(u),legacy);
        let origin_fact=crate::adapter_facts::undeploy_origin(u);
        let origin_cell=origin_fact.as_ref().ok().copied().flatten();
        let origin_known=origin_cell.is_some_and(|c|repack_origin_admits(Ok(Some(c)),Cell(a.cell.0),legacy));
        let origin_xy=origin_cell.map(|c|{let cc=Cell(c.0);(cc.x(),cc.y())}).unwrap_or((0,0));
        let mut maker_ty=0i64;let mut makes_yard=false;
        if let Some(maker_name)=rule(&n,"UndeploysInto").filter(|s|!s.is_empty()){
            let mid=i64::from(client::lookup(NameKind::TechnoType,&maker_name).ok()?);
            let is_vehicle=client::get(TypeRef(mid),Prop::Category)==Ok(Category::Vehicle as i64);
            let maker_name=name(mid)?;
            let into=rule(&maker_name,"DeploysInto").unwrap_or_default();
            let into_is_yard=!into.is_empty()
                &&rule(&into,"ConstructionYard").is_some_and(|v|matches!(v.to_ascii_lowercase().as_str(),"yes"|"true"|"1"));
            maker_ty=mid;
            makes_yard=skylyn::ra2::l0::policy::asset_policy::makes_a_yard(is_vehicle,
                into_is_yard&&into.eq_ignore_ascii_case(&n));
        }
        let c=Cell(a.cell.0);let xy=(c.x(),c.y());
        let visible_attackers=contacts.iter().filter(|(_,at,_)|yard_cell_dist(*at,xy)<=14).count();
        // F19 432: native public rules/type/country predicate for this exact
        // own live yard object. Old Host keeps unknown fallback false; a new
        // Host read error aborts projection rather than inventing a value.
        // This is NOT captured provenance (captured stays Runtime overlay/HOOK).
        let foreign_available=crate::adapter_facts::foreign_yard_available();
        let foreign=if foreign_available{
            match yard_foreign_from_fact(true,crate::adapter_facts::foreign_yard(u)){
                Some(Some(v))=>v,
                Some(None)=>false,
                None=>return None,
            }
        }else{false};
        facts.push(YardPackFact{id:a.id,ty:a.ty,cell:a.cell,xy,
            construction_yard,orderable,hand_controlled,can_repack_yard,origin_known,origin:origin_xy,
            maker_ty,makes_a_yard:makes_yard,anchor_exists:false,anchor_yard:false,anchor:None,
            remote:false,isolated_home:false,health_permille,visible_attackers,
            exit_route_safe:false,exit_post:None,foreign,captured:false});
    }
    for idx in 0..facts.len(){
        let id=facts[idx].id.native;let xy=facts[idx].xy;
        let anchor=facts.iter().filter(|o|o.id.native!=id&&o.orderable&&o.health_permille>0)
            .min_by_key(|o|o.id.native).map(|o|(o.id.native,o.xy));
        if let Some((_,axy))=anchor{
            facts[idx].anchor_exists=true;facts[idx].anchor_yard=true;facts[idx].anchor=Some(axy);
            facts[idx].remote=yard_cell_dist(xy,axy)>14;
        }
        facts[idx].isolated_home=!building_cells.iter().any(|(oid,at)|*oid!=id&&yard_cell_dist(*at,xy)<=8);
    }
    let candidates=|y:&YardPackFact|y.remote&&y.anchor_exists&&y.construction_yard&&y.orderable
        &&!y.hand_controlled&&y.can_repack_yard&&y.origin_known&&y.makes_a_yard&&y.isolated_home
        &&skylyn::ra2::l0::policy::asset_policy::should_pack_captured_yard(y.health_permille,y.visible_attackers);
    // Precompute the pinned anchor raw ID per yard before mutating facts so
    // ABI-417 perimeter queries can use `viewed_by_object(anchor)`.
    let anchor_ids:BTreeMap<i64,i64>=facts.iter().filter_map(|y|{
        facts.iter().filter(|o|o.id.native!=y.id.native&&o.orderable&&o.health_permille>0)
            .min_by_key(|o|o.id.native).map(|o|(y.id.native,o.id.native))
    }).collect();
    if facts.iter().any(candidates){
        let mut enemies=Vec::new();
        for (_,xy,ty) in contacts{
            if client::budget_left()<MIN_BUDGET+80_000{return None;}
            let reach=visible_enemy_reach_cells(*ty)?;
            enemies.push((*xy,reach));
        }
        for y in facts.iter_mut().filter(|y|candidates(*y)){
            let Some(axy)=y.anchor else{continue;};
            let origin=y.origin;
            // F19: on Hosts exposing ABI 417, require a real own-building
            // perimeter witness around the anchor yard before proposing an
            // exit post. Missing/empty/truncated rows never fabricate a route;
            // old Hosts keep the previous conservative origin->post proof.
            let perimeter=if crate::adapter_facts::building_perimeter_rows_available(){
                let Some(anchor_raw)=anchor_ids.get(&y.id.native).copied()else{continue;};
                let Some(perimeter)=pack_anchor_perimeter(anchor_raw,axy)else{continue;};
                Some(perimeter)
            }else{None};
            let mut posts=Vec::new();
            for (dx,dy) in [(3,0i32),(-3,0),(0,3),(0,-3),(4,4),(-4,4),(4,-4),(-4,-4),
                (6,0),(-6,0),(0,6),(0,-6),(6,6),(-6,6),(6,-6),(-6,-6)]{
                let (Ok(x),Ok(yy))=(u16::try_from(i32::from(axy.0)+dx),u16::try_from(i32::from(axy.1)+dy))else{continue;};
                let cell=Cell::at(x,yy);
                if !playfield_allows(crate::adapter_facts::is_cell_in_playfield(cell)){continue;}
                posts.push((x,yy));
            }
            posts.sort_by_key(|&p|(yard_cell_dist(origin,p),p));
            for post in posts{
                if client::budget_left()<MIN_BUDGET+65_000{return None;}
                let reach=super::mobility::known_ground_reach(y.maker_ty,origin,post,MIN_BUDGET+35_000);
                let Some(path)=reach.path()else{continue;};
                let safe=|cell:(u16,u16)|enemies.iter().all(|(at,r)|yard_cell_dist(cell,*at)>*r);
                if !(safe(origin)&&safe(post)&&path.iter().all(|&cell|safe(cell))){continue;}
                let witness=pack_exit_perimeter_witness(perimeter.as_deref(),|from|{
                    if !safe(from){return false;}
                    super::mobility::known_ground_reach(y.maker_ty,from,post,MIN_BUDGET+20_000)
                        .path().is_some_and(|path|path.iter().all(|&cell|safe(cell)))
                });
                if witness{
                    y.exit_route_safe=true;y.exit_post=Some(post);break;
                }
            }
        }
    }
    Some(YardPackFrame{at:now,complete:true,own_yards:facts.len(),yards:facts})
}
fn regional_scope(role:Role)->Option<CommandScope>{
    match role{
        Role::Yard=>Some(CommandScope::Building),
        Role::Building(Item::Barracks)=>Some(CommandScope::Infantry),
        Role::Building(Item::Weapons)=>Some(CommandScope::Vehicle),
        Role::Building(Item::Shipyard)=>Some(CommandScope::Naval),
        Role::Building(Item::Aircraft)=>Some(CommandScope::Aircraft),
        _=>None,
    }
}
/// F17: project own factory primary/selectable/same-group facts using raw
/// append-only props 399/400 and pair query prop 401. Old Host/Unsupported
/// or any truncated read returns None; no hidden state is read. Combat/
/// engineer route facts remain conservatively unprojected (hook) so hints/
/// explicit primary decisions can route without fabricated front needs.
fn regional_scope_from(category:i64,naval:bool)->Option<CommandScope>{
    if category==Category::Infantry as i64{Some(CommandScope::Infantry)}
    else if category==Category::Vehicle as i64{Some(if naval{CommandScope::Naval}else{CommandScope::Vehicle})}
    else{None}
}
/// Rule-projected product policy for one own buildable type. None means any
/// required rule/weapon fact was unavailable/ambiguous (caller omits regional
/// frame rather than inventing a policy).
fn regional_type_policy(ty:i64,category:i64)->Option<RegionalTypePolicy>{
    let n=name(ty)?;
    let flag=|k:&str|->Option<bool>{aux_production::flag(&n,k,false)};
    let naval=flag("Naval")?||flag("Underwater")?;
    let scope=regional_scope_from(category,naval)?;
    let mut combat=false;
    for key in ["Primary","Secondary","ElitePrimary","EliteSecondary"]{
        let w=rule(&n,key)?;
        if w.is_empty(){continue;}
        let wid=client::lookup(NameKind::Weapon,&w).ok()?;
        let d=client::get(TypeRef::new(NameKind::Weapon,wid),Prop::Damage).ok()?;
        if d>0{combat=true;}
    }
    let engineer=flag("Engineer")?;
    let agent=flag("Infiltrate")?;
    let harvester=flag("Harvester")?||flag("ResourceGatherer")?;
    let jumpjet=flag("JumpJet")?;
    let balloon_hover=flag("BalloonHover")?;
    let ferry=flag("Ferry")?;
    let suicide=flag("Suicide")?;
    let yard_maker=!rule(&n,"DeploysInto")?.is_empty();
    let irreplaceable=rule(&n,"BuildLimit").and_then(|v|v.parse::<i32>().ok())==Some(1);
    Some(RegionalTypePolicy{ty,scope,combat,engineer,agent,harvester,naval,jumpjet,eligible_producers:Vec::new(),
        eligible_producers_complete:false,balloon_hover,ferry,yard_maker,suicide,irreplaceable})
}
/// Pure F17 exact per-product mapping: query rows are own eligible factory
/// anchor cells for one product type; every row must map to exactly one
/// current own producer with the policy's production scope. Unmapped/foreign/
/// ambiguous/duplicate/wrong-scope rows return None (never partial complete).
fn map_eligible_factory_cells(cells:&[(u16,u16)],producers:&[RegionalProducerFact],
    scope:CommandScope)->Option<Vec<ActorId>>{
    let mut by_cell:BTreeMap<(u16,u16),Vec<&RegionalProducerFact>>=BTreeMap::new();
    for p in producers{by_cell.entry(p.cell).or_default().push(p);}
    let mut out=Vec::new();
    for &cell in cells{
        let ids=by_cell.get(&cell)?;
        if ids.len()!=1{return None;}
        let p=ids[0];
        if p.scope!=scope{return None;}
        if out.contains(&p.id){return None;}
        out.push(p.id);
    }
    out.sort_by_key(|id|id.native);
    Some(out)
}
/// F17 complete/incomplete gate for those rows. Old Host/Unavailable, budget
/// loss, non-visible own producer cells, failed/truncated scan (`rows=None`),
/// invalid cell handles, unmapped/foreign cells or ambiguous mappings all
/// return None; caller keeps eligible_producers_complete=false + fallback.
fn eligible_factory_rows_outcome(available:bool,budget_ok:bool,visible_complete:bool,
    rows:Option<Vec<i64>>,producers:&[RegionalProducerFact],scope:CommandScope)
    ->Option<Vec<ActorId>>{
    if !available||!budget_ok||!visible_complete{return None;}
    let rows=rows?;
    let mut cells=Vec::with_capacity(rows.len());
    for raw in rows{
        let c=Cell(raw);let xy=(c.x(),c.y());
        if Cell::at(xy.0,xy.1).0!=raw{return None;}
        cells.push(xy);
    }
    map_eligible_factory_cells(&cells,producers,scope)
}
/// F17 Host 430 query for one product type. The area is the bounding box of
/// all current own producers (their cells must be currently visible; checked
/// by caller). If the bounded page scan is incomplete/budget-limited or any
/// row fails exact mapping, None is returned and the policy stays fallback.
fn query_regional_eligible_producers(me:House,product_ty:i64,scope:CommandScope,
    producers:&[RegionalProducerFact],visible_complete:bool)->Option<Vec<ActorId>>{
    if !crate::adapter_facts::eligible_factory_available(){return None;}
    if !visible_complete||producers.is_empty(){return None;}
    if client::budget_left()<MIN_BUDGET+80_000{return None;}
    let (mut minx,mut miny,mut maxx,mut maxy)=(u16::MAX,u16::MAX,0u16,0u16);
    for p in producers{
        minx=minx.min(p.cell.0);miny=miny.min(p.cell.1);
        maxx=maxx.max(p.cell.0);maxy=maxy.max(p.cell.1);
    }
    let width=i32::from(maxx-minx)+1;let height=i32::from(maxy-miny)+1;
    let query=Find::cells().within(Cell::at(minx,miny),width,height)
        .of_type(TypeRef(product_ty)).seen_by(me).eligible_factories();
    let rows=pages::<64>(query,8).complete().ok();
    eligible_factory_rows_outcome(true,true,visible_complete,rows,producers,scope)
}
/// F19 ForeignYard 432 projection: Some(Some(v)) for a valid public predicate,
/// Some(None) on old Host/Unavailable (unknown fallback false, never captured),
/// None when the new wrapper read fails (caller aborts projection).
fn yard_foreign_from_fact(available:bool,fact:Result<bool,Status>)->Option<Option<bool>>{
    if !available{return Some(None);}
    match fact{Ok(v)=>Some(Some(v)),Err(_)=>None}
}
fn project_regional_production(me:House,assets:&[Asset],handoffs:&[(i64,i64)],
    now:u64)->Option<RegionalProductionFrame>{
    if client::budget_left()<MIN_BUDGET+100_000{return None;}
    if !crate::adapter_facts::current_producer_available()
        ||!crate::adapter_facts::pending_production_commands_available()
        ||!crate::adapter_facts::pending_primary_commands_available()
        ||!crate::adapter_facts::own_primary_factory_available()
        ||!crate::adapter_facts::own_primary_selectable_available()
        ||!crate::adapter_facts::own_primary_same_group_available(){return None;}
    let pending_production_commands=crate::adapter_facts::pending_production_commands(me).ok()?;
    let pending_primary_commands=crate::adapter_facts::pending_primary_commands(me).ok()?;
    if assets.iter().filter(|a|regional_scope(a.role).is_some()).count()>64{return None;}
    let mut producers=Vec::new();
    for a in assets.iter().filter(|a|regional_scope(a.role).is_some()){
        if client::budget_left()<MIN_BUDGET+65_000{return None;}
        let Some(scope)=regional_scope(a.role)else{continue;};
        let u=Techno(a.id.native);
        if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::Type)!=Ok(a.ty)
            ||client::get(u,Prop::OnMap)!=Ok(1){return None;}
        let Ok(hp)=client::get(u,Prop::Health)else{return None;};
        let Ok(strength)=client::get(u,Prop::Strength)else{return None;};
        if hp<=0||strength<=0||hp>strength{continue;}
        let health_permille=u16::try_from((hp.saturating_mul(1000)/strength).clamp(0,1000)).unwrap_or(1000);
        let primary=crate::adapter_facts::own_primary_factory(u).ok()?;
        let selectable=crate::adapter_facts::own_primary_selectable(u).ok()?;
        let hand=crate::adapter_facts::own_hand_control(u).ok()?;
        let foreign=matches!(crate::adapter_facts::controlled_by_foreign(u),Ok(true));
        let ignore=match client::get(u,Prop::IgnoreOrders){Ok(v)=>v,Err(_)=>return None};
        let controllable=!hand.selected&&!(0..=9).contains(&hand.group)&&!hand.team_script_member
            &&!foreign&&ignore==0;
        let handoff=handoffs.iter().any(|(_,producer)|*producer==a.id.native);
        producers.push(RegionalProducerFact{id:a.id,ty:a.ty,scope,
            cell:{let c=Cell(a.cell.0);(c.x(),c.y())},primary,selectable,controllable,
            health_permille,handoff,same_primary_group:false});
    }
    // Pairwise wrapper confirmation: only a unique same-scope primary peer and
    // positive OwnPrimarySameGroupBy(401) Ok(true) admits a candidate; old
    // Host/Unsupported/Err/ambiguous primary keeps false (no switch).
    let primaries:BTreeMap<CommandScope,Vec<ActorId>>={
        let mut m:BTreeMap<CommandScope,Vec<ActorId>>=BTreeMap::new();
        for p in &producers{if p.primary{m.entry(p.scope).or_default().push(p.id);}}
        m
    };
    for p in &mut producers{
        if p.primary{continue;}
        let peer=primaries.get(&p.scope).filter(|v|v.len()==1).map(|v|v[0]);
        p.same_primary_group=peer.is_some_and(|peer|{
            if client::budget_left()<MIN_BUDGET+10_000{return false;}
            matches!(crate::adapter_facts::own_primary_same_group(
                Techno(p.id.native),Techno(peer.native)),Ok(true))
        });
    }
    // Legal buildable product types from own/seen TypeRef scan (bounded).
    let type_scan=pages::<64>(Find::types(TypeRef::any(NameKind::TechnoType))
        .seen_by(me).where_prop(Prop::Buildable,Op::Eq,1),4).complete().ok()?;
    if type_scan.len()>192{return None;}
    let mut types=Vec::new();
    for ty in type_scan{
        if client::budget_left()<MIN_BUDGET+35_000{return None;}
        let Ok(cat)=client::get(TypeRef(ty),Prop::Category)else{return None;};
        if cat!=Category::Infantry as i64&&cat!=Category::Vehicle as i64{continue;}
        let Some(policy)=regional_type_policy(ty,cat)else{return None;};
        types.push(policy);
    }
    // F17 430: per-product exact eligible factory anchor cells. Availability
    // and current visibility of all own producer cells are prerequisites;
    // any read failure/truncation/budget/unmapped/foreign/wrong-scope row
    // keeps the policy at complete=false and the conservative same-scope
    // producer fallback (never treats partial rows as a complete list).
    let factories_available=crate::adapter_facts::eligible_factory_available();
    let mut visible_complete=factories_available
        &&crate::adapter_facts::cell_visible_available();
    if visible_complete{
        for p in &producers{
            if client::budget_left()<MIN_BUDGET+25_000{visible_complete=false;break;}
            if crate::adapter_facts::cell_visible(Cell::at(p.cell.0,p.cell.1))!=Ok(true){
                visible_complete=false;break;
            }
        }
    }
    for policy in &mut types{
        let fallback:Vec<ActorId>=producers.iter().filter(|p|p.scope==policy.scope)
            .map(|p|p.id).collect();
        policy.eligible_producers=fallback;
        policy.eligible_producers_complete=false;
        if factories_available&&visible_complete
            &&let Some(exact)=query_regional_eligible_producers(me,policy.ty,
                policy.scope,&producers,visible_complete)
        {
            policy.eligible_producers=exact;
            policy.eligible_producers_complete=true;
        }
    }
    // Visible enemy building targets and route facts. Unknown/incomplete
    // contacts or Unknown ground reach makes complete=false; no route is
    // fabricated from hidden terrain or unproven safety.
    let mut targets=Vec::new();let mut routes=Vec::new();let mut engineer_routes=Vec::new();
    let mut complete=true;let mut combat_complete=true;let mut engineer_complete=true;
    let (ground,contacts_complete,air,sea)=match super::front::contacts(me){
        Some(v)=>v,
        None=>{
            complete=false;combat_complete=false;engineer_complete=false;
            (Vec::new(),false,Vec::new(),Vec::new())
        }
    };
    if complete{
        if !contacts_complete||ground.len()>32||air.len()>16||sea.len()>16{
            complete=false;combat_complete=false;engineer_complete=false;
        }else{
            let safe=ground.iter().all(|c|c.building)&&air.is_empty()&&sea.is_empty();
            for c in ground.iter().filter(|c|c.building&&c.hp>0&&c.ty>0).take(4){
                targets.push(RegionalFrontTarget{target:c.target,target_ty:c.ty,cell:c.xy,
                    building:true,required:1,assigned:0});
            }
            let mut route_budget=96usize;
            'routes: for p in &producers{
                for policy in types.iter().filter(|t|t.scope==p.scope&&(t.combat||t.engineer)){
                    let is_ground=super::front::ground(TypeRef(policy.ty)).is_some();
                    for t in &targets{
                        if route_budget==0{complete=false;combat_complete=false;engineer_complete=false;break 'routes;}
                        if client::budget_left()<MIN_BUDGET+25_000{complete=false;combat_complete=false;engineer_complete=false;break 'routes;}
                        route_budget-=1;
                        let dist=i32::from(p.cell.0.abs_diff(t.cell.0).max(p.cell.1.abs_diff(t.cell.1)));
                        if policy.combat&&!policy.engineer&&policy.scope!=CommandScope::Naval&&is_ground{
                            use skylyn::ra2::runtime::mobility::reach::ReachResult;
                            let reachable=match super::mobility::known_ground_reach(policy.ty,p.cell,t.cell,MIN_BUDGET+20_000){
                                ReachResult::Reachable{..}=>true,
                                ReachResult::Unreachable=>false,
                                ReachResult::Unknown(_)=>{complete=false;combat_complete=false;false}
                            };
                            routes.push(RegionalCombatRoute{ty:policy.ty,producer:p.id,target:t.target,
                                target_cell:t.cell,target_ty:t.target_ty,target_building:t.building,
                                compatible:is_ground,reachable,safe,distance:dist});
                        }
                        if policy.engineer&&is_ground{
                            use skylyn::ra2::runtime::mobility::reach::ReachResult;
                            let reachable=match super::mobility::known_ground_reach(policy.ty,p.cell,t.cell,MIN_BUDGET+20_000){
                                ReachResult::Reachable{..}=>true,
                                ReachResult::Unreachable{..}=>false,
                                ReachResult::Unknown(_)=>{complete=false;engineer_complete=false;false}
                            };
                            engineer_routes.push(RegionalEngineerRoute{ty:policy.ty,producer:p.id,
                                site:t.target,site_cell:t.cell,reachable,safe_from:safe,
                                safe_to_site:safe,distance:dist});
                        }
                    }
                }
            }
        }
    }
    Some(RegionalProductionFrame{at:now,complete,combat_complete,engineer_complete,
        producers,types,targets,routes,engineer_routes,pending_production_commands,
        pending_primary_commands})
}
fn miner_scan_base_complete(contacts_complete:bool,contacts:usize)->bool{
    contacts_complete&&contacts<=24
}
pub(super) fn project(assets:&[Asset],own:&[(ActorId,i64)],now:u64,
    memory:&skylyn::ra2::l0::ore::OreMemory,
    mut ore_observations:Vec<skylyn::ra2::l0::ore::OreObservation>)->Frame{
    let mut f=Frame{at:now,..Default::default()};
    for a in assets.iter().filter(|a|a.role==Role::Truck){
        if client::budget_left()<MIN_BUDGET+35_000{break;}
        let u=Techno(a.id.native);
        if own_actor_operational_blocked(u){continue;}
        if !client::get(u,Prop::Mission).is_ok_and(|m|m==Mission::Harvest as i64||m==Mission::Return as i64){continue;}
        if client::get(u,Prop::Cell)!=Ok(a.cell.0){continue;}
        let Some(cargo)=client::get(u,Prop::Storage).ok().filter(|x|*x>=0) else{continue;};
        let Ok(destination)=client::get(u,Prop::Destination)else{continue;};
        let c=Cell(destination);
        let target=if destination!=NO_HANDLE && Cell::at(c.x(),c.y()).0==destination {
            Some(c)
        }else{
            assets.iter().find(|b|b.id.native==destination&&b.ready&&b.role==Role::Building(Item::Refinery))
                .map(|b|Cell(b.cell.0))
        };
        let from=Cell(a.cell.0);
        let distance=target.map(|to|u32::from(from.x().abs_diff(to.x()).max(from.y().abs_diff(to.y()))));
        f.miners.push(MinerSample{id:a.id,ty:a.ty,at:a.cell,stalled:stalled(u,a.cell),cargo,destination,distance});
    }
    // Do not derive credits earned from rules. The capability can only
    // inform the existing alternate-income gate with a positive NET trend.
    for &(id,ty) in own.iter().take(96){
        if f.alternate_income{break;}
        if client::budget_left()<MIN_BUDGET+35_000{break;}
        if client::get(TypeRef(ty),Prop::Category)!=Ok(Category::Building as i64){continue;}
        let u=Techno(id.native);
        let Some(n)=name(ty)else{continue;};
        if own_operational_gate(client::get(u,Prop::Online),client::get(u,Prop::UnderConstruction),
            client::get(u,PROP_OPERATIONAL),client::get(u,PROP_OPERATIONAL_REASON),
            client::get(u,PROP_EMP_ACTIVE),client::get(u,PROP_TEMPORAL_TARGETED))!=Some(true){continue;}
        let positive=|key|rule(&n,key).and_then(|s|s.parse::<i64>().ok()).is_some_and(|v|v>0);
        if positive("ProduceCashAmount")&&positive("ProduceCashDelay"){
            f.alternate_income=true;break;
        }
    }
    // Refresh a bounded window of remembered coordinates. Hidden/error
    // reads produce no observation; successful zeros remove depleted tiles.
    if native_mineral_view_available() {
        for (x,y) in memory.refresh(now,24) {
            if client::budget_left()<MIN_BUDGET+35_000{break;}
            if let Some(row)=super::service::observe_ore(Cell::at(x,y)){ore_observations.push(row);}
        }
    }
    // Currently visible mining threats and reversible escape quotes. This
    // scan is bounded and only runs on a periodic slot with enough remaining
    // fuel; the existing visible-enemy projection is reused, never fog data.
    if AUTONOMOUS && now % 30 == 0 && client::budget_left() >= FIND_RESERVE.saturating_add(180_000)
        && let Some(me) = allowed_viewer()
        && let Some((ground, complete, air, sea)) = super::front::contacts(me)
    {
        let mut threats = Vec::new();
        // Complete only when contacts were complete, the bounded list was not
        // truncated (<=24), every rule/weapon read succeeded and fuel never
        // broke the scan. Any unknown/truncation keeps the flag false.
        let mut complete_scan = miner_scan_base_complete(complete,ground.len());
        for c in ground.iter().take(24) {
            if client::budget_left() < MIN_BUDGET + 30_000 { complete_scan = false; break; }
            let Some(tn) = name(c.ty) else { complete_scan = false; continue; };
            let mut harms = false;
            for key in ["Primary", "Secondary", "ElitePrimary", "EliteSecondary"] {
                let Some(w) = rule(&tn, key) else { complete_scan = false; continue; };
                if w.is_empty() { continue; }
                let Ok(wid) = client::lookup(NameKind::Weapon, &w) else { complete_scan = false; continue; };
                match client::get(TypeRef::new(NameKind::Weapon, wid), Prop::Damage) {
                    Ok(d) => { if d > 0 { harms = true; } }
                    Err(_) => { complete_scan = false; }
                }
            }
            if harms { threats.push(MinerThreat { id: c.target, xy: c.xy }); }
        }
        f.miner_threats = threats.clone();
        f.miner_threats_complete = complete_scan;
        let anchors: Vec<Cell> = assets.iter()
            .filter(|a| a.ready && matches!(a.role, Role::Building(Item::Refinery) | Role::Yard))
            .map(|a| Cell(a.cell.0)).take(4).collect();
        let mut standby: Vec<StandbyPost> = Vec::new();
        let mut avoids: Vec<MinerAvoid> = Vec::new();
        if !threats.is_empty() && !anchors.is_empty() {
            let mut types = BTreeSet::new();
            for a in assets.iter().filter(|a| matches!(a.role, Role::Truck | Role::SlaveMiner(_))) {
                if types.len() >= 3 { break; }
                let mc = Cell(a.cell.0);
                let mxy = (mc.x(), mc.y());
                let danger = threats.iter().any(|t| mining::miner_in_danger(
                    mining::MinerThreat { id: t.id, xy: t.xy, harms: true }, mxy));
                if (!danger && !matches!(a.role, Role::SlaveMiner(_))) || !types.insert(a.ty) { continue; }
                let Some(zone) = super::service::zone(TypeRef(a.ty)) else { continue; };
                let Ok(z) = client::get(mc, zone) else { continue; };
                if z <= 0 { continue; }
                let mut posts: Vec<((u16, u16), CellKey)> = Vec::new();
                for anchor in &anchors {
                    for r in [6i32, 9, 12] {
                        for (dx, dy) in [(r,0),(-r,0),(0,r),(0,-r),(r,r),(-r,r),(r,-r),(-r,-r)] {
                            if client::budget_left() < MIN_BUDGET + 35_000 { break; }
                            let (Ok(x), Ok(y)) = (
                                u16::try_from(i32::from(anchor.x()) + dx),
                                u16::try_from(i32::from(anchor.y()) + dy),
                            ) else { continue; };
                            let c = Cell::at(x, y);
                            if !playfield_allows(crate::adapter_facts::is_cell_in_playfield(c)) { continue; }
                            if client::get(c, Prop::Revealed) != Ok(1)
                                || client::get(c, Prop::Obstructed) != Ok(0)
                                || client::get(c, Prop::BridgeDeck) != Ok(0)
                                || client::get(c, mineral_prop()) != Ok(0)
                                || client::get(c, zone) != Ok(z)
                            { continue; }
                            if assets.iter().any(|o| {
                                let ac = Cell(o.cell.0);
                                ac.x().abs_diff(x) <= 2 && ac.y().abs_diff(y) <= 2
                            }) { continue; }
                            posts.push(((x, y), CellKey(c.0)));
                        }
                    }
                }
                posts.sort_by_key(|(xy, cell)| {
                    (xy.0.abs_diff(mxy.0).max(xy.1.abs_diff(mxy.1)), cell.0)
                });
                posts.dedup_by_key(|(_, cell)| *cell);
                for (xy, cell) in posts.into_iter().take(6) {
                    standby.push(StandbyPost { ty: a.ty, cell, xy });
                }
            }
            for a in assets.iter().filter(|a| matches!(a.role, Role::Truck | Role::SlaveMiner(_))) {
                if avoids.len() >= 2 { break; }
                let mc = Cell(a.cell.0);
                let mxy = (mc.x(), mc.y());
                if !threats.iter().any(|t| mining::miner_in_danger(
                    mining::MinerThreat { id: t.id, xy: t.xy, harms: true }, mxy))
                { continue; }
                // F13: use the shared L0 safe_miner_post ordering/radius
                // (squared distance <=64 danger, squared candidate distance
                // then cell) instead of duplicating a Chebyshev selector.
                let candidates: Vec<StandbyPost> = standby.iter().copied()
                    .filter(|p| p.ty == a.ty && p.cell.0 != a.cell.0).collect();
                let coords: Vec<(u16, u16)> = candidates.iter().map(|p| p.xy).collect();
                let threat_xy: Vec<(u16, u16)> = threats.iter().map(|t| t.xy).collect();
                let chosen = mining::safe_miner_post(mxy, &coords, &threat_xy)
                    .and_then(|xy| candidates.iter().find(|p| p.xy == xy).copied())
                    .map(|p| (p.cell, p.xy));
                let Some((cell, xy)) = chosen else { continue; };
                avoids.push(MinerAvoid {
                    tick: now,
                    miner: Identity { id: a.id, ty: a.ty },
                    from: Post { cell: a.cell, xy: mxy },
                    post: Post { cell, xy },
                });
            }
        }
        f.standby = standby;
        f.miner_avoids = avoids;
        f.slave=project_slave(me,assets,own,now,&ground,complete,&threats);
        AVOIDS.with(|c|{
            let mut c=c.borrow_mut();
            c.retain(|_,(at,_)|*at==now);
            let mut by_miner:BTreeMap<i64,Vec<MinerAvoid>>=BTreeMap::new();
            for q in f.miner_avoids.iter().copied(){
                by_miner.entry(q.miner.id.native).or_default().push(q);
            }
            for (id,v) in by_miner{c.insert(id,(now,v));}
        });
        // AP-ECO-02 raid district review witness: legal current visible cells
        // (bounded local grid around up to two ready refinery/yard anchors)
        // plus observed_weapon_ranges of visible enemies. complete=false or
        // missing cells never clear a district in Runtime.
        if let Ok((w,h))=crate::adapter_facts::map_extent(){
            let mut scan_complete=complete;
            let mut cells=Vec::new();
            'grid: for a in anchors.iter().copied().take(2){
                for dy in -10i32..=10{for dx in -10i32..=10{
                    if client::budget_left()<MIN_BUDGET+30_000{scan_complete=false;break 'grid;}
                    let (Ok(x),Ok(y))=(u16::try_from(i32::from(a.x())+dx),
                        u16::try_from(i32::from(a.y())+dy))else{continue;};
                    if x>=w||y>=h{continue;}
                    let c=Cell::at(x,y);
                    if !playfield_allows(crate::adapter_facts::is_cell_in_playfield(c)){continue;}
                    match client::get(c,Prop::Revealed){
                        Ok(1)=>cells.push((x,y)),
                        Ok(_)=>{},
                        Err(_)=>{scan_complete=false;}
                    }
                }}
            }
            cells.sort_unstable();cells.dedup();
            let mut enemies=Vec::new();
            for (ty,xy) in ground.iter().map(|c|(c.ty,c.xy))
                .chain(air.iter().map(|c|(c.ty,c.at.xy)))
                .chain(sea.iter().map(|c|(c.ty,c.xy))).take(64){
                if client::budget_left()<MIN_BUDGET+30_000{scan_complete=false;break;}
                match visible_enemy_reach_cells(ty){
                    Some(reach)=>enemies.push((xy,reach)),
                    None=>{scan_complete=false;break;}
                }
            }
            if client::budget_left()<MIN_BUDGET{scan_complete=false;}
            f.raid_review=Some(RaidReviewFrame{at:now,complete:scan_complete,
                bounds:Some((w,h)),visible_cells:cells,enemies});
        }
        let contacts_xy:Vec<(i64,(u16,u16),i64)>=ground.iter().map(|c|(c.target,c.xy,c.ty))
            .chain(air.iter().map(|c|(c.id,c.at.xy,c.ty)))
            .chain(sea.iter().map(|c|(c.id,c.xy,c.ty))).collect();
        f.yard_pack=project_yard_pack(me,assets,own,&contacts_xy,complete,now);
    }
    // Factory contact/tether ("handoff_ready"): own objects still held by a
    // factory through contact/tether are projected as exact raw producer pairs.
    if AUTONOMOUS && client::budget_left() >= MIN_BUDGET + 80_000 {
        for &(id, _) in own.iter().take(64) {
            if client::budget_left() < MIN_BUDGET + 40_000 { break; }
            let u = Techno(id.native);
            if let Ok(Some(producer)) = crate::adapter_facts::factory_handoff(u)
                && producer.0 > 0
            {
                f.handoffs.push((id.native, producer.0));
            }
        }
    }
    f.grinder=project_grinder(own,now);
    if let Some(me)=allowed_viewer() {
        if client::budget_left()>=MIN_BUDGET+120_000 {
            f.grinder_recycle=project_grinder_recycle(me,own,now);
        }
    }
    if let Some(me)=allowed_viewer() {
        if client::budget_left()>=MIN_BUDGET+120_000 {
            f.neutral_control=project_neutral_control(me,own,now);
        }
    }
    // H-09 exact net-earned observation (wallet + cumulative spending).
    // Err/Unsupported leaves None = Unknown; never derived from wallet deltas.
    if let Some(me)=allowed_viewer()
        &&client::budget_left()>=MIN_BUDGET+30_000
        &&let Ok(v)=crate::adapter_facts::earned(me)
    {
        f.earned=Some(v);
    }
    // W06-4 mobilization state/candidates at native cadence.
    if AUTONOMOUS&&now%skylyn::ra2::l0::mobilization_policy::SAMPLE_PERIOD==0
        &&client::budget_left()>=FIND_RESERVE.saturating_add(120_000)
        &&let Some(me)=allowed_viewer()
    {
        f.mobilization=super::reinforce::mobilization_frame(me,assets,now);
    }
    if let Some(me)=allowed_viewer()
        &&client::budget_left()>=MIN_BUDGET+120_000
        &&let Some(reg)=project_regional_production(me,assets,&f.handoffs,now)
    {
        f.regional_production=Some(reg);
    }
    f.ore_observations = ore_observations;
    f
}

#[cfg(test)]
mod h09_adapter_fact_tests {
    use super::*;
    #[test]
    fn ticketless_adapter_never_projects_new_slave_purchase_quotes(){
        assert!(slave_purchase_quotes_enabled(true));
        assert!(!slave_purchase_quotes_enabled(false));
    }
    #[test]
    fn repack_and_playfield_gates_are_exact_ok_and_conservative_on_err() {
        // Exact Ok(false) refuses repack regardless of legacy flag.
        assert!(!repack_allowed_from(Ok(false),true));
        assert!(repack_allowed_from(Ok(true),false));
        // Old Host/Copilot Unsupported falls back to legacy rule flag.
        assert!(repack_allowed_from(Err(Status::Unsupported),true));
        assert!(!repack_allowed_from(Err(Status::Unsupported),false));
        assert!(repack_allowed_from(Err(Status::Gone),true));
        // Playfield: exact Ok(false) is out; Ok(true) in; Err legacy cells.
        assert!(!playfield_allows(Ok(false)));
        assert!(playfield_allows(Ok(true)));
        assert!(playfield_allows(Err(Status::Unsupported)));
    }
    #[test]
    fn undeploy_origin_must_match_own_building_anchor_and_keeps_legacy_on_err(){
        let src=Cell::at(10,20);
        assert!(repack_origin_admits(Ok(Some(Cell::at(10,20))),src,true));
        assert!(repack_origin_admits(Ok(Some(Cell::at(11,21))),src,true));
        assert!(!repack_origin_admits(Ok(Some(Cell::at(12,20))),src,true));
        assert!(!repack_origin_admits(Ok(Some(Cell(0))),src,true));
        assert!(!repack_origin_admits(Ok(None),src,true));
        assert!(repack_origin_admits(Err(Status::Unsupported),src,true));
        assert!(repack_origin_admits(Err(Status::Gone),src,true));
        assert!(repack_origin_admits(Err(Status::NotFound),src,true));
        assert!(repack_origin_admits(Err(Status::Refused),src,true));
        assert!(!repack_origin_admits(Err(Status::Unsupported),src,false));
        // Large-foundation Yard origin (w>2||h>2) must be (+1,+1); small
        // foundation is the anchor; None/Err keep legacy measurement.
        assert!(foundation_origin_matches(Ok(Some(Cell::at(11,21))),(11,21)));
        assert!(!foundation_origin_matches(Ok(Some(Cell::at(10,20))),(11,21)));
        assert!(foundation_origin_matches(Ok(None),(11,21)));
        assert!(foundation_origin_matches(Err(Status::Unsupported),(11,21)));
    }
}

#[cfg(test)]
mod f13_f17_host_tests{
    use super::*;
    #[test]
    fn miner_scan_completeness_requires_complete_and_bounded_contacts(){
        assert!(miner_scan_base_complete(true,0));
        assert!(miner_scan_base_complete(true,24));
        assert!(!miner_scan_base_complete(true,25));
        assert!(!miner_scan_base_complete(false,0));
    }
    #[test]
    fn regional_scope_maps_infantry_vehicle_naval_and_rejects_other_categories(){
        assert_eq!(regional_scope_from(Category::Infantry as i64,false),Some(CommandScope::Infantry));
        assert_eq!(regional_scope_from(Category::Vehicle as i64,false),Some(CommandScope::Vehicle));
        assert_eq!(regional_scope_from(Category::Vehicle as i64,true),Some(CommandScope::Naval));
        assert_eq!(regional_scope_from(Category::Building as i64,false),None);
        assert_eq!(regional_scope_from(Category::Aircraft as i64,false),None);
    }
    #[test]
    fn pack_exit_perimeter_witness_and_row_parser_are_conservative(){
        assert!(pack_exit_perimeter_witness(None,&mut |_|false),"old Host/Unavailable keeps prior proof");
        assert!(!pack_exit_perimeter_witness(Some(&[]),&mut |_|true),"new Host with no rows cannot witness a route");
        assert!(!pack_exit_perimeter_witness(Some(&[(10,10)]),&mut |c|c==(11,11)),"no safe leg from observed perimeter");
        assert!(pack_exit_perimeter_witness(Some(&[(10,10),(12,10)]),&mut |c|c==(12,10)));
        let rows=pack_perimeter_row_cells(&[NO_HANDLE,Cell::at(10,11).0]);
        assert_eq!(rows,vec![(10,11)]);
    }
    fn rpf(raw:i64,scope:CommandScope,cell:(u16,u16))->RegionalProducerFact{
        RegionalProducerFact{id:ActorId{session:1,native:raw,incarnation:1},ty:100+raw,
            scope,cell,primary:false,selectable:true,controllable:true,
            health_permille:1000,handoff:false,same_primary_group:true}
    }
    #[test]
    fn eligible_factory_mapping_is_exact_scope_and_fails_closed(){
        let p=vec![rpf(10,CommandScope::Vehicle,(10,10)),
            rpf(11,CommandScope::Vehicle,(20,20)),
            rpf(12,CommandScope::Aircraft,(30,30))];
        let raw=|x:u16,y:u16|Cell::at(x,y).0;
        assert_eq!(eligible_factory_rows_outcome(true,true,true,
            Some(vec![raw(10,10),raw(20,20)]),&p,CommandScope::Vehicle),
            Some(vec![ActorId{session:1,native:10,incarnation:1},ActorId{session:1,native:11,incarnation:1}]));
        // Airfield anchor maps exactly for the Aircraft scope only.
        assert_eq!(eligible_factory_rows_outcome(true,true,true,Some(vec![raw(30,30)]),
            &p,CommandScope::Aircraft),Some(vec![ActorId{session:1,native:12,incarnation:1}]));
        assert!(eligible_factory_rows_outcome(true,true,true,Some(vec![raw(30,30)]),
            &p,CommandScope::Vehicle).is_none(),"airfield never maps to vehicle scope");
        assert_eq!(eligible_factory_rows_outcome(true,true,true,Some(vec![]),
            &p,CommandScope::Vehicle),Some(Vec::new()),"complete empty is distinct from Unknown");
        // Foreign/unmapped/unknown cell, duplicate row, invalid handle and ambiguity.
        assert!(eligible_factory_rows_outcome(true,true,true,Some(vec![raw(10,10),raw(99,99)]),
            &p,CommandScope::Vehicle).is_none(),"unmapped/foreign row never partial");
        assert!(eligible_factory_rows_outcome(true,true,true,Some(vec![raw(10,10),raw(10,10)]),
            &p,CommandScope::Vehicle).is_none(),"duplicate row fails closed");
        assert!(eligible_factory_rows_outcome(true,true,true,Some(vec![7]),
            &p,CommandScope::Vehicle).is_none(),"invalid cell handle fails closed");
        let mut ambiguous=p.clone();ambiguous.push(rpf(13,CommandScope::Vehicle,(10,10)));
        assert!(eligible_factory_rows_outcome(true,true,true,Some(vec![raw(10,10)]),
            &ambiguous,CommandScope::Vehicle).is_none(),"ambiguous same-cell producer fails closed");
        // Old Host/Unavailable, budget, non-visible producer, failed/truncated scan.
        assert!(eligible_factory_rows_outcome(false,true,true,Some(vec![raw(10,10)]),
            &p,CommandScope::Vehicle).is_none());
        assert!(eligible_factory_rows_outcome(true,false,true,Some(vec![raw(10,10)]),
            &p,CommandScope::Vehicle).is_none());
        assert!(eligible_factory_rows_outcome(true,true,false,Some(vec![raw(10,10)]),
            &p,CommandScope::Vehicle).is_none());
        assert!(eligible_factory_rows_outcome(true,true,true,None,
            &p,CommandScope::Vehicle).is_none(),"truncated/incomplete scan is Unknown");
    }
    #[test]
    fn yard_foreign_432_is_public_rule_only_and_old_host_keeps_unknown(){
        assert_eq!(yard_foreign_from_fact(false,Err(Status::Unsupported)),Some(None));
        assert_eq!(yard_foreign_from_fact(true,Ok(true)),Some(Some(true)));
        assert_eq!(yard_foreign_from_fact(true,Ok(false)),Some(Some(false)));
        assert_eq!(yard_foreign_from_fact(true,Err(Status::Unsupported)),None);
    }
    #[test]
    fn own_structure_latch_online_requires_both_known_positive_facts(){
        assert_eq!(own_structure_latch_online(Ok(1),Ok(0)),Some(true));
        assert_eq!(own_structure_latch_online(Ok(0),Ok(0)),Some(false),"Offline/Derelict latch is not operational");
        assert_eq!(own_structure_latch_online(Ok(1),Ok(1)),Some(false),"under construction excluded");
        assert_eq!(own_structure_latch_online(Ok(0),Ok(1)),Some(false));
        assert_eq!(own_structure_latch_online(Err(Status::Unsupported),Ok(0)),None,"old Host Online Err unknown");
        assert_eq!(own_structure_latch_online(Ok(1),Err(Status::Unsupported)),None,"unknown construction state");
        assert_eq!(own_structure_latch_online(Err(Status::Unsupported),Err(Status::Unsupported)),None);
    }
    #[test]
    fn own_operational_gate_uses_operational_reason_and_emp_temporal(){
        assert_eq!(own_operational_gate(Ok(1),Ok(0),Ok(1),Ok(0),Ok(0),Ok(0)),Some(true));
        assert_eq!(own_operational_gate(Ok(1),Ok(0),Ok(0),Ok(0),Ok(0),Ok(0)),Some(false),"Operational false known unavailable");
        assert_eq!(own_operational_gate(Ok(1),Ok(0),Ok(1),Ok(2),Ok(0),Ok(0)),Some(false),"nonzero reason rejects");
        assert_eq!(own_operational_gate(Ok(1),Ok(0),Ok(1),Ok(0),Ok(1),Ok(0)),Some(false),"EMP blocks even Operational true");
        assert_eq!(own_operational_gate(Ok(1),Ok(0),Ok(1),Ok(0),Ok(0),Ok(1)),Some(false),"Temporal blocks even Operational true");
        assert_eq!(own_operational_gate(Ok(1),Ok(0),Ok(1),Ok(0),Err(Status::Unsupported),Err(Status::Unsupported)),Some(true),"old Host EMP/Temporal fallback");
        assert_eq!(own_operational_gate(Ok(1),Ok(0),Err(Status::Unsupported),Err(Status::Unsupported),Ok(0),Ok(0)),Some(true),"old Host Operational fallback to old latch");
        assert_eq!(own_operational_gate(Ok(0),Ok(0),Ok(1),Ok(0),Ok(0),Ok(0)),Some(false),"Operational true does not widen old latch false");
        assert_eq!(own_operational_gate(Ok(1),Ok(1),Ok(1),Ok(0),Ok(0),Ok(0)),Some(false),"under construction stays excluded");
        assert!(emp_temporal_blocks(Ok(1),Err(Status::Unsupported)));
        assert!(!emp_temporal_blocks(Ok(0),Ok(0)));
        assert!(!emp_temporal_blocks(Err(Status::Unsupported),Err(Status::Unsupported)));
        assert!(actor_operational_blocked(Ok(0),Ok(0),Ok(0),Ok(0)),"unit Operational false blocks miner/slave");
        assert!(actor_operational_blocked(Ok(1),Ok(2),Ok(0),Ok(0)),"unit nonzero reason blocks");
        assert!(actor_operational_blocked(Ok(1),Ok(0),Ok(1),Ok(0)),"unit EMP blocks");
        assert!(actor_operational_blocked(Ok(1),Ok(0),Ok(0),Ok(1)),"unit Temporal blocks");
        assert!(!actor_operational_blocked(Ok(1),Ok(0),Ok(0),Ok(0)));
        assert!(!actor_operational_blocked(Err(Status::Unsupported),Err(Status::Unsupported),Ok(0),Ok(0)),"old Host unit falls back legacy gates");
        assert_eq!(operational_on_base(true,Ok(0),Ok(0),Ok(0),Ok(0)),Some(false));
        assert_eq!(operational_on_base(true,Ok(1),Ok(0),Ok(1),Ok(0)),Some(false));
        assert_eq!(operational_on_base(false,Ok(1),Ok(0),Ok(0),Ok(0)),Some(false),"base false not widened");
        assert_eq!(operational_on_base(true,Ok(1),Ok(2),Ok(0),Ok(0)),Some(false));
        assert_eq!(operational_on_base(true,Err(Status::Unsupported),Err(Status::Unsupported),Ok(0),Ok(0)),None,"old Host caller uses legacy base");
    }
}
