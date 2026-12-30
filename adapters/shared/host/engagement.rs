//! Bounded host interpretation for actor-local ground battles. All enemy
//! references originate in this callback's existing seen_by/Visible/enemy
//! query; never read a remembered hidden unit. Rules facts may be cached,
//! while live health, range modifiers, target, and mission never are.
use super::*;
use skylyn::ra2::{
    l0::combat::{DirectFire, WeaponMatch},
    runtime::front::{ActorSliceCoverage, Contact, Front, FrontCoverage, SliceCoverage, Unit,
        rotation::Post, tactical::{Incoming, Mission as LocalMission,
        NativeIntent, Pair, Ring, Slice, Victim}},
};
use vera20k_sdk::Layer;

const LOCAL_FLOOR: i32 = 145_000;
const MAX_PAIRS: usize = 8;
const MAX_ACTORS: usize = 4;
/// Sentinel pair tag used only inside an actor's Slice.pairs to carry the
/// current Host-visible liberation mapping (victim -> controller) to the
/// runtime without changing frozen pair/contact struct layouts. Sentinels
/// have a negative impossible type, answer=None, incoming=None, hp=0 and
/// engage flags false, so every existing hazard/ready/threat/target matcher
/// ignores them. Real type ids are positive.
const LIBERATION_PAIR_TAG: i64 = i64::MIN;
#[derive(Clone,Copy)]
struct LiberationPair { victim: i64, controller: i64, control_reach: Option<i32> }
fn liberation_marker(immune_code: i64) -> Pair {
    Pair { engaged_by_target: false,
        victim: Victim { contact: Contact { target: 0, ty: LIBERATION_PAIR_TAG,
            hp: immune_code, cell: skylyn::ra2::CellKey(0), xy: (0,0), building: false },
            ty: LIBERATION_PAIR_TAG },
        hp: 0, answer: None, incoming: Incoming::None, shooting_me: false }
}
fn liberation_sentinel(victim: i64, controller: i64, control_reach: Option<i32>) -> Pair {
    Pair { engaged_by_target: false,
        victim: Victim { contact: Contact { target: victim, ty: LIBERATION_PAIR_TAG,
            hp: control_reach.map_or(-1, i64::from),
            cell: skylyn::ra2::CellKey(controller), xy: (0,0), building: false },
            ty: LIBERATION_PAIR_TAG },
        hp: 0, answer: None, incoming: Incoming::None, shooting_me: false }
}
/// Public-rules controller control reach facts. Foreign controller state is
/// never read with own-only observed_weapon_ranges (props 352/353 are
/// own-seat visible only and return HIDDEN/Unsupported for a visible hostile).
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct ControlWeaponReachFacts{never_use:bool,mind_control:bool,range_leptons:i32}
fn control_none_weapon(w:&str)->bool{
    w.is_empty()||w.eq_ignore_ascii_case("none")||w.eq_ignore_ascii_case("<none>")
}
/// Native tactics::mind_control_reach analogue over base weapon slots: a
/// non-NeverUse weapon with warhead MindControl contributes
/// ceil(max(Range,0)/256) cells; the largest matching slot wins. Unsafe
/// Missing/unknown slots or weapon facts return None (Unknown reach), never
/// zero, so a caller cannot mistake an unprojected controller for harmless.
fn public_control_reach_from_facts(
    turret_count:i32,weapon_count:i32,clear_all:bool,multi_weapon:bool,
    mut slot_weapon:impl FnMut(usize)->Result<Option<String>,()>,
    mut weapon_facts:impl FnMut(&str)->Option<ControlWeaponReachFacts>,
)->Option<i32>{
    if clear_all||multi_weapon||turret_count<0{return None;}
    let slots:Vec<usize>=if turret_count>0{
        if !(0..=18).contains(&weapon_count){return None;}
        (0..usize::try_from(weapon_count).ok()?).collect()
    }else{vec![0,1]};
    let mut found=false;
    let mut best=0i32;
    for slot in slots{
        let Some(weapon)=slot_weapon(slot).ok()?else{continue;};
        let facts=weapon_facts(&weapon)?;
        if !facts.mind_control||facts.never_use{continue;}
        let reach=facts.range_leptons.max(0).saturating_add(255)/256;
        best=best.max(reach);
        found=true;
    }
    found.then_some(best)
}
fn visible_controller_type(controller:i64,contacts:&[Contact])->Option<i64>{
    if controller<=0{return None;}
    if let Some(c)=contacts.iter().find(|c|c.target==controller&&c.ty>0){return Some(c.ty);}
    if client::budget_left()<LOCAL_FLOOR{return None;}
    // liberation_target (358 ACL) already proved this is a currently visible
    // hostile controller; reading its type is the same visible-object read used
    // for visible contacts in admit(). Never read hidden controller state.
    client::get(Techno(controller),Prop::Type).ok().filter(|&ty|ty>0)
}
/// Rules-only reach for a currently visible hostile controller. Reads public
/// INI/RuleSet values (type weapon slots, weapon Warhead/Warhead.MindControl
/// and Range) and the visible controller type. Missing rules/budget/type stay
/// None (Unknown reach) without marking the liberation scan incomplete.
pub(super) fn public_controller_control_reach(controller:i64,contacts:&[Contact])->Option<i32>{
    let ty=visible_controller_type(controller,contacts)?;
    let n=aux_production::name(ty)?;
    let turret=aux_production::integer(&n,"TurretCount",0)?;
    let count=aux_production::integer(&n,"WeaponCount",0)?;
    let clear_all=aux_production::flag(&n,"ClearAllWeapons",false)?;
    let multi_weapon=aux_production::flag(&n,"MultiWeapon",false)?;
    let slot_rule=|slot:usize|->Result<Option<String>,()>{
        if client::budget_left()<LOCAL_FLOOR{return Err(());}
        let raw=if turret>0{
            if let Ok(count)=usize::try_from(count){if slot>=count{return Ok(None);}}
            rule(&n,&format!("Weapon{}",slot+1)).ok_or(())?
        }else{
            let key=match slot{0=>"Primary",1=>"Secondary",_=>return Ok(None)};
            rule(&n,key).ok_or(())?
        };
        Ok(if control_none_weapon(&raw){None}else{Some(raw)})
    };
    let weapon_fact=|weapon:&str|->Option<ControlWeaponReachFacts>{
        if client::budget_left()<LOCAL_FLOOR{return None;}
        let never_use=aux_production::flag(weapon,"NeverUse",false)?;
        let warhead=rule(weapon,"Warhead")?;
        if warhead.is_empty(){return None;}
        let mind_control=aux_production::flag(&warhead,"MindControl",false)?;
        if !mind_control||never_use{
            return Some(ControlWeaponReachFacts{never_use,mind_control,range_leptons:0});
        }
        let wid=client::lookup(NameKind::Weapon,weapon).ok()?;
        let range=i32::try_from(client::get(TypeRef::new(NameKind::Weapon,wid),Prop::Range).ok()?).ok()?;
        Some(ControlWeaponReachFacts{never_use,mind_control,range_leptons:range})
    };
    public_control_reach_from_facts(turret,count,clear_all,multi_weapon,slot_rule,weapon_fact)
}
/// Provider form used by production and pure projection tests. Only
/// liberation_target Err/Unsupported or an exhausted visible-pair scan marks
/// the pair membership incomplete; a missing controller reach stays
/// control_reach=None on that pair without suppressing the marker or other
/// valid pairs.
fn visible_liberation_pairs_with(
    contacts:&[Contact],
    mut budget:impl FnMut()->i32,
    floor:i32,
    mut liberation_target:impl FnMut(Techno)->Result<Option<Techno>,Status>,
    mut control_reach:impl FnMut(i64)->Option<i32>,
)->(Vec<LiberationPair>,bool){
    let mut pairs=BTreeMap::new();
    let mut complete=true;
    for c in contacts{
        if c.target<=0||c.hp<=0{continue;}
        if budget()<floor{complete=false;break;}
        match liberation_target(Techno(c.target)){
            Ok(Some(controller)) if controller.0>0&&controller.0!=c.target=>{
                // Reach failure/Unknown does not invalidate pair membership or
                // block valid pairs; runtime treats None conservatively.
                let reach=control_reach(controller.0);
                pairs.insert((c.target,controller.0),reach);
            }
            Ok(_)=>{}
            Err(_)=>{complete=false;}
        }
    }
    (pairs.into_iter().map(|((victim,controller),control_reach)|
        LiberationPair{victim,controller,control_reach}).collect(),complete)
}
/// Authoritative current-frame visible liberation pairs from Host Prop 359.
/// Only contacts already in the current visible hostile ground scan are
/// queried; Err/old-Host/Copilot marks the scan incomplete (Unknown, no
/// confirmed-empty claim). Controller control reach is estimated from public
/// rules for the visible controller type; missing rules stay None (Unknown)
/// without suppressing the pair, sentinel or marker.
fn visible_liberation_pairs(contacts:&[Contact])->(Vec<LiberationPair>,bool){
    visible_liberation_pairs_with(contacts,
        ||client::budget_left(),LOCAL_FLOOR,
        |victim|crate::adapter_facts::liberation_target(victim),
        |controller|public_controller_control_reach(controller,contacts))
}
fn append_liberation_channel(pairs:&mut Vec<Pair>,immune:Result<bool,Status>,
    liberation:&[LiberationPair]){
    let immune_code=match immune{Ok(true)=>1,Ok(false)=>0,Err(_)=>-1};
    pairs.push(liberation_marker(immune_code));
    for lp in liberation{
        if lp.victim>0&&lp.controller>0&&lp.victim!=lp.controller{
            pairs.push(liberation_sentinel(lp.victim,lp.controller,lp.control_reach));
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct RulePair {
    own: Option<Ring>,
    danger: Option<Ring>,
    single: bool,
}
thread_local! {
    static PAIRS: std::cell::RefCell<BTreeMap<(i64,i64,i64), RulePair>> = Default::default();
    static DANGER: std::cell::RefCell<BTreeMap<(i64,i64),Incoming>> = Default::default();
    static GROUND: std::cell::RefCell<BTreeMap<i64,bool>> = Default::default();
    static LIVE: std::cell::RefCell<BTreeMap<i64,Option<bool>>> = Default::default();
    static OPEN: std::cell::RefCell<BTreeMap<i64,Option<bool>>> = Default::default();
}
pub(super) fn invalidate() { PAIRS.with(|c| c.borrow_mut().clear()); DANGER.with(|c|c.borrow_mut().clear()); GROUND.with(|c|c.borrow_mut().clear()); LIVE.with(|c|c.borrow_mut().clear()); OPEN.with(|c|c.borrow_mut().clear()); }
fn to_ring(f:DirectFire)->Ring{Ring{minimum:f.minimum_range_leptons,maximum:f.range_leptons,
    volley:f.volley_milli,rate90:f.output90_milli}}

// The native Engage property needs an object viewpoint; the current SDK's
// public client getter and House-valued seen_by do not supply that contract.
// Only ordinary rule modes are estimated here; do not pass a Techno as House.
fn plain_pair(attacker: i64, target: i64, rank: i64) -> Option<RulePair> {
    let key = (attacker, target, rank);
    if let Some(p) = PAIRS.with(|c|c.borrow().get(&key).copied()) { return Some(p); }
    let n = aux_production::name(attacker)?;
    use aux_production::{flag, integer};
    if !matches!(rank, 0..=2) || integer(&n,"TurretCount",0)? > 0 { return None; }
    let deploy_fire=flag(&n,"DeployFire",false)?;
    if deploy_fire&&(client::get(TypeRef(attacker),Prop::Category)!=Ok(Category::Infantry as i64)||!flag(&n,"Deployer",false)?||!matches!(integer(&n,"DeployFireWeapon",1)?,0|1)){return None;}
    for k in ["Gunner","DeployToFire","IsGattling","OpenTopped",
        "Suicide","Spawned","Naval","Underwater"] {
        if flag(&n,k,false)? { return None; }
    }
    if !rule(&n,"Spawns")?.is_empty() || !rule(&n,"DeploysInto")?.is_empty()
        || !rule(&n,"Enslaves")?.is_empty() { return None; }
    let mut primary = rule(&n,"Primary")?;
    let mut secondary = rule(&n,"Secondary")?;
    if rank == 2 {
        let elite = rule(&n,"ElitePrimary")?;
        if !elite.is_empty() { primary = elite; }
        let elite = rule(&n,"EliteSecondary")?;
        if !elite.is_empty() { secondary = elite; }
    }
    // A missing/unknown rules projection is not an unarmed enemy.
    let mut guns = 0;
    let mut matches = Vec::new();
    for (slot,name) in [primary, secondary].into_iter().enumerate() {
        if name.is_empty() { continue; }
        guns += 1;
        match aux_production::direct_match(&name,target,false)? {
            WeaponMatch::Direct(f) => matches.push((slot,f)),
            WeaponMatch::Incompatible => {},
            WeaponMatch::Unmodeled(_) => return None,
        }
    }
    let mut own:Option<Ring> = None;
    let mut danger:Option<Ring> = None;
    for (slot,f) in matches.into_iter().map(|(slot,f)|(slot,to_ring(f))) {
        // Alternative slots are not simultaneous. The own ring is the
        // intersection; the danger radius is the upper envelope.
        if !deploy_fire||slot==0 {own = Some(match own {
            None=>f,
            Some(p)=>Ring{minimum:p.minimum.max(f.minimum),maximum:p.maximum.min(f.maximum),
                volley:p.volley.min(f.volley),rate90:p.rate90.min(f.rate90)},
        });}
        danger = Some(match danger {
            None=>f,
            Some(p)=>Ring{minimum:p.minimum.min(f.minimum),maximum:p.maximum.max(f.maximum),
                volley:p.volley.max(f.volley),rate90:p.rate90.max(f.rate90)},
        });
    }
    let p = RulePair{own:own.filter(|r|r.minimum<r.maximum),danger,single:guns==1&&!deploy_fire};
    PAIRS.with(|c|{let mut c=c.borrow_mut();if c.len()<2048 {c.insert(key,p);}});
    Some(p)
}

fn bool_prop(u: Techno, p: Prop) -> Option<bool> {
    match client::get(u,p).ok()? {0=>Some(false),1=>Some(true),_=>None}
}
/// F32: only public wire Ok(0)/Ok(1) are boolean facts. Err (old Host
/// Unsupported, foreign/hidden Refused/Gone, malformed/NotFound) is
/// unavailable/Unknown and must never be treated as true or false.
fn status_prop_value(result: Result<i64, Status>) -> Option<bool> {
    match result { Ok(0)=>Some(false), Ok(1)=>Some(true), _=>None }
}
fn status_prop(u: Techno, p: Prop) -> Option<bool> { status_prop_value(client::get(u,p)) }
/// F32 new StandardPlayer status layer (new Host props; old Host returns
/// Unsupported -> None). `Blocked` is a Front planning refusal for:
/// - EmpActive==true (EMP disables weapons),
/// - Operational==false (deactivated/PoweredBy unpowered/offline/derelict/
///   Ares toggle; Operational does NOT include house LowPower/EMP/Temporal),
/// - TemporalTargeted==true (Temporal chain lock: should not plan fire;
///   planner refusal, native fire-error remains final).
/// BerserkActive==true is `Uncertain`/Unknown, NOT Blocked: berserk control
/// may still permit native firing; Front conservatively withholds planning
/// instead of asserting native cannot-fire. None/old Host/HIDDEN never
/// creates a true fact and leaves the prior legacy gates unchanged.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum NewStatusGate { Clear, Blocked, Uncertain }
fn new_status_gate(emp_active:Option<bool>, temporal_targeted:Option<bool>,
    berserk_active:Option<bool>, operational:Option<bool>) -> NewStatusGate {
    if emp_active==Some(true)||operational==Some(false)||temporal_targeted==Some(true){
        NewStatusGate::Blocked
    }else if berserk_active==Some(true){
        NewStatusGate::Uncertain
    }else{
        NewStatusGate::Clear
    }
}
// F32 new StandardPlayer props. Raw ids keep shared host.rs compilable
// under older wasm-sdk pins (e.g. vera20k-copilot) where named constants
// 442/444/446/448 may not exist; old Host still returns Err/Unsupported.
const PROP_BERSERK_ACTIVE: Prop = Prop(442);
const PROP_TEMPORAL_TARGETED: Prop = Prop(444);
const PROP_EMP_ACTIVE: Prop = Prop(446);
const PROP_OPERATIONAL: Prop = Prop(448);
fn new_status_gate_for(u:Techno)->NewStatusGate{
    new_status_gate(status_prop(u,PROP_EMP_ACTIVE),status_prop(u,PROP_TEMPORAL_TARGETED),
        status_prop(u,PROP_BERSERK_ACTIVE),status_prop(u,PROP_OPERATIONAL))
}
/// True for positive new-status block OR Berserk uncertainty: withhold new
/// fire/move planning without claiming Berserk cannot fire natively. Old
/// Host/Err/HIDDEN gives Clear and falls back to the previous gates.
fn status_gate_withholds(gate:NewStatusGate)->bool{
    !matches!(gate,NewStatusGate::Clear)
}
fn new_status_withholds(u:Techno)->bool{
    status_gate_withholds(new_status_gate_for(u))
}
pub(super) fn weapon_status_withholds(u:Techno)->bool{new_status_withholds(u)}
fn with_status(status:NewStatusGate,legacy:WeaponReadiness)->WeaponReadiness{
    match status{
        NewStatusGate::Blocked=>WeaponReadiness::Blocked,
        NewStatusGate::Uncertain=>WeaponReadiness::Unknown,
        NewStatusGate::Clear=>legacy,
    }
}
/// Cheap intent for the complete friendly roster. Only sampled actors
/// need the expensive fire predicate; omission means Unknown, not false.
pub(super) fn native_basic(u:Techno)->Option<NativeIntent>{
    let raw=client::get(u,Prop::Mission).ok()?;
    let destination=client::get(u,Prop::Destination).ok()?;
    let target=client::get(u,Prop::Target).ok()?;
    let mission=match raw{
        x if [Mission::Guard as i64,Mission::AreaGuard as i64,Mission::Sleep as i64,255].contains(&x)
            &&destination==NO_HANDLE&&client::get(u,Prop::Moving)==Ok(0)=>LocalMission::Idle,
        x if x==Mission::Attack as i64=>LocalMission::Attack,
        x if x==Mission::Move as i64=>LocalMission::Move,
        x if x==Mission::AttackMove as i64=>LocalMission::AttackMove,
        x if x==Mission::Harvest as i64=>LocalMission::Harvest,
        x if x==Mission::Return as i64=>LocalMission::Return,
        _=>LocalMission::Other,
    };
    Some(NativeIntent{mission,target,destination,weapon_ready:None,target_in_range:None,can_fire:None})
}
/// F31: legacy `Prop::WeaponReady` is only the rearm timer (`remaining == 0`).
/// Legacy `Prop::DisableWeapons` is only module effective_stat (Phobos/Ares
/// AttachEffect/timer disable and EMP/offline/Gattling/target legality are
/// not included). Never promote these legacy facts to final readiness.
/// Returns Some(false) only for a positively known legacy block (rearm timer
/// running, finite ammo exhausted/invalid, or module DisableWeapons nonzero);
/// None means Unknown (not proven ready). F32 consumes new Host status props
/// (EmpActive 446 / TemporalTargeted 444 / BerserkActive 442 / Operational 448) in this gate: EMP,
/// Operational=false and TemporalTargeted force Blocked; BerserkActive stays
/// Unknown/Uncertain (not asserted Blocked); old Host/Err/HIDDEN fall back to
/// the legacy facts. A future Host effective-readiness interface must be
/// consumed here once landed (HOOK-F31-EFFECTIVE-READINESS).
fn legacy_readiness_for(u:Techno)->Option<bool>{
    let status=new_status_gate_for(u);
    legacy_readiness_for_status(u,status)
}
fn legacy_readiness_for_status(u:Techno,status:NewStatusGate)->Option<bool>{
    let rearm=client::get(u,Prop::WeaponReady);
    let disable=client::get(u,Prop::DisableWeapons);
    let capacity=client::get(u,Prop::Type).ok()
        .and_then(aux_production::name)
        .and_then(|n|aux_production::integer(&n,"Ammo",-1));
    let ammo=client::get(u,Prop::Ammo);
    match with_status(status,weapon_readiness_gate(rearm,capacity.map(i64::from),ammo,disable,false,false)){
        WeaponReadiness::Blocked=>Some(false),
        WeaponReadiness::Ready=>Some(true),
        WeaponReadiness::Unknown=>None,
    }
}
fn enrich(u:Techno,mut n:NativeIntent)->NativeIntent{
    n.weapon_ready=legacy_readiness_for(u);
    if n.target!=0{
        n.target_in_range=bool_prop(u,Prop::TargetInRange);
        n.can_fire=bool_prop(u,Prop::CanFireAtTarget);
    }
    n
}
pub(super) fn native(u:Techno,idle:bool)->Option<NativeIntent>{
    let n=native_basic(u)?;
    if (n.mission==LocalMission::Idle)!=idle{return None;}
    Some(enrich(u,n))
}
fn land(u:Techno)->bool{
    client::get(u,Prop::Layer).is_ok_and(|v|v==Layer::Ground as i64||v==Layer::Surface as i64)
        && client::get(u,Prop::OnBridge)==Ok(0)
}
fn live_vehicle_kind(vehicle:bool,turreted:bool,gunner:bool,open_topped:bool)->bool{
    vehicle&&(turreted||gunner||open_topped)
}
fn live_vehicle_rule(ty:i64)->Option<bool>{
    if let Some(v)=LIVE.with(|c|c.borrow().get(&ty).copied()){return v;}
    let v=(||{
        let n=aux_production::name(ty)?;
        let live=live_vehicle_kind(
            client::get(TypeRef(ty),Prop::Category).ok()?==Category::Vehicle as i64,
            aux_production::integer(&n,"TurretCount",0)?>0,
            aux_production::flag(&n,"Gunner",false)?,
            aux_production::flag(&n,"OpenTopped",false)?);
        Some(live)
    })();
    LIVE.with(|c|{let mut c=c.borrow_mut();if c.len()<2048{c.insert(ty,v);}});
    v
}
/// A loaded Gunner/OpenTopped vehicle keeps firing its passenger-selected or
/// passenger crew weapons in the native engine; its crew are not a reason to
/// exclude the vehicle from current combat. Ordinary loaded transports stay
/// non-interruptible as before. Rule-driven: no unit names.
fn crew_fire_carrier(u:Techno)->bool{
    let Ok(ty)=client::get(u,Prop::Type) else{return false;};
    if client::get(TypeRef(ty),Prop::Category)!=Ok(Category::Vehicle as i64){return false;}
    let Some(n)=aux_production::name(ty) else{return false;};
    aux_production::flag(&n,"Gunner",false).unwrap_or(false)
        ||aux_production::flag(&n,"OpenTopped",false).unwrap_or(false)
}
/// Positive own-only parasite or two-sided tank-bunker installation risk.
/// Err/Unsupported is Unknown and leaves the existing gates unchanged.
fn risk_state(parasite:Result<bool,Status>,bunker:Result<Option<Techno>,Status>)->bool{
    matches!(parasite,Ok(true))||matches!(bunker,Ok(Some(_)))
}
fn own_risk(u:Techno)->bool{
    risk_state(crate::adapter_facts::has_parasite(u),
        crate::adapter_facts::own_tank_bunker(u))
}
/// Positive own-only repair-bay availability combined with a currently
/// damaged own Vehicle; Err/Unsupported/Gone and healthy/unknown actors keep
/// the previous combat eligibility gates. No bay identity/CanLoad inferred.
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
/// Prop 376: only a visible non-disguised hostile target answering Ok(true)
/// is positively invulnerable. Ok(false)/Err/HIDDEN/Gone/legacy Unsupported
/// preserve the previous rule projection; no timer/mechanism is read.
fn visible_enemy_invulnerable_state(fact:Result<bool,Status>)->bool{matches!(fact,Ok(true))}
/// Three-layer liberation candidate for a known own victim: raw ownership
/// remains own; current foreign control must be positively Ok(true) and
/// own_liberation_controller must name a visible hostile controller handle;
/// controller invulnerability Ok(true) excludes it and Err stays Unknown.
/// Pure projection for Front/Lead integration; never fabricates a hidden
/// controller or grants an attack order by itself (HOOK-12H-LIBERATION-01).
#[allow(dead_code)]
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(super) enum LiberationCandidate{Target(i64),None,Unknown}
#[allow(dead_code)]
pub(super) fn liberation_controller_candidate(victim_raw:i64,controlled:Result<bool,Status>,
    controller:Result<Option<Techno>,Status>,invulnerable:Result<bool,Status>)->LiberationCandidate{
    if victim_raw<=0{return LiberationCandidate::None;}
    match controlled{
        Ok(false)=>return LiberationCandidate::None,
        Err(_)=>return LiberationCandidate::Unknown,
        Ok(true)=>{}
    }
    let handle=match controller{
        Ok(Some(c)) if c.0>0&&c.0!=victim_raw=>c.0,
        Ok(_)=>return LiberationCandidate::None,
        Err(_)=>return LiberationCandidate::Unknown,
    };
    match invulnerable{
        Ok(true)=>LiberationCandidate::None,
        Ok(false)=>LiberationCandidate::Target(handle),
        Err(_)=>LiberationCandidate::Unknown,
    }
}
/// Prop 374 own-only current foreign control. Only Ok(true) denies AI
/// action authorization; Ok(false)/Err/Copilot Unsupported preserve prior gates.
fn controlled_by_foreign_state(fact:Result<bool,Status>)->bool{matches!(fact,Ok(true))}
fn controlled_by_foreign(u:Techno)->bool{
    controlled_by_foreign_state(crate::adapter_facts::controlled_by_foreign(u))
}
pub(super) fn interruptible(u:Techno)->bool{
    let crew=crew_fire_carrier(u);
    !controlled_by_foreign(u)
        && !own_risk(u) && unselected(u) && client::get(u,Prop::Deployed)==Ok(0)
        && (crew || client::get(u,Prop::PassengerCount)==Ok(0))
        && client::get(u,Prop::Transport)==Ok(NO_HANDLE)
        && client::get(u,Prop::Parasite)==Ok(NO_HANDLE) && land(u)
        && !vehicle_awaiting_repair_bay(u)
        // F32: EMP / Operational=false / TemporalTargeted / Berserk uncertainty
        // withhold Front planning and admission; old Host/Err/HIDDEN unchanged.
        && !new_status_withholds(u)
}
/// F31: legacy `WeaponRangeMultiplier`/`WeaponRangeExtra` are module-only
/// effective_stat values; they omit Ares crate/AttachEffect, Phobos per-weapon
/// allow/disallow + extra range, and weapon/context folds. Do not consume them
/// as final effective range. Until a complete effective-range ABI lands
/// (HOOK-F31-EFFECTIVE-RANGE), use the authored base rule ring (identity
/// modifiers). Native TargetInRange/CanFireAtTarget/fire-error remain final.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum WeaponReadiness{Ready,Blocked,Unknown}
/// A module DisableWeapons value is a positive module-layer block; zero/Err
/// cannot prove effective weapons-enabled (Ares/Phobos disable missing).
fn module_weapon_blocked(result:Result<i64,Status>)->bool{
    matches!(result,Ok(v) if v!=0)
}
/// Prepared readiness gate. `effective_known`/`effective_blocked` are the
/// future Host effective status facts (EMP/Deactivated/Gattling/effective
/// disable/target). Legacy callers pass (false,false) and can only obtain
/// Blocked from positive old facts; otherwise Unknown, never Ready.
fn weapon_readiness_gate(rearm:Result<i64,Status>,ammo_capacity:Option<i64>,
    ammo:Result<i64,Status>,module_disable:Result<i64,Status>,
    effective_known:bool,effective_blocked:bool)->WeaponReadiness{
    use WeaponReadiness::{Ready,Blocked,Unknown};
    if matches!(rearm,Ok(0))||module_weapon_blocked(module_disable){return Blocked;}
    if let Some(cap)=ammo_capacity && cap>=0{
        match ammo{Ok(v) if v<=0=>return Blocked,Ok(_)=>{},Err(_)=>return Unknown}
    }
    if !matches!(rearm,Ok(1)){return Unknown;}
    if effective_known{if effective_blocked{Blocked}else{Ready}}else{Unknown}
}
/// Positive known basic fire preconditions for an authored-rule estimate.
/// Unknown effective readiness is not asserted as enabled; no old
/// DisableWeapons==0 or legacy range-prop proof is used.
fn basic_fire_preconditions(ammo_capacity:Option<i64>,ammo:Result<i64,Status>,
    module_disable:Result<i64,Status>)->bool{
    if module_weapon_blocked(module_disable){return false;}
    match ammo_capacity{
        Some(cap) if cap>=0=>matches!(ammo,Ok(v) if v>0),
        Some(_)=>true,
        None=>false,
    }
}
pub(super) fn base_range_mods()->(i64,i64){(vera20k_sdk::FIXED_ONE,0)}
pub(super) fn module_disable_blocks(result:Result<i64,Status>)->bool{module_weapon_blocked(result)}
/// F32: Host mobility's existing read_native call uses this as the conservative
/// `Native.ready` basic precondition. True for legacy positive blocks OR any
/// new-status withholding (EmpActive/TemporalTargeted/Operational=false and
/// Berserk uncertainty). For Berserk this is a planning refusal, not a claim
/// that native Berserk cannot fire; its WeaponReadiness remains Unknown.
pub(super) fn legacy_weapon_blocked(u:Techno)->bool{
    let status=new_status_gate_for(u);
    if !matches!(status,NewStatusGate::Clear){return true;}
    matches!(legacy_readiness_for_status(u,status),Some(false))
}
pub(super) fn adjusted(r:Ring, mods:(i64,i64), upper:bool)->Option<Ring>{
    let product=i128::from(r.maximum)*i128::from(mods.0);
    let scale=i128::from(vera20k_sdk::FIXED_ONE);
    let radius=(if upper {(product+scale-1)/scale}else{product/scale})+i128::from(mods.1);
    let maximum=i32::try_from(radius).ok()?;
    (maximum>r.minimum).then_some(Ring{maximum,..r})
}
fn visible_land(ty:i64,c:Contact)->Option<bool>{
    // Only properties the client may read on a *seen* foreign object.
    if client::get(Techno(c.target),Prop::OnBridge).ok()?!=0 {return Some(false);}
    if let Some(v)=GROUND.with(|memo|memo.borrow().get(&ty).copied()){return Some(v);}
    let v=type_ground(ty,c.building)?;
    GROUND.with(|memo|{let mut memo=memo.borrow_mut();if memo.len()<2048{memo.insert(ty,v);}});
    Some(v)
}
pub(super) fn type_ground(ty:i64,building:bool)->Option<bool>{
    let n=aux_production::name(ty)?;
    if aux_production::flag(&n,"Naval",false)?||aux_production::flag(&n,"Underwater",false)?
        ||aux_production::flag(&n,"JumpJet",false)?||aux_production::flag(&n,"BalloonHover",false)?
        ||aux_production::flag(&n,"Aircraft",false)?{return Some(false);}
    if building{return Some(true);}
    let speed=rule(&n,"SpeedType")?.to_ascii_lowercase();
    let infantry=client::get(TypeRef(ty),Prop::Category).ok()?==Category::Infantry as i64;
    Some(matches!(speed.as_str(),"foot"|"wheel"|"track") || speed.is_empty()&&infantry)
}
fn seen_danger(ty:i64, own_ty:i64)->Option<Incoming>{
    if let Some(v)=DANGER.with(|c|c.borrow().get(&(ty,own_ty)).copied()){return Some(v);}
    let result=seen_danger_rules(ty,own_ty)?;
    DANGER.with(|c|{let mut c=c.borrow_mut();if c.len()<2048{c.insert((ty,own_ty),result);}});
    Some(result)
}
/// Positive SDK `OccupiedReach` (cells) for an own or currently visible
/// occupied structure. Hidden or unsupported objects return Err; they never
/// yield an envelope. Output and minimum range stay unobserved.
fn occupied_hazard(c:Contact)->Option<Incoming>{
    let reach=crate::adapter_facts::occupied_reach(Techno(c.target)).ok()?;
    (reach>0).then(||Incoming::Occupied{reach:i32::try_from(reach).unwrap_or(i32::MAX)})
}
/// A visible Gunner/OpenTopped carrier with no static gun rules and SDK
/// `active_weapon == -1` (no live dynamic weapon slot) is currently unarmed.
/// Non-negative indices are never mapped to guessed rule names; static-gun
/// carriers remain Unknown.
fn dynamic_carrier_unarmed(c:Contact)->bool{
    let Some(n)=aux_production::name(c.ty) else{return false;};
    let category=client::get(TypeRef(c.ty),Prop::Category).ok();
    if !matches!(category,Some(x) if x==Category::Vehicle as i64||x==Category::Infantry as i64){return false;}
    let dynamic=aux_production::flag(&n,"Gunner",false).unwrap_or(false)
        ||aux_production::flag(&n,"OpenTopped",false).unwrap_or(false);
    if !dynamic{return false;}
    // Any special/unknown rule path stays Unknown rather than unarmed.
    if ["C4","Spawned","Suicide","IsGattling","DeployFire","Naval","Underwater"]
        .iter().any(|k|aux_production::flag(&n,k,false)!=Some(false)){return false;}
    if !["Spawns","DeploysInto","Enslaves","SuperWeapon","SuperWeapon2"]
        .iter().all(|k|rule(&n,k).is_some_and(|v|v.is_empty())){return false;}
    let static_gun=["Primary","Secondary","ElitePrimary","EliteSecondary"]
        .iter().any(|k|rule(&n,k).is_some_and(|v|!v.is_empty()));
    if static_gun{return false;}
    crate::adapter_facts::active_weapon(Techno(c.target))==Ok(-1)
}
/// Resolve the own object's live ActiveWeapon rules index to the actual rules
/// weapon section. The Host exposes the ruleset-wide Weapon ID (the same ID
/// `lookup(NameKind::Weapon,name)` returns), not a guessed unit slot. Both
/// the name lookup and the rules round-trip must agree; -1 is a positive "no
/// current weapon", while Err/malformed names are unknown (None).
fn active_weapon_rule(u:Techno)->Option<Option<String>>{
    let index=crate::adapter_facts::active_weapon(u).ok()?;
    if index<0{return Some(None);}
    let id=i32::try_from(index).ok()?;
    let mut buf=[0u8;128];
    let name=client::name_of(NameKind::Weapon,id,&mut buf).ok()?;
    if name.is_empty(){return None;}
    match client::lookup(NameKind::Weapon,name){Ok(v) if v==id=>Some(Some(name.to_owned())),_=>None}
}
/// Merge alternative direct-fire estimates (carrier gun + OpenTopped passenger
/// weapons): longest reach, widest inner envelope and best volley/sustained
/// output. This stays an authored-rule estimate; Pair.ready still requires
/// native TargetInRange/CanFireAtTarget (exact for current target) before any
/// order; legacy WeaponReady is rearm-only, never a complete readiness claim.
fn merge_ring(a:Option<Ring>,b:Ring)->Ring{
    match a{None=>b,Some(p)=>Ring{minimum:p.minimum.min(b.minimum),
        maximum:p.maximum.max(b.maximum),volley:p.volley.max(b.volley),rate90:p.rate90.max(b.rate90)}}
}
fn open_topped_rule(ty:i64)->Option<bool>{
    if let Some(v)=OPEN.with(|c|c.borrow().get(&ty).copied()){return v;}
    let v=aux_production::name(ty).and_then(|n|aux_production::flag(&n,"OpenTopped",false));
    OPEN.with(|c|{let mut c=c.borrow_mut();if c.len()<2048{c.insert(ty,v);}});
    v
}
/// Own passengers currently inside this own carrier. The Host own-only Find
/// by `Transport == carrier` includes off-map rows (same query as
/// mobility::exact_cargo); the complete row count must equal PassengerCount
/// and every row must be an own, healthy, off-map object. A partial query is
/// Unknown, never an unarmed conclusion.
fn carrier_passengers(carrier:&Unit)->Option<Vec<(i64,i64)>>{
    let u=Techno(carrier.id.native);
    let count=i64::try_from(client::get(u,Prop::PassengerCount).ok()?).ok()?;
    if !(0..=8).contains(&count){return None;}
    if count==0{return Some(vec![]);}
    let cap=aux_production::name(carrier.ty).and_then(|n|aux_production::integer(&n,"Passengers",0));
    if cap.is_some_and(|c|count>i64::from(c)){return None;}
    let owner=client::get(u,Prop::Owner).ok()?;
    if owner==0||client::budget_left()<FIND_RESERVE+70_000{return None;}
    let scan=pages::<16>(Find::objects().owned_by(House(owner))
        .where_prop(Prop::Transport,Op::Eq,carrier.id.native),1);
    let rows=scan.complete().ok()?;
    if rows.len()!=count as usize{return None;}
    let mut out=vec![];
    for raw in rows{
        if raw==carrier.id.native||client::budget_left()<LOCAL_FLOOR{return None;}
        let p=Techno(raw);
        if client::get(p,Prop::Owner)!=Ok(owner)
            ||client::get(p,Prop::Transport)!=Ok(carrier.id.native)
            ||client::get(p,Prop::OnMap)!=Ok(0)
            ||!client::get(p,Prop::HealthPercent).is_ok_and(|h|h>0){return None;}
        out.push((raw,client::get(p,Prop::Type).ok()?));
    }
    out.sort_unstable();
    Some(out)
}
/// Interpret one optional passenger weapon slot from a rule getter.
/// `Some("")` is the host's missing-key/empty-name answer (no such weapon);
/// `None` is a real rule read failure (Err/Unsupported) and must stay Unknown.
/// Elite fallback: a present Elite* name wins, an empty/missing Elite* name
/// falls back to the normal slot, while a failed Elite* read is Unknown.
fn passenger_gun_slot(read: &mut dyn FnMut(&str)->Option<String>, key:&str, elite_key:&str, elite:bool)
    ->Option<Option<String>>
{
    if elite{
        let e=read(elite_key)?;
        if !e.is_empty(){return Some(Some(e));}
    }
    let v=read(key)?;
    Some((!v.is_empty()).then_some(v))
}
/// Slot -1 means primary/secondary alternatives: a missing secondary is no
/// secondary weapon (common single-gun OpenTopped passengers), not Unknown.
/// Any rule read failure still returns None so the whole pair stays Unknown.
fn passenger_gun_slots(read: &mut dyn FnMut(&str)->Option<String>, elite:bool, slot:i32)
    ->Option<Vec<String>>
{
    match slot{
        -1=>{
            let primary=passenger_gun_slot(&mut *read,"Primary","ElitePrimary",elite)?;
            let secondary=passenger_gun_slot(&mut *read,"Secondary","EliteSecondary",elite)?;
            let mut out=Vec::new();
            if let Some(g)=primary{out.push(g);}
            if let Some(g)=secondary{out.push(g);}
            Some(out)
        }
        0=>Some(passenger_gun_slot(&mut *read,"Primary","ElitePrimary",elite)?.into_iter().collect()),
        1=>Some(passenger_gun_slot(&mut *read,"Secondary","EliteSecondary",elite)?.into_iter().collect()),
        _=>None,
    }
}
fn passenger_gun_list(raw:i64,ty:i64)->Option<Vec<String>>{
    let pu=Techno(raw);
    let pn=aux_production::name(ty)?;
    let rank=client::get(pu,Prop::Rank).ok()?;
    if !(0..=2).contains(&rank){return None;}
    let elite=rank==2;
    let slot=aux_production::integer(&pn,"OpenTransportWeapon",-1)?;
    passenger_gun_slots(&mut |key| rule(&pn,key),elite,slot)
}
/// OpenTopped passengers fire their own rules weapons from inside the carrier
/// (explicit OpenTransportWeapon slot or primary/secondary alternatives),
/// subject to their own live range modifiers and target armour. Only own
/// passengers are enumerated; an unreadable passenger/rule stays Unknown.
fn open_topped_ring(unit:&Unit,target_ty:i64)->Option<Option<Ring>>{
    if !open_topped_rule(unit.ty)?{return Some(None);}
    let passengers=carrier_passengers(unit)?;
    let mut ring=None;
    let mut any=false;
    for (raw,ty) in passengers{
        if client::budget_left()<LOCAL_FLOOR{return None;}
        let pu=Techno(raw);
        let mods=base_range_mods();
        for gun in passenger_gun_list(raw,ty)?{
            if gun.is_empty(){continue;}
            any=true;
            match aux_production::direct_match(&gun,target_ty,false)?{
                WeaponMatch::Direct(f)=>{if let Some(r)=adjusted(to_ring(f),mods,false){ring=Some(merge_ring(ring,r));}}
                WeaponMatch::Incompatible|WeaponMatch::Unmodeled(_)=>{},
            }
        }
    }
    Some(if any{ring}else{None})
}
/// Own live weapon model for the current pair. Ordinary units keep the
/// static alternative-slot model. Turreted/Gunner/OpenTopped vehicles use the
/// engine's current weapon (ActiveWeapon -> rules name -> armour/range/ROF
/// match) plus, for OpenTopped, the own passengers' actual rules weapons; no
/// slot is inferred from a name, and every unavailable fact remains None
/// (Unknown) so an incomplete survey never authorises movement.
fn live_model(unit:&Unit,target_ty:i64,rank:i64,mods:(i64,i64),answer_allowed:bool)->Option<(Option<Ring>,bool)>{
    if !live_vehicle_rule(unit.ty)?{
        let m=plain_pair(unit.ty,target_ty,rank)?;
        let answer=if answer_allowed{m.own.and_then(|r|adjusted(r,mods,false))}else{None};
        return Some((answer,m.single));
    }
    let u=Techno(unit.id.native);
    let own=active_weapon_rule(u)?;
    let open_topped=open_topped_rule(unit.ty)?;
    let mut ring=None;
    let mut unknown=false;
    if let Some(name)=own{
        match aux_production::direct_match(&name,target_ty,false)?{
            WeaponMatch::Direct(f)=>{if let Some(r)=adjusted(to_ring(f),mods,false){ring=Some(merge_ring(ring,r));}}
            WeaponMatch::Incompatible=>{}
            WeaponMatch::Unmodeled(_)=>unknown=true,
        }
    }
    if open_topped{
        if let Some(b)=open_topped_ring(unit,target_ty)?{
            ring=Some(match ring{Some(a)=>merge_ring(Some(a),b),None=>b});
        }
    }
    if unknown&&ring.is_none(){return None;}
    Some((if answer_allowed{ring}else{None},true))
}
/// Pure mapping of the current rules weapon match to the live firing ring.
/// Incompatible is a known "cannot fire at this target"; unmodeled or
/// disabled answers stay Unknown (None) so an incomplete model never
/// authorises movement or an attack estimate.
fn live_answer(matched:WeaponMatch,mods:(i64,i64),answer_allowed:bool)->Option<Option<Ring>>{
    match matched{
        WeaponMatch::Direct(f) if answer_allowed=>Some(adjusted(to_ring(f),mods,false)),
        WeaponMatch::Direct(_)|WeaponMatch::Incompatible=>Some(None),
        WeaponMatch::Unmodeled(_)=>None,
    }
}
/// Current hazard relation for one visible contact: static rule estimates
/// first, then per-object SDK dynamic observations (occupied garrison reach,
/// proven-empty dynamic carrier). Unknown is retained on any ACL/rule gap.
fn seen_hazard(c:Contact, own_ty:i64)->Incoming{
    if let Some(v)=seen_danger(c.ty,own_ty){return v;}
    if let Some(v)=occupied_hazard(c){return v;}
    if dynamic_carrier_unarmed(c){return Incoming::None;}
    Incoming::Unknown
}
fn seen_danger_rules(ty:i64,own_ty:i64)->Option<Incoming>{
    // Foreign Rank, Target, PassengerCount, live range and immunity flags
    // are owner-only. Account for the union of ordinary rookie/elite guns;
    // possible garrison, transport, deployed or special modes stay unknown.
    let n=aux_production::name(ty)?;
    if aux_production::integer(&n,"Passengers",0)?>0
        ||aux_production::integer(&n,"MaxNumberOccupants",0)?>0
        ||aux_production::flag(&n,"CanBeOccupied",false)?
        ||aux_production::flag(&n,"C4",false)?
        ||!rule(&n,"SuperWeapon")?.is_empty()||!rule(&n,"SuperWeapon2")?.is_empty(){return None;}
    let a=plain_pair(ty,own_ty,0)?.danger;
    let b=plain_pair(ty,own_ty,2)?.danger;
    Some(match (a,b){
        (None,None)=>Incoming::None,
        (Some(r),None)|(None,Some(r))=>Incoming::Direct(r),
        (Some(a),Some(b))=>Incoming::Direct(Ring{minimum:a.minimum.min(b.minimum),
            maximum:a.maximum.max(b.maximum),volley:a.volley.max(b.volley),rate90:a.rate90.max(b.rate90)}),
    })
}
fn pair(own:&Unit, rank:i64, mods:(i64,i64), answer_allowed:bool, c:Contact,ground:Option<bool>)->Option<(Pair,bool)>{
    // The front scan has already lawfully captured these current facts.
    // They are re-read at the unique writer before any native order.
    let (ty,hp)=(c.ty,c.hp);
    if ty==NO_HANDLE||hp<=0{return None;}
    let victim=Victim{contact:c,ty};
    // Directed fire is not observable through the client seen-object ACL.
    let shooting_me=false;
    if ground!=Some(true) {
        return Some((Pair{engaged_by_target:false,victim,hp,answer:None,incoming:Incoming::Unknown,shooting_me},false));
    }
    // Visible non-disguised hostile invulnerability (376) is a positive
    // exclusion from attack answers only; it never removes the contact's
    // incoming hazard. Err/Unknown/legacy Unsupported keep the previous
    // rule-derived answer. live_model resolves own Gunner/OpenTopped/turreted
    // current weapons from ActiveWeapon; unknown facts return None.
    let (mut answer,single)=live_model(own,ty,rank,mods,answer_allowed)?;
    if visible_enemy_invulnerable_state(
        crate::adapter_facts::visible_enemy_invulnerable(Techno(c.target))){answer=None;}
    let incoming=seen_hazard(c,own.ty);
    Some((Pair{engaged_by_target:false,victim,hp,answer,incoming,shooting_me},single))
}

fn cell_ok(c:Cell, pass:Prop, zone:Prop, id:i64)->bool{
    client::get(c,Prop::Revealed)==Ok(1) && client::get(c,Prop::BridgeDeck)==Ok(0)
        && client::get(c,Prop::Obstructed)==Ok(0) && client::get(c,pass)==Ok(1)
        && client::get(c,zone)==Ok(id)
}
// The SDK supplies component/passability, not a per-actor route certificate.
// Witness a short clear straight segment, including diagonal corners.
pub(super) fn route_facts(t:TypeRef, from:Cell)->Option<(Prop,Prop,i64)>{
    let (zone,pass)=super::front::ground(t)?;
    let id=client::get(from,zone).ok()?;
    (id>0 && client::get(from,Prop::BridgeDeck)==Ok(0)).then_some((zone,pass,id))
}
pub(super) fn clear_segment(facts:(Prop,Prop,i64), from:Cell, to:Cell, memo:&mut BTreeMap<i64,bool>, floor:i32)->bool{
    let (zone,pass,id)=facts;
    let dx=i32::from(to.x())-i32::from(from.x());
    let dy=i32::from(to.y())-i32::from(from.y());
    let len=dx.abs().max(dy.abs());
    if !(1..=4).contains(&len)||(dx!=0&&dy!=0&&dx.abs()!=dy.abs()){return false;}
    let mut good=|x:i32,y:i32|{
        let (Ok(x),Ok(y))=(u16::try_from(x),u16::try_from(y))else{return false;};
        let c=Cell::at(x,y);
        if let Some(v)=memo.get(&c.0){return *v;}
        if client::budget_left()<floor{return false;}
        let v=cell_ok(c,pass,zone,id);
        memo.insert(c.0,v);
        v
    };
    let (sx,sy)=(dx.signum(),dy.signum());
    for i in 1..=len{
        let x=i32::from(from.x())+sx*i;let y=i32::from(from.y())+sy*i;
        if !good(x,y) || sx!=0&&sy!=0&&(!good(x-sx,y)||!good(x,y-sy)){return false;}
    }
    true
}
pub(super) fn posts(unit:&Unit)->Vec<Post>{
    let mut out=vec![];
    let mut memo=BTreeMap::new();
    let from=Cell(unit.cell.0);
    let Some(facts)=route_facts(TypeRef(unit.ty),from)else{return out;};
    for len in [1i32,2,4]{
        for (dx,dy) in [(0,-1),(-1,0),(1,0),(0,1),(-1,-1),(1,-1),(-1,1),(1,1)]{
            if client::budget_left()<LOCAL_FLOOR{return out;}
            let (Ok(x),Ok(y))=(u16::try_from(i32::from(from.x())+len*dx),
                u16::try_from(i32::from(from.y())+len*dy))else{continue;};
            let to=Cell::at(x,y);
            if clear_segment(facts,from,to,&mut memo,LOCAL_FLOOR){out.push(Post{cell:CellKey(to.0),xy:(x,y)});}
        }
    }
    out
}
fn slice(unit:&Unit, contacts:&[Contact], complete:bool, now:u64,goal:Option<i64>,want_recon:bool,
    ground_memo:&mut BTreeMap<i64,Option<bool>>,liberation:&[LiberationPair],liberation_complete:bool)->Option<Slice>{
    let native=unit.native?;
    let u=Techno(unit.id.native);
    if !unit.interruptible || client::budget_left()<LOCAL_FLOOR{return None;}
    // F32: new Host status withholding (EMP/Temporal/Operational false or
    // Berserk uncertainty) never produces a fire/move planning slice.
    if new_status_withholds(u){return None;}
    // Finite-ammo units need positive live ammo; keep their retreat facts
    // even when the weapon is disabled or empty.
    let capacity=aux_production::name(unit.ty).and_then(|n|aux_production::integer(&n,"Ammo",-1));
    // F31: old DisableWeapons only module layer; positive nonzero blocks,
    // zero/Err is not proof of effective readiness. Ammo/range estimates are
    // authored-rule only; native TargetInRange/CanFireAtTarget remains final.
    let answer_allowed=basic_fire_preconditions(capacity.map(i64::from),client::get(u,Prop::Ammo),
        client::get(u,Prop::DisableWeapons));
    let rank=client::get(u,Prop::Rank).ok()?;
    let mods=base_range_mods();
    let channel=complete&&liberation_complete;
    let mut candidates=contacts.to_vec();
    candidates.sort_by_key(|c|(c.target!=native.target,
        !liberation.iter().any(|p|p.controller==c.target),Some(c.target)!=goal,
        skylyn::ra2::l0::site_risk::cell_distance(unit.xy,c.xy),c.target));
    let mut hazards_complete=complete;
    let mut pairs=Vec::new();
    let mut extra_threats=Vec::new();
    let mut single=true;
    for (index,c) in candidates.into_iter().enumerate(){
        if client::budget_left()<LOCAL_FLOOR{hazards_complete=false;break;}
        let ground=*ground_memo.entry(c.target).or_insert_with(||visible_land(c.ty,c));
        if index<MAX_PAIRS{
            match pair(unit,rank,mods,answer_allowed,c,ground){
                Some((mut p,s))=>{
                    // Never present a visible controlled own victim as an
                    // ordinary attack answer; controller attacks are handled
                    // separately through the liberation state machine.
                    if liberation.iter().any(|l|l.victim==p.victim.contact.target){p.answer=None;}
                    single&=s;hazards_complete&=!matches!(p.incoming,Incoming::Unknown|Incoming::Engaged);pairs.push(p);
                },
                None=>{hazards_complete=false;},
            }
        }else{
            // The attack-pair window is not the hazard window. Review
            // all remaining seen rows (scan itself capped at 48). An
            // unknown, even far away, cannot be assumed harmless.
            let incoming=if ground==Some(true){
                seen_hazard(c,unit.ty)
            }else{Incoming::Unknown};
            hazards_complete&=!matches!(incoming,Incoming::Unknown|Incoming::Engaged);
            if let Some(h)= (Pair{engaged_by_target:false,victim:Victim{contact:c,ty:c.ty},hp:c.hp,answer:None,incoming,shooting_me:false}).threat(){
                // W15 also reviews long routes; a distant visible weapon
                // can cover the destination or segment, not just a local step.
                extra_threats.push(h);
            }
        }
    }
    if channel{
        append_liberation_channel(&mut pairs,crate::adapter_facts::control_immune(u),liberation);
    }
    // Positive attack evidence survives a partial survey; movement still
    // requires a complete modeled visible hazard review.
    let posts=if hazards_complete && (!contacts.is_empty()||want_recon){posts(unit)}else{vec![]};
    Some(Slice{observed_at:now,origin:unit.cell,single_weapon:single,hazards_complete,pairs,extra_threats,posts})
}
/// The first expensive attempt is a round-robin slot over all eligible
/// actors. Remaining slots service commitments and objectives without
/// starving an actor permanently when only one attempt fits the budget.
/// Advance by an actual attempt, not by wall time: skipped phase callbacks
/// (often every fourth frame group) cannot alias an actor index forever.
fn sample_indices(units:&[Unit], active:&[ActorId], objectives:&[(ActorId,i64)],
    after:Option<ActorId>)->Vec<usize>{
    let mut eligible:Vec<_>=units.iter().enumerate()
        .filter(|(_,u)|u.interruptible&&u.native.is_some()).map(|(i,_)|i).collect();
    eligible.sort_by_key(|&i|units[i].id);
    if eligible.is_empty(){return eligible;}
    if let Some(last)=after{
        let first=eligible.iter().position(|&i|units[i].id>last).unwrap_or(0);
        eligible.rotate_left(first);
    }
    let mut chosen=vec![eligible[0]];
    let mut append=|i:usize|{
        if chosen.len()<MAX_ACTORS&&!chosen.contains(&i){chosen.push(i);}
    };
    for &i in eligible.iter().filter(|&&i|active.contains(&units[i].id)).take(2){append(i);}
    if let Some(&i)=eligible.iter().find(|&&i|objectives.iter().any(|(id,_)|*id==units[i].id)){append(i);}
    for &i in &eligible{append(i);}
    chosen
}

pub(super) fn project(units:&mut[Unit], contacts:&[Contact], complete:bool, now:u64, active:&[ActorId],
    objectives:&[(ActorId,i64)],want_recon:bool,ground_review:bool,
    cursor:&std::cell::Cell<Option<ActorId>>)->FrontCoverage{
    let clear=complete&&contacts.is_empty();
    let mut coverage=FrontCoverage{observed_at:now,expected:units.iter().map(|u|{
        let state=if !u.interruptible||u.native.is_none(){SliceCoverage::Unavailable}
            else if clear{SliceCoverage::CompleteEmpty}
            else if ground_review{SliceCoverage::PhaseDeferred}
            else{SliceCoverage::Unsampled};
        (u.id,ActorSliceCoverage{ty:u.ty,origin:Some(u.cell),state})
    }).collect()};
    let indices=sample_indices(units,active,objectives,cursor.get());
    let mut ground_memo=BTreeMap::new();
    let (liberation,liberation_complete)=if ground_review{(Vec::new(),false)}
        else{visible_liberation_pairs(contacts)};
    for (slot,i) in indices.into_iter().take(if ground_review{2}else{MAX_ACTORS}).enumerate(){
        if client::budget_left()<LOCAL_FLOOR{
            if !clear&&!ground_review{
                for e in coverage.expected.values_mut(){
                    if e.state==SliceCoverage::Unsampled{e.state=SliceCoverage::BudgetDeferred;}
                }
            }
            break;
        }
        let Some(basic)=units[i].native else{continue;};
        let id=units[i].id;
        if slot==0&&!ground_review{cursor.set(Some(id));}
        let n=enrich(Techno(id.native),basic);
        units[i].native=Some(n);
        units[i].target=(n.target_in_range==Some(true)&&contacts.iter().any(|c|c.target==n.target)).then_some(n.target);
        units[i].firing=n.can_fire==Some(true)&&units[i].target.is_some();
        if ground_review{continue;} // dedicated M14 pose/escape/Guard survey budget
        if client::budget_left()<LOCAL_FLOOR{
            if !clear{
                for e in coverage.expected.values_mut(){
                    if e.state==SliceCoverage::Unsampled{e.state=SliceCoverage::BudgetDeferred;}
                }
            }
            break;
        }
        let goal=objectives.iter().find(|(who,_)|*who==id).map(|(_,g)|*g);
        let sample=slice(&units[i],contacts,complete,now,goal,want_recon,&mut ground_memo,
            &liberation,liberation_complete);
        if !clear{
            if let Some(entry)=coverage.expected.get_mut(&id){
                entry.state=match &sample{
                    Some(s) if s.hazards_complete&&!s.pairs.iter().any(|p|matches!(p.incoming,Incoming::Unknown|Incoming::Engaged))=>SliceCoverage::SampledComplete,
                    Some(_)=>SliceCoverage::SampledPartial,
                    None if client::budget_left()<LOCAL_FLOOR=>SliceCoverage::BudgetDeferred,
                    None=>SliceCoverage::Unavailable,
                };
            }
        }
        units[i].tactical=sample;
    }
    coverage
}

/// Pure F16-SPECIAL crush admission truth table. Every positive condition
/// must be proven; Unknown/old-Host facts become false and reject.
#[derive(Clone, Copy)]
struct CrushAdmissionFacts{
    own_crusher:bool,own_deployed:bool,target_infantry:bool,target_crushable:bool,
    invulnerable:bool,controlled_friend:bool,adjacent:bool,cell_visible:bool,
    walkable:bool,path_clear:bool,no_ally:bool,controller_clear:bool,
}
fn crush_admission_ok(f:CrushAdmissionFacts)->bool{
    f.own_crusher&&!f.own_deployed&&f.target_infantry&&f.target_crushable
        &&!f.invulnerable&&!f.controlled_friend&&f.adjacent&&f.cell_visible
        &&f.walkable&&f.path_clear&&f.no_ally&&f.controller_clear
}
fn special_crusher(ty:i64)->bool{
    aux_production::name(ty).is_some_and(|n|
        aux_production::flag(&n,"Crusher",false)==Some(true)
            ||aux_production::flag(&n,"OmniCrusher",false)==Some(true))
}
fn special_target_crushable(ty:i64)->bool{
    let Some(n)=aux_production::name(ty)else{return false;};
    let Some(cat)=client::get(TypeRef(ty),Prop::Category).ok()else{return false;};
    if cat!=Category::Infantry as i64{return false;}
    match rule(&n,"Crushable"){
        Some(s) if s.is_empty()=>true,
        Some(s)=>matches!(s.to_ascii_lowercase().as_str(),"yes"|"true"|"1"),
        None=>false,
    }
}
fn special_crush_admit(u:Techno,unit:&Unit,victim:Victim,post:Post,frame:&Front)->bool{
    if u64::try_from(client::frame()).is_err(){return false;}
    let c=victim.contact;
    if c.target<=0||c.ty<=0||c.cell.0==0||post.cell!=c.cell||post.xy!=c.xy
        ||unit.id.native!=u.0||unit.ty<=0{return false;}
    let target=Techno(c.target);
    if client::get(target,Prop::Type)!=Ok(c.ty)||client::get(target,Prop::OnMap)!=Ok(1)
        ||client::get(target,Prop::Cell)!=Ok(c.cell.0)
        ||!client::get(target,Prop::Health).is_ok_and(|hp|hp>0){return false;}
    let from=Cell(unit.cell.0);let to=Cell(post.cell.0);
    let adjacent=from.x().abs_diff(to.x()).max(from.y().abs_diff(to.y()))==1;
    let deployed=client::get(u,Prop::Deployed)!=Ok(0)
        ||(crate::adapter_facts::is_deployed_available()
            &&crate::adapter_facts::is_deployed(u)!=Ok(false));
    let invulnerable=crate::adapter_facts::visible_enemy_invulnerable(target)!=Ok(false);
    let controlled_friend=crate::adapter_facts::liberation_target(target)!=Ok(None);
    let cell_visible=client::get(to,Prop::Revealed)==Ok(1);
    let walkable=crate::adapter_facts::ground_walkable(to)==Ok(true);
    let path_clear=route_facts(TypeRef(unit.ty),from).is_some_and(|facts|
        clear_segment(facts,from,to,&mut BTreeMap::new(),MIN_BUDGET+10_000));
    let no_ally=!frame.units.iter().any(|o|o.id!=unit.id&&o.cell==post.cell)
        &&!frame.bases.contains(&post.xy);
    let immune=crate::adapter_facts::control_immune(u)==Ok(true);
    let controller_clear=immune||frame.contacts.iter().all(|ctl|{
        if ctl.target<=0||ctl.hp<=0{return true;}
        let Some(reach)=public_controller_control_reach(ctl.target,&frame.contacts)else{return true;};
        if reach<=0{return true;}
        skylyn::ra2::l0::site_risk::cell_distance(unit.xy,ctl.xy)>reach.saturating_add(1)
            &&!skylyn::ra2::l0::site_risk::path_enters_control_box((from.x(),from.y()),(to.x(),to.y()),ctl.xy,
                reach.saturating_add(2))
    });
    if client::get(u,Prop::Cell)!=Ok(unit.cell.0)||!frame.complete{return false;}
    crush_admission_ok(CrushAdmissionFacts{
        own_crusher:special_crusher(unit.ty),own_deployed:deployed,
        target_infantry:client::get(TypeRef(c.ty),Prop::Category)==Ok(Category::Infantry as i64),
        target_crushable:special_target_crushable(c.ty),
        invulnerable,controlled_friend,adjacent,cell_visible,walkable,path_clear,
        no_ally,controller_clear,
    })
}
/// Recheck the exact current actor and visible victim; L2/Gateway already
/// checked ownership of the actor's lease, this is native preflight only.
pub(super) fn admit(u:Techno,t:TypeRef,at:CellKey,victim:Victim,
    movement:Option<(Post,skylyn::ra2::runtime::front::tactical::Maneuver)>,
    frame:Option<&Front>)->bool{
    use skylyn::ra2::runtime::front::tactical::Maneuver;
    let Some(frame)=frame else{return false;};
    let Some(unit)=frame.units.iter().find(|a|a.id.native==u.0&&a.ty==t.0&&a.cell==at)else{return false;};
    let Some(s)=unit.tactical.as_ref()else{return false;};
    let Some(n)=unit.native else{return false;};
    let Ok(now)=u64::try_from(client::frame())else{return false;};
    if !s.current(now,at) || !frame.contacts.contains(&victim.contact)
        || client::get(u,Prop::Cell)!=Ok(at.0) || !interruptible(u)
        || native(u,super::idle(u))!=Some(n){return false;}
    let target=Techno(victim.contact.target);
    if client::get(target,Prop::Type)!=Ok(victim.ty)
        || client::get(target,Prop::Cell)!=Ok(victim.contact.cell.0)
        || client::get(target,Prop::OnMap)!=Ok(1)
        || !client::get(target,Prop::Health).is_ok_and(|hp|hp>0){return false;}
    let Some(&p)=s.pair(victim)else{return false;};
    // A current visible invulnerable enemy cannot become an attack target at
    // admission; defensive Retreat remains allowed. Err keeps the prior gate.
    if visible_enemy_invulnerable_state(
        crate::adapter_facts::visible_enemy_invulnerable(target))
        &&!movement.as_ref().is_some_and(|(_,style)|*style==Maneuver::Retreat){return false;}
    // Re-resolve the live weapon at the unique writer: a Gunner/OpenTopped
    // passenger mode or active slot changed since projection must not reuse a
    // stale firing ring. Ordinary static pairs must also still match.
    let Ok(rank)=client::get(u,Prop::Rank)else{return false;};
    let mods=base_range_mods();
    let allowed=basic_fire_preconditions(
        aux_production::name(unit.ty).and_then(|n|aux_production::integer(&n,"Ammo",-1)).map(i64::from),
        client::get(u,Prop::Ammo),client::get(u,Prop::DisableWeapons));
    if live_model(unit,victim.ty,rank,mods,allowed).is_none_or(|(answer,_)|answer!=p.answer){return false;}
    match movement{
        None=>p.ready(unit.xy,n) && matches!(n.mission,LocalMission::Idle|LocalMission::Move|LocalMission::AttackMove)
            && allowed,
        Some((post,style))=>{
            if style==Maneuver::Close&&post.cell==victim.contact.cell&&post.xy==victim.contact.xy{
                return special_crush_admit(u,unit,victim,post,frame);
            }
            let eligible=|q:Post|q==post&&!frame.units.iter().any(|other|other.id!=unit.id&&other.cell==q.cell);
            let walking=matches!(n.mission,LocalMission::Idle|LocalMission::Move|LocalMission::AttackMove);
            let expected=match style{
                Maneuver::Close=>if walking{s.approach_where(unit,p,eligible)}else{None},
                Maneuver::Kite=>s.kite_where(unit,p,eligible),
                Maneuver::Retreat=>s.retreat_where(unit,&frame.bases,eligible).filter(|(q,_)|q.victim==victim).map(|(_,post)|post),
                Maneuver::Muster{anchor}=>if walking{s.muster_where(unit,p,anchor,eligible)}else{None},
                Maneuver::Support{screen,at}=>if walking{
                    frame.units.iter().find(|a|a.id==screen&&a.cell==at&&a.id!=unit.id)
                        .filter(|a|{
                            let other=Techno(a.id.native);
                            client::get(u,Prop::Owner).is_ok_and(|owner|client::get(other,Prop::Owner)==Ok(owner))
                                && client::get(other,Prop::OnMap)==Ok(1)
                                && client::get(other,Prop::HealthPercent).is_ok_and(|hp|hp>60)
                                && client::get(other,Prop::Type)==Ok(a.ty)
                                && client::get(other,Prop::Cell)==Ok(at.0)
                                && native(other,super::idle(other))==a.native
                        }).and_then(|a|s.support_where(unit,p,a,now,eligible))
                }else{None},
            };
            expected==Some(post)&&s.posts.contains(&post)
                && route_facts(t,Cell(at.0)).is_some_and(|facts| clear_segment(facts,Cell(at.0),Cell(post.cell.0),&mut BTreeMap::new(),MIN_BUDGET+10_000))
        }
    }
}


/// Recon submits only the witnessed short post, never the remembered goal
/// or any hidden entity. Same actor/intent/cell and current segment recheck.
pub(super) fn admit_recon(u:Techno,t:TypeRef,at:CellKey,goal:Post,post:Post,frame:Option<&Front>)->bool{
    let Some(frame)=frame else{return false;};
    let Some(unit)=frame.units.iter().find(|a|a.id.native==u.0&&a.ty==t.0&&a.cell==at)else{return false;};
    let (Some(s),Some(n),Ok(now))=(unit.tactical.as_ref(),unit.native,u64::try_from(client::frame()))else{return false;};
    if !s.current(now,at)||!matches!(n.mission,LocalMission::Idle|LocalMission::Move)
        ||n.target!=0||client::get(u,Prop::Cell)!=Ok(at.0)||!interruptible(u)
        ||native(u,super::idle(u))!=Some(n)||Cell::at(goal.xy.0,goal.xy.1).0!=goal.cell.0
        ||frame.scout_seen.contains(&goal.cell){return false;}
    let eligible=|q:Post|q==post&&!frame.units.iter().any(|other|other.id!=unit.id&&other.cell==q.cell);
    s.safe_step_where(unit,goal.xy,eligible)==Some(post)
        && route_facts(t,Cell(at.0)).is_some_and(|facts|clear_segment(facts,Cell(at.0),Cell(post.cell.0),&mut BTreeMap::new(),MIN_BUDGET+10_000))
}

#[cfg(test)]
mod dynamic_weapon_tests{
    use super::*;
    use skylyn::ra2::l0::combat::{DirectFire,WeaponEffect,WeaponMatch};
    #[test]
    fn dynamic_vehicle_rule_partition_is_rule_driven(){
        // Gunner/OpenTopped/turreted vehicles take the live ActiveWeapon path;
        // infantry/building/non-turreted ordinary vehicles keep the static path.
        assert!(live_vehicle_kind(true,false,true,false));
        assert!(live_vehicle_kind(true,false,false,true));
        assert!(live_vehicle_kind(true,true,false,false));
        assert!(!live_vehicle_kind(false,true,true,true));
        assert!(!live_vehicle_kind(true,false,false,false));
    }
    #[test]
    fn live_answer_maps_current_weapon_and_keeps_unknowns(){
        let fire=DirectFire{volley_milli:5_000,output90_milli:1_500,
            range_leptons:6*256,minimum_range_leptons:0};
        assert_eq!(live_answer(WeaponMatch::Direct(fire),(vera20k_sdk::FIXED_ONE,0),true),
            Some(Some(Ring{minimum:0,maximum:6*256,volley:5_000,rate90:1_500})));
        // Ammo/Disabled fires no estimate but remains a known direct model.
        assert_eq!(live_answer(WeaponMatch::Direct(fire),(vera20k_sdk::FIXED_ONE,0),false),Some(None));
        // A zero-Verses/armour-incompatible target is a known refusal.
        assert_eq!(live_answer(WeaponMatch::Incompatible,(vera20k_sdk::FIXED_ONE,0),true),Some(None));
        // Unmodeled effects (repair/mind-control/unknown warhead) are Unknown.
        assert_eq!(live_answer(WeaponMatch::Unmodeled(WeaponEffect::MindControl),(vera20k_sdk::FIXED_ONE,0),true),None);
    }
    #[test]
    fn open_topped_and_carrier_rings_merge_as_alternatives(){
        let a=Ring{minimum:0,maximum:4*256,volley:2_000,rate90:700};
        let b=Ring{minimum:256,maximum:7*256,volley:1_500,rate90:900};
        assert_eq!(merge_ring(None,b),b);
        assert_eq!(merge_ring(Some(a),b),
            Ring{minimum:0,maximum:7*256,volley:2_000,rate90:900});
    }
    #[test]
    fn repair_bay_available_for_damaged_vehicle_is_positive_only(){
        assert!(repair_bay_available_state(Ok(true),Some(50)));
        assert!(!repair_bay_available_state(Ok(false),Some(50)));
        assert!(!repair_bay_available_state(Ok(true),Some(100)));
        assert!(!repair_bay_available_state(Ok(true),Some(0)));
        assert!(!repair_bay_available_state(Ok(true),None));
        assert!(!repair_bay_available_state(Err(Status::Unsupported),Some(50)));
        assert!(!repair_bay_available_state(Err(Status::Gone),Some(50)));
    }
    #[test]
    fn foreign_control_state_is_positive_only_for_own_current_control(){
        assert!(controlled_by_foreign_state(Ok(true)));
        assert!(!controlled_by_foreign_state(Ok(false)));
        assert!(!controlled_by_foreign_state(Err(Status::Unsupported)));
        assert!(!controlled_by_foreign_state(Err(Status::NotFound)));
        assert!(!controlled_by_foreign_state(Err(Status::Gone)));
        assert!(!controlled_by_foreign_state(Err(Status::Refused)));
    }
    #[test]
    fn liberation_projection_sentinels_are_inert_and_encode_metadata(){
        let m=liberation_marker(1);
        assert_eq!(m.victim.ty,LIBERATION_PAIR_TAG);
        assert_eq!(m.victim.contact.ty,LIBERATION_PAIR_TAG);
        assert_eq!(m.victim.contact.target,0);
        assert_eq!(m.victim.contact.cell.0,0);
        assert_eq!(m.victim.contact.hp,1);
        assert_eq!(m.hp,0);
        assert!(m.answer.is_none());
        assert!(matches!(m.incoming,Incoming::None));
        assert!(!m.engaged_by_target&&!m.shooting_me);
        let s=liberation_sentinel(30,40,Some(7));
        assert_eq!(s.victim.ty,LIBERATION_PAIR_TAG);
        assert_eq!(s.victim.contact.ty,LIBERATION_PAIR_TAG);
        assert_eq!(s.victim.contact.target,30);
        assert_eq!(s.victim.contact.cell.0,40);
        assert_eq!(s.victim.contact.hp,7);
        assert_eq!(s.hp,0);
        assert!(s.answer.is_none());
        assert!(matches!(s.incoming,Incoming::None));
        assert!(!s.engaged_by_target&&!s.shooting_me);
        assert_eq!(liberation_sentinel(30,40,None).victim.contact.hp,-1);
    }
    #[test]
    fn visible_enemy_invulnerable_is_positive_only_never_unknown_false(){
        assert!(visible_enemy_invulnerable_state(Ok(true)));
        assert!(!visible_enemy_invulnerable_state(Ok(false)));
        assert!(!visible_enemy_invulnerable_state(Err(Status::Unsupported)));
        assert!(!visible_enemy_invulnerable_state(Err(Status::NotFound)));
        assert!(!visible_enemy_invulnerable_state(Err(Status::Gone)));
        assert!(!visible_enemy_invulnerable_state(Err(Status::Refused)));
    }
    #[test]
    fn liberation_candidate_requires_positive_foreign_control_visible_controller_and_not_invulnerable(){
        use LiberationCandidate::*;
        let c=Ok(Some(Techno(77)));
        assert_eq!(liberation_controller_candidate(20,Ok(true),c,Ok(false)),Target(77));
        assert_eq!(liberation_controller_candidate(20,Ok(false),c,Ok(false)),None);
        assert_eq!(liberation_controller_candidate(20,Err(Status::Unsupported),c,Ok(false)),Unknown);
        assert_eq!(liberation_controller_candidate(20,Ok(true),Ok(std::option::Option::None),Ok(false)),None);
        assert_eq!(liberation_controller_candidate(20,Ok(true),Err(Status::Gone),Ok(false)),Unknown);
        assert_eq!(liberation_controller_candidate(20,Ok(true),Ok(Some(Techno(20))),Ok(false)),None);
        assert_eq!(liberation_controller_candidate(0,Ok(true),c,Ok(false)),None);
        assert_eq!(liberation_controller_candidate(20,Ok(true),c,Ok(true)),None);
        assert_eq!(liberation_controller_candidate(20,Ok(true),c,Err(Status::NotFound)),Unknown);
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
    fn parasite_and_tank_bunker_risk_evidence_is_positive_only(){
        assert!(risk_state(Ok(true),Ok(None)));
        assert!(risk_state(Ok(false),Ok(Some(Techno(4)))));
        assert!(!risk_state(Ok(false),Ok(None)));
        assert!(!risk_state(Err(Status::Unsupported),Err(Status::Gone)));
    }
    #[test]
    fn open_topped_single_weapon_passenger_skips_missing_optional_slot_but_rule_failure_stays_unknown(){
        let primary_only=|key:&str|Some(match key{
            "Primary"=>"M60".to_owned(),
            _=>String::new(),
        });
        // Missing/empty Secondary is a known absence, not an Unknown pair.
        let mut f=primary_only;
        assert_eq!(passenger_gun_slots(&mut f,false,-1),
            Some(vec!["M60".to_owned()]));
        let mut f=primary_only;
        assert_eq!(passenger_gun_slots(&mut f,false,0),Some(vec!["M60".to_owned()]));
        let mut f=primary_only;
        assert_eq!(passenger_gun_slots(&mut f,false,1),Some(vec![]));
        // Any rule read failure (Err/Unsupported) keeps the whole model Unknown.
        let mut failed_secondary=|key:&str|if key=="Secondary"{None}else{Some("M60".to_owned())};
        assert_eq!(passenger_gun_slots(&mut failed_secondary,false,-1),None);
        let mut failed_primary=|key:&str|if key=="Primary"{None}else{Some(String::new())};
        assert_eq!(passenger_gun_slots(&mut failed_primary,false,-1),None);
        // Elite slot present wins; empty Elite slot falls back; failed Elite read is Unknown.
        let elite=|key:&str|Some(match key{"ElitePrimary"=>"EliteM60".to_owned(),"Primary"=>"M60".to_owned(),_=>String::new()});
        let mut f=elite;
        assert_eq!(passenger_gun_slots(&mut f,true,-1),Some(vec!["EliteM60".to_owned()]));
        let mut failed_elite=|key:&str|if key=="ElitePrimary"{None}else{Some("M60".to_owned())};
        assert_eq!(passenger_gun_slots(&mut failed_elite,true,-1),None);
    }
    #[test]
    fn public_controller_control_reach_uses_public_rules_only(){
        use ControlWeaponReachFacts as F;
        fn facts(w:&str)->Option<F>{
            Some(match w{
                "MC6"=>F{never_use:false,mind_control:true,range_leptons:6*256},
                "MC2"=>F{never_use:false,mind_control:true,range_leptons:2*256},
                "MC0"=>F{never_use:false,mind_control:true,range_leptons:0},
                "OFF"=>F{never_use:true,mind_control:true,range_leptons:6*256},
                "NORMAL"=>F{never_use:false,mind_control:false,range_leptons:10*256},
                _=>return None,
            })
        }
        let slots=|a:Option<&'static str>,b:Option<&'static str>| move |i:usize|->Result<Option<String>,()>{
            Ok(match i{0=>a.map(str::to_owned),1=>b.map(str::to_owned),_=>None})
        };
        assert_eq!(public_control_reach_from_facts(0,0,false,false,slots(Some("MC6"),Some("NORMAL")),facts),Some(6));
        assert_eq!(public_control_reach_from_facts(0,0,false,false,slots(Some("MC2"),Some("MC6")),facts),Some(6));
        assert_eq!(public_control_reach_from_facts(0,99,false,false,slots(Some("MC0"),Some("NORMAL")),facts),Some(0));
        assert_eq!(public_control_reach_from_facts(1,1,false,false,slots(Some("MC2"),Some("MC6")),facts),Some(2));
        assert_eq!(public_control_reach_from_facts(1,2,false,false,slots(Some("MC2"),Some("MC6")),facts),Some(6));
        assert_eq!(public_control_reach_from_facts(1,0,false,false,slots(Some("MC6"),None),facts),None);
        assert_eq!(public_control_reach_from_facts(1,19,false,false,slots(Some("MC6"),None),facts),None);
        assert_eq!(public_control_reach_from_facts(0,0,false,false,slots(Some("OFF"),Some("NORMAL")),facts),None);
        assert_eq!(public_control_reach_from_facts(0,0,false,false,slots(Some("UNKNOWN"),None),facts),None);
        assert_eq!(public_control_reach_from_facts(0,0,false,false,|_|Err(()),facts),None);
        assert_eq!(public_control_reach_from_facts(0,0,true,false,slots(Some("MC6"),None),facts),None);
        assert_eq!(public_control_reach_from_facts(0,0,false,true,slots(Some("MC6"),None),facts),None);
        assert_eq!(public_control_reach_from_facts(-1,0,false,false,slots(Some("MC6"),None),facts),None);
    }
    #[test]
    fn public_control_reach_unknown_does_not_block_pairs_or_mark_incomplete(){
        let c=Contact{target:30,ty:930,hp:200,cell:skylyn::ra2::CellKey(10),xy:(10,10),building:false};
        let mut target_calls=0;
        let (pairs,complete)=visible_liberation_pairs_with(&[c],
            ||LOCAL_FLOOR+1,LOCAL_FLOOR,
            |victim|{target_calls+=1;assert_eq!(victim.0,30);Ok(Some(Techno(40)))},
            |controller|{assert_eq!(controller,40);None});
        assert!(complete);
        assert_eq!(target_calls,1);
        assert_eq!(pairs.len(),1);
        assert_eq!((pairs[0].victim,pairs[0].controller,pairs[0].control_reach),(30,40,None));
        // liberation_target Err stays Unknown/incomplete and never claims an empty set.
        let (pairs,complete)=visible_liberation_pairs_with(&[c],
            ||LOCAL_FLOOR+1,LOCAL_FLOOR,|_|Err(Status::Unsupported),|_|Some(5));
        assert!(!complete);
        assert!(pairs.is_empty());
    }
    #[test]
    fn host_projection_pairs_feed_runtime_window_and_engage_without_own_range_read(){
        let cell=|x:u16,y:u16| skylyn::ra2::CellKey(1+i64::from(x)+512*i64::from(y));
        let victim=Contact{target:30,ty:930,hp:200,cell:cell(10,10),xy:(10,10),building:false};
        let controller=Contact{target:40,ty:940,hp:200,cell:cell(15,10),xy:(15,10),building:false};
        // Simulate the visible Prop-359 controller pair and public-rules reach;
        // foreign controller own-only observed_weapon_ranges is never queried.
        let mut rule_reach_queries=0;
        let (projected,complete)=visible_liberation_pairs_with(&[victim,controller],
            ||LOCAL_FLOOR+1,LOCAL_FLOOR,
            |v|if v.0==30{Ok(Some(Techno(40)))}else{Ok(None)},
            |c|{assert_eq!(c,40);rule_reach_queries+=1;Some(5)});
        assert!(complete);
        assert_eq!(rule_reach_queries,1);
        assert_eq!(projected.len(),1);
        assert_eq!((projected[0].victim,projected[0].controller,projected[0].control_reach),(30,40,Some(5)));
        // Generate the exact Host slice encoding (victim answer None, controller
        // attack pair, marker + sentinel), then submit through the real Runtime.
        let ring=Ring{minimum:0,maximum:9*256,volley:50_000,rate90:50_000};
        let mut pairs=vec![
            Pair{engaged_by_target:false,victim:Victim{contact:victim,ty:victim.ty},hp:victim.hp,
                answer:None,incoming:Incoming::None,shooting_me:false},
            Pair{engaged_by_target:false,victim:Victim{contact:controller,ty:controller.ty},
                hp:controller.hp,answer:Some(ring),incoming:Incoming::None,shooting_me:false},
        ];
        append_liberation_channel(&mut pairs,Ok(false),&projected);
        assert_eq!(pairs.len(),4);
        assert!(pairs[2].answer.is_none()&&pairs[2].victim.ty==LIBERATION_PAIR_TAG);
        assert!(pairs[3].answer.is_none()&&pairs[3].victim.contact.target==30
            &&pairs[3].victim.contact.cell.0==40&&pairs[3].victim.contact.hp==5);
        use skylyn::ra2::l0::plan_policy::BuildPlanItem as Item;
        let actor_id=skylyn::core::ActorId{session:1,native:20,incarnation:20};
        let unit=Unit{id:actor_id,ty:70,xy:(7,10),cell:cell(7,10),idle:true,firing:false,
            target:None,hp:500,interruptible:true,posts:vec![],
            native:Some(NativeIntent{mission:LocalMission::Idle,target:0,destination:0,
                weapon_ready:Some(true),target_in_range:None,can_fire:None}),
            tactical:Some(Slice{observed_at:15,origin:cell(7,10),single_weapon:true,
                hazards_complete:true,extra_threats:vec![],pairs,posts:vec![]})};
        let assets:Vec<skylyn::ra2::runtime::Asset>=
            [skylyn::ra2::runtime::Role::Yard,
             skylyn::ra2::runtime::Role::Building(Item::Power),
             skylyn::ra2::runtime::Role::Building(Item::Refinery)]
            .into_iter().enumerate().map(|(i,role)|{
                let n=i as i64+1;
                skylyn::ra2::runtime::Asset{id:skylyn::core::ActorId{session:1,native:n,incarnation:n as u64},
                    ty:n,role,cell:cell(1,10),ready:true,radar:false}
            }).collect();
        let own_handles=assets.iter().map(|a|a.id.native).chain([actor_id.native]).collect();
        let own_types:Vec<_>=assets.iter().map(|a|(a.id,a.ty)).chain([(actor_id,70)]).collect();
        let auth=skylyn::core::Authority{epoch:1,allowed:assets.iter()
            .map(|a|(a.id,skylyn::core::Domain::Production))
            .chain([(actor_id,skylyn::core::Domain::Forces)]).collect()};
        let mut aux=skylyn::ra2::runtime::aux_production::Frame::default();
        let mut ground=skylyn::ra2::runtime::ground_ops::Frame{at:15,scene:true,
            strikes_checked:true,strikes_complete:true,projectile_catalog_complete:Some(true),
            incoming_coverage:Some(std::collections::BTreeMap::from([(actor_id,
                skylyn::ra2::runtime::ground_ops::IncomingTargetCoverage{ty:70,
                    state:skylyn::ra2::runtime::ground_ops::IncomingCoverage::Empty})])),
            ..Default::default()};
        ground.actors=vec![skylyn::ra2::runtime::ground_ops::Actor{id:actor_id,ty:70,
            at:Post{cell:cell(7,10),xy:(7,10)},hp:1000,
            mission:skylyn::ra2::runtime::ground_ops::Intent::Guard,
            target:0,destination:0,moving:false,deployed:false,controllable:true,
            pose_capable:false,deploy_target:None,quiet:true,elite:false,irreplaceable:false}];
        aux.ground_ops=Some(ground);
        let f=skylyn::ra2::runtime::HostSnapshot{native_production:None,
            stamp:skylyn::core::snapshot::SnapshotStamp{tick:15,revision:15,
                host_generation:skylyn::core::Fact::Unknown},
            own_handles,own_pages:1,own_types,
            auxiliary:skylyn::ra2::runtime::AuxiliaryLines::default(),
            native_land:None,defense:Default::default(),aux_production:aux,
            autonomous:true,power:Some(100),now:15,auth,assets,offers:vec![],cash:0,
            line:skylyn::ra2::runtime::Line::Empty,site:None,district:None,
            front:Some(Front{points:vec![],units:vec![unit],bases:vec![(1,10)],
                contacts:vec![victim,controller],complete:true,scout_seen:vec![]})};
        struct HostSink(Vec<skylyn::ra2::runtime::Order>);
        impl skylyn::core::CommandSink<skylyn::ra2::runtime::Order> for HostSink{
            fn submit(&mut self,_:skylyn::core::ActorId,order:&skylyn::ra2::runtime::Order)->bool{
                self.0.push(*order);true
            }
        }
        let mut runtime=skylyn::ra2::runtime::Runtime::new(1,1,1);
        let mut sink=HostSink(vec![]);
        assert_eq!(runtime.advance(&f,&mut sink),skylyn::ra2::runtime::Report::Submitted);
        assert!(matches!(sink.0.as_slice(),[skylyn::ra2::runtime::Order::Engage{victim,..}]
            if victim.contact.target==40),"visible liberation pair must submit Engage at controller, not victim");
    }

}

#[cfg(test)]
mod special_crush_admission_tests{
    use super::*;
    fn good()->CrushAdmissionFacts{CrushAdmissionFacts{own_crusher:true,own_deployed:false,
        target_infantry:true,target_crushable:true,invulnerable:false,controlled_friend:false,
        adjacent:true,cell_visible:true,walkable:true,path_clear:true,no_ally:true,
        controller_clear:true}}
    #[test]
    fn crush_admission_requires_all_positive_safety_facts(){
        let mut f=good();assert!(crush_admission_ok(f));
        f=good();f.own_crusher=false;assert!(!crush_admission_ok(f));
        f=good();f.own_deployed=true;assert!(!crush_admission_ok(f));
        f=good();f.target_infantry=false;assert!(!crush_admission_ok(f));
        f=good();f.target_crushable=false;assert!(!crush_admission_ok(f));
        f=good();f.invulnerable=true;assert!(!crush_admission_ok(f));
        f=good();f.controlled_friend=true;assert!(!crush_admission_ok(f));
        f=good();f.adjacent=false;assert!(!crush_admission_ok(f));
        f=good();f.cell_visible=false;assert!(!crush_admission_ok(f));
        f=good();f.walkable=false;assert!(!crush_admission_ok(f));
        f=good();f.path_clear=false;assert!(!crush_admission_ok(f));
        f=good();f.no_ally=false;assert!(!crush_admission_ok(f));
        f=good();f.controller_clear=false;assert!(!crush_admission_ok(f));
    }

#[cfg(test)]
mod round31_modifier_readiness_tests{
    use super::*;
    #[test]
    fn legacy_weapon_readiness_is_never_final_ready_from_old_props(){
        use WeaponReadiness::{Ready,Blocked,Unknown};
        // Old rearm timer clear + finite ammo + module DisableWeapons 0/Err
        // does not prove effective readiness (EMP/Deactivated/Gattling/
        // Ares-Phobos AttachEffect disable/target legality missing).
        assert_eq!(weapon_readiness_gate(Ok(1),Some(0),Ok(5),Ok(0),false,false),Unknown);
        assert_eq!(weapon_readiness_gate(Ok(1),Some(0),Ok(5),Err(Status::Unsupported),false,false),Unknown);
        assert_eq!(weapon_readiness_gate(Ok(1),Some(-1),Ok(0),Ok(0),false,false),Unknown);
        // Positive legacy blocks only.
        assert_eq!(weapon_readiness_gate(Ok(0),Some(0),Ok(5),Ok(0),false,false),Blocked);
        assert_eq!(weapon_readiness_gate(Ok(1),Some(1),Ok(0),Ok(0),false,false),Blocked);
        assert_eq!(weapon_readiness_gate(Ok(1),Some(0),Ok(5),Ok(1),false,false),Blocked);
        // Unknown legacy reads stay Unknown; prepared effective facts can
        // yield Ready/Blocked once Host readiness contract lands.
        assert_eq!(weapon_readiness_gate(Err(Status::Unsupported),Some(0),Ok(5),Ok(0),false,false),Unknown);
        assert_eq!(weapon_readiness_gate(Ok(1),Some(1),Err(Status::Unsupported),Ok(0),false,false),Unknown);
        assert_eq!(weapon_readiness_gate(Ok(1),Some(0),Ok(5),Ok(0),false,true),Unknown);
        assert_eq!(weapon_readiness_gate(Ok(1),Some(0),Ok(5),Ok(0),true,true),Blocked);
        assert_eq!(weapon_readiness_gate(Ok(1),Some(0),Ok(5),Ok(0),true,false),Ready);
    }
    #[test]
    fn module_disable_and_basic_preconditions_are_positive_block_only(){
        assert!(module_weapon_blocked(Ok(1)));
        assert!(module_weapon_blocked(Ok(-1)));
        assert!(!module_weapon_blocked(Ok(0)));
        assert!(!module_weapon_blocked(Err(Status::Unsupported)));
        assert!(!module_weapon_blocked(Err(Status::Gone)));
        // Ammo finite positive and module disable absent only precondition.
        assert!(basic_fire_preconditions(Some(0),Ok(5),Ok(0)));
        assert!(basic_fire_preconditions(Some(0),Ok(5),Err(Status::Unsupported)),"old Host missing module-only disable is not a positive block");
        assert!(basic_fire_preconditions(Some(-1),Ok(0),Ok(0)));
        assert!(!basic_fire_preconditions(Some(0),Ok(5),Ok(1)),"module disable blocks");
        assert!(!basic_fire_preconditions(Some(1),Ok(0),Ok(0)),"finite ammo empty blocks");
        assert!(!basic_fire_preconditions(Some(1),Ok(0),Err(Status::Unsupported)));
        assert!(!basic_fire_preconditions(Some(1),Err(Status::Unsupported),Ok(0)),"finite ammo unknown does not assert enabled");
        assert!(!basic_fire_preconditions(None,Ok(5),Ok(0)),"missing ammo rule is not a positive pass");
    }
    #[test]
    fn base_range_mods_are_identity_not_legacy_module_range_props(){
        assert_eq!(base_range_mods(),(vera20k_sdk::FIXED_ONE,0));
        let r=Ring{minimum:0,maximum:4*256,volley:5_000,rate90:1_500};
        assert_eq!(adjusted(r,base_range_mods(),false),Some(r));
        // The pure adjusted helper still supports explicit caller-provided
        // modifiers (future effective contract), but production never reads
        // old module-only WeaponRangeMultiplier/WeaponRangeExtra props.
        let scaled=adjusted(r,(2*vera20k_sdk::FIXED_ONE,256),false).expect("scaled");
        assert_eq!(scaled.maximum,9*256);
    }
}
    #[test]
    fn ares_phobos_effective_disable_and_range_stay_unknown_without_new_facts(){
        use WeaponReadiness::{Blocked,Unknown};
        // Ares DisableWeapons timer / Phobos AttachEffect DisableWeapons are
        // absent from legacy props: legacy gate with effective_known=false
        // returns Unknown, never Ready and never a fabricated positive block.
        assert_eq!(weapon_readiness_gate(Ok(1),Some(0),Ok(5),Ok(0),false,true),Unknown);
        assert_eq!(weapon_readiness_gate(Ok(1),Some(-1),Ok(0),Ok(0),false,false),Unknown);
        // With complete future effective facts, the same state is classified.
        assert_eq!(weapon_readiness_gate(Ok(1),Some(0),Ok(5),Ok(0),true,true),Blocked);
        // Old module range props are never read by production; the base ring
        // remains the authored estimate, independent of legacy module values.
        let r=Ring{minimum:0,maximum:5*256,volley:5_000,rate90:1_500};
        assert_eq!(adjusted(r,base_range_mods(),false),Some(r));
        assert_eq!(base_range_mods(),(vera20k_sdk::FIXED_ONE,0));
    }
}
#[cfg(test)]
mod round32_status_props_tests{
    use super::*;
    use vera20k_sdk::Status;
    #[test]
    fn new_status_prop_value_only_accepts_public_wire_zero_or_one(){
        assert_eq!(status_prop_value(Ok(0)),Some(false));
        assert_eq!(status_prop_value(Ok(1)),Some(true));
        assert_eq!(status_prop_value(Ok(2)),None,"malformed value is Unknown, not true");
        assert_eq!(status_prop_value(Err(Status::Unsupported)),None,"old Host missing prop is Unknown");
        assert_eq!(status_prop_value(Err(Status::Refused)),None,"foreign HIDDEN wire 0+Refused is Unknown");
        assert_eq!(status_prop_value(Err(Status::Gone)),None);
        assert_eq!(status_prop_value(Err(Status::NotFound)),None);
    }
    #[test]
    fn new_status_gate_blocks_emp_operational_false_and_temporal(){
        use NewStatusGate::{Blocked,Clear};
        assert_eq!(new_status_gate(Some(true),None,None,None),Blocked,"EmpActive disables weapons");
        assert_eq!(new_status_gate(None,None,None,Some(false)),Blocked,"Operational=false blocked");
        assert_eq!(new_status_gate(None,Some(true),None,None),Blocked,"TemporalTargeted should not plan fire");
        assert_eq!(new_status_gate(Some(false),Some(false),Some(false),Some(true)),Clear,
            "Operational=true is only one fact and never promotes readiness");
        assert_eq!(new_status_gate(None,None,None,None),Clear,
            "old Host/HIDDEN/Err all unavailable leaves prior legacy gates unchanged");
    }
    #[test]
    fn berserk_is_unknown_not_blocked_but_withholds_planning(){
        use NewStatusGate::{Blocked,Uncertain};
        assert_eq!(new_status_gate(Some(false),Some(false),Some(true),Some(true)),Uncertain,
            "Berserk can still fire natively; classify Unknown, not Blocked");
        assert!(status_gate_withholds(Uncertain),"uncertain Berserk planning is withheld");
        assert!(status_gate_withholds(Blocked));
        assert!(!status_gate_withholds(NewStatusGate::Clear));
        assert_eq!(with_status(Uncertain,WeaponReadiness::Unknown),WeaponReadiness::Unknown);
        assert_eq!(with_status(Uncertain,WeaponReadiness::Ready),WeaponReadiness::Unknown);
        // Positive EMP/Temporal/Operational block still wins, and is Blocked.
        assert_eq!(new_status_gate(Some(true),None,Some(true),None),Blocked);
        assert_eq!(new_status_gate(Some(false),Some(true),Some(true),Some(true)),Blocked);
    }
    #[test]
    fn new_status_withholds_vs_legacy_readiness_fallback(){
        use NewStatusGate::Clear;
        // With old Host/HIDDEN (Clear), legacy gate still never returns Ready
        // from old rearm/ammo/module facts.
        assert_eq!(with_status(Clear,weapon_readiness_gate(Ok(1),Some(0),Ok(5),Ok(0),false,false)),
            WeaponReadiness::Unknown);
        assert_eq!(with_status(Clear,weapon_readiness_gate(Ok(1),Some(0),Ok(5),Err(Status::Unsupported),false,false)),
            WeaponReadiness::Unknown);
        assert_eq!(with_status(Clear,weapon_readiness_gate(Ok(1),Some(1),Ok(0),Ok(0),false,false)),
            WeaponReadiness::Blocked);
        // New positive block maps to Blocked even if old legacy facts clear.
        assert_eq!(with_status(NewStatusGate::Blocked,weapon_readiness_gate(Ok(1),Some(0),Ok(5),Ok(0),false,false)),
            WeaponReadiness::Blocked);
    }
}


#[cfg(test)]
mod front_sampling_contract_tests {
    use super::*;
    #[test]
    fn first_slot_rotates_even_if_only_one_attempt_fits_and_roster_order_changes(){
        let make=|native|Unit{
            id:ActorId{session:1,native,incarnation:1},ty:70,xy:(1,1),
            idle:true,firing:false,target:None,hp:900,interruptible:true,
            posts:vec![],cell:CellKey(Cell::at(1,1).0),
            native:Some(NativeIntent{mission:LocalMission::Idle,target:0,destination:0,
                weapon_ready:None,target_in_range:None,can_fire:None}),tactical:None,
        };
        let mut units:Vec<_>=(1..=8).rev().map(make).collect();
        units.push(make(9));units.last_mut().unwrap().interruptible=false;
        let active=vec![make(8).id,make(7).id];
        let objectives=vec![(make(6).id,99)];
        let mut cursor=None;
        let mut first=Vec::new();
        for _ in 0..8{
            let chosen=sample_indices(&units,&active,&objectives,cursor);
            assert!(chosen.len()<=MAX_ACTORS);
            assert_eq!(chosen.iter().copied().collect::<std::collections::BTreeSet<_>>().len(),chosen.len());
            let selected=units[chosen[0]].id;
            first.push(selected.native);
            // Simulate an actual first attempt; all other slots may be
            // skipped. No time/phase counter participates.
            cursor=Some(selected);
            units.reverse();
        }
        assert_eq!(first,(1..=8).collect::<Vec<_>>());
        assert_eq!(units[sample_indices(&units,&active,&objectives,cursor)[0]].id.native,1);
    }
}
