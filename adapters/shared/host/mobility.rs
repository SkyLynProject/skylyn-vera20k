//! M06 native projection and last-mile recheck. The policy cannot call SDK.
//! Ordinary surface ships and finite-ammo airport aircraft only. Amphibious
//! ferry movement is admitted only when every aboard actor is positively own.
use super::*;
use std::collections::BTreeSet;
/// ABI facts consumed by raw Prop ids (Host-sdk 444/446/448/449). Raw ids keep
/// this shared host module compilable against the legacy Copilot SDK pin; an
/// old Host answers Err(Unsupported), which every gate treats as fallback.
const PROP_TEMPORAL_TARGETED: Prop = Prop(444);
const PROP_EMP_ACTIVE: Prop = Prop(446);
const PROP_OPERATIONAL: Prop = Prop(448);
const PROP_OPERATIONAL_REASON: Prop = Prop(449);
use skylyn::ra2::{l0::{combat::{DirectFire,WeaponMatch},naval,siege_counter::{self,AirSortieFacts},plan_policy::BuildPlanItem as Item},
    runtime::{mobility::{self as m,Action,Choice,Contact,Convoy,Frame,Intent,Kind,Native,Pad,TargetDomain,Unit},
        front::{rotation::Post,tactical::Ring}}};
use vera20k_sdk::Layer;
use aux_production::{name,flag,integer,direct_match};

const FLOOR:i32=195_000;
const PAIRS:usize=6;
const ACTORS:usize=3;
const ACTIVE_REVIEW:usize=6;
const PINNED_REVIEW:usize=6;
use skylyn::ra2::runtime::specialist::group::{Mode as GroupMode,Plan,MANIFEST_STORAGE_CAP};
use skylyn::ra2::runtime::aux_production::Contact as SeaMemory;

/// FACTS-02: only positive own-only Ok(true)/Ok(Some(_)) excludes an own
/// unit/vehicle from Ferry/Sail/Patrol/Recover. Err/Unsupported is Unknown and
/// leaves existing gates unchanged (same conservative policy as engagement).
fn risk_state(parasite:Result<bool,vera20k_sdk::Status>,bunker:Result<Option<Techno>,vera20k_sdk::Status>)->bool{
    matches!(parasite,Ok(true))||matches!(bunker,Ok(Some(_)))
}
fn own_risk(u:Techno)->bool{
    risk_state(crate::adapter_facts::has_parasite(u),crate::adapter_facts::own_tank_bunker(u))
}
pub(super) fn post(c:Cell)->Post{Post{cell:CellKey(c.0),xy:(c.x(),c.y())}}
fn ordinary(n:&str)->Option<bool>{
    if integer(n,"TurretCount",0)?>0{return Some(false);}
    for k in ["Gunner","DeployFire","DeployToFire","IsGattling","OpenTopped","Suicide","Spawned"]{
        if flag(n,k,false)?{return Some(false);}
    }
    Some(rule(n,"Spawns")?.is_empty()&&rule(n,"DeploysInto")?.is_empty()
        &&rule(n,"Enslaves")?.is_empty()&&rule(n,"MovementRestrictedTo")?.is_empty())
}
pub(super) fn mode(ty:i64)->Option<Kind>{
    let t=TypeRef(ty);
    let cat=client::get(t,Prop::Category).ok()?;
    if cat!=Category::Vehicle as i64&&cat!=Category::Aircraft as i64{return None;}
    let n=name(ty)?;
    if !ordinary(&n)?{return None;}
    if cat==Category::Aircraft as i64&&flag(&n,"AirportBound",false)?
        &&integer(&n,"Ammo",-1)?>0&&integer(&n,"Passengers",0)?==0
        &&!flag(&n,"Carryall",false)?&& !flag(&n,"AirTransport",false)?{
        return Some(Kind::Sortie);
    }
    if cat!=Category::Vehicle as i64||!flag(&n,"Naval",false)?{return None;}
    let underwater=flag(&n,"Underwater",false)?;
    let speed=rule(&n,"SpeedType")?.to_ascii_lowercase();
    let zone=rule(&n,"MovementZone")?.to_ascii_lowercase();
    if speed=="float"&&zone=="water"&&integer(&n,"Passengers",0)?==0
        &&matches!(integer(&n,"NavalTargeting",0)?,0..=6){return Some(Kind::Sea);}
    if underwater{return None;}
    if ((speed=="floatbeach"&&zone=="waterbeach")||(speed=="amphibious"&&zone=="amphibious"))
        &&integer(&n,"Passengers",0)?>0&&rule(&n,"Primary")?.is_empty()&&rule(&n,"Secondary")?.is_empty(){
        return Some(Kind::Ferry);
    }
    None
}
/// Conservative water-viewpoint type gate: only native naval/sea or ferry
/// movement classes (float/floatbeach/amphibious with Naval) may serve as
/// an afloat viewpoint for ShoreReachBy/Zone.Water shore projection. A land or
/// generic amphibious unit merely standing on a water cell is not afloat.
fn afloat_kind(kind:Option<Kind>)->bool{matches!(kind,Some(Kind::Sea|Kind::Ferry))}
pub(super) fn afloat_viewpoint(ty:i64)->bool{afloat_kind(mode(ty))}
pub(super) fn route(ty:i64,c:Cell)->Option<(Prop,Prop,i64)>{
    let n=name(ty)?;
    let (z,p)=match (rule(&n,"MovementZone")?.to_ascii_lowercase().as_str(),
        rule(&n,"SpeedType")?.to_ascii_lowercase().as_str()){
        ("water","float")=>(Prop::Zone_Water,Prop::Passable_Float),
        ("waterbeach","floatbeach")=>(Prop::Zone_WaterBeach,Prop::Passable_FloatBeach),
        ("amphibious","amphibious")=>(Prop::Zone_Amphibious,Prop::Passable_Amphibious),
        _=>return None,
    };
    let id=client::get(c,z).ok()?;
    (id>0&&client::get(c,p)==Ok(1)&&client::get(c,Prop::BridgeDeck)==Ok(0)).then_some((z,p,id))
}

/// DR-12H-04 legal Guest-equivalent can_reach derivation.
///
/// Only public playfield geometry and own-house Revealed gates are read
/// first. Hidden/out-of-sight cells stop at Revealed or return HIDDEN from
/// the gated Passable read and stay Unknown; no hidden object/path grid is
/// queried and native can_reach/is_ground_walkable are never called here.
/// A bounded local projection plus straight corridor is queried around the
/// endpoints; unprojected cells remain Unknown, so the helper can prove a
/// positive known path or a fully closed known negative, never invent a
/// negative from a budget/fog boundary. Unsupported movement kinds return
/// Unknown and must use their own legal projection (DR-12H-07 water).
const REACH_LOCAL_RADIUS:i32=8;
const REACH_LOCAL_EACH:usize=80;
const REACH_CORRIDOR:usize=64;
const REACH_MAX_PROBES:usize=192;
pub(super) fn known_ground_reach(ty:i64,from:(u16,u16),to:(u16,u16),floor:i32)
    -> skylyn::ra2::runtime::mobility::reach::ReachResult
{
    use skylyn::ra2::runtime::mobility::reach::{KnownCell,KnownGroundMap,ReachResult,ReachUnknown,reach_known_ground};
    let Some((_zone,pass))=front::ground(TypeRef(ty))else{
        return ReachResult::Unknown(ReachUnknown::UnsupportedWorld);
    };
    if crate::adapter_facts::has_ground_grid()!=Ok(true){
        return ReachResult::Unknown(ReachUnknown::UnsupportedWorld);
    }
    let Ok(extent)=crate::adapter_facts::map_extent()
        .or_else(|_|crate::adapter_facts::ground_extent())else{
        return ReachResult::Unknown(ReachUnknown::UnsupportedWorld);
    };
    if extent.0==0||extent.1==0{return ReachResult::Unknown(ReachUnknown::InvalidExtent);}
    let mut map=KnownGroundMap::new(extent);
    let mut order=Vec::new();
    let mut seen=std::collections::BTreeSet::new();
    let mut push=|c:(u16,u16)|{if seen.insert(c){order.push(c);}};
    push(from);push(to);
    for center in [from,to]{
        let mut local=Vec::new();
        for dy in -REACH_LOCAL_RADIUS..=REACH_LOCAL_RADIUS{
            for dx in -REACH_LOCAL_RADIUS..=REACH_LOCAL_RADIUS{
                let (Ok(x),Ok(y))=(u16::try_from(i32::from(center.0)+dx),
                    u16::try_from(i32::from(center.1)+dy))else{continue;};
                local.push((x,y));
            }
        }
        local.sort_by_key(|&(x,y)|(x.abs_diff(center.0).max(y.abs_diff(center.1)),x,y));
        for cell in local.into_iter().take(REACH_LOCAL_EACH){push(cell);}
    }
    for cell in air_route(from,to).into_iter().take(REACH_CORRIDOR){push(cell);}
    drop(push);
    for cell in order.into_iter().take(REACH_MAX_PROBES){
        if client::budget_left()<floor{break;}
        let handle=Cell::at(cell.0,cell.1);
        match crate::adapter_facts::is_cell_in_playfield(handle){
            Ok(true)=>{},
            Ok(false)=>{map.mark(cell,KnownCell::Blocked);continue;},
            Err(_)=>continue,
        }
        // Own-house Revealed first: an unrevealed cell is never probed for
        // Passable/Obstructed/BridgeDeck.
        match client::get(handle,Prop::Revealed){
            Ok(1)=>{},
            _=>continue,
        }
        match client::get(handle,pass){
            Ok(1)=>{},
            Ok(0)=>{map.mark(cell,KnownCell::Blocked);continue;},
            // HIDDEN/out of current sight or unsupported => Unknown.
            _=>continue,
        }
        if client::budget_left()<floor{break;}
        // Passable succeeded, proving the cell is in current sight; these
        // current-sight obstruction facts are then legal to consume.
        match client::get(handle,Prop::Obstructed){
            Ok(0)=>{},
            Ok(1)=>{map.mark(cell,KnownCell::Blocked);continue;},
            _=>continue,
        }
        match client::get(handle,Prop::BridgeDeck){
            Ok(0)=>{map.mark(cell,KnownCell::Passable);},
            // Non-zero bridge deck/unknown bridge layer is not claimed as
            // ordinary ground passability; leave the cell Unknown.
            _=>continue,
        }
    }
    reach_known_ground(&map,from,to)
}
/// Raw StandardPlayer spatial property IDs (append-only ABI: CanReachBy=378,
/// ShoreReachBy=381). Existing SDK `seen_by(House(actor.0))` writes the same
/// raw object viewpoint as `Find::viewed_by_object(actor)` and stays
/// source-compatible with the legacy Copilot SDK pin.
const CAN_REACH_BY_PROP_ID:i32=378;
const SHORE_REACH_BY_PROP_ID:i32=381;
/// Fresh current-sight cell visibility (ABI CellVisible=403). Old Host returns
/// Unsupported/Err -> Unknown; never fall back to Revealed memory as current sight.
const CELL_VISIBLE_PROP_ID:i32=403;
fn cell_currently_visible(cell:Cell)->Option<bool>{
    match client::get(cell,Prop(CELL_VISIBLE_PROP_ID)){
        Ok(1)=>Some(true),Ok(0)=>Some(false),_=>None,
    }
}

/// Row interpretation for a one-cell spatial query: only an explicit target
/// row is a Host answer; empty/Err/unscanned/old-Host is Unknown (None),
/// never Unreachable or unsafe.
fn host_flag_row_outcome(rows:&[i64],target_raw:i64,flag:bool)->Option<bool>{
    rows.iter().any(|&raw|raw==target_raw).then_some(flag)
}
fn pair_cell_flag_query(actor:Techno,cell:(u16,u16),prop_id:i32,value:i64,floor:i32)->Option<bool>{
    if actor.0==NO_HANDLE||client::budget_left()<floor.max(FIND_RESERVE){return None;}
    let target=Cell::at(cell.0,cell.1);
    let query=Find::cells().within(target,1,1)
        .seen_by(House(actor.0))
        .where_prop(Prop(prop_id),Op::Eq,value);
    let rows=pages::<8>(query,1).complete().ok()?;
    host_flag_row_outcome(&rows,target.0,value==1)
}
/// Host static-ZoneGrid CanReachBy(378): Some(true)=Reachable, Some(false)=
/// Unreachable, None=Unknown/Unsupported/Err/unscanned/fog (old Host or no
/// zone grid/viewpoint). One-cell bounded query only; hidden entities cannot
/// alter the static ZoneGrid result and no entity occupancy is read.
pub(super) fn host_can_reach_by(actor:Techno,target:(u16,u16),floor:i32)->Option<bool>{
    if pair_cell_flag_query(actor,target,CAN_REACH_BY_PROP_ID,1,floor)==Some(true){return Some(true);}
    if pair_cell_flag_query(actor,target,CAN_REACH_BY_PROP_ID,0,floor)==Some(false){return Some(false);}
    None
}
/// Fuse Host CanReachBy with the legal Guest known-ground derivation:
/// Host 1/0 is authoritative; Host Unknown (old Host, Unsupported, Err,
/// fog, bounded scan uncovered) falls back to Guest; both Unknown stays
/// Unknown. Host-only Reachable carries an empty path (no fabricated route).
pub(super) fn known_ground_reach_with_host(actor:Techno,ty:i64,from:(u16,u16),to:(u16,u16),floor:i32)
    -> skylyn::ra2::runtime::mobility::reach::ReachResult
{
    use skylyn::ra2::runtime::mobility::reach::{ReachResult,ReachUnknown,fuse_host_reach};
    let host=host_can_reach_by(actor,to,floor);
    if host==Some(false){
        return fuse_host_reach(Some(false),ReachResult::Unknown(ReachUnknown::UnsupportedWorld));
    }
    let guest=known_ground_reach(ty,from,to,floor);
    fuse_host_reach(host,guest)
}

/// Fresh-visible known open-water post cell. CellVisible(403) must answer
/// current sight: false skips the cell (never a post/safe), Unsupported/Err
/// is Unknown. Passable_Float/BridgeDeck are read only after fresh visibility;
/// BridgeDeck nonzero is visibly not open water.
fn known_open_water(cell:(u16,u16),floor:i32)->Option<bool>{
    if client::budget_left()<floor{return None;}
    let handle=Cell::at(cell.0,cell.1);
    match crate::adapter_facts::is_cell_in_playfield(handle){
        Ok(true)=>{},
        Ok(false)=>return Some(false),
        Err(_)=>return None,
    }
    match cell_currently_visible(handle){
        Some(true)=>{},
        Some(false)=>return Some(false),
        None=>return None,
    }
    match client::get(handle,Prop::Passable_Float){
        Ok(1)=>{},
        Ok(0)=>return Some(false),
        _=>return None,
    }
    match client::get(handle,Prop::BridgeDeck){
        Ok(0)=>Some(true),
        Ok(_)=>Some(false),
        Err(_)=>None,
    }
}
fn actor_water_zone(actor:Techno)->Option<i64>{
    let at=Cell(client::get(actor,Prop::Cell).ok()?);
    if at.0==NO_HANDLE{return None;}
    client::get(at,Prop::Zone_Water).ok().filter(|&z|z>0)
}
/// DECISION W13 shore connectivity precedence:
/// - Host explicit ShoreReachBy=1 is positive (Some(true));
/// - Host explicit ShoreReachBy=0 wins over visible ring posts and is a refusal
///   only for a complete local survey (Some(false)); incomplete stays Unknown;
/// - old Host/Unsupported (neither 1 nor 0): same-zone visible open-water ring
///   posts are the legacy positive witness (Some(true)); empty/unsupported
///   stays Unknown so legacy risk_clear best_step fallback remains available.
/// Never fake Some(false) from Unknown/unscanned/fog/budget.
fn shore_front_connected(host_true:bool,host_false:bool,posts_nonempty:bool,surveyed:bool)->Option<bool>{
    if host_true{return Some(true);}
    if host_false{return surveyed.then_some(false);}
    if posts_nonempty{return Some(true);}
    None
}
/// DECISION W13 Ferry post selection: a complete positive Safe survey may use
/// ONLY the validated safe shore step; Safe + safe_step=None withholds rather
/// than silently falling back to a generic risk_clear best_step. Unsafe
/// withholds; only Unknown (old Host/unsupported/incomplete survey) keeps the
/// legacy risk_clear best_step admission path.
fn ferry_shore_post(approach:skylyn::ra2::runtime::mobility::shore::ShoreApproach,
    safe_step:Option<Post>,legacy_fallback:Option<Post>)->Option<Post>{
    use skylyn::ra2::runtime::mobility::shore::ShoreApproach;
    match approach{
        ShoreApproach::Safe(_)=>safe_step,
        ShoreApproach::Unsafe=>None,
        ShoreApproach::Unknown=>legacy_fallback,
    }
}
/// DR-12H-07 legal W13 shore-post projection for one own afloat actor as
/// viewpoint. Uses Host ShoreReachBy(381) as a positive-only front witness
/// plus public static Water zone equality and currently known visible open-
/// water cells in the bounded native long-shore ring. Unknown/Unsupported/
/// unscanned/fog cells never become negative connectivity or a safe post;
/// `safe_posts` additionally requires `hazards` (visible threat envelopes).
pub(super) fn legal_shore_projection(me:House,actor:ActorId,actor_ty:i64,front:Post,
    hazards:Option<&[(Post,i32)]>,floor:i32)
    -> skylyn::ra2::runtime::mobility::shore::ShorePostProjection
{
    legal_shore_projection_inner(me,actor,actor_ty,front,hazards,floor)
}
/// Same legal shore projection for a raw own actor handle (e.g. maritime
/// procurement rows only carry native+type); identity is metadata only and
/// every owner/type/health/OnMap fact is still re-read by the projection.
pub(super) fn legal_shore_projection_handle(me:House,actor_native:i64,actor_ty:i64,front:Post,
    hazards:Option<&[(Post,i32)]>,floor:i32)
    -> skylyn::ra2::runtime::mobility::shore::ShorePostProjection
{
    legal_shore_projection_inner(me,ActorId{session:0,native:actor_native,incarnation:0},
        actor_ty,front,hazards,floor)
}
fn legal_shore_projection_inner(me:House,actor:ActorId,actor_ty:i64,front:Post,
    hazards:Option<&[(Post,i32)]>,floor:i32)
    -> skylyn::ra2::runtime::mobility::shore::ShorePostProjection
{
    use skylyn::ra2::runtime::mobility::shore::{ShorePostProjection,shore_post_candidates};
    let mut out=ShorePostProjection{actor,front,water_zone:None,front_connected:None,
        posts:Vec::new(),safe_posts:Vec::new(),hazards_checked:false,complete:false};
    let techno=Techno(actor.native);
    if client::budget_left()<floor||techno.0==NO_HANDLE{return out;}
    // Defense-in-depth: no land/generic unit merely standing on water can be
    // an afloat ShoreReachBy/Zone.Water viewpoint, even for direct callers.
    if !afloat_viewpoint(actor_ty){return out;}
    let front_handle=Cell::at(front.xy.0,front.xy.1);
    if front.cell.0!=front_handle.0||crate::adapter_facts::is_cell_in_playfield(front_handle)!=Ok(true)
        ||cell_currently_visible(front_handle)!=Some(true){return out;}
    if client::get(techno,Prop::Owner)!=Ok(me.0)||client::get(techno,Prop::OnMap)!=Ok(1)
        ||client::get(techno,Prop::Type)!=Ok(actor_ty)
        ||!client::get(techno,Prop::HealthPercent).is_ok_and(|h|h>0){return out;}
    let actor_cell=match client::get(techno,Prop::Cell){Ok(raw)=>Cell(raw),_=>return out};
    if actor_cell.0==NO_HANDLE||cell_currently_visible(actor_cell)!=Some(true){return out;}
    let host_front_true=pair_cell_flag_query(techno,front.xy,SHORE_REACH_BY_PROP_ID,1,floor)==Some(true);
    let host_front_false=if host_front_true{false}else{pair_cell_flag_query(techno,front.xy,SHORE_REACH_BY_PROP_ID,0,floor)==Some(false)};
    let zone=actor_water_zone(techno);
    out.water_zone=zone;
    let mut unknown=false;
    let mut budget=false;
    if let Some(zone)=zone{
        for (x,y) in shore_post_candidates(front.xy){
            if client::budget_left()<floor{budget=true;break;}
            let handle=Cell::at(x,y);
            match cell_currently_visible(handle){
                Some(true)=>{},
                Some(false)=>continue,
                None=>{unknown=true;continue;}
            }
            match known_open_water((x,y),floor){
                Some(true)=>{},
                Some(false)=>continue,
                None=>{unknown=true;continue;}
            }
            let z=match client::get(handle,Prop::Zone_Water){Ok(z)=>z,Err(_)=>{unknown=true;continue;}};
            if z>0&&z==zone{out.posts.push(Post{cell:CellKey(handle.0),xy:(x,y)});}
        }
    }else{unknown=true;}
    let surveyed=!unknown&&!budget&&zone.is_some();
    out.front_connected=shore_front_connected(host_front_true,host_front_false,!out.posts.is_empty(),surveyed);
    if let Some(h)=hazards{
        out.hazards_checked=true;
        out.safe_posts=out.posts.iter().copied().filter(|p|risk_clear(*p,*p,h)).collect();
    }
    out.complete=!unknown&&!budget&&hazards.is_some()&&zone.is_some();
    out
}
pub(super) fn read_native(u:Techno,ty:i64,kind:Kind,at:Post)->Option<Native>{
    if client::get(u,Prop::OnMap)!=Ok(1)||client::get(u,Prop::Transport)!=Ok(NO_HANDLE)
        ||client::get(u,Prop::Parasite)!=Ok(NO_HANDLE)||client::get(u,Prop::Deployed)!=Ok(0)
        ||client::get(u,Prop::OnBridge)!=Ok(0)||!unselected(u){return None;}
    let mission=client::get(u,Prop::Mission).ok()?;
    let intent=if idle(u){Intent::Idle}else if mission==Mission::Attack as i64{Intent::Attack}
        else if mission==Mission::Move as i64{Intent::Move}
        else if [Mission::Enter as i64,Mission::Return as i64].contains(&mission){Intent::Return}
        else{Intent::Other};
    let layer=client::get(u,Prop::Layer).ok()?;
    let landed=[Layer::Ground as i64,Layer::Surface as i64].contains(&layer);
    let n=name(ty)?;
    let capacity=if kind==Kind::Sortie{i64::from(integer(&n,"Ammo",-1)?)}else{0};
    let ammo=if kind==Kind::Sortie{client::get(u,Prop::Ammo).ok()?}else{0};
    let hp=client::get(u,Prop::HealthPercent).ok()?;
    let passengers=client::get(u,Prop::PassengerCount).ok()?;
    // F31: `Native.ready` is retained as legacy field name only. It is false
    // only on a positively known legacy block (rearm timer running, finite
    // ammo empty/invalid, or module-only DisableWeapons nonzero); effective
    // readiness (EMP/offline/Gattling/Ares-Phobos AttachEffect/range) is
    // Unknown and never asserted from legacy props. Native admission/fire
    // error remains final; future Host readiness interface drains this.
    let ready=!engagement::legacy_weapon_blocked(u);
    Some(Native{intent,target:client::get(u,Prop::Target).ok()?,destination:client::get(u,Prop::Destination).ok()?,
        landed,ammo,capacity,ready,hp:u16::try_from(hp).ok()?,
        passengers,zone:if kind==Kind::Sortie{0}else{route(ty,Cell(at.cell.0)).map_or(0,|(_,_,z)|z)}})
}
// Only rule-known real docks on own ready airfields. Distance is proximity,
// not free-pad reservation; native aircraft mission owns recovery/rearm.
fn compatible_dock(ty:i64,pad_ty:i64)->Option<bool>{
    let n=name(ty)?;
    let docks=rule(&n,"Dock")?;
    let building=name(pad_ty)?;
    Some(!docks.is_empty()&&docks.split(',').any(|s|s.trim().eq_ignore_ascii_case(&building))
        &&integer(&building,"NumberOfDocks",1)?>0)
}
/// H-09 exact own-sortie dock fact. Ok(Some(pad)) must resolve to a current
/// ready own Aircraft building and be Online; Ok(None) is no compatible dock;
/// Err(Unsupported/Hidden) is Unknown and is never treated as a safe dock.
fn exact_dock(u:Techno,ty:i64,assets:&[Asset],landed_at:Option<Post>)->Option<Pad>{
    let dock=crate::adapter_facts::own_air_sortie_dock(u).ok().flatten()?;
    let raw=dock.0;
    let asset=assets.iter().find(|a|a.id.native==raw&&a.ready&&a.role==Role::Building(Item::Aircraft))?;
    let t=Techno(raw);
    // Structure-latch gate for an own ready airfield; `Online` is not a proof
    // of individual Deactivation/PoweredBy or free dock service slot.
    if client::get(t,Prop::OnMap)!=Ok(1)||own_structure_operational(t)!=Some(true){return None;}
    let cell=Cell(client::get(t,Prop::Cell).ok()?);
    if cell.0==NO_HANDLE{return None;}
    let at=post(cell);
    if let Some(pos)=landed_at && m::distance(at,pos)>4{return None;}
    if compatible_dock(ty,asset.ty)!=Some(true){return None;}
    Some(Pad{id:asset.id,ty:asset.ty,at})
}
/// Every raster sample on an air leg must be positively revealed and
/// accessible to Winged movement. Ground obstruction is irrelevant to flight.
/// The raster route is reviewed as an observed prefix through the shared L0
/// `counter_prefix_safe` (self-steps ignored, any veto rejects the route).
fn air_route(from:(u16,u16),to:(u16,u16))->Vec<(u16,u16)>{
    let (mut x,mut y)=(i32::from(from.0),i32::from(from.1));
    let (gx,gy)=(i32::from(to.0),i32::from(to.1));
    let dx=(gx-x).abs();let dy=-(gy-y).abs();
    let sx=(gx-x).signum();let sy=(gy-y).signum();let mut err=dx+dy;
    let mut route=Vec::new();
    loop{
        if x==gx&&y==gy{break;}
        let e=2*err;if e>=dy{err+=dy;x+=sx;}if e<=dx{err+=dx;y+=sy;}
        let (Ok(cx),Ok(cy))=(u16::try_from(x),u16::try_from(y))else{break;};
        route.push((cx,cy));
    }
    route
}
fn air_leg_known(from:Post,to:Post,floor:i32)->bool{
    if m::distance(from,to)>48{return false;}
    let sample=|(x,y):(u16,u16)|{
        if client::budget_left()<floor{return false;}
        let cell=Cell::at(x,y);
        // H-09 public playfield boundary, not a path-reachability substitute.
        if crate::adapter_facts::is_cell_in_playfield(cell)!=Ok(true){return false;}
        client::get(cell,Prop::Revealed)==Ok(1)&&client::get(cell,Prop::Passable_Winged)==Ok(1)
    };
    if !sample(from.xy){return false;}
    let route=air_route(from.xy,to.xy);
    siege_counter::counter_prefix_safe(from.xy,&route,|_,next|sample(next))
}
// Native PassengerCount counts objects, not occupied size slots.
// A manifest must contain distinct object handles, even if type IDs differ.
/// L0 surveyed air corridor over host-visible/revealed cells only. The
/// stricter every-cell `air_leg_known` remains the admission gate; this L0
/// check is consumed alongside it so W13 air sortie/return policy is live.
fn surveyed_leg(from:Post,to:Post)->bool{
    siege_counter::surveyed_air_leg(from.xy,to.xy,|(x,y)|{
        crate::adapter_facts::is_cell_in_playfield(Cell::at(x,y))==Ok(true)
    },|(x,y)|{
        client::budget_left()>=FLOOR&&client::get(Cell::at(x,y),Prop::Revealed)==Ok(1)
            &&client::get(Cell::at(x,y),Prop::Passable_Winged)==Ok(1)
    })
}
fn surveyed_target(target:Post,frame:&Frame)->bool{
    siege_counter::surveyed_air_target(target.xy,
        |(x,y)|frame.contacts.iter().any(|c|c.at.xy==(x,y)),
        |(x,y)|crate::adapter_facts::is_cell_in_playfield(Cell::at(x,y))==Ok(true),
        |(x,y)|client::budget_left()>=FLOOR&&client::get(Cell::at(x,y),Prop::Revealed)==Ok(1))
}
fn known_water_cell(c:(u16,u16),floor:i32)->bool{
    if client::budget_left()<floor{return false;}
    let cell=Cell::at(c.0,c.1);
    if crate::adapter_facts::is_cell_in_playfield(cell)!=Ok(true){return false;}
    client::get(cell,Prop::Revealed)==Ok(1)&&client::get(cell,Prop::Passable_Float)==Ok(1)
        &&client::get(cell,Prop::BridgeDeck)==Ok(0)
}
/// Rule-projected ground-fire reach (cells) of a visible enemy building for
/// the W13 shore-support demand policy. Only public rule facts; missing or
/// unmodeled weapon/projectile facts do not create a battery.
fn battery_weapon_reach(n:&str)->i32{
    let mut best=0;
    for rank in [0i64,2]{for slot in 0..2{
        let Some(g)=gun(n,slot,rank)else{continue;};
        if g.is_empty()||flag(&g,"NeverUse",false)!=Some(false){continue;}
        let Some(w)=aux_production::weapon(&g)else{continue;};
        let Ok(range)=client::get(w,Prop::Range)else{continue;};
        if range<=0||client::get(w,Prop::Damage).ok().unwrap_or(0)<=0{continue;}
        let Some(proj)=rule(&g,"Projectile")else{continue;};
        if proj.is_empty()||proj.eq_ignore_ascii_case("none"){continue;}
        if flag(&proj,"AG",true)!=Some(true){continue;}
        best=best.max(i32::try_from(range).unwrap_or(0).saturating_add(255)/256);
    }}
    best
}
/// W13 shore support: visible operational dangerous coastal batteries near
/// the current theater/joint push target, with a revealed floatable water
/// shore post. Own control/clearance/near-army facts are not present in the
/// mobility frame; absent facts stay false (see 12H-HOOKS W13-2).
/// Visible enemy shore-battery threat: own-only `Online` must not be read on
/// a foreign building. Only an explicitly under-construction structure is
/// excluded; Err/Unsupported/hidden operational facts keep the battery as a
/// possible threat (conservative, never a launch/action permission).
/// Own structure latch gate: `Online==1` and UnderConstruction==0 must both
/// be positively observed. Offline/Derelict both fail; old Host/Unsupported
/// Online or unknown construction state is None and never promoted to a dock.
fn own_structure_latch_online(online:Result<i64,Status>,uc:Result<i64,Status>)->Option<bool>{
    let online=match online{Ok(1)=>Some(true),Ok(_)=>Some(false),Err(_)=>None};
    let building=match uc{Ok(0)=>Some(false),Ok(_)=>Some(true),Err(_)=>None};
    match (online,building){
        (Some(true),Some(false))=>Some(true),
        (Some(false),_)=>Some(false),
        (_,Some(true))=>Some(false),
        _=>None,
    }
}
/// Own operational gate: Operational/OperationalReason own exact facts take
/// priority; EMP/Temporal block actions even when Operational true (Operational
/// excludes those transient states). Operational false is known unavailable;
/// true still requires the old structure latch/UnderConstruction gate (never
/// widens it); old Host/Unsupported Operational Err falls back to old latch.
fn own_operational_gate(online:Result<i64,Status>,uc:Result<i64,Status>,
    operational:Result<i64,Status>,reason:Result<i64,Status>,
    emp:Result<i64,Status>,temporal:Result<i64,Status>)->Option<bool>{
    if matches!(emp,Ok(v) if v!=0)||matches!(temporal,Ok(v) if v!=0){return Some(false);}
    let base=own_structure_latch_online(online,uc);
    match operational{
        Ok(0)=>Some(false),
        Ok(_)=>match reason{
            Ok(v) if v!=0=>Some(false),
            _=>base,
        },
        Err(_)=>base,
    }
}
fn own_structure_operational(t:Techno)->Option<bool>{
    own_operational_gate(client::get(t,Prop::Online),client::get(t,Prop::UnderConstruction),
        client::get(t,PROP_OPERATIONAL),client::get(t,PROP_OPERATIONAL_REASON),
        client::get(t,PROP_EMP_ACTIVE),client::get(t,PROP_TEMPORAL_TARGETED))
}
/// Unit actor (own/visible facts) operational block: Operational false or
/// nonzero OperationalReason (own-only exact) is known unavailable; EMP or
/// Temporal active blocks even when Operational true. Err/old Host falls back
/// to legacy gates (None/Unsupported is not a new refusal or permission).
fn actor_operational_blocked(operational:Result<i64,Status>,reason:Result<i64,Status>,
    emp:Result<i64,Status>,temporal:Result<i64,Status>)->bool{
    if matches!(emp,Ok(v) if v!=0)||matches!(temporal,Ok(v) if v!=0){return true;}
    match operational{
        Ok(0)=>true,
        Ok(_)=>matches!(reason,Ok(v) if v!=0),
        Err(_)=>false, // old Host fallback
    }
}
fn own_actor_operational_blocked(u:Techno)->bool{
    actor_operational_blocked(client::get(u,PROP_OPERATIONAL),client::get(u,PROP_OPERATIONAL_REASON),
        client::get(u,PROP_EMP_ACTIVE),client::get(u,PROP_TEMPORAL_TARGETED))
}
/// F32 movement-status read for an own/visible actor only: raw ABI 446/444/448
/// (never OperationalReason; foreign never reaches choices(), and only the
/// visible bools would be read). Delegates the exact decision to Front's
/// runtime helper `movement::movement_status_withholds`; Err/Unsupported/
/// HIDDEN maps to None so an old Host keeps every legacy gate unchanged.
/// Operational==true is NOT treated as complete effective capability; it only
/// fails to withhold by itself and existing admissibility gates still apply.
fn movement_status_bool(r:Result<i64,Status>)->Option<bool>{match r{Ok(0)=>Some(false),Ok(1)=>Some(true),_=>None}}
fn movement_status_withheld_reads(emp_active:Result<i64,Status>,
    temporal_targeted:Result<i64,Status>,operational:Result<i64,Status>)->bool{
    m::movement_status_withholds(movement_status_bool(emp_active),
        movement_status_bool(temporal_targeted),movement_status_bool(operational))
}
fn movement_status_withheld(u:Techno)->bool{
    movement_status_withheld_reads(client::get(u,PROP_EMP_ACTIVE),
        client::get(u,PROP_TEMPORAL_TARGETED),client::get(u,PROP_OPERATIONAL))
}
/// F32 choices gate: withheld actors produce no Choice for any Sea/Sortie/Ferry
/// action (including Fire, matching runtime movement_status_withholds docs and
/// admit's early status refusal); non-withheld choices (including Fire) are
/// returned unchanged. Units stay in frame.units and no safety plan/event is
/// altered; active-duty units already had no choices under admissible().
fn withheld_movement_choices(withheld:bool,choices:Vec<Choice>)->Vec<Choice>{
    if withheld{Vec::new()}else{choices}
}
fn foreign_structure_threat_possible(under_construction:Result<i64,Status>,
    operational:Result<i64,Status>)->bool{
    if matches!(under_construction,Ok(v) if v!=0){return false;}
    match operational{Ok(0)=>false,Ok(_)=>true,Err(_)=>true}
}
fn shore_priority_targets(me:House,frame:&Frame,focus:Option<(i64,i64)>)->Vec<u64>{
    let Some(push)=focus.and_then(|(id,ty)|frame.contacts.iter().find(|c|
        c.id==id&&c.ty==ty&&c.domain==TargetDomain::Land).map(|c|c.at.xy))else{return vec![];};
    // Own afloat viewpoint for legal ShoreReachBy/Zone.Water shore-post witness.
    let afloat=frame.units.iter().find(|u|u.kind==Kind::Sea)
        .or_else(||frame.units.iter().find(|u|u.kind==Kind::Ferry));
    let threats=afloat.and_then(|u|hazards(frame,u.ty,u.kind));
    let mut rows=Vec::new();
    for c in frame.contacts.iter().filter(|c|c.domain==TargetDomain::Land).take(8){
        if client::budget_left()<FLOOR{break;}
        if client::get(TypeRef(c.ty),Prop::Category)!=Ok(Category::Building as i64){continue;}
        let Some(n)=name(c.ty)else{continue;};
        let reach=battery_weapon_reach(&n);
        if reach<7{continue;}
        let t=Techno(c.id);
        let operational=foreign_structure_threat_possible(client::get(t,Prop::UnderConstruction),
            client::get(t,PROP_OPERATIONAL));
        let has_shore_post=afloat.zip(threats.as_deref()).is_some_and(|(u,h)|
            legal_shore_projection(me,u.id,u.ty,c.at,Some(h),FLOOR+40_000).legal_positive());
        let Ok(entity)=u64::try_from(c.id)else{continue;};
        rows.push(naval::ShoreSupportFacts{entity,cell:c.at.xy,control:false,clearance:false,
            dangerous_battery:true,operational,invulnerable:false,capture_prize:false,
            near_land_combat:false,has_shore_post});
    }
    // Locality witness uses the currently projected visible land fronts,
    // not an empty placeholder: nearby batteries/clearance remain local.
    let fronts:Vec<((u16,u16))>=frame.contacts.iter().filter(|c|c.domain==TargetDomain::Land)
        .map(|c|c.at.xy).take(16).collect();
    naval::select_shore_support(&fronts,Some(push),&rows)
}
/// Rule-only matching sea weapon output used by the W13 search policy. It
/// never reads a remembered/raw enemy handle. Missing/unmodeled rules stay
/// None so the contact is not searchable through a guessed weapon.
fn search_fire(unit_ty:i64,target_ty:i64,rank:i64)->Option<u64>{
    let n=name(unit_ty)?;let t=name(target_ty)?;
    let Some(slot)=aux_production::naval_slot(&n,&t)? else{return Some(0);};
    if flag(&n,"Gunner",false)?&&slot!=0{return Some(0);}
    let gun=gun(&n,slot,rank)?;
    if gun.is_empty()||flag(&gun,"NeverUse",false)?{return Some(0);}
    match direct_match(&gun,target_ty,false)?{
        WeaponMatch::Direct(f)=>Some(f.output90_milli),
        WeaponMatch::Incompatible=>Some(0),
        WeaponMatch::Unmodeled(_)=>None,
    }
}
/// Dynamic manifest capacity from native `Passengers=` rules, capped by the
/// same 16-entry storage bound Specialist uses. Unknown/unreadable rules fall
/// back to the storage bound rather than rejecting a valid >8 native manifest.
fn manifest_capacity_limit(passengers:Option<i32>)->i64{
    match passengers{
        Some(p) if p>0=>i64::from(p.min(MANIFEST_STORAGE_CAP as i32)),
        Some(_)=>0,
        None=>MANIFEST_STORAGE_CAP as i64,
    }
}
fn carrier_passengers_rule(u:Techno)->Option<i32>{
    let ty=client::get(u,Prop::Type).ok()?;
    let n=name(ty)?;
    integer(&n,"Passengers",0)
}
fn manifest_shape_with_capacity(carrier:i64,count:i64,cargo:&[(i64,i64)],capacity:usize)->bool{
    let cap=capacity.min(MANIFEST_STORAGE_CAP) as i64;
    (1..=cap).contains(&count)&&cargo.len()==count as usize
        &&cargo.iter().enumerate().all(|(i,&(raw,ty))|
            raw!=NO_HANDLE&&raw!=carrier&&ty!=NO_HANDLE
                &&!cargo[..i].iter().any(|&(prior,_)|prior==raw))
}
fn manifest_shape(carrier:i64,count:i64,cargo:&[(i64,i64)])->bool{
    manifest_shape_with_capacity(carrier,count,cargo,MANIFEST_STORAGE_CAP)
}
pub(super) fn exact_cargo(me:House,grant:Delegation,u:Techno,count:i64)->Option<Vec<(i64,i64)>>{
    let capacity=manifest_capacity_limit(carrier_passengers_rule(u));
    if !(1..=capacity).contains(&count)||count>MANIFEST_STORAGE_CAP as i64||client::budget_left()<FIND_RESERVE
        ||client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1)
        ||client::get(u,Prop::PassengerCount)!=Ok(count){return None;}
    // Use own-only query, including off-map rows. A missing/filtered native
    // passenger enumeration is not proof of empty or transferable cargo.
    let scan=pages::<16>(Find::objects().owned_by(me).where_prop(Prop::Transport,Op::Eq,u.0),1);
    let rows=scan.complete().ok()?;
    if rows.len()!=count as usize{return None;}
    let mut cargo=Vec::new();
    for raw in rows{
        if client::budget_left()<MIN_BUDGET+10_000{return None;}
        let p=Techno(raw);
        if raw==u.0||client::get(p,Prop::Owner)!=Ok(me.0)||client::get(p,Prop::Transport)!=Ok(u.0)
            ||client::get(p,Prop::OnMap)!=Ok(0)||!client::get(p,Prop::HealthPercent).is_ok_and(|h|h>0)
            ||!grant.allows_entity(Domain::Forces,grouped(p)){return None;}
        cargo.push((raw,client::get(p,Prop::Type).ok()?));
    }
    cargo.sort_unstable();
    (manifest_shape_with_capacity(u.0,count,&cargo,capacity as usize)
        &&client::get(u,Prop::PassengerCount)==Ok(count)).then_some(cargo)
}
// Last-mile exact counts and every observed aboard handle are re-read;
 // no second expensive Find or guessed enumeration at the writer.
pub(super) fn cargo_matches(me:House,grant:Delegation,u:Techno,count:i64,cargo:&[(i64,i64)])->bool{
    let capacity=manifest_capacity_limit(carrier_passengers_rule(u));
    manifest_shape_with_capacity(u.0,count,cargo,capacity as usize)
        &&client::get(u,Prop::Owner)==Ok(me.0)&&client::get(u,Prop::OnMap)==Ok(1)
        &&client::get(u,Prop::PassengerCount)==Ok(count)
        &&cargo.iter().all(|&(raw,ty)|{
            if client::budget_left()<MIN_BUDGET+10_000{return false;}
            let p=Techno(raw);
            raw!=u.0&&client::get(p,Prop::Owner)==Ok(me.0)&&client::get(p,Prop::Type)==Ok(ty)
                &&client::get(p,Prop::Transport)==Ok(u.0)&&client::get(p,Prop::OnMap)==Ok(0)
                &&client::get(p,Prop::HealthPercent).is_ok_and(|h|h>0)
                &&grant.allows_entity(Domain::Forces,grouped(p))
        })
}
fn ring(f:DirectFire)->Ring{Ring{minimum:f.minimum_range_leptons,maximum:f.range_leptons,
    volley:f.volley_milli,rate90:f.output90_milli}}
fn gun(n:&str,slot:usize,rank:i64)->Option<String>{
    let base=if slot==0{"Primary"}else{"Secondary"};
    if rank==2{
        let e=rule(n,&format!("Elite{base}"))?;
        if !e.is_empty(){return Some(e);}
    }
    rule(n,base)
}
fn fire(u:Techno,ty:i64,kind:Kind,c:Contact)->Option<Ring>{
    let n=name(ty)?;
    let t=name(c.ty)?;
    if c.domain==TargetDomain::Air||flag(&t,"JumpJet",false)?||flag(&t,"BalloonHover",false)?{return None;}
    if flag(&t,"Underwater",false)?&&(kind!=Kind::Sea||c.domain!=TargetDomain::Sea
        ||!matches!(integer(&n,"NavalTargeting",0)?,1|2)){return None;}
    if c.domain==TargetDomain::Sea&&(!rule(&t,"SpeedType")?.eq_ignore_ascii_case("Float")
        ||client::get(Techno(c.id),Prop::OnBridge)!=Ok(0)){return None;}
    if c.domain==TargetDomain::Land&&(!engagement::type_ground(c.ty,c.building)?
        ||client::get(Techno(c.id),Prop::OnBridge)!=Ok(0)){return None;}
    if kind==Kind::Sea&&c.domain==TargetDomain::Sea{
        let cell=Cell(client::get(u,Prop::Cell).ok()?);
        let (zone,pass,id)=route(ty,cell)?;
        let target_cell=Cell(c.at.cell.0);
        if client::get(target_cell,zone)!=Ok(id)||client::get(target_cell,pass)!=Ok(1){return None;}
    }
    let rank=client::get(u,Prop::Rank).ok()?;
    if !matches!(rank,0..=2){return None;}
    let slot=if kind==Kind::Sea{
        aux_production::naval_slot(&n,&t)??
    }else{
        // Fixed-wing alternate modes are deferred; only an ordinary single
        // attack gun is admitted, not a mixed AA/AG or special mode guess.
        if !gun(&n,1,rank)?.is_empty(){return None;}0
    };
    let WeaponMatch::Direct(f)=direct_match(&gun(&n,slot,rank)?,c.ty,false)? else{return None;};
    // F31: legacy WeaponRangeMultiplier/Extra are module-only effective_stat
    // values and omit crate/AttachEffect/per-weapon range; use authored base
    // ring until complete effective range contract lands (HOOK-F31-EFFECTIVE-RANGE).
    engagement::adjusted(ring(f),engagement::base_range_mods(),false)
}
pub(super) fn danger(c:Contact,own:i64,airborne:bool)->Option<i32>{
    let n=name(c.ty)?;
    if !ordinary(&n)?||integer(&n,"Passengers",0)?>0||integer(&n,"MaxNumberOccupants",0)?>0
        ||flag(&n,"CanBeOccupied",false)?||flag(&n,"C4",false)?
        ||!rule(&n,"SuperWeapon")?.is_empty()||!rule(&n,"SuperWeapon2")?.is_empty(){return None;}
    let mut radius=0;
    // Foreign rank and live range modifiers cannot be read. Union of both
    // ordinary static ranks/slots, with additional margin, not a fire oracle.
    for rank in [0,2]{for slot in [0,1]{
        let w=gun(&n,slot,rank)?;
        if w.is_empty(){continue;}
        match direct_match(&w,own,airborne)?{
            WeaponMatch::Direct(f)=>radius=radius.max(ring(f).threat_reach().saturating_add(4)),
            WeaponMatch::Incompatible=>{},
            WeaponMatch::Unmodeled(_)=>return None,
        }
    }}
    Some(radius)
}
fn hazards(frame:&Frame,ty:i64,kind:Kind)->Option<Vec<(Post,i32)>>{
    if !frame.complete{return None;}
    let mut out=Vec::new();
    for &c in &frame.contacts{
        if client::budget_left()<FLOOR{return None;}
        let r=danger(c,ty,kind==Kind::Sortie)?;
        if r>0{out.push((c.at,r));}
    }
    Some(out)
}
pub(super) fn risk_clear(from:Post,to:Post,h:&[(Post,i32)])->bool{
    !h.iter().any(|&(p,r)|m::intersects(from,to,p,r))
}
pub(super) fn best_step(ty:i64,from:Post,goal:Post,desired:Option<Ring>,h:&[(Post,i32)])->Option<Post>{
    let facts=route(ty,Cell(from.cell.0))?;
    let mut memo=BTreeMap::new();
    let mut best=None;
    for len in [4i32,2,1]{for (dx,dy) in [(0,-1),(-1,0),(1,0),(0,1),(-1,-1),(1,-1),(-1,1),(1,1)]{
        if client::budget_left()<FLOOR{return best.map(|(_,p)|p);}
        let (Ok(x),Ok(y))=(u16::try_from(i32::from(from.xy.0)+len*dx),
            u16::try_from(i32::from(from.xy.1)+len*dy))else{continue;};
        let p=post(Cell::at(x,y));
        let d=m::distance(p,goal);
        if d>=m::distance(from,goal)||!risk_clear(from,p,h)
            ||!engagement::clear_segment(facts,Cell(from.cell.0),Cell(p.cell.0),&mut memo,FLOOR){continue;}
        let key=(std::cmp::Reverse(desired.is_some_and(|r|m::fire_ring(r,p,goal))),d,p.cell.0);
        if best.as_ref().is_none_or(|(k,_)|key<*k){best=Some((key,p));}
    }}
    best.map(|(_,p)|p)
}
pub(super) fn anchors(assets:&[Asset],from:Post,ty:i64,committed:bool)->Vec<Pad>{
    let Some((z,p,id))=route(ty,Cell(from.cell.0))else{return vec![];};
    let mut out=vec![];
    let origin_land=if !committed&&client::get(Cell(from.cell.0),Prop::Passable_Foot)==Ok(1){
        client::get(Cell(from.cell.0),Prop::Zone_Infantry).ok().filter(|&v|v>0)
    }else{None};
    // Only actual friendly ready construction yards, with a positively
    // walkable land-side cell connected to this amphibious component.
    for a in assets.iter().filter(|a|a.role==Role::Yard&&a.ready).take(4){
        let base=Cell(a.cell.0);
        for (dx,dy) in [(0i32,-4i32),(-4,0),(4,0),(0,4)]{
            if client::budget_left()<FLOOR{return out;}
            let (Ok(x),Ok(y))=(u16::try_from(i32::from(base.x())+dx),u16::try_from(i32::from(base.y())+dy))
                else{continue;};
            let c=Cell::at(x,y);let at=post(c);
            if m::distance(from,at)>32||client::get(c,Prop::Revealed)!=Ok(1)
                ||client::get(c,Prop::Obstructed)!=Ok(0)||client::get(c,Prop::BridgeDeck)!=Ok(0)
                ||client::get(c,Prop::Passable_Foot)!=Ok(1)||client::get(c,p)!=Ok(1)
                ||client::get(c,z)!=Ok(id)
                ||!client::get(c,Prop::Zone_Infantry).is_ok_and(|n|n>0&&origin_land!=Some(n)){continue;}
            out.push(Pad{id:a.id,ty:a.ty,at});
        }
    }
    out.sort_by_key(|p|(m::distance(from,p.at),p.id,p.at.cell.0));out
}
/// W13 landing support: current visible Land contacts as L0 LandingThreat
/// rows. Only a complete visible frame with readable rules/invulnerability
/// yields Some; old Host/Err/unknown returns None (no support guess).
fn landing_threat_rows(u:Techno,unit:&Unit,frame:&Frame,support:bool)
    ->Option<Vec<naval::LandingThreat>>{
    if !frame.complete{return None;}
    let mut rows=Vec::new();
    for &c in frame.contacts.iter().filter(|c|c.domain==TargetDomain::Land&&c.id>0&&c.hp>0).take(24){
        if client::budget_left()<FLOOR{return None;}
        let n=name(c.ty)?;
        let cat=client::get(TypeRef(c.ty),Prop::Category).ok()?;
        let airborne=cat==Category::Aircraft as i64
            ||flag(&n,"BalloonHover",false)?||flag(&n,"JumpJet",false)?;
        let naval_or_underwater=flag(&n,"Naval",false)?||flag(&n,"Underwater",false)?;
        let invulnerable=match crate::adapter_facts::visible_enemy_invulnerable(Techno(c.id)){
            Ok(true)=>true,Ok(false)=>false,Err(_)=>return None,
        };
        let capture_prize=c.building&&flag(&n,"Capturable",false)?;
        let (can_hurt,reach)=if support{
            match fire(u,unit.ty,Kind::Sea,c){Some(r)=>(true,r.threat_reach()),None=>(false,0)}
        }else{(false,0)};
        let entity=u64::try_from(c.id).ok()?;
        rows.push(naval::LandingThreat{entity,cell:c.at.xy,reach,visible:true,
            invulnerable,airborne_or_naval:airborne||naval_or_underwater,
            capture_prize,can_hurt});
    }
    Some(rows)
}
/// Pure legal post gate shared by landing_support selection: requires complete
/// positive safe-shore survey containing the exact returned support post,
/// with a clear leg from the ship's current cell. Old Host/incomplete/unsafe/
/// Unknown returns false and never yields a support post.
fn landing_support_post_legal(projection:&skylyn::ra2::runtime::mobility::shore::ShorePostProjection,
    from:Post,post:Post,h:&[(Post,i32)])->bool{
    projection.legal_positive()&&projection.safe_posts.contains(&post)&&risk_clear(from,post,h)
}
/// Real pending sea landings for Host mobility consumers: traveling group
/// Ferry plans or the tracked boarded single trip, exact own loaded Ferry
/// carrier, and complete legal positive shore projection around the actual
/// landing anchor. No hidden unit query, no own-yard exclusion/invention.
fn sea_landing_candidates(me:House,frame:&Frame,plans:&[Plan],
    tracked:Option<skylyn::ra2::runtime::specialist::Trip>)->Vec<(i64,Post)>{
    let mut out=Vec::new();
    let mut push=|carrier:i64,ty:i64,anchor:Post|{
        if out.len()>=8||carrier<=0||ty<=0||anchor.cell.0==0{return;}
        let Some(unit)=frame.units.iter().find(|u|u.id.native==carrier&&u.ty==ty
            &&u.kind==Kind::Ferry&&u.cargo_complete&&!u.cargo.is_empty())else{return;};
        let _=unit;
        let Some(h)=hazards(frame,ty,Kind::Ferry)else{return;};
        let projection=legal_shore_projection_handle(me,carrier,ty,anchor,Some(&h),
            FLOOR.saturating_add(40_000));
        if !super::specialist::sea_landing_drop_allowed(true,&projection,anchor){return;}
        out.push((carrier,anchor));
    };
    for plan in plans.iter().filter(|p|p.site.mode==GroupMode::Ferry&&p.travel).take(8){
        if let (Some(id),Some(anchor))=(plan.site.own,plan.anchor){
            push(id.native,plan.site.ty,anchor.at);
        }
    }
    for p in frame.ferry_plans.iter().filter(|p|p.loaded).take(8){
        if frame.units.iter().any(|u|u.id.native==p.carrier&&u.ty==p.carrier_ty&&u.kind==Kind::Ferry
            &&u.cargo_complete&&u.cargo==p.cargo){push(p.carrier,p.carrier_ty,p.drop);}
    }
    if let Some(t)=tracked{
        let cargo=vec![(t.passenger.id.native,t.passenger.ty)];
        if frame.units.iter().any(|u|u.id==t.carrier.id&&u.kind==Kind::Ferry
            &&u.cargo_complete&&u.cargo==cargo){
            push(t.carrier.id.native,t.carrier.ty,t.anchor.at);
        }
    }
    out.sort_by_key(|(raw,post)|(*raw,post.cell.0,post.xy));
    out.dedup_by_key(|(raw,post)|(*raw,post.cell.0,post.xy));
    out
}
/// Native naval::select_landing_support consumer: only an own combat ship,
/// current visible matching Land threats, known visible same-zone water posts
/// and a complete legal positive shore projection around the real pending sea
/// landing drop. Returns the real carrier+support post; unknown/unsafe/old
/// Host yields None so existing Patrol/lower-priority choices remain.
fn landing_support_choice(me:House,u:Techno,unit:&Unit,frame:&Frame,
    landings:&[(i64,Post)],h:&[(Post,i32)])->Option<(i64,Post)>{
    if landings.is_empty(){return None;}
    let rows=landing_threat_rows(u,unit,frame,true)?;
    if !rows.iter().any(|r|r.can_hurt&&r.reach>0){return None;}
    let destination=if unit.native.destination!=0&&unit.native.destination!=NO_HANDLE{
        let c=Cell(unit.native.destination);Some((c.x(),c.y()))
    }else{None};
    let mut best:Option<((bool,i64,u16,u16,i64),(i64,Post))>=None;
    for &(carrier,drop) in landings{
        if client::budget_left()<FLOOR{break;}
        let projection=legal_shore_projection_handle(me,unit.id.native,unit.ty,drop,
            Some(h),FLOOR.saturating_add(40_000));
        if !projection.legal_positive(){continue;}
        let Ok(carrier_u64)=u64::try_from(carrier)else{continue;};
        let known=|cell:naval::Cell|projection.posts.iter().any(|p|p.xy==cell);
        let connected=|cell:naval::Cell|projection.posts.iter().any(|p|p.xy==cell);
        let safe_leg=|cell:naval::Cell|{
            let target=post(Cell::at(cell.0,cell.1));
            risk_clear(unit.at,target,h)&&landing_support_post_legal(&projection,unit.at,target,h)
                &&route(unit.ty,Cell(unit.at.cell.0)).is_some_and(|facts|
                    engagement::clear_segment(facts,Cell(unit.at.cell.0),Cell(target.cell.0),
                        &mut BTreeMap::new(),FLOOR))
        };
        let facts=naval::LandingSupportFacts{unit_combat:true,unit_cell:unit.at.xy,
            destination,previous_carrier:None,visible:&rows,known_water:&known,
            connected:&connected,safe_leg:&safe_leg};
        let Some((_,post_cell))=naval::select_landing_support(&[(carrier_u64,drop.xy)],&facts)
            else{continue;};
        let support=post(Cell::at(post_cell.0,post_cell.1));
        if !landing_support_post_legal(&projection,unit.at,support,h){continue;}
        let rank=(destination!=Some(support.xy),carrier,m::distance(unit.at,support),
            m::distance(drop,support),support.cell.0);
        if best.as_ref().is_none_or(|(old,_)|rank<*old){best=Some((rank,(carrier,support)));}
    }
    best.map(|(_,value)|value)
}
fn ferry_foundation(ty:i64)->Option<(u16,u16)>{
    let n=name(ty)?;let s=rule(&n,"Foundation")?.to_ascii_lowercase();
    if s.is_empty(){return None;}
    let (w,h)=s.split_once('x')?;let (w,h):(u16,u16)=(w.parse().ok()?,h.parse().ok()?);
    ((1..=4).contains(&w)&&(1..=4).contains(&h)).then_some((w,h))
}
fn ferry_size_rule(n:&str)->Option<i32>{
    let raw=rule(n,"Size")?;let v=raw.trim().parse::<f64>().ok()?;
    let s=skylyn::ra2::l0::naval::ferry_size(v);(s!=i32::MAX).then_some(s)
}
fn ferry_ring_cells(origin:(u16,u16),rings:&[i32])->Vec<(u16,u16)>{
    let mut out=Vec::new();
    for &r in rings{for (dx,dy) in [(r,0),(-r,0),(0,r),(0,-r),(r,r),(-r,r),(r,-r),(-r,-r)]{
        if let (Ok(x),Ok(y))=(u16::try_from(i32::from(origin.0)+dx),u16::try_from(i32::from(origin.1)+dy)){
            if !out.contains(&(x,y)){out.push((x,y));}
        }
    }}
    out
}
/// Own live passenger census used by F6/W13 enemy-shore ferry planning.
fn ferry_passenger_rows(me:House,own:&[(ActorId,i64)],floor:i32)
    ->Vec<skylyn::ra2::l0::naval::FerryPassenger>{
    use skylyn::ra2::l0::naval::FerryPassenger;
    let mut out=Vec::new();
    for &(id,ty) in own.iter().take(48){
        if out.len()>=24||client::budget_left()<floor{break;}
        let Some(n)=name(ty)else{continue;};
        let cat=match client::get(TypeRef(ty),Prop::Category){Ok(c)=>c,_=>continue};
        if cat!=Category::Infantry as i64&&cat!=Category::Vehicle as i64{continue;}
        if flag(&n,"Harvester",false)==Some(true)||flag(&n,"ResourceGatherer",false)==Some(true)
            ||flag(&n,"Spawned",false)==Some(true)||flag(&n,"Infiltrate",false)==Some(true)
            ||flag(&n,"AirportBound",false)==Some(true)||flag(&n,"Carries",false)==Some(true)
            ||flag(&n,"Suicide",false)==Some(true){continue;}
        let Some(speed)=integer(&n,"Speed",0).filter(|s|*s>0)else{continue;};
        let Some(size)=ferry_size_rule(&n)else{continue;};
        let engineer=flag(&n,"Engineer",false)==Some(true);
        let u=Techno(id.native);
        if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1)
            ||client::get(u,Prop::Type)!=Ok(ty)||!client::get(u,Prop::HealthPercent).is_ok_and(|h|h>=70)
            ||client::get(u,Prop::Transport)!=Ok(NO_HANDLE)||client::get(u,Prop::Parasite)!=Ok(NO_HANDLE)
            ||client::get(u,Prop::OnBridge)!=Ok(0)||!idle(u){continue;}
        let Ok(raw)=client::get(u,Prop::Cell)else{continue;};
        if raw==NO_HANDLE{continue;}
        let cell=Cell(raw);
        let Ok(actor)=u64::try_from(id.native)else{continue;};
        out.push(FerryPassenger{actor,ty,cell:(cell.x(),cell.y()),engineer,speed,size,eligible:true});
    }
    out
}
fn ferry_cargo_passenger(raw:i64,ty:i64,at:Cell)->Option<skylyn::ra2::l0::naval::FerryPassenger>{
    let n=name(ty)?;let speed=integer(&n,"Speed",0).filter(|s|*s>0)?;
    let size=ferry_size_rule(&n)?;let engineer=flag(&n,"Engineer",false)==Some(true);
    let actor=u64::try_from(raw).ok()?;
    Some(skylyn::ra2::l0::naval::FerryPassenger{actor,ty,cell:(at.x(),at.y()),engineer,speed,size,eligible:true})
}
/// Current visible enemy Land targets with positive visibility/owner/type/cell/hp
/// and non-invulnerable facts. Unknown/invulnerable/non-Land contacts omitted.
fn ferry_enemy_targets(me:House,frame:&Frame,floor:i32)->Vec<skylyn::ra2::l0::naval::FerryTarget>{
    use skylyn::ra2::l0::naval::FerryTarget;
    let mut out=Vec::new();
    for &c in frame.contacts.iter().filter(|c|c.domain==TargetDomain::Land&&c.id>0&&c.ty>0&&c.hp>0).take(24){
        if out.len()>=8||client::budget_left()<floor{break;}
        let t=Techno(c.id);
        let Ok(cat)=client::get(TypeRef(c.ty),Prop::Category)else{continue;};
        if cat!=Category::Building as i64&&cat!=Category::Infantry as i64&&cat!=Category::Vehicle as i64{continue;}
        let Some(n)=name(c.ty)else{continue;};
        if flag(&n,"Naval",false)==Some(true)||flag(&n,"Underwater",false)==Some(true)
            ||flag(&n,"JumpJet",false)==Some(true)||flag(&n,"BalloonHover",false)==Some(true){continue;}
        if client::get(t,Prop::Owner)==Ok(me.0)||client::get(t,Prop::OnMap)!=Ok(1)
            ||client::get(t,Prop::Type)!=Ok(c.ty)||client::get(t,Prop::Cell)!=Ok(c.at.cell.0)
            ||!client::get(t,Prop::HealthPercent).is_ok_and(|h|h>0){continue;}
        let invulnerable=match crate::adapter_facts::visible_enemy_invulnerable(t){
            Ok(true)=>true,Ok(false)=>false,Err(_)=>continue,
        };
        if invulnerable{continue;}
        let Ok(entity)=u64::try_from(c.id)else{continue;};
        let building=cat==Category::Building as i64;
        let capture=building&&flag(&n,"Capturable",false)==Some(true)
            &&flag(&n,"CanBeOccupied",false)!=Some(true)&&flag(&n,"BridgeRepairHut",false)!=Some(true);
        out.push(FerryTarget{entity,ty:c.ty,cell:c.at.xy,capture,building,visible:true,invulnerable:false});
    }
    out
}
/// Passenger exit approachability: explicit Foundation perimeter for buildings,
/// or adjacent cells for mobile targets; requires positive known ground reach.
fn ferry_target_approachable(passenger_ty:i64,from:(u16,u16),target:&skylyn::ra2::l0::naval::FerryTarget,
    floor:i32)->bool{
    use skylyn::ra2::runtime::mobility::reach::ReachResult;
    let cells:Vec<(u16,u16)>=if target.building{
        let Some(f)=ferry_foundation(target.ty)else{return false;};
        skylyn::ra2::l0::walls::perimeter(target.cell,f)
    }else{
        let mut v=Vec::new();
        for dy in -1i32..=1{for dx in -1i32..=1{
            if dx==0&&dy==0{continue;}
            if let (Ok(x),Ok(y))=(u16::try_from(i32::from(target.cell.0)+dx),u16::try_from(i32::from(target.cell.1)+dy)){v.push((x,y));}
        }}
        v
    };
    cells.into_iter().any(|c|matches!(known_ground_reach(passenger_ty,from,c,floor),ReachResult::Reachable{..}))
}
fn ferry_legal_drops(me:House,carrier:&Unit,carrier_h:&[(Post,i32)],target:&skylyn::ra2::l0::naval::FerryTarget,
    passenger_ty:i64,passenger_h:&[(Post,i32)],floor:i32)->Vec<(u16,u16)>{
    let mut cheap=ferry_ring_cells(target.cell,&[6,8,10,12,16]);
    cheap.retain(|&(x,y)|{
        if client::budget_left()<floor{return false;}
        let c=Cell::at(x,y);
        if crate::adapter_facts::ground_walkable(c)!=Ok(true){return false;}
        true
    });
    // Check reachability through carrier handle (separate pass keeps budget check).
    cheap.retain(|&(x,y)|client::budget_left()>=floor&&host_can_reach_by(Techno(carrier.id.native),(x,y),floor)==Some(true)
        &&risk_clear(carrier.at,post(Cell::at(x,y)),carrier_h)
        &&risk_clear(post(Cell::at(x,y)),post(Cell::at(x,y)),passenger_h)
        &&ferry_target_approachable(passenger_ty,(x,y),target,floor));
    cheap.sort_by_key(|&(x,y)|(m::distance(post(Cell::at(x,y)),post(Cell::at(target.cell.0,target.cell.1))),
        m::distance(carrier.at,post(Cell::at(x,y))),x,y));
    let mut out=Vec::new();
    for (x,y) in cheap.into_iter().take(6){
        if out.len()>=4||client::budget_left()<floor{break;}
        let drop=post(Cell::at(x,y));
        let projection=legal_shore_projection_handle(me,carrier.id.native,carrier.ty,drop,
            Some(carrier_h),floor);
        if projection.legal_positive(){out.push((x,y));}
    }
    out
}
fn ferry_options_for(me:House,frame:&Frame,carrier:&Unit,carrier_h:&[(Post,i32)],
    target:&skylyn::ra2::l0::naval::FerryTarget,passenger:skylyn::ra2::l0::naval::FerryPassenger,
    loaded:bool,floor:i32)->Vec<skylyn::ra2::l0::naval::FerryDropOption>{
    use skylyn::ra2::l0::naval::FerryDropOption;
    use skylyn::ra2::runtime::mobility::reach::ReachResult;
    let passenger_h=if loaded{carrier_h.to_vec()}else{match hazards(frame,passenger.ty,Kind::Ferry){Some(h)=>h,None=>return Vec::new()}};
    let drop_h=passenger_h.clone();
    let drops=if loaded{ferry_legal_drops(me,carrier,carrier_h,target,passenger.ty,&passenger_h,floor)}
        else{ferry_legal_drops(me,carrier,carrier_h,target,passenger.ty,&passenger_h,floor)};
    if drops.is_empty(){return Vec::new();}
    let carrier_cell=Cell(carrier.at.cell.0);
    let mut pickups:Vec<(u16,u16)>=Vec::new();
    if loaded{pickups.push((carrier_cell.x(),carrier_cell.y()));}else{
        let mut candidates=ferry_ring_cells(passenger.cell,&[0,2,4,6,8]);
        candidates.retain(|&(x,y)|{
            if client::budget_left()<floor{return false;}
            let c=Cell::at(x,y);
            if crate::adapter_facts::ground_walkable(c)!=Ok(true){return false;}
            if host_can_reach_by(Techno(carrier.id.native),(x,y),floor)!=Some(true){return false;}
            let Ok(actor)=i64::try_from(passenger.actor)else{return false;};
            matches!(known_ground_reach_with_host(Techno(actor),passenger.ty,passenger.cell,(x,y),floor),
                ReachResult::Reachable{..})
                &&risk_clear(carrier.at,post(c),carrier_h)&&risk_clear(post(c),post(c),&passenger_h)
        });
        candidates.sort_by_key(|&(x,y)|(m::distance(post(Cell::at(x,y)),post(Cell::at(passenger.cell.0,passenger.cell.1)))
            +m::distance(post(Cell::at(x,y)),carrier.at),x,y));
        pickups.extend(candidates.into_iter().take(4));
    }
    let mut out=Vec::new();
    for (px,py) in pickups{
        if client::budget_left()<floor{break;}
        let pickup=post(Cell::at(px,py));
        let passenger_reach=if loaded{true}else{
            let actor=i64::try_from(passenger.actor).unwrap_or(-1);
            matches!(known_ground_reach_with_host(Techno(actor),passenger.ty,passenger.cell,(px,py),floor),
                ReachResult::Reachable{..})
        };
        for &(dx,dy) in &drops{
            let drop=post(Cell::at(dx,dy));
            let pickup_safe=risk_clear(carrier.at,pickup,carrier_h)&&risk_clear(pickup,pickup,carrier_h);
            let trip_safe=risk_clear(pickup,drop,carrier_h);
            let passenger_safe_pickup=if loaded{true}else{
                risk_clear(post(Cell::at(passenger.cell.0,passenger.cell.1)),pickup,&passenger_h)
                    &&risk_clear(pickup,pickup,&passenger_h)
            };
            out.push(FerryDropOption{pickup:(px,py),drop:(dx,dy),drop_visible:true,
                carrier_reach_pickup:true,carrier_reach_drop:true,
                carrier_safe_pickup:pickup_safe,carrier_safe_drop:trip_safe,
                passenger_reach_pickup:passenger_reach,passenger_safe_pickup,
                passenger_approachable_drop:true,passenger_safe_exit:risk_clear(drop,drop,&drop_h)});
        }
    }
    out
}
fn ferry_local_ally(me:House,own:&[(ActorId,i64)],exclude:&[i64],target:Cell,floor:i32)->bool{
    for &(id,ty) in own.iter().take(32){
        if client::budget_left()<floor{return false;}
        if id.native==0||exclude.contains(&id.native){continue;}
        let Some(n)=name(ty)else{continue;};
        if flag(&n,"Engineer",false)==Some(true)||flag(&n,"Harvester",false)==Some(true)
            ||flag(&n,"ResourceGatherer",false)==Some(true){continue;}
        let u=Techno(id.native);
        if client::get(u,Prop::Owner)!=Ok(me.0)||client::get(u,Prop::OnMap)!=Ok(1)
            ||!client::get(u,Prop::HealthPercent).is_ok_and(|h|h>0){continue;}
        let Ok(raw)=client::get(u,Prop::Cell)else{continue;};
        if raw==NO_HANDLE{continue;}
        let c=Cell(raw);
        if m::distance(post(c),post(target))<=12{return true;}
    }
    false
}
/// F6/W13/HOOK-FERRY-07: exact runtime group Ferry plan authority. Only a
/// current complete loaded enemy-origin group trip (travel=true, exact
/// site own/raw/ty, exact sorted manifest/cargo/passenger count, visible
/// legal enemy target matching the group anchor) may bypass the old
/// carrier skip and reproduce the same target/drop as a loaded ShoreFerryPlan.
/// tracked_same_carrier rejects duplicate single-trip ownership; any mismatch,
/// empty/boarding trip or own-yard anchor returns None (old conservative skip).
fn loaded_enemy_group_anchor(unit:&Unit,plan:&Plan,targets:&[naval::FerryTarget],
    tracked_same_carrier:bool)->Option<Pad>{
    if tracked_same_carrier||!plan.travel||plan.site.mode!=GroupMode::Ferry{return None;}
    let n=unit.native;
    if unit.kind!=Kind::Ferry||unit.risk_excluded||!unit.cargo_complete||unit.cargo.is_empty(){return None;}
    if n.passengers<=0||usize::try_from(n.passengers).ok()!=Some(unit.cargo.len()){return None;}
    if plan.site.own!=Some(unit.id)||plan.site.ty!=unit.ty||plan.site.raw!=unit.id.native{return None;}
    let mut rows=Vec::new();
    for m in plan.members.iter().flatten(){
        if m.id.native<=0||m.ty<=0{return None;}
        rows.push((m.id.native,m.ty));
    }
    if rows.is_empty()||rows.len()>MANIFEST_STORAGE_CAP{return None;}
    let manifest=skylyn::ra2::runtime::specialist::group::Manifest::new(rows)?;
    if manifest.len()==0||plan.site.cargo!=Some(manifest)||manifest.rows()!=unit.cargo{return None;}
    let anchor=plan.anchor?;
    if anchor.id.native<=0||anchor.ty<=0||anchor.at.cell.0==0{return None;}
    let cell=Cell::at(anchor.at.xy.0,anchor.at.xy.1);
    if cell.0!=anchor.at.cell.0{return None;}
    let raw=u64::try_from(anchor.id.native).ok()?;
    targets.iter().find(|t| t.entity==raw&&t.ty==anchor.ty&&t.visible
        &&!t.invulnerable).map(|_| anchor)
}
/// Observation-only existing empty GroupBoard plan authority: exact site own/
/// type/raw, untraveled empty members/cargo, empty live carrier with zero
/// passengers, valid visible legal enemy anchor target. Loaded/partial/Unknown
/// or mismatched plans stay old-skip; never fabricates cargo/loaded state.
fn empty_enemy_group_anchor(unit:&Unit,plan:&Plan,targets:&[naval::FerryTarget],
    tracked_same_carrier:bool)->Option<Pad>{
    if tracked_same_carrier||plan.travel||plan.site.mode!=GroupMode::Ferry{return None;}
    let n=unit.native;
    if unit.kind!=Kind::Ferry||unit.risk_excluded||!unit.cargo_complete||!unit.cargo.is_empty(){return None;}
    if n.passengers!=0{return None;}
    if plan.site.own!=Some(unit.id)||plan.site.ty!=unit.ty||plan.site.raw!=unit.id.native{return None;}
    if plan.members.iter().any(|m|m.is_some()){return None;}
    if plan.site.cargo!=Some(skylyn::ra2::runtime::specialist::group::Manifest::default()){return None;}
    let anchor=plan.anchor?;
    if anchor.id.native<=0||anchor.ty<=0||anchor.at.cell.0==0{return None;}
    let cell=Cell::at(anchor.at.xy.0,anchor.at.xy.1);
    if cell.0!=anchor.at.cell.0{return None;}
    let raw=u64::try_from(anchor.id.native).ok()?;
    targets.iter().find(|t| t.entity==raw&&t.ty==anchor.ty&&t.visible
        &&!t.invulnerable).map(|_| anchor)
}
/// (has_group_plan, unique valid (&Plan, anchor)). Duplicate/mismatched group
/// plans for one carrier return (true, None) so the carrier is conservatively
/// skipped without inventing a second target/drop. `observation` allows only
/// an existing empty untraveled GroupBoard plan in addition to loaded travel;
/// allow_new keeps the original loaded-only exception.
fn enemy_group_plan_anchor_ex<'a>(unit:&Unit,plans:&'a [Plan],
    tracked:Option<skylyn::ra2::runtime::specialist::Trip>,
    targets:&[naval::FerryTarget],observation:bool)->(bool,Option<(&'a Plan,Pad)>){
    let group:Vec<&'a Plan>=plans.iter().filter(|t|
        t.site.mode==GroupMode::Ferry&&t.site.own==Some(unit.id)).collect();
    if group.is_empty(){return (false,None);}
    if group.len()!=1{return (true,None);}
    let tracked_same=tracked.is_some_and(|t|t.carrier.id==unit.id);
    let anchor=loaded_enemy_group_anchor(unit,group[0],targets,tracked_same)
        .or_else(||if observation{empty_enemy_group_anchor(unit,group[0],targets,tracked_same)}else{None});
    (true,anchor.map(|anchor|(group[0],anchor)))
}
fn enemy_group_plan_anchor<'a>(unit:&Unit,plans:&'a [Plan],
    tracked:Option<skylyn::ra2::runtime::specialist::Trip>,
    targets:&[naval::FerryTarget])->(bool,Option<(&'a Plan,Pad)>){
    enemy_group_plan_anchor_ex(unit,plans,tracked,targets,false)
}
/// Keep only the exact group anchor drop option for a loaded group trip.
fn filter_ferry_options_for_anchor(options:Vec<naval::FerryDropOption>,anchor:Pad)
    ->Vec<naval::FerryDropOption>{
    options.into_iter().filter(|o|o.drop==anchor.at.xy
        &&Cell::at(o.drop.0,o.drop.1).0==anchor.at.cell.0).collect()
}
/// F6/W13 enemy-shore ferry-capture/taxi planner. Only current visible enemy
/// Land targets, own live loaded Ferry carriers or legal own passengers,
/// current visible dry drops with complete positive legal shore projection
/// (CellVisible/ShoreReachBy/Passable/Zone), Host CanReachBy and known ground
/// reach are used. Old Host/Unsupported/Err/Unknown yields no plan. Loaded
/// plans are executable through existing Kind::Ferry/Action::Ferry; empty
/// cohort plans are projection/cohort facts pending Specialist boarding HOOK.
fn enemy_ferry_plans(me:House,assets:&[Asset],own:&[(ActorId,i64)],frame:&Frame,plans:&[Plan],
    tracked:Option<skylyn::ra2::runtime::specialist::Trip>,goals:&[(ActorId,Pad)],now:u64,
    observation:bool)->Vec<m::ShoreFerryPlan>{
    use skylyn::ra2::l0::naval;
    use skylyn::ra2::runtime::mobility::reach::ReachResult;
    let floor=FLOOR.saturating_add(70_000);
    if !frame.complete||client::budget_left()<FLOOR.saturating_add(160_000){return Vec::new();}
    let mut targets=ferry_enemy_targets(me,frame,floor);
    if targets.is_empty(){return Vec::new();}
    targets.sort_by_key(|t|(!t.capture,t.building,t.entity));
    let targets=naval::ferry_probe_objectives(targets,now/60);
    if targets.is_empty(){return Vec::new();}
    let all_passengers=ferry_passenger_rows(me,own,floor);
    let mut out=Vec::new();
    let mut used_targets=std::collections::BTreeSet::new();
    let mut used_carriers=std::collections::BTreeSet::new();
    for unit in frame.units.iter().filter(|u|u.kind==Kind::Ferry&&!u.risk_excluded){
        if out.len()>=2||client::budget_left()<floor{break;}
        let id=unit.id;
        if id.native<=0||unit.ty<=0||used_carriers.contains(&id.native){continue;}
        let n=unit.native;
        if !n.landed||n.zone<=0||n.hp<70||n.intent!=Intent::Idle||n.target!=0||n.destination!=0{continue;}
        let existing_goal=goals.iter().find(|(a,_)|*a==id).map(|(_,p)|*p);
        if existing_goal.is_some_and(|g|assets.iter().any(|a|a.id==g.id&&a.ty==g.ty&&a.ready&&a.role==Role::Yard)){continue;}
        // HOOK-12H-FERRY-07: preserve the old skip for tracked single-trip
        // carriers and non-enemy/empty/unknown group plans. A unique loaded
        // enemy-origin group trip with exact cargo/target/drop anchor is the
        // one exception allowed to reproduce its matching loaded Host plan.
        let tracked_same=tracked.is_some_and(|t|t.carrier.id==id);
        let (has_group,group)=enemy_group_plan_anchor_ex(unit,plans,tracked,&targets,observation);
        if tracked_same||(has_group&&group.is_none()){continue;}
        let group_anchor=group.map(|(_,anchor)|anchor);
        let anchor_target=group_anchor.map(|a|(a.id.native,a.ty));
        let Some(cname)=name(unit.ty)else{continue;};
        let Some(boat_speed)=integer(&cname,"Speed",0).filter(|s|*s>0)else{continue;};
        let Some(capacity)=integer(&cname,"Passengers",0).filter(|c|*c>0)else{continue;};
        let Some(h_carrier)=hazards(frame,unit.ty,Kind::Ferry)else{continue;};
        if !unit.cargo_complete{continue;} // incomplete/unknown cargo manifest
        let loaded=!unit.cargo.is_empty();
        for target in targets.iter().copied(){
            if used_targets.contains(&target.entity)||client::budget_left()<floor{continue;}
            if let Some((raw,ty))=anchor_target{
                if i64::try_from(target.entity).ok()!=Some(raw)||target.ty!=ty{continue;}
            }
            let target_post=post(Cell::at(target.cell.0,target.cell.1));
            if loaded{
                let cargo=unit.cargo.clone();
                let carrier_cell=Cell(unit.at.cell.0);
                let mut cargo_pax=Vec::new();let mut valid=true;let mut any_eng=false;let mut all_eng=true;
                for &(raw,ty) in &cargo{
                    let Some(p)=ferry_cargo_passenger(raw,ty,carrier_cell)else{valid=false;break;};
                    any_eng|=p.engineer;all_eng&=p.engineer;cargo_pax.push(p);
                }
                if !valid||cargo_pax.is_empty(){continue;}
                if target.capture{if !(any_eng&&all_eng&&cargo.len()==1){continue;}}
                else if any_eng{continue;}
                let total:i32=cargo_pax.iter().fold(0i32,|a,p|a.saturating_add(p.size));
                if total<=0||total>capacity{continue;}
                let min_speed=cargo_pax.iter().map(|p|p.speed).min().unwrap_or(0);
                let mut primary=cargo_pax[0];primary.size=total;primary.speed=min_speed;
                let mut opts=ferry_options_for(me,frame,unit,&h_carrier,&target,primary,true,floor);
                if let Some(anchor)=group_anchor{
                    opts=filter_ferry_options_for_anchor(opts,anchor);
                    if opts.is_empty(){continue;}
                }
                if let Some(dest)=naval::select_ferry_destination(target,unit.at.xy,boat_speed,
                    capacity,primary,false,&opts){
                    let Ok(target_raw)=i64::try_from(target.entity)else{continue;};
                    let drop_post=post(Cell::at(dest.drop.0,dest.drop.1));
                    if existing_goal.is_some_and(|g|g.id.native!=target_raw||g.ty!=target.ty||g.at!=drop_post){continue;}
                    if let Some(anchor)=group_anchor{
                        if anchor.id.native!=target_raw||anchor.ty!=target.ty||anchor.at!=drop_post{continue;}
                    }
                    out.push(m::ShoreFerryPlan{carrier:id.native,carrier_ty:unit.ty,target:target_raw,
                        target_ty:target.ty,capture:target.capture,origin:unit.at,
                        drop:drop_post,cargo:cargo.clone(),
                        eta:dest.eta,loaded:true});
                    used_targets.insert(target.entity);used_carriers.insert(id.native);break;
                }
            }else if unit.cargo_complete{
                let carrier_cell=Cell(unit.at.cell.0);
                let candidates:Vec<_>=all_passengers.iter().copied()
                    .filter(|p|p.actor!=u64::try_from(id.native).unwrap_or(0)).collect();
                let contested=frame.contacts.iter().any(|c|c.domain==TargetDomain::Land
                    &&m::distance(c.at,target_post)<=12);
                let local_ally=ferry_local_ally(me,own,&[id.native],Cell::at(target.cell.0,target.cell.1),floor);
                let cohort=naval::select_ferry_cohort((carrier_cell.x(),carrier_cell.y()),
                    capacity,&target,&candidates,now/60,contested,local_ally);
                let Some(primary)=cohort.first().copied()else{continue;};
                if target.capture{
                    let Ok(actor)=i64::try_from(primary.actor)else{continue;};
                    let Ok(traw)=i64::try_from(target.entity)else{continue;};
                    if crate::adapter_facts::pair_can_take_building(Techno(actor),Techno(traw))!=Ok(true){continue;}
                }
                let walking=ferry_target_approachable(primary.ty,primary.cell,&target,floor);
                let mut opts=ferry_options_for(me,frame,unit,&h_carrier,&target,primary,false,floor);
                if let Some(anchor)=group_anchor{
                    opts=filter_ferry_options_for_anchor(opts,anchor);
                    if opts.is_empty(){continue;}
                }
                let Some(dest)=naval::select_ferry_destination(target,unit.at.xy,boat_speed,
                    capacity,primary,walking,&opts)else{continue;};
                let pickup=(dest.origin.0,dest.origin.1);let drop=(dest.drop.0,dest.drop.1);
                let cohort_ok=cohort.iter().skip(1).all(|p|{
                    let actor=i64::try_from(p.actor).unwrap_or(-1);
                    matches!(known_ground_reach_with_host(Techno(actor),p.ty,p.cell,pickup,floor),
                        ReachResult::Reachable{..})
                        &&ferry_target_approachable(p.ty,drop,&target,floor)
                });
                if !cohort_ok{continue;}
                let Ok(target_raw)=i64::try_from(target.entity)else{continue;};
                let origin_post=post(Cell::at(pickup.0,pickup.1));let drop_post=post(Cell::at(drop.0,drop.1));
                if existing_goal.is_some_and(|g|g.id.native!=target_raw||g.ty!=target.ty||g.at!=drop_post){continue;}
                if let Some(anchor)=group_anchor{
                    if anchor.id.native!=target_raw||anchor.ty!=target.ty||anchor.at!=drop_post{continue;}
                }
                let cargo:Vec<(i64,i64)>=cohort.iter().filter_map(|p|match_actor_tuple(p.actor,p.ty)).collect();
                if cargo.len()!=cohort.len(){continue;}
                out.push(m::ShoreFerryPlan{carrier:id.native,carrier_ty:unit.ty,target:target_raw,
                    target_ty:target.ty,capture:target.capture,origin:origin_post,
                    drop:drop_post,cargo,eta:dest.eta,loaded:false});
                used_targets.insert(target.entity);used_carriers.insert(id.native);break;
            }
        }
    }
    out
}
fn match_actor_tuple(actor:u64,ty:i64)->Option<(i64,i64)>{Some((i64::try_from(actor).ok()?,ty))}
fn choices(me:House,u:Techno,unit:&Unit,frame:&Frame,assets:&[Asset],goal:Option<Pad>,focus:Option<(i64,i64)>,
    patrol:Option<Post>,recent:&[Post],memories:&[SeaMemory],plans:&[Plan],shore:&[u64],
    sea_landings:&[(i64,Post)],now:u64)->Vec<Choice>{
    let mut out=vec![];
    if unit.risk_excluded{return out;}
    let n=unit.native;
    if n.intent!=Intent::Idle||n.destination!=0||n.target!=0{return out;}
    if movement_status_withheld(u){return withheld_movement_choices(true,out);}
    if unit.kind==Kind::Sortie&&(!n.landed||unit.pad.is_none()){
        // A missing dock lookup is not proof of an orphan at a nearby base.
        if n.landed&&assets.iter().any(|a|a.role==Role::Building(Item::Aircraft)
            &&m::distance(unit.at,post(Cell(a.cell.0)))<=4){return out;}
        if n.hp>=25&&n.capacity>0&&n.passengers==0&&let Some(h)=hazards(frame,unit.ty,unit.kind)
            &&let Some(pad)=exact_dock(Techno(unit.id.native),unit.ty,assets,None)
            &&m::distance(unit.at,pad.at)<=48
            &&m::escape_clear(unit.at,pad.at,&h)&&air_leg_known(unit.at,pad.at,FLOOR)&&surveyed_leg(unit.at,pad.at){
            out.push(Choice{action:Action::Recover{pad},utility:1000-u64::from(m::distance(unit.at,pad.at))});
        }
        return out;
    }
    if !n.landed||n.hp<60{return out;}
    if unit.kind==Kind::Ferry{
        let h=hazards(frame,unit.ty,unit.kind);
        if !unit.cargo_complete||n.passengers<=0{return out;}
        // F6/W13 enemy-shore plan: loaded exact cargo + complete positive legal
        // shore/drop plan; no own-yard fallback once an enemy plan is selected.
        if let Some(plan)=frame.ferry_plans.iter().find(|p|p.loaded&&p.carrier==unit.id.native
            &&p.carrier_ty==unit.ty&&p.cargo==unit.cargo){
            let Some(h_ref)=h.as_ref() else{return out;};
            let anchor=Pad{id:ActorId{session:0,native:plan.target,incarnation:0},
                ty:plan.target_ty,at:plan.drop};
            let projection=legal_shore_projection_handle(me,unit.id.native,unit.ty,
                plan.drop,Some(h_ref),FLOOR.saturating_add(40_000));
            if !projection.legal_positive(){return out;}
            use skylyn::ra2::runtime::mobility::shore::safe_approach_post;
            let route_clear=|p:Post|risk_clear(unit.at,p,h_ref)&&route(unit.ty,Cell(unit.at.cell.0))
                .is_some_and(|facts|engagement::clear_segment(facts,Cell(unit.at.cell.0),
                    Cell(p.cell.0),&mut BTreeMap::new(),FLOOR));
            let post=safe_approach_post(&projection,unit.at,plan.drop,4).filter(|p|route_clear(*p))
                .or_else(||{
                    let d=m::distance(unit.at,plan.drop);
                    ((1..=4).contains(&d)&&route_clear(plan.drop)).then_some(plan.drop)
                });
            if let Some(post)=post{out.push(Choice{action:Action::Ferry{anchor,post},utility:1200});}
            return out;
        }
        if let Some(h)=h{
            let a=anchors(assets,unit.at,unit.ty,goal.is_some());
            // A committed anchor is preserved across legs. New tickets
            // require a separated own foothold; never move to a hidden goal.
            for anchor in a.into_iter().filter(|a|goal.map_or(m::distance(unit.at,a.at)>=8,|g|g==*a)).take(2){
                if client::budget_left()<FLOOR{break;}
                // DR-12H-07 W13 landing/ferry: complete positive legal shore
                // projection prefers its nearest safe post (still closer to
                // the anchor); a complete unsafe survey withholds this landing.
                // Incomplete/old-Host/unsupported stays Unknown and retains
                // the original risk_clear best_step admission path.
                use skylyn::ra2::runtime::mobility::shore::{ShoreApproach,safe_approach_post,shore_approach};
                let projection=legal_shore_projection_handle(me,unit.id.native,unit.ty,anchor.at,
                    Some(&h),FLOOR+40_000);
                let approach=shore_approach(&projection);
                if approach==ShoreApproach::Unsafe{continue;}
                let safe_step=if matches!(approach,ShoreApproach::Safe(_)){
                    safe_approach_post(&projection,unit.at,anchor.at,4).filter(|p|
                        risk_clear(unit.at,*p,&h)&&route(unit.ty,Cell(unit.at.cell.0)).is_some_and(|facts|
                            engagement::clear_segment(facts,Cell(unit.at.cell.0),Cell(p.cell.0),
                                &mut BTreeMap::new(),FLOOR)))
                }else{None};
                let legacy_fallback=best_step(unit.ty,unit.at,anchor.at,None,&h);
                let post=ferry_shore_post(approach,safe_step,legacy_fallback);
                if let Some(post)=post{
                    out.push(Choice{action:Action::Ferry{anchor,post},utility:100});break;
                }
            }
        }
        return out;
    }
    // W13 landing threats: current visible land threats near a real pending
    // sea landing are prioritized like native naval_operations landing_targets.
    let landing_targets:std::collections::BTreeSet<u64>=
        if unit.kind==Kind::Sea&&!sea_landings.is_empty(){
            landing_threat_rows(u,unit,frame,false).map(|rows|{
                let cells:Vec<(u64,naval::Cell)>=sea_landings.iter()
                    .map(|&(carrier,p)|(u64::try_from(carrier).unwrap_or(0),p.xy)).collect();
                naval::landing_threats(&cells,&rows).into_iter().collect()
            }).unwrap_or_default()
        }else{std::collections::BTreeSet::new()};
    let mut targets=frame.contacts.clone();
    targets.sort_by_key(|c|(focus!=Some((c.id,c.ty)),
        !(unit.kind==Kind::Sea&&shore.contains(&u64::try_from(c.id).unwrap_or(0))),
        !(unit.kind==Kind::Sea&&u64::try_from(c.id).is_ok_and(|id|landing_targets.contains(&id))),
        m::distance(unit.at,c.at),c.id));
    let mut candidates=Vec::new();
    for target in targets.into_iter().filter(|c|c.domain!=TargetDomain::Air).take(PAIRS){
        if client::budget_left()<FLOOR{break;}
        if let Some(r)=fire(u,unit.ty,unit.kind,target){
            if unit.kind==Kind::Sea&&n.ready&&m::fire_ring(r,unit.at,target.at){
                out.push(Choice{action:Action::Fire{target},utility:10_000+r.rate90.min(100_000)/1000});
            }else{candidates.push((target,r));}
        }
    }
    if !out.is_empty(){return out;}
    let h=hazards(frame,unit.ty,unit.kind);
    for (target,r) in candidates{
        if client::budget_left()<FLOOR{break;}
        let d=m::distance(unit.at,target.at);
        match unit.kind{
            Kind::Sea=>{
                if target.domain==TargetDomain::Sea{
                    let Some((z,_,id))=route(unit.ty,Cell(unit.at.cell.0))else{continue;};
                    if client::get(Cell(target.at.cell.0),z)!=Ok(id){continue;}
                }
                if d<=24&&let Some(h)=&h
                    &&let Some(post)=best_step(unit.ty,unit.at,target.at,Some(r),h){
                    out.push(Choice{action:Action::Sail{target,post},utility:1000+u64::from(24-d)});
                }
            }
            Kind::Sortie=>{
                let Some(own_name)=name(unit.ty)else{continue;};
                if n.hp>=80&&n.ready&&n.capacity>0&&n.ammo==n.capacity&&d<=32
                    &&let (Some(pad),Some(h))=(unit.pad,&h)
                    &&own_structure_operational(Techno(pad.id.native))==Some(true)
                    &&air_leg_known(unit.at,target.at,FLOOR)&&air_leg_known(target.at,pad.at,FLOOR){
                    // W13 air sortie safety/return/ammo policy (native
                    // siege_counter::air_sortie_safe) is consumed here with
                    // only currently visible contacts, revealed/Passable_Winged
                    // survey lanes and the known online dock. Unknown lanes
                    // or a missing airport-bound flag keep Launch withheld.
                    // NOTE: full Ammo + own_air_sortie_dock is only a partial
                    // launch precondition; it does not prove DockReloadTimers
                    // service completion or a free airfield service slot
                    // (HOOK-12H-M05-REARM-SERVICE).
                    let envs:Vec<skylyn::ra2::l0::site_risk::Envelope>=h.iter().map(|&(p,reach)|
                        skylyn::ra2::l0::site_risk::Envelope{at:p.xy,reach}).collect();
                    let facts=AirSortieFacts{
                        out_of_ammo:n.ammo<=0,
                        surveyed_target:surveyed_target(target.at,frame),
                        surveyed_outbound:surveyed_leg(unit.at,target.at),
                        surveyed_return:surveyed_leg(target.at,pad.at),
                        safe_outbound:siege_counter::air_leg_safe(&envs,unit.at.xy,target.at.xy)
                            &&risk_clear(pad.at,target.at,h),
                        safe_return:siege_counter::air_leg_safe(&envs,target.at.xy,pad.at.xy),
                        airport_bound:flag(&own_name,"AirportBound",false)==Some(true),
                        dock_known:unit.pad.is_some_and(|p|p==pad)
                            &&own_structure_operational(Techno(pad.id.native))==Some(true),
                    };
                    if siege_counter::air_sortie_safe(facts){
                        out.push(Choice{action:Action::Launch{target,pad},utility:5000+r.volley.min(100_000)/1000});
                    }
                }
            }
            Kind::Ferry=>{}
        }
    }
    if out.is_empty()&&unit.kind==Kind::Sea&&n.hp>=80&&n.passengers==0&&let Some(h)=h{
        for t in plans.iter().filter(|t|t.site.mode==GroupMode::Ferry&&t.travel){
            let (Some(id),Some(anchor))=(t.site.own,t.anchor)else{continue;};
            let Some(v)=frame.units.iter().find(|v|v.id==id&&v.ty==t.site.ty&&v.kind==Kind::Ferry
                &&v.cargo_complete&&v.native.passengers>0&&v.cargo==t.manifest().rows())else{continue;};
            if !(6..=24).contains(&m::distance(unit.at,v.at))
                ||!route(unit.ty,Cell(unit.at.cell.0)).is_some_and(|(z,p,id)|
                    client::get(Cell(v.at.cell.0),z)==Ok(id)&&client::get(Cell(v.at.cell.0),p)==Ok(1))
                ||!assets.iter().any(|a|a.id==anchor.id&&a.ty==anchor.ty&&a.ready&&a.role==Role::Yard){continue;}
            let convoy=Convoy{id,ty:v.ty,at:v.at,anchor};
            if let Some(post)=best_step(unit.ty,unit.at,v.at,None,&h)
                &&m::distance(post,v.at)>=3{
                out.push(Choice{action:Action::Escort{convoy,post},utility:600});break;
            }
        }
        if out.is_empty(){
            // W13 landing support before generic patrol scan: legal positive
            // shore projection + visible matching threats + safe water post.
            if let Some((_carrier,post))=landing_support_choice(me,u,unit,frame,sea_landings,&h){
                // Already at the safe support post: hold it (native keeps the
                // support assignment without re-issuing a move every frame).
                // No dedicated landing-support task memory exists yet, so a
                // new support post is expressed through existing Patrol move.
                if m::distance(unit.at,post)>1{
                    out.push(Choice{action:Action::Patrol{goal:post,post},utility:700});
                }
            }else{
                let goals=patrol_candidates(unit,patrol,recent,memories,frame,now,&h);
                for goal in goals.into_iter().take(3){
                    if let Some(post)=best_step(unit.ty,unit.at,goal,None,&h){
                        out.push(Choice{action:Action::Patrol{goal,post},utility:80});break;
                    }
                }
            }
        }
    }
    out
}
fn patrol_candidates(unit:&Unit,committed:Option<Post>,recent:&[Post],memories:&[SeaMemory],frame:&Frame,now:u64,h:&[(Post,i32)])->Vec<Post>{
    let Some((z,p,id))=route(unit.ty,Cell(unit.at.cell.0))else{return vec![];};
    let valid=|goal:Post|{
        let cell=Cell(goal.cell.0);
        crate::adapter_facts::is_cell_in_playfield(cell)==Ok(true)
            &&(2..=24).contains(&m::distance(unit.at,goal))
            &&!recent.iter().any(|&v|m::distance(v,goal)<=3)
            &&client::get(cell,Prop::Revealed)==Ok(1)&&client::get(cell,p)==Ok(1)
            &&client::get(cell,z)==Ok(id)&&client::get(cell,Prop::BridgeDeck)==Ok(0)
            &&risk_clear(goal,goal,h)
    };
    if let Some(g)=committed{return if valid(g){vec![g]}else{vec![]};}
    let mut candidates=vec![];
    // W13 search policy: remembered sea contacts are projected with rule
    // weapon/sensor/water-component evidence and selected by native
    // naval::select_search_cell; no remembered raw handle is looked up and
    // no attack target is synthesized. Unexplained own-damage markers are
    // not projected yet (no host last-hit fact; see 12H-HOOKS W13-2).
    let own_name=name(unit.ty).unwrap_or_default();
    let sensor_sight=u32::try_from(integer(&own_name,"SensorsSight",0).unwrap_or(0).max(0)).unwrap_or(0);
    let rank=client::get(Techno(unit.id.native),Prop::Rank).unwrap_or(0);
    let mut remembered=Vec::new();
    for c in memories.iter().filter(|c|c.seen<now&&now-c.seen<=900
        &&!frame.contacts.iter().any(|t|t.id==c.id&&t.ty==c.ty)).take(8){
        if client::budget_left()<FLOOR{break;}
        let g=Post{cell:c.cell,xy:c.xy};
        if !valid(g){continue;}
        let Ok(contact_id)=u64::try_from(c.id)else{continue;};
        let Some(tn)=name(c.ty)else{continue;};
        let Some(underwater)=flag(&tn,"Underwater",false)else{continue;};
        let Some(output)=search_fire(unit.ty,c.ty,rank)else{continue;};
        let connected=c.water_zone.is_some_and(|wz|wz==id);
        let sensed=client::get(Cell(c.cell.0),Prop(392)).ok().is_some_and(|v|v!=0);
        remembered.push(naval::RememberedSeaContact{id:contact_id,cell:c.xy,visible:false,
            underwater,sensed,weapon_output_milli:output,connected,
            known_water:true,previous_target:false});
    }
    // Current visible sea contacts are legal search witnesses:
    // NavalContactVisible(391)/NavalContactSensedAt(392) only on the
    // currently visible contact cell; Err/HIDDEN stays unsensed/Unknown and
    // never reads a hidden object or hidden fog. Visible submerged unsensed
    // contacts can therefore ask for a sensor search via select_search_cell.
    for c in frame.contacts.iter().filter(|c|c.domain==TargetDomain::Sea
        &&c.id!=0&&c.ty!=0&&c.hp>0).take(8){
        if client::budget_left()<FLOOR{break;}
        let cell=Cell::at(c.at.xy.0,c.at.xy.1);
        if crate::adapter_facts::is_cell_in_playfield(cell)!=Ok(true)||client::get(cell,Prop::Revealed)!=Ok(1){continue;}
        if client::get(Techno(c.id),Prop(391))==Ok(0){continue;}
        let Some(tn)=name(c.ty)else{continue;};
        let Some(underwater)=flag(&tn,"Underwater",false)else{continue;};
        let Some(output)=search_fire(unit.ty,c.ty,rank)else{continue;};
        let connected=client::get(cell,z)==Ok(id)&&client::get(cell,p)==Ok(1);
        let sensed=client::get(cell,Prop(392)).ok().is_some_and(|v|v!=0);
        let Ok(contact_id)=u64::try_from(c.id)else{continue;};
        remembered.push(naval::RememberedSeaContact{id:contact_id,cell:c.at.xy,visible:true,
            underwater,sensed,weapon_output_milli:output,connected,known_water:connected,
            previous_target:unit.native.target==c.id});
    }
    if !remembered.is_empty()
        &&let Some((_contact,cell))=naval::select_search_cell(unit.at.xy,sensor_sight,&[],&remembered){
        if let Some(goal)=memories.iter().find(|c|c.xy==cell).map(|c|Post{cell:c.cell,xy:c.xy})
            &&valid(goal){candidates.push((0,m::distance(unit.at,goal),goal));}
    }
    for len in [8i32,12,16]{for (dx,dy) in [(0,-1),(-1,0),(1,0),(0,1),(-1,-1),(1,-1),(-1,1),(1,1)]{
        if client::budget_left()<FLOOR{break;}
        let (Ok(x),Ok(y))=(u16::try_from(i32::from(unit.at.xy.0)+len*dx),
            u16::try_from(i32::from(unit.at.xy.1)+len*dy))else{continue;};
        let g=post(Cell::at(x,y));if !valid(g){continue;}
        let fringe=[(-1i32,0),(1,0),(0,-1),(0,1)].into_iter().any(|(dx,dy)|{
            let (Ok(x),Ok(y))=(u16::try_from(i32::from(x)+dx),u16::try_from(i32::from(y)+dy))else{return false;};
            client::get(Cell::at(x,y),Prop::Revealed)==Ok(0)
        });
        candidates.push((if fringe{1}else{2},m::distance(unit.at,g),g));
    }}
    candidates.sort_by_key(|(rank,d,g)|(*rank,*d,g.cell.0));candidates.into_iter().map(|(_,_,g)|g).collect()
}
/// Avoid taking ground-director time when no positive maritime/air type
/// exists in the complete own census. Cheap category and cached naval flag.
pub(super) fn has_actor(own:&[(ActorId,i64)])->bool{
    let mut types=std::collections::BTreeSet::new();
    for &(_,ty) in own{
        if client::budget_left()<255_000||types.len()>=64{break;}
        if !types.insert(ty){continue;}
        let Ok(kind)=client::get(TypeRef(ty),Prop::Category)else{continue;};
        if kind==Category::Aircraft as i64||kind==Category::Vehicle as i64&&aux_production::sea_type(ty)==Some(true){
            return true;
        }
    }
    false
}
// Active tasks, pinned observation, and fresh candidate discovery have
// separate limits. Rank 0 = active, 1..=3 = pinned, 4 = ordinary.
fn review_slot(rank:u8,allow_new:bool,active:usize,pinned:usize,fresh:usize,checked:usize)->bool{
    match rank{
        0=>active<ACTIVE_REVIEW,
        1..=3=>pinned<PINNED_REVIEW,
        4=>allow_new&&fresh<ACTORS&&checked<32,
        _=>false,
    }
}
/// Observation-frame selection: only already-existing Ferry group plans,
/// mobility-pinned priorities/ferry goals or a tracked single trip may compute
/// enemy_ferry_plans. A merely observed/pinned-by-type Ferry (no plan/goal/
/// priority/tracked) is not selected, so observation never rediscovers plans.
fn observation_ferry_frame(frame:&Frame,plans:&[Plan],priorities:&[ActorId],
    goals:&[(ActorId,Pad)],tracked:Option<skylyn::ra2::runtime::specialist::Trip>)->Option<Frame>{
    let selected:BTreeSet<i64>=frame.units.iter().filter(|u|u.kind==Kind::Ferry&&{
        plans.iter().any(|t|t.site.mode==GroupMode::Ferry&&t.site.own==Some(u.id))
            ||priorities.contains(&u.id)
            ||goals.iter().any(|(id,_)|*id==u.id)
            ||tracked.is_some_and(|t|t.carrier.id==u.id&&t.carrier.ty==u.ty)
    }).map(|u|u.id.native).collect();
    if selected.is_empty(){return None;}
    let mut view=frame.clone();
    view.units.retain(|u|u.kind==Kind::Ferry&&selected.contains(&u.id.native));
    if view.units.is_empty(){return None;}
    Some(view)
}
/// Pure gate documenting allow_new behavior unchanged vs observation-only
/// existence-gated projection (complete frame required in both).
fn ferry_plan_projection_enabled(allow_new:bool,frame_complete:bool,observation_selected:bool)->bool{
    frame_complete&&(allow_new||observation_selected)
}
pub(super) fn project(me:House,grant:Delegation,assets:&[Asset],own:&[(ActorId,i64)],auth:&mut Authority,
    mut frame:Frame,priorities:&[ActorId],goals:&[(ActorId,Pad)],tracked:Option<skylyn::ra2::runtime::specialist::Trip>,
    focus:Option<(i64,i64)>,watch:&[ActorId],patrols:&[(ActorId,Post)],recent:&[Post],memories:&[SeaMemory],
    plans:&[Plan],allow_new:bool,now:u64)->Frame{
    // Reserve observation slots independent of the three new actors. Group
    // ferries and orphan witnesses precede rotated ordinary candidates.
    let mut rows=own.to_vec();
    // Ferry carriers are pinned (bounded) so enemy-shore ferry-capture/taxi
    // planning can inspect their live Native/cargo facts even on fresh slots.
    let ferry_ids:BTreeSet<i64>=own.iter().filter(|(_,ty)|mode(*ty)==Some(Kind::Ferry))
        .map(|(id,_)|id.native).collect();
    let priority=|id:&ActorId|if priorities.contains(id){0}
        else if tracked.is_some_and(|t|t.carrier.id==*id){1}
        else if plans.iter().any(|t|t.site.own==Some(*id)&&t.site.mode==GroupMode::Ferry)
            ||goals.iter().any(|(a,_)|a==id){2}
        else if watch.contains(id)||ferry_ids.contains(&id.native){3}else{4};
    rows.sort_by_key(|(id,_)|(priority(id),*id));
    let pinned=rows.iter().take_while(|(id,_)|priority(id)<4).count();
    if rows.len()>pinned{let len=rows.len()-pinned;rows[pinned..].rotate_left(((now/60) as usize).wrapping_mul(32)%len);}
    let (mut checked,mut active,mut pinned_checked,mut fresh)=(0,0,0,0);
    for (id,ty) in rows{
        if client::budget_left()<FLOOR{break;}
        let rank=priority(&id);
        if !review_slot(rank,allow_new,active,pinned_checked,fresh,checked){
            if rank==4{break;} // remaining rows are ordinary candidates
            continue;
        }
        if (1..=3).contains(&rank){pinned_checked+=1;}
        else if rank==4{checked+=1;}
        let Some(kind)=mode(ty)else{continue;};let u=Techno(id.native);
        if !grant.allows_entity(Domain::Forces,grouped(u))||client::get(u,Prop::Owner)!=Ok(me.0)
            ||client::get(u,Prop::Type)!=Ok(ty){continue;}
        let Ok(raw)=client::get(u,Prop::Cell)else{continue;};
        if raw==NO_HANDLE{continue;}
        let at=post(Cell(raw));
        let Some(native)=read_native(u,ty,kind,at)else{continue;};
        let risk_excluded=own_risk(u);
        let pad=if kind==Kind::Sortie&&!risk_excluded{exact_dock(u,ty,assets,if native.landed{Some(at)}else{None})}else{None};
        let cargo=if kind==Kind::Ferry{
            if native.passengers==0{Some(vec![])}
            else if let Some(t)=tracked.filter(|t|t.carrier.id==id&&t.carrier.ty==ty){
                let cargo=vec![(t.passenger.id.native,t.passenger.ty)];
                (native.passengers==1&&cargo_matches(me,grant,u,native.passengers,&cargo)).then_some(cargo)
            }else if let Some(t)=plans.iter().find(|t|t.site.own==Some(id)&&t.site.ty==ty&&t.site.mode==GroupMode::Ferry){
                let cargo=t.manifest().rows();
                // If manifest changed, still attempt fresh exact observation.
                if cargo_matches(me,grant,u,native.passengers,&cargo){Some(cargo)}
                else{exact_cargo(me,grant,u,native.passengers)}
            }else{exact_cargo(me,grant,u,native.passengers)}
        }else{None};
        auth.allowed.insert((id,Domain::Forces));
        frame.units.push(Unit{id,ty,at,kind,native,pad,cargo_complete:cargo.is_some(),
            cargo:cargo.unwrap_or_default(),choices:vec![],risk_excluded});
        if rank==0{active+=1;}else if rank==4{fresh+=1;}
    }
    let observation_frame=if allow_new{None}else{observation_ferry_frame(&frame,plans,priorities,goals,tracked)};
    if allow_new{
        // F6/W13 enemy-shore ferry capture/taxi planning from legal visible/own facts.
        // allow_new path unchanged: original frame, loaded-only group exception.
        if ferry_plan_projection_enabled(true,frame.complete,false)
            &&client::budget_left()>=FLOOR+160_000{
            let ferry_plans=if frame.units.iter().any(|u|u.kind==Kind::Ferry){enemy_ferry_plans(me,assets,own,&frame,plans,tracked,goals,now,false)}else{Vec::new()};
            frame.ferry_plans=ferry_plans;
        }
        // W13 shore threat ordering is computed once per callback (never per unit).
        let shore=if frame.units.iter().any(|u|u.kind==Kind::Sea){
            shore_priority_targets(me,&frame,focus)
        }else{Vec::new()};
        // W13 real pending sea landings (traveling Ferry plan / boarded single
        // trip with own loaded carrier + legal positive shore projection).
        let sea_landings=if frame.units.iter().any(|u|u.kind==Kind::Sea){
            sea_landing_candidates(me,&frame,plans,tracked)
        }else{Vec::new()};
        // First read all own actors, then quote (escort needs the live convoy).
        let mut quoted=0;
        for i in 0..frame.units.len(){
            let unit=&frame.units[i];let id=unit.id;
            let planned_ferry=frame.ferry_plans.iter().any(|p|p.carrier==id.native);
            if priorities.contains(&id)||client::budget_left()<FLOOR||(!planned_ferry&&quoted>=ACTORS){continue;}
            let mut goal=goals.iter().find(|(a,_)|*a==id).map(|(_,p)|*p);
            if let Some(t)=plans.iter().find(|t|t.site.raw==id.native&&t.site.mode==GroupMode::Ferry){
                if !t.travel||t.site.own!=Some(id)||t.site.ty!=unit.ty||t.anchor.is_none_or(|p|
                    !assets.iter().any(|a|a.id==p.id&&a.ty==p.ty&&a.role==Role::Yard&&a.ready)){continue;}
                goal=t.anchor;
            }
            if let Some(t)=tracked.filter(|t|t.carrier.id.native==id.native){
                if t.carrier.id!=id||t.carrier.ty!=unit.ty{continue;}
                goal=Some(t.anchor);
            }
            let result=choices(me,Techno(id.native),unit,&frame,assets,goal,focus,
                patrols.iter().find(|(a,_)|*a==id).map(|(_,p)|*p),recent,memories,plans,&shore,
                &sea_landings,now);
            frame.units[i].choices=result;
            quoted+=1;
        }
    }else if let Some(view)=observation_frame{
        // Observation-only frames: compute enemy_ferry_plans solely for the
        // already-existing Ferry group/pinned carriers in `view`; no choices,
        // new actor discovery, shore priorities or sea landings are opened.
        if ferry_plan_projection_enabled(false,frame.complete,true)
            &&client::budget_left()>=FLOOR+160_000{
            frame.ferry_plans=enemy_ferry_plans(me,assets,own,&view,plans,tracked,goals,now,true);
        }
    }
    frame
}
pub(super) fn current_pad(me:House,p:Pad,airport:bool,ledger:&IdentityLedger)->bool{
    let u=Techno(p.id.native);
    ledger.own(p.id.native).is_some_and(|o|o.id==p.id&&o.ty==p.ty)
        &&client::get(u,Prop::Owner)==Ok(me.0)&&client::get(u,Prop::Type)==Ok(p.ty)
        &&client::get(u,Prop::OnMap)==Ok(1)&&client::get(u,Prop::UnderConstruction)==Ok(0)
        &&client::get(u,Prop::HealthPercent).is_ok_and(|hp|hp>0)
        &&if airport{client::get(u,Prop::Cell)==Ok(p.at.cell.0)&&classify(TypeRef(p.ty))==Some(Role::Building(Item::Aircraft))}
          else{classify(TypeRef(p.ty))==Some(Role::Yard)&&client::get(u,Prop::Cell).is_ok_and(|c|m::distance(post(Cell(c)),p.at)<=4)}
}
pub(super) fn admit(me:House,grant:Delegation,ledger:&IdentityLedger,u:Techno,ty:i64,at:CellKey,
    action:Action,frame:Option<&Frame>)->bool{
    let Some(frame)=frame else{return false;};
    let Some(unit)=frame.units.iter().find(|a|a.id.native==u.0&&a.ty==ty&&a.at.cell==at)else{return false;};
    if own_actor_operational_blocked(u){return false;}
    if u64::try_from(client::frame())!=Ok(frame.observed_at)||client::get(u,Prop::Cell)!=Ok(at.0)
        ||mode(ty)!=Some(unit.kind)||read_native(u,ty,unit.kind,unit.at)!=Some(unit.native)
        ||unit.risk_excluded||own_risk(u)
        ||!unit.admissible(frame,action)||!unit.choices.iter().any(|q|q.action==action){return false;}
    if let Some(c)=action.target(){
        let t=Techno(c.id);
        // Same-tick sighting from the one existing visible-enemy query.
        if client::get(t,Prop::OnMap)!=Ok(1)||client::get(t,Prop::Type)!=Ok(c.ty)
            ||client::get(t,Prop::Cell)!=Ok(c.at.cell.0)||!client::get(t,Prop::Health).is_ok_and(|hp|hp>0)
            ||fire(u,ty,unit.kind,c).is_none(){return false;}
    }
    match action{
        Action::Fire{target}=>fire(u,ty,unit.kind,target).is_some_and(|r|m::fire_ring(r,unit.at,target.at)),
        Action::Launch{pad,target}=>current_pad(me,pad,true,ledger)
            &&compatible_dock(ty,pad.ty)==Some(true)
            &&own_structure_operational(Techno(pad.id.native))==Some(true)
            &&air_leg_known(unit.at,target.at,MIN_BUDGET+10_000)&&air_leg_known(target.at,pad.at,MIN_BUDGET+10_000)
            &&surveyed_leg(unit.at,target.at)&&surveyed_leg(target.at,pad.at)
            &&surveyed_target(target.at,frame),
        Action::Recover{pad}=>current_pad(me,pad,true,ledger)
            &&compatible_dock(ty,pad.ty)==Some(true)
            &&own_structure_operational(Techno(pad.id.native))==Some(true)
            &&air_leg_known(unit.at,pad.at,MIN_BUDGET+10_000)
            &&surveyed_leg(unit.at,pad.at),
        Action::Patrol{goal,post}=>route(ty,Cell(at.0)).is_some_and(|facts|{
            let cell=Cell(goal.cell.0);
            client::get(cell,Prop::Revealed)==Ok(1)&&client::get(cell,facts.0)==Ok(facts.2)
                &&client::get(cell,facts.1)==Ok(1)&&client::get(cell,Prop::BridgeDeck)==Ok(0)
                &&engagement::clear_segment(facts,Cell(at.0),Cell(post.cell.0),&mut BTreeMap::new(),MIN_BUDGET+10_000)
        }),
        Action::Escort{convoy,post}=>{
            let Some(v)=frame.units.iter().find(|v|v.id==convoy.id&&v.ty==convoy.ty&&v.at==convoy.at)else{return false;};
            let carrier=Techno(convoy.id.native);
            ledger.own(carrier.0).is_some_and(|o|o.id==v.id&&o.ty==v.ty)
                &&client::get(carrier,Prop::Owner)==Ok(me.0)&&client::get(carrier,Prop::Type)==Ok(v.ty)
                &&client::get(carrier,Prop::Cell)==Ok(v.at.cell.0)
                &&grant.allows_entity(Domain::Forces,grouped(carrier))
                &&read_native(carrier,v.ty,Kind::Ferry,v.at)==Some(v.native)
                &&cargo_matches(me,grant,carrier,v.native.passengers,&v.cargo)
                &&current_pad(me,convoy.anchor,false,ledger)
                &&route(ty,Cell(at.0)).is_some_and(|facts|
                    client::get(Cell(v.at.cell.0),facts.0)==Ok(facts.2)
                        &&client::get(Cell(v.at.cell.0),facts.1)==Ok(1)
                        &&engagement::clear_segment(facts,Cell(at.0),Cell(post.cell.0),
                            &mut BTreeMap::new(),MIN_BUDGET+10_000))
        },
        Action::Sail{target,post}=>{
            route(ty,Cell(at.0)).is_some_and(|facts|{
                (target.domain!=TargetDomain::Sea||client::get(Cell(target.at.cell.0),facts.0)==Ok(facts.2))
                &&engagement::clear_segment(facts,Cell(at.0),Cell(post.cell.0),&mut BTreeMap::new(),MIN_BUDGET+10_000)
            })
        }
        Action::Ferry{anchor,post}=>{
            let own_anchor=current_pad(me,anchor,false,ledger);
            let enemy_anchor=frame.ferry_plans.iter().any(|p|p.loaded&&p.carrier==unit.id.native
                &&p.carrier_ty==ty&&p.target==anchor.id.native&&p.target_ty==anchor.ty
                &&p.drop==anchor.at&&p.cargo==unit.cargo)
                &&frame.contacts.iter().any(|c|c.id==anchor.id.native&&c.ty==anchor.ty
                    &&c.domain==TargetDomain::Land&&c.hp>0)
                &&client::get(Techno(anchor.id.native),Prop::Owner)!=Ok(me.0)
                &&client::get(Techno(anchor.id.native),Prop::OnMap)==Ok(1)
                &&client::get(Techno(anchor.id.native),Prop::Type)==Ok(anchor.ty)
                &&client::get(Techno(anchor.id.native),Prop::HealthPercent).is_ok_and(|h|h>0);
            (own_anchor||enemy_anchor)
                &&cargo_matches(me,grant,u,unit.native.passengers,&unit.cargo)
                &&hazards(frame,ty,Kind::Ferry).is_some_and(|h|{
                    let projection=legal_shore_projection_handle(me,unit.id.native,ty,
                        anchor.at,Some(&h),MIN_BUDGET+10_000);
                    let shore_ok=if own_anchor{
                        skylyn::ra2::runtime::mobility::shore::shore_approach(&projection)
                            !=skylyn::ra2::runtime::mobility::shore::ShoreApproach::Unsafe
                    }else{projection.legal_positive()};
                    risk_clear(unit.at,post,&h)&&shore_ok
                })
                &&(!enemy_anchor||crate::adapter_facts::ground_walkable(Cell(anchor.at.cell.0))==Ok(true))
                &&route(ty,Cell(at.0)).is_some_and(|facts|{
                    let landing=Cell(anchor.at.cell.0);
                    client::get(landing,Prop::Passable_Foot)==Ok(1)
                        &&client::get(landing,Prop::BridgeDeck)==Ok(0)
                        &&client::get(landing,Prop::Obstructed)==Ok(0)
                        &&(enemy_anchor||client::get(landing,facts.0)==Ok(facts.2))
                        &&engagement::clear_segment(facts,Cell(at.0),Cell(post.cell.0),
                            &mut BTreeMap::new(),MIN_BUDGET+10_000)
                })
        }
    }
}

pub(super) fn regional_ore(me:House,assets:&[Asset],auth:&Authority,offers:&[Offer],now:u64)
    ->Option<m::RegionalOre>{
    if !native_mineral_view_available() { return None; }
    let bays:Vec<_>=assets.iter().filter(|a|a.role==Role::Building(Item::Refinery)&&a.ready).collect();
    if bays.is_empty(){return None;}
    let mut bay_ids:Vec<_>=bays.iter().map(|a|a.id).collect();bay_ids.sort_unstable();
    let offer=offers.iter().filter(|o|o.item==Item::Refinery&&o.cost>0).min_by_key(|o|(o.cost,o.product))?;
    // Footing is an actual existing construction yard, outside the nearby
    // refinery service area. This is a separate positive regional sample,
    // not a merge into the old complete local stock/haul estimate.
    for yard in assets.iter().filter(|a|a.role==Role::Yard&&a.ready&&auth.permits(a.id,Domain::Production)).take(4){
        let home=post(Cell(yard.cell.0));
        if client::budget_left()<FLOOR+120_000{return None;}
        if bays.iter().any(|b|m::distance(post(Cell(b.cell.0)),home)<=24){continue;}
        let mut miners=Vec::new();
        let mut facts=None;
        for a in assets.iter().filter(|a|a.role==Role::Truck&&auth.permits(a.id,Domain::Forces)){
            let at=Cell(a.cell.0);
            if m::distance(post(at),home)>12{continue;}
            let Some((zone,pass))=front::ground(TypeRef(a.ty))else{continue;};
            let Ok(id)=client::get(at,zone)else{continue;};
            if id<=0||client::get(at,Prop::BridgeDeck)!=Ok(0)||client::get(at,pass)!=Ok(1){continue;}
            if facts.is_none(){facts=Some((zone,pass,id));}
            if facts==Some((zone,pass,id)){miners.push(a.id);}
        }
        if miners.len()<2{continue;}
        let (zone,pass,id)=facts?;
        let site=super::site(me,offer.product,Cell(yard.cell.0))?;
        if !super::placeable(me,offer.product,site){continue;}
        let raw=pages::<128>(Find::cells().near(Cell(yard.cell.0),12*256)
            .seen_by(me).where_prop(mineral_prop(),Op::Gt,0),2);
        let rows=raw.complete().ok()?;
        let mut stock=0u32;
        let mut seen=std::collections::BTreeSet::new();
        for raw in rows{
            if !seen.insert(raw){continue;}
            if client::budget_left()<FLOOR{return None;}
            let c=Cell(raw);
            let amount=client::get(c,mineral_prop()).ok()?;
            if amount>0&&client::get(c,Prop::Obstructed).ok()?==0
                &&client::get(c,Prop::BridgeDeck).ok()?==0&&client::get(c,zone).ok()?==id
                &&client::get(c,pass).ok()?==1
                &&m::distance(post(c),post(Cell(site.0)))<=14
                &&bays.iter().all(|b|m::distance(post(c),post(Cell(b.cell.0)))>18){
                let units=if AUTONOMOUS {u32::try_from(amount).ok().filter(|&n|n<=256)?}else{1};
                stock=stock.saturating_add(units);
            }
        }
        if stock>=55{return Some(m::RegionalOre{at:now,yard:yard.id,yard_ty:yard.ty,product:offer.product,site,
            miners,bays:bay_ids,lower_stock:stock,complete:true});}
    }
    None
}

#[cfg(test)]
mod round12_tests{
    use super::*;
    #[test]
    fn round12_observation_only_preserves_pinned_slots(){
        assert!(review_slot(0,false,0,0,0,0));
        assert!(review_slot(1,false,ACTIVE_REVIEW,0,ACTORS,32));
        assert!(review_slot(2,false,ACTIVE_REVIEW,0,ACTORS,32));
        assert!(review_slot(3,false,ACTIVE_REVIEW,0,ACTORS,32));
        assert!(!review_slot(4,false,0,0,0,0));
        assert!(!review_slot(1,true,0,PINNED_REVIEW,0,0));
        assert!(!review_slot(0,true,ACTIVE_REVIEW,0,0,0));
        assert!(review_slot(4,true,ACTIVE_REVIEW,PINNED_REVIEW,0,0));
        assert!(!review_slot(4,true,0,0,ACTORS,0));
    }
    #[test]
    fn facts02_parasite_or_tank_bunker_only_positive_ok_excludes(){
        use vera20k_sdk::{Status,Techno};
        assert!(risk_state(Ok(true),Ok(None)));
        assert!(risk_state(Ok(false),Ok(Some(Techno(1)))));
        assert!(risk_state(Err(Status::Unsupported),Ok(Some(Techno(1)))));
        assert!(risk_state(Ok(true),Err(Status::Unsupported)));
        assert!(!risk_state(Ok(false),Ok(None)));
        // Err/Unsupported is Unknown and must not become false-safe exclusion
        // or invent a positive risk.
        assert!(!risk_state(Err(Status::Unsupported),Ok(None)));
        assert!(!risk_state(Ok(false),Err(Status::Unsupported)));
        assert!(!risk_state(Err(Status::Refused),Err(Status::Unsupported)));
    }
    #[test]
    fn round12_manifest_requires_unique_handles_not_unique_pairs(){
        assert!(manifest_shape(50,2,&[(51,101),(52,101)]));
        assert!(!manifest_shape(50,2,&[(51,101),(51,102)]));
        assert!(!manifest_shape(50,2,&[(51,101),(51,101)]));
        assert!(!manifest_shape(50,2,&[(50,101),(52,101)]));
        assert!(!manifest_shape(50,1,&[(NO_HANDLE,101)]));
        assert!(!manifest_shape(50,1,&[(51,NO_HANDLE)]));
        assert!(!manifest_shape(50,2,&[(51,101)]));
        assert!(!manifest_shape(50,0,&[]));
        assert!(!manifest_shape(50,9,&[(51,101);9]));
    }
    #[test]
    fn dynamic_manifest_capacity_accepts_more_than_eight_up_to_storage_cap(){
        let rows=|n:i64| -> Vec<(i64,i64)> {(0..n).map(|i|(51+i,101)).collect()};
        assert!(manifest_shape(50,9,&rows(9)));
        assert!(manifest_shape(50,16,&rows(16)));
        assert!(!manifest_shape(50,17,&rows(17)));
        assert!(manifest_shape_with_capacity(50,12,&rows(12),12));
        assert!(!manifest_shape_with_capacity(50,13,&rows(13),12));
        assert!(!manifest_shape(50,9,&rows(8)));
        assert_eq!(manifest_capacity_limit(Some(8)),8);
        assert_eq!(manifest_capacity_limit(Some(12)),12);
        assert_eq!(manifest_capacity_limit(Some(16)),16);
        assert_eq!(manifest_capacity_limit(Some(20)),16);
        assert_eq!(manifest_capacity_limit(Some(0)),0);
        assert_eq!(manifest_capacity_limit(None),16);
    }
    #[test]
    fn host_spatial_flag_rows_require_explicit_target_and_never_fake_unreachable(){
        // Empty page from old Host Unsupported/Err/fog/unscanned stays Unknown.
        assert_eq!(host_flag_row_outcome(&[],99,true),None);
        assert_eq!(host_flag_row_outcome(&[],99,false),None);
        // Only an explicit target row proves Host 1 (Reachable) or 0 (Unreachable).
        assert_eq!(host_flag_row_outcome(&[99],99,true),Some(true));
        assert_eq!(host_flag_row_outcome(&[99],99,false),Some(false));
        // Another cell's row is not evidence about the target.
        assert_eq!(host_flag_row_outcome(&[100],99,true),None);
        assert_eq!(host_flag_row_outcome(&[100],99,false),None);
    }
    #[test]
    fn air_route_prefix_is_walked_through_counter_prefix_safe(){
        let from=post(Cell::at(2,2));let to=post(Cell::at(6,4));
        let route=air_route(from.xy,to.xy);
        assert_eq!(route.last().copied(),Some(to.xy));
        assert!(route.iter().all(|&(x,y)|x.abs_diff(from.xy.0).max(y.abs_diff(from.xy.1))<=4));
        let mut seen=0;
        assert!(siege_counter::counter_prefix_safe(from.xy,&route,|_,_|{seen+=1;true}));
        assert_eq!(seen,route.len());
        // A veto on the goal cell rejects the whole prefix; self route is empty/true.
        assert!(!siege_counter::counter_prefix_safe(from.xy,&route,|_,_|false));
        assert!(siege_counter::counter_prefix_safe(from.xy,&air_route(from.xy,from.xy),|_,_|false));
    }
}

#[cfg(test)]
mod ferry_shore_tests{
    use super::*;
    use skylyn::ra2::runtime::mobility::shore::{OnceLanding,ShoreApproach,ShorePostProjection,safe_approach_post,shore_approach};
    #[test]
    fn ferry_planner_uses_safe_shore_step_or_falls_back_only_when_unknown(){
        let from=post(Cell::at(12,20));let anchor=post(Cell::at(20,20));
        let safe_post=post(Cell::at(16,20));
        let base=ShorePostProjection{actor:skylyn::core::ActorId{session:1,native:20,incarnation:1},
            front:anchor,water_zone:Some(3),front_connected:Some(true),
            posts:vec![safe_post],safe_posts:vec![safe_post],hazards_checked:true,complete:true};
        assert_eq!(shore_approach(&base),ShoreApproach::Safe(safe_post));
        assert_eq!(safe_approach_post(&base,from,anchor,4),Some(safe_post));
        // Old Host/unsupported/budget-incomplete survey is Unknown: legacy
        // risk_clear best_step fallback remains allowed, never treated unsafe.
        assert_eq!(shore_approach(&ShorePostProjection{complete:false,..base.clone()}),ShoreApproach::Unknown);
        assert_eq!(safe_approach_post(&ShorePostProjection{complete:false,..base.clone()},from,anchor,4),None);
        // Complete hazard-checked survey without safe post withholds landing.
        let unsafe_only=ShorePostProjection{safe_posts:vec![],..base.clone()};
        assert_eq!(shore_approach(&unsafe_only),ShoreApproach::Unsafe);
        assert_eq!(safe_approach_post(&unsafe_only,from,anchor,4),None);
        // Bounded retry ledger prevents duplicate attempts/consumption.
        let mut l=OnceLanding::new(3,180);
        assert!(l.begin(1));l.failed(1);assert!(!l.begin(2));assert!(l.begin(181));
    }
    #[test]
    fn landing_support_post_requires_complete_positive_projection_and_clear_leg(){
        let from=post(Cell::at(100,100));
        let support=post(Cell::at(104,100));
        let drop=post(Cell::at(110,100));
        let base=ShorePostProjection{actor:skylyn::core::ActorId{session:1,native:20,incarnation:1},
            front:drop,water_zone:Some(3),front_connected:Some(true),
            posts:vec![support],safe_posts:vec![support],hazards_checked:true,complete:true};
        assert!(landing_support_post_legal(&base,from,support,&[]));
        assert!(!landing_support_post_legal(&base,from,post(Cell::at(105,100)),&[]));
        assert!(!landing_support_post_legal(&ShorePostProjection{complete:false,..base.clone()},from,support,&[]));
        assert!(!landing_support_post_legal(&ShorePostProjection{front_connected:None,..base.clone()},from,support,&[]));
        assert!(!landing_support_post_legal(&ShorePostProjection{hazards_checked:false,..base.clone()},from,support,&[]));
        assert!(!landing_support_post_legal(&ShorePostProjection{safe_posts:vec![],..base.clone()},from,support,&[]));
        let hazard=[(post(Cell::at(102,100)),2)];
        assert!(!landing_support_post_legal(&base,from,support,&hazard));
    }
    fn group_plan_fixture(loaded:bool,_tracked_carrier:Option<i64>)->(Unit,Plan,Vec<naval::FerryTarget>,Pad){
        let drop=post(Cell::at(20,20));
        let native=Native{intent:Intent::Idle,target:0,destination:0,landed:true,ammo:0,
            capacity:0,ready:true,hp:900,passengers:if loaded{1}else{0},zone:4};
        let cargo=if loaded{vec![(40,50)]}else{vec![]};
        let unit=Unit{id:ActorId{session:1,native:30,incarnation:1},ty:130,at:post(Cell::at(10,10)),
            kind:Kind::Ferry,native,pad:None,cargo_complete:true,cargo,choices:vec![],risk_excluded:false};
        let manifest=skylyn::ra2::runtime::specialist::group::Manifest::new(if loaded{vec![(40,50)]}else{vec![]}).unwrap();
        let site=skylyn::ra2::runtime::specialist::group::Site{mode:GroupMode::Ferry,raw:30,ty:130,
            owner:1,at:post(Cell::at(10,10)),own:Some(unit.id),hp:90,cargo:Some(manifest),space:0,
            capacity:2};
        let anchor=Pad{id:ActorId{session:0,native:90,incarnation:0},ty:900,at:drop};
        let mut members=[None;MANIFEST_STORAGE_CAP];
        if loaded{members[0]=Some(skylyn::ra2::runtime::specialist::Identity{
            id:ActorId{session:1,native:40,incarnation:1},ty:50});}
        let plan=Plan{site,anchor:Some(anchor),members,want:1,
            started:1,travel:loaded,attempt:1};
        let targets=vec![naval::FerryTarget{entity:90,ty:900,cell:(20,20),capture:true,
            building:true,visible:true,invulnerable:false}];
        (unit,plan,targets,anchor)
    }
    #[test]
    fn loaded_enemy_group_plan_requires_exact_unique_target_drop_and_tracked_owner(){
        let (unit,plan,targets,anchor)=group_plan_fixture(true,None);
        assert_eq!(loaded_enemy_group_anchor(&unit,&plan,&targets,false),Some(anchor));
        assert_eq!(enemy_group_plan_anchor(&unit,&[plan],None,&targets),
            (true,Some((&plan,anchor))));
        // Old skip preserved for tracked single-trip carrier, empty boarding,
        // duplicate/mismatched plans, hidden/foreign targets and mismatches.
        assert_eq!(loaded_enemy_group_anchor(&unit,&plan,&targets,true),None);
        let tracked_same=skylyn::ra2::runtime::specialist::Trip{
            passenger:skylyn::ra2::runtime::specialist::Identity{
                id:ActorId{session:1,native:40,incarnation:1},ty:50},
            carrier:skylyn::ra2::runtime::specialist::Identity{id:unit.id,ty:unit.ty},
            anchor,boarded:1};
        let tracked_other=skylyn::ra2::runtime::specialist::Trip{
            carrier:skylyn::ra2::runtime::specialist::Identity{
                id:ActorId{session:1,native:31,incarnation:1},ty:130},..tracked_same};
        assert_eq!(enemy_group_plan_anchor(&unit,&[plan],Some(tracked_same),&targets).1,None);
        assert_eq!(enemy_group_plan_anchor(&unit,&[plan],Some(tracked_other),&targets).1,
            Some((&plan,anchor)));
        assert_eq!(enemy_group_plan_anchor(&unit,&[plan,plan],None,&targets).1,None);
        assert_eq!(enemy_group_plan_anchor(&unit,&[],None,&targets),(false,None));
        let (_,empty,empty_targets,_)=group_plan_fixture(false,None);
        assert_eq!(loaded_enemy_group_anchor(&unit,&empty,&empty_targets,false),None);
        let mut stale=plan;stale.travel=false;
        assert_eq!(loaded_enemy_group_anchor(&unit,&stale,&targets,false),None);
        let mut bad=unit.clone();bad.cargo=vec![(41,50)];
        assert_eq!(loaded_enemy_group_anchor(&bad,&plan,&targets,false),None);
        let mut bad=unit.clone();bad.cargo_complete=false;
        assert_eq!(loaded_enemy_group_anchor(&bad,&plan,&targets,false),None);
        let mut bad=unit.clone();bad.native.passengers=2;
        assert_eq!(loaded_enemy_group_anchor(&bad,&plan,&targets,false),None);
        let mut bad=plan;bad.site.ty=131;
        assert_eq!(loaded_enemy_group_anchor(&unit,&bad,&targets,false),None);
        let mut bad=plan;bad.site.own=None;
        assert_eq!(loaded_enemy_group_anchor(&unit,&bad,&targets,false),None);
        assert_eq!(loaded_enemy_group_anchor(&unit,&plan,&[],false),None,"hidden/absent target");
        let mut hidden_targets=targets.clone();hidden_targets[0].visible=false;
        assert_eq!(loaded_enemy_group_anchor(&unit,&plan,&hidden_targets,false),None);
        let mut hostile_targets=targets.clone();hostile_targets[0].invulnerable=true;
        assert_eq!(loaded_enemy_group_anchor(&unit,&plan,&hostile_targets,false),None);
        let mut wrong_targets=targets.clone();wrong_targets[0].ty=901;
        assert_eq!(loaded_enemy_group_anchor(&unit,&plan,&wrong_targets,false),None);
        let mut bad_anchor=plan;bad_anchor.anchor=Some(Pad{at:Post{cell:CellKey(1),xy:(21,20)},..anchor});
        assert_eq!(loaded_enemy_group_anchor(&unit,&bad_anchor,&targets,false),None,"anchor cell/xy mismatch rejected");
        // Only the exact anchor drop survives option filtering; mismatched anchor drops yield none.
        let drop_opt=|xy:(u16,u16)|naval::FerryDropOption{pickup:(20,20),drop:xy,
            drop_visible:true,carrier_reach_pickup:true,carrier_reach_drop:true,
            carrier_safe_pickup:true,carrier_safe_drop:true,passenger_reach_pickup:true,
            passenger_safe_pickup:true,passenger_approachable_drop:true,passenger_safe_exit:true};
        let opts=vec![drop_opt((20,20)),drop_opt((21,20))];
        assert_eq!(filter_ferry_options_for_anchor(opts.clone(),anchor).len(),1);
        let other=Pad{at:post(Cell::at(22,20)),..anchor};
        assert!(filter_ferry_options_for_anchor(opts,other).is_empty());
    }
    #[test]
    fn observation_group_plan_get_ferry_view_and_empty_group_anchor(){
        let (unit,loaded,targets,anchor)=group_plan_fixture(true,None);
        let (empty_unit,empty_plan,empty_targets,empty_anchor)=group_plan_fixture(false,None);
        let mut other=unit.clone();other.id=ActorId{session:1,native:31,incarnation:1};
        let frame=Frame{observed_at:1,complete:true,contacts:vec![],
            units:vec![unit.clone(),other.clone()],ferry_plans:vec![]};
        // Observation + existing loaded travel group plan: only that carrier is
        // selected for enemy_ferry_plans; contacts/complete remain complete and
        // no extra ferry unit/new plan carrier is admitted into the view.
        let view=observation_ferry_frame(&frame,&[loaded],&[],&[],None).expect("group plan view");
        assert_eq!(view.units.len(),1);
        assert_eq!(view.units[0].id,unit.id);
        assert!(view.complete&&view.contacts.is_empty());
        assert!(view.ferry_plans.is_empty());
        // Observation + existing untraveled empty GroupBoard plan: selected too,
        // and its exact empty anchor is admitted only on observation frames.
        let mut empty_other=empty_unit.clone();empty_other.id=other.id;
        let empty_frame=Frame{observed_at:1,complete:true,contacts:vec![],
            units:vec![empty_unit.clone(),empty_other],ferry_plans:vec![]};
        let view_empty=observation_ferry_frame(&empty_frame,&[empty_plan],&[],&[],None)
            .expect("empty GroupBoard observation view");
        assert_eq!(view_empty.units.len(),1);
        assert_eq!(view_empty.units[0].id,empty_unit.id);
        assert_eq!(enemy_group_plan_anchor_ex(&empty_unit,&[empty_plan],None,&empty_targets,true).1,
            Some((&empty_plan,empty_anchor)));
        assert_eq!(enemy_group_plan_anchor_ex(&empty_unit,&[empty_plan],None,&empty_targets,false).1,
            None,"allow_new path keeps old empty group skip");
        // Exact safety mismatches never produce an empty group anchor.
        let mut bad=empty_unit.clone();bad.cargo=vec![(40,50)];
        assert_eq!(enemy_group_plan_anchor_ex(&bad,&[empty_plan],None,&empty_targets,true).1,None);
        let mut bad=empty_unit.clone();bad.native.passengers=1;
        assert_eq!(enemy_group_plan_anchor_ex(&bad,&[empty_plan],None,&empty_targets,true).1,None);
        let mut bad=empty_plan;bad.travel=true;
        assert_eq!(enemy_group_plan_anchor_ex(&empty_unit,&[bad],None,&empty_targets,true).1,None);
        let mut bad=empty_plan;bad.site.cargo=None;
        assert_eq!(enemy_group_plan_anchor_ex(&empty_unit,&[bad],None,&empty_targets,true).1,None);
        let mut bad_targets=empty_targets.clone();bad_targets[0].visible=false;
        assert_eq!(enemy_group_plan_anchor_ex(&empty_unit,&[empty_plan],None,&bad_targets,true).1,None);
        assert_eq!(enemy_group_plan_anchor(&unit,&[loaded],None,&targets),
            (true,Some((&loaded,anchor))));
    }
    #[test]
    fn observation_without_plan_is_empty_and_allow_new_gate_unchanged(){
        let (unit,_plan,_targets,anchor)=group_plan_fixture(false,None);
        let frame=Frame{observed_at:1,complete:true,contacts:vec![],units:vec![unit.clone()],ferry_plans:vec![]};
        // A merely observed Ferry (no existing plan/goal/priority/tracked) must
        // not trigger observation discovery: ferry_plans remain empty.
        assert!(observation_ferry_frame(&frame,&[],&[],&[],None).is_none());
        assert!(!ferry_plan_projection_enabled(false,true,false));
        // Pinned existing ferry actors (priority/goal/tracked) may be selected.
        assert!(observation_ferry_frame(&frame,&[],&[unit.id],&[],None).is_some());
        assert!(observation_ferry_frame(&frame,&[],&[],&[(unit.id,anchor)],None).is_some());
        let trip=skylyn::ra2::runtime::specialist::Trip{
            passenger:skylyn::ra2::runtime::specialist::Identity{
                id:ActorId{session:1,native:40,incarnation:1},ty:50},
            carrier:skylyn::ra2::runtime::specialist::Identity{id:unit.id,ty:unit.ty},
            anchor,boarded:1};
        assert!(observation_ferry_frame(&frame,&[],&[],&[],Some(trip)).is_some());
        // allow_new gate remains independent of observation selection and still
        // requires a complete frame; incomplete frames never project on either path.
        assert!(ferry_plan_projection_enabled(true,true,false));
        assert!(ferry_plan_projection_enabled(false,true,true));
        assert!(!ferry_plan_projection_enabled(true,false,false));
        assert!(!ferry_plan_projection_enabled(false,false,true));
    }
}

#[cfg(test)]
mod round31_operational_tests{
    use super::*;
    #[test]
    fn foreign_shore_battery_unknown_operational_is_not_mechanically_rejected(){
        assert!(foreign_structure_threat_possible(Ok(0),Ok(1)));
        assert!(!foreign_structure_threat_possible(Ok(0),Ok(0)),"visible Operational false may tighten threat");
        assert!(!foreign_structure_threat_possible(Ok(1),Ok(1)));
        assert!(foreign_structure_threat_possible(Err(Status::Unsupported),Err(Status::Unsupported)),"old Host/HIDDEN stays possible threat");
        assert!(foreign_structure_threat_possible(Ok(0),Err(Status::Gone)));
    }
    #[test]
    fn own_dock_latch_requires_online_and_completed_structure(){
        assert_eq!(own_structure_latch_online(Ok(1),Ok(0)),Some(true));
        assert_eq!(own_structure_latch_online(Ok(0),Ok(0)),Some(false),"Offline/Derelict excluded");
        assert_eq!(own_structure_latch_online(Ok(1),Ok(1)),Some(false),"under construction excluded");
        assert_eq!(own_structure_latch_online(Err(Status::Unsupported),Ok(0)),None,"old Host Online stays unknown, not promoted");
        assert_eq!(own_operational_gate(Ok(1),Ok(0),Ok(1),Ok(0),Ok(0),Ok(0)),Some(true));
        assert_eq!(own_operational_gate(Ok(1),Ok(0),Ok(0),Ok(0),Ok(0),Ok(0)),Some(false),"Operational false known unavailable");
        assert_eq!(own_operational_gate(Ok(1),Ok(0),Ok(1),Ok(1),Ok(0),Ok(0)),Some(false),"nonzero reason rejects");
        assert_eq!(own_operational_gate(Ok(1),Ok(0),Ok(1),Ok(0),Ok(1),Ok(0)),Some(false),"EMP blocks");
        assert_eq!(own_operational_gate(Ok(1),Ok(0),Ok(1),Ok(0),Ok(0),Ok(1)),Some(false),"Temporal blocks");
        assert_eq!(own_operational_gate(Ok(1),Ok(0),Err(Status::Unsupported),Err(Status::Unsupported),Ok(0),Ok(0)),Some(true),"old Host falls back old latch");
        assert_eq!(own_operational_gate(Ok(0),Ok(0),Ok(1),Ok(0),Ok(0),Ok(0)),Some(false),"Operational true does not widen old latch false");
        assert_eq!(own_operational_gate(Ok(1),Ok(0),Ok(1),Ok(0),Err(Status::Unsupported),Err(Status::Unsupported)),Some(true),"old EMP/Temporal fallback");
        assert!(actor_operational_blocked(Ok(0),Ok(0),Ok(0),Ok(0)),"unit Operational false blocks admit");
        assert!(actor_operational_blocked(Ok(1),Ok(2),Ok(0),Ok(0)),"unit nonzero reason blocks admit");
        assert!(actor_operational_blocked(Ok(1),Ok(0),Ok(1),Ok(0)),"unit EMP blocks admit");
        assert!(actor_operational_blocked(Ok(1),Ok(0),Ok(0),Ok(1)),"unit Temporal blocks admit");
        assert!(!actor_operational_blocked(Ok(1),Ok(0),Ok(0),Ok(0)));
        assert!(!actor_operational_blocked(Err(Status::Unsupported),Err(Status::Unsupported),Ok(0),Ok(0)),"old Host unit falls back legacy gates");
    }
}

#[cfg(test)]
mod round33_movement_status_tests{
    use super::*;
    fn zero_post()->Post{Post{cell:CellKey(0),xy:(0,0)}}
    fn sample_choices()->Vec<Choice>{
        let post=zero_post();
        let contact=Contact{id:1,ty:2,at:post,hp:1,domain:TargetDomain::Land,building:false};
        let pad=Pad{id:ActorId{session:0,native:2,incarnation:0},ty:3,at:post};
        let convoy=Convoy{id:ActorId{session:0,native:4,incarnation:0},ty:5,at:post,anchor:pad};
        vec![
            Choice{action:Action::Fire{target:contact},utility:1},
            Choice{action:Action::Sail{target:contact,post},utility:2},
            Choice{action:Action::Patrol{goal:post,post},utility:3},
            Choice{action:Action::Escort{convoy,post},utility:4},
            Choice{action:Action::Launch{target:contact,pad},utility:5},
            Choice{action:Action::Recover{pad},utility:6},
            Choice{action:Action::Ferry{anchor:pad,post},utility:7},
        ]
    }
    #[test]
    fn withheld_sea_sortie_ferry_choices_are_empty_and_normal_fire_is_unchanged(){
        let all=sample_choices();
        for kind in [Kind::Sea,Kind::Sortie,Kind::Ferry]{
            assert!(all.iter().any(|c|c.action.kind()==kind),"fixture covers {kind:?}");
        }
        let withheld=withheld_movement_choices(true,all.clone());
        assert!(withheld.is_empty(),"withheld Sea/Sortie/Ferry produce no Sea Sortie/Ferry/Recover/Fire choices");
        let normal=withheld_movement_choices(false,all.clone());
        assert_eq!(normal,all,"non-withheld choice list unchanged");
        assert!(normal.iter().any(|c|matches!(c.action,Action::Fire{..})),"normal Fire semantics unchanged");
        assert_eq!(normal.iter().filter(|c|matches!(c.action,Action::Fire{..})).count(),1);
    }
    #[test]
    fn old_host_err_hidden_falls_back_and_positive_status_withholds(){
        assert!(movement_status_withheld_reads(Ok(1),Ok(0),Ok(1)),"EMP active withholds");
        assert!(movement_status_withheld_reads(Ok(0),Ok(1),Ok(1)),"Temporal targeted withholds");
        assert!(movement_status_withheld_reads(Ok(0),Ok(0),Ok(0)),"Operational false withholds");
        assert!(!movement_status_withheld_reads(Ok(0),Ok(0),Ok(1)),"Operational true alone does not withhold");
        assert!(movement_status_withheld_reads(Err(Status::Unsupported),Err(Status::Unsupported),Ok(0)),"Operational false still withholds with unavailable EMP/Temporal");
        assert!(movement_status_withheld_reads(Ok(1),Err(Status::Unsupported),Err(Status::Unsupported)),"positive EMP withholds when other facts unavailable");
        assert!(!movement_status_withheld_reads(Ok(2),Ok(0),Ok(1)),"malformed status values are ignored, not treated as true");
        assert!(!movement_status_withheld_reads(Err(Status::Unsupported),Err(Status::Unsupported),Err(Status::Unsupported)),"old Host Err/Unsupported/HIDDEN keeps legacy choices");
        assert!(!movement_status_withheld_reads(Err(Status::Gone),Err(Status::Gone),Err(Status::Gone)),"HIDDEN/Gone old Host fallback unchanged");
        assert!(!movement_status_withheld_reads(Ok(0),Ok(0),Err(Status::Unsupported)),"missing Operational not treated as blocked");
    }
}
