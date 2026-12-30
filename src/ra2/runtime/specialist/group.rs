//! M16 bounded, exclusive group transfers. The native garrison event's value
//! is occupant count, NOT passenger Size. Events alone are never completion.
use super::{Identity,Kind,Intent,Actor,Choice,Action,Transfer,TransferEvent,own,anchor_live};
use super::super::{Runtime,HostSnapshot,Order,Report};
use super::super::front::rotation::Post;
use super::super::mobility::{Pad,distance,ShoreFerryPlan,Kind as MobilityKind,Intent as MobilityIntent};
use super::super::w15::passes;
use super::super::w15_runtime::{DomainCollectOptions,DomainCollectResult,DomainCommitOutcome,DomainIntent};
use crate::core::*;
use std::collections::BTreeMap;

fn gateway_effect(gateway:&mut Gateway<Order>,scope:CommandScope,task:TaskId,action:&Order,now:Tick)->bool{
    let bound=gateway.pending_attempt(scope).filter(|a|a.task==task&&&a.action==action)
        .and_then(|a|gateway.pending_actor(scope).map(|actor|(a.revision,actor)));
    let Some((revision,actor))=bound else{return false;};
    gateway.effect_checked_observed(scope,task,revision,actor,action,now,now)
}
fn gateway_settle_lost(gateway:&mut Gateway<Order>,scope:CommandScope,task:TaskId,action:&Order,now:Tick)->bool{
    let bound=gateway.pending_attempt(scope).filter(|a|a.task==task&&&a.action==action)
        .and_then(|a|gateway.pending_actor(scope).map(|actor|(a.revision,actor)));
    let Some((revision,actor))=bound else{return false;};
    gateway.settle_lost_checked(scope,task,revision,actor,action,now)
}
/// Engineering-only storage bound for in-memory manifest/member arrays.
/// This is NOT a gameplay capacity: actual passengers are bounded per Site
/// by the native rule capacity (garrison MaxNumberOccupants / vehicle
/// Passengers), Size/SizeLimit checks, current cargo and free native space.
pub const MANIFEST_STORAGE_CAP:usize=16;
#[derive(Clone,Copy,Debug,PartialEq,Eq,PartialOrd,Ord)]
pub enum Mode{Garrison,Ferry,Combat,Transport}
impl Mode{
    pub fn scope(self)->CommandScope{match self{
        // Combat carriers reuse the bounded convoy scope: Gateway admits at
        // most one Ferry/Combat group attempt at a time, so a vehicle cannot
        // be double-leased or receive overlapping Enter/Unload orders.
        Self::Garrison=>CommandScope::SpecialistGarrison,
        Self::Ferry|Self::Combat|Self::Transport=>CommandScope::SpecialistConvoy}}
}
#[derive(Clone,Copy,Debug,Default,PartialEq,Eq)]
pub struct Manifest(pub [Option<(i64,i64)>;MANIFEST_STORAGE_CAP]);
impl Manifest{
    pub fn new(mut rows:Vec<(i64,i64)>)->Option<Self>{
        if rows.len()>MANIFEST_STORAGE_CAP||rows.iter().any(|&(r,t)|r==0||t==0){return None;}
        rows.sort_unstable();
        if rows.windows(2).any(|w|w[0].0==w[1].0){return None;}
        let mut m=Self::default();
        for (i,row) in rows.into_iter().enumerate(){m.0[i]=Some(row);}
        Some(m)
    }
    pub fn rows(self)->Vec<(i64,i64)>{self.0.into_iter().flatten().collect()}
    pub fn len(self)->usize{self.0.iter().flatten().count()}
    pub fn valid(self)->bool{Self::new(self.rows())==Some(self)}
    pub fn fits(self,capacity:usize)->bool{self.len()<=capacity}
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Site{
    pub mode:Mode,pub raw:i64,pub ty:i64,pub owner:i64,pub at:Post,pub own:Option<ActorId>,
    pub hp:u16,pub cargo:Option<Manifest>,pub space:i64,
    /// Native/dynamic total occupant capacity projected from rules (garrison
    /// MaxNumberOccupants or transport/Combat Passengers; bounded only by the
    /// engineering manifest storage cap). Never a fixed policy MAX.
    pub capacity:u8,
}
impl Site{
    fn same(self,b:Self)->bool{self.mode==b.mode&&self.raw==b.raw&&self.ty==b.ty
        &&(self.mode==Mode::Ferry||self.at==b.at)}
    fn valid(self,f:&HostSnapshot)->bool{
        self.raw!=0&&self.ty!=0&&self.owner!=0&&(1..=100).contains(&self.hp)
        &&match self.own{
            Some(id)=>id.native==self.raw&&own(f,Identity{id,ty:self.ty})
                &&self.capacity>=1&&usize::from(self.capacity)<=MANIFEST_STORAGE_CAP
                &&self.cargo.is_some_and(|m|m.valid()&&m.fits(usize::from(self.capacity))
                    &&self.space>=0
                    &&usize::try_from(self.space).is_ok_and(|free|
                        m.len().saturating_add(free)<=usize::from(self.capacity))),
            None=>self.mode==Mode::Garrison&&!f.own_handles.contains(&self.raw)
                &&self.cargo.is_none()&&self.space==-1
                &&self.capacity>=1&&usize::from(self.capacity)<=MANIFEST_STORAGE_CAP,
        }
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Quote{pub site:Site,pub anchor:Option<Pad>,pub want:u8}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Plan{
    pub site:Site,pub anchor:Option<Pad>,pub members:[Option<Identity>;MANIFEST_STORAGE_CAP],
    pub want:u8,pub started:Tick,pub travel:bool,
    /// Exact attempt generation whose observed transfer produced/updated this
    /// trip. Zero only for legacy test fixtures; runtime plans are > 0.
    pub attempt:u64,
}
impl Plan{
    pub fn manifest(self)->Manifest{
        Manifest::new(self.members.into_iter().flatten().map(|m|(m.id.native,m.ty)).collect())
            .expect("group members are unique and bounded")
    }
}
/// Current quote for diverting a traveling exact manifest after the old
/// yard identity is positively absent from the complete own census.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Diversion{pub site:Site,pub from:Pad,pub to:Pad,pub manifest:Manifest}
/// Host-projected, current-frame enemy-shore anchor facts for a Ferry trip.
/// Filled only from visible enemy Land contacts + safe legal drop/own carrier;
/// old Host / incomplete observation yields no entry and admits nothing.
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct EnemyFerryAnchor{
    pub carrier:i64,pub carrier_ty:i64,pub target:i64,pub target_ty:i64,
    pub drop:Post,pub origin:Post,pub loaded:bool,pub cargo:Vec<(i64,i64)>,
}
#[derive(Clone,Debug,Default)]
pub struct Frame{pub sites:Vec<Site>,pub diversions:Vec<Diversion>,
    pub ferry_anchors:Vec<EnemyFerryAnchor>,
    /// Carrier raw -> conservative maximum number of passengers native
    /// `UnloadKeep` may retain (0 or 1). Host fills this from Stock
    /// `TurretCount>0` / Ares `Gunner=`; old Hosts/tests default to 0 and keep
    /// the strict empty-cargo completion rule.
    pub unload_keep:BTreeMap<i64,u8>}
impl Diversion{
    pub fn admissible(self,f:&HostSnapshot,t:Plan,site:Site)->bool{
        t.site.mode==Mode::Ferry&&t.travel&&t.anchor==Some(self.from)&&self.site==site
            &&site.same(t.site)&&site.valid(f)&&site.own==t.site.own&&site.hp>=60
            &&site.cargo==Some(self.manifest)&&t.manifest()==self.manifest
            &&self.manifest.len()>0&&self.from.id.native!=self.to.id.native
            &&f.own_pages>0&&!f.own_types.iter().any(|(id,ty)|id.native==self.from.id.native&&*ty==self.from.ty)
            &&distance(site.at,self.to.at)<=32&&anchor_live(f,self.to)
            &&f.own_types.contains(&(self.to.id,self.to.ty))
    }
}
#[derive(Clone,Copy)]
struct Pending{
    q:Choice,order:Order,task:TaskId,peer:Option<TaskId>,sent:Tick,attempt:u64,
    events:u32,last_event:Option<Tick>,zero_seen:bool,restored:bool,timed_out:bool,members:[Option<Identity>;MANIFEST_STORAGE_CAP],
}
#[derive(Default)]
pub(super) struct State{
    pending:BTreeMap<Mode,Pending>,
    trips:BTreeMap<Mode,Plan>,
    retry:BTreeMap<i64,Tick>,
    losses:BTreeMap<i64,Tick>,
    /// Monotone generation allocator. Never reused on suspend/restore.
    attempts:u64,
    /// Last retired generation per mode (attempt, carrier raw) for diagnostics
    /// and to reject uncorrelated legacy events after timeout/abandonment.
    retired:BTreeMap<Mode,(u64,i64)>,
    /// Rejected old/uncorrelated transfer observations; diagnostic only.
    stale_events:u64,
    /// True when the Mode::Ferry trip originated from an enemy-shore
    /// Host/feeder plan rather than an own-yard anchor.
    ferry_enemy:bool,
    /// Last complete Host mobility enemy-shore plan accepted for that trip
    /// (cohort/origin/drop/target). Used for admission between mobility
    /// phases; never authoritative without a current complete specialist frame.
    ferry_plan:Option<ShoreFerryPlan>,
    /// Bounded observation probe counter (temporary Host bridge until Host
    /// includes ferry_plans in the specialist snapshot; see HOOK-12H-FERRY-01).
    pub(super) probe_calls:std::sync::atomic::AtomicU32,
}
impl State{
    pub(super) fn suspend(&mut self)->Self{
        let mut old=std::mem::take(self);
        for p in old.pending.values_mut(){p.restored=true;}
        old
    }
    fn allocate_attempt(&mut self)->u64{
        self.attempts=self.attempts.wrapping_add(1).max(1);
        self.attempts
    }
    fn retire(&mut self,mode:Mode,attempt:u64,carrier:i64){
        self.retired.insert(mode,(attempt,carrier));
    }
    fn stale(&mut self){
        self.stale_events=self.stale_events.saturating_add(1);
    }
    pub(super) fn pending_attempt(&self,mode:Mode)->Option<u64>{
        self.pending.get(&mode).map(|p|p.attempt)
    }
    /// Unique live pending group generation addressed by an uncorrelated
    /// native transfer receipt (carrier raw + garrison flag). The Host uses
    /// this to correlate a receipt to the exact attempt before submitting it
    /// through group_transport_event; ambiguous/missing returns None.
    pub(super) fn event_attempt_for(&self,e:TransferEvent)->Option<u64>{
        let mut it=self.pending.iter().filter(|(mode,p)|
            e.garrison==(**mode==Mode::Garrison)
                &&match p.q.action{
                    Action::GroupBoard{q}|Action::GroupUnload{q}=>q.site.raw==e.carrier,
                    _=>false,
                });
        let (_,p)=it.next()?;
        if it.next().is_some(){return None;}
        Some(p.attempt)
    }
    pub(super) fn stale_event_count(&self)->u64{self.stale_events}
    /// Record authenticated own-object loss (KILLED or HouseTransferred)
    /// only for actors/carriers referenced by an active group obligation or
    /// trip. A loss never completes a transfer; a later complete own census
    /// turns it into a failed obligation.
    pub(super) fn record_loss(&mut self,at:Tick,raw:i64)->bool{
        if raw<=0{return false;}
        let mut hit=false;
        for p in self.pending.values(){
            if at<=p.sent{continue;}
            let m=match p.q.action{
                Action::GroupBoard{q}|Action::GroupUnload{q}=>raw==p.q.who.id.native
                    ||raw==q.site.raw||p.members.iter().flatten().any(|m|m.id.native==raw),
                _=>false,
            };
            hit|=m;
        }
        for t in self.trips.values(){
            hit|=at>t.started&&(raw==t.site.raw
                ||t.members.iter().flatten().any(|m|m.id.native==raw));
        }
        if hit{self.losses.entry(raw).and_modify(|old|*old=(*old).min(at)).or_insert(at);}
        hit
    }
    /// Legacy raw event path. Before any retirement it matches the sole
    /// current attempt; once a mode has retired an attempt, an uncorrelated
    /// raw event cannot prove its generation and is rejected as stale/Unknown.
    pub(super) fn event(&mut self,e:TransferEvent)->bool{
        let mode=if e.garrison{Mode::Garrison}else{
            [Mode::Ferry,Mode::Combat,Mode::Transport].into_iter().find(|m|self.pending.get(m).is_some_and(|p|
                match p.q.action{Action::GroupBoard{q}|Action::GroupUnload{q}=>q.site.raw==e.carrier,
                    _=>false})).or_else(||self.retired.iter().find_map(|(m,(_,carrier))|
                        (*m!=Mode::Garrison&&*carrier==e.carrier).then_some(*m))).unwrap_or(Mode::Ferry)
        };
        if self.pending.contains_key(&mode)&&self.retired.contains_key(&mode){
            self.stale();return false;
        }
        if !self.pending.contains_key(&mode)
            &&self.retired.get(&mode).is_some_and(|(_,carrier)|*carrier==e.carrier){
            self.stale();
        }
        self.apply_event(e,mode,None)
    }
    /// Exact-generation observation path. `attempt` must equal the live
    /// pending generation; a retired/old generation is rejected, increments
    /// the diagnostic counter, and can never set an event bit or complete.
    pub(super) fn event_attempt(&mut self,e:TransferEvent,attempt:u64)->bool{
        let Some(mode)=[Mode::Garrison,Mode::Ferry,Mode::Combat,Mode::Transport].into_iter().find(|m|
            self.pending.get(m).is_some_and(|p|p.attempt==attempt
                &&match p.q.action{Action::GroupBoard{q}|Action::GroupUnload{q}=>q.site.raw==e.carrier,
                    _=>false}))else{
            self.stale();
            return false;
        };
        self.apply_event(e,mode,Some(attempt))
    }
    fn apply_event(&mut self,e:TransferEvent,mode:Mode,expected:Option<u64>)->bool{
        let mismatch=expected.is_some_and(|attempt|
            self.pending.get(&mode).is_some_and(|p|p.attempt!=attempt));
        if mismatch{self.stale();return false;}
        if !self.pending.contains_key(&mode)||e.garrison!=(mode==Mode::Garrison){return false;}
        let Some(p)=self.pending.get_mut(&mode)else{return false;};
        if e.at<p.sent||e.at>p.sent.saturating_add(1200){return false;}
        let (q,enter)=match p.q.action{
            Action::GroupBoard{q}=>(q,true),Action::GroupUnload{q}=>(q,false),_=>return false};
        if e.carrier!=q.site.raw{return false;}
        if enter{
            if e.kind!=Transfer::Entered||e.passenger!=p.q.who.id.native{return false;}
            let expected=if mode==Mode::Garrison{p.members.iter().flatten().count() as i64}else{1};
            if e.space!=expected{return false;}
            p.events|=1;p.last_event=Some(p.last_event.map_or(e.at,|at|at.max(e.at)));true
        }else{
            if e.kind!=Transfer::Exited||(mode!=Mode::Garrison&&e.space!=1)
                ||(mode==Mode::Garrison&&!(0..i64::from(q.site.capacity)).contains(&e.space)){return false;}
            let Some(i)=p.members.iter().position(|m|m.is_some_and(|m|m.id.native==e.passenger))else{return false;};
            p.events|=1u32<<i;p.zero_seen|=e.space==0;
            p.last_event=Some(p.last_event.map_or(e.at,|at|at.max(e.at)));true
        }
    }
    pub(super) fn due(&self)->bool{!self.pending.is_empty()||!self.trips.is_empty()}
    /// Active Ferry convoy source for the real sea-landing state: the carrier
    /// identity, landing anchor Pad, exact boarded member identities, start
    /// tick and exact attempt. Only traveling real trips with nonempty members
    /// and a valid own carrier anchor qualify.
    pub(super) fn sea_landing_source(&self,carrier_raw:i64)
        ->Option<(Identity,Pad,Vec<Identity>,Tick,u64)>{
        let t=self.trips.get(&Mode::Ferry)?;
        if !t.travel{return None;}
        let id=t.site.own?;
        if id.native!=carrier_raw||t.site.mode!=Mode::Ferry{return None;}
        let anchor=t.anchor?;
        if anchor.at.cell.0==0{return None;}
        let members:Vec<Identity>=t.members.iter().flatten().copied().collect();
        if members.is_empty(){return None;}
        Some((Identity{id,ty:t.site.ty},anchor,members,t.started,t.attempt))
    }
    pub(super) fn blocked(&self)->Vec<i64>{
        let mut out=Vec::new();
        for p in self.pending.values(){
            out.push(p.q.who.id.native);
            if let Action::GroupBoard{q}|Action::GroupUnload{q}=p.q.action{out.push(q.site.raw);}
            out.extend(p.members.iter().flatten().map(|m|m.id.native));
        }
        for t in self.trips.values(){
            // A loaded Combat carrier remains available for ordinary combat;
            // only garrison/unarrived-ferry convoys are exclusively reserved.
            if t.site.mode==Mode::Garrison||(t.site.mode==Mode::Ferry&&!t.travel){out.push(t.site.raw);}
        }
        out.sort_unstable();out.dedup();out
    }
    pub(super) fn interests(&self)->Vec<i64>{
        let mut out=self.blocked();
        for t in self.trips.values(){out.push(t.site.raw);out.extend(t.members.iter().flatten().map(|m|m.id.native));}
        out.sort_unstable();out.dedup();out
    }
    fn plans(&self)->Vec<Plan>{self.trips.values().copied().collect()}
    fn sites(&self)->Vec<Site>{
        let mut rows:Vec<_>=self.trips.values().map(|t|t.site).collect();
        for p in self.pending.values(){
            if let Action::GroupBoard{q}|Action::GroupUnload{q}=p.q.action{if !rows.iter().any(|s|s.same(q.site)){rows.push(q.site);}}
        }
        rows
    }
}
fn members_manifest(m:[Option<Identity>;MANIFEST_STORAGE_CAP])->Option<Manifest>{
    Manifest::new(m.into_iter().flatten().map(|m|(m.id.native,m.ty)).collect())
}
/// A recovered group unload has no prior boarding receipt, so its original
/// passenger incarnations are Unknown. Use a sentinel that can never equal a
/// fresh current ActorId; `current_member` still requires the exact native raw,
/// type, own authority and a different incarnation near the site.
fn recovered_members(carrier:ActorId,cargo:&Manifest)->Option<[Option<Identity>;MANIFEST_STORAGE_CAP]>{
    let rows=cargo.rows();
    if rows.is_empty()||rows.len()>MANIFEST_STORAGE_CAP{return None;}
    let mut members=[None;MANIFEST_STORAGE_CAP];
    for (i,(raw,ty)) in rows.into_iter().enumerate(){
        if raw<=0||ty<=0{return None;}
        members[i]=Some(Identity{id:ActorId{session:carrier.session,native:raw,incarnation:u64::MAX},ty});
    }
    Some(members)
}
fn keep_remainder(expected_len:usize,keep_cap:u8)->usize{
    if expected_len>1{usize::from(keep_cap.min(1))}else{0}
}
/// Validate the post-unload cargo against the tracked manifest, exact exit
/// receipts and conservative `UnloadKeep`. Returns the members that actually
/// exited (must be freshly present on-map); kept members must remain in cargo
/// with no exit receipt, and unexplained/extra remainder is rejected. Empty
/// cargo with all exit receipts is accepted even when keep capability exists,
/// so a union Stock/Ares turret-rule projection cannot create a false stall.
fn unload_completion(expected:Manifest,members:[Option<Identity>;MANIFEST_STORAGE_CAP],
    events:u32,cargo:Option<Manifest>,keep_cap:u8)->Option<Vec<Identity>>{
    let cargo=cargo?;
    let active:Vec<(usize,Identity)>=members.iter().enumerate()
        .filter_map(|(i,m)|m.as_ref().map(|m|(i,*m))).collect();
    if active.len()!=expected.len(){return None;}
    let mut active_rows:Vec<(i64,i64)>=active.iter().map(|(_,m)|(m.id.native,m.ty)).collect();
    active_rows.sort_unstable();
    if Manifest::new(active_rows)?!=expected{return None;}
    let rows=cargo.rows();
    if rows.len()>keep_remainder(expected.len(),keep_cap){return None;}
    let mut remaining=Vec::new();
    for &(raw,ty) in &rows{
        let Some((i,_))=active.iter().find(|(_,m)|m.id.native==raw&&m.ty==ty)else{return None;};
        if remaining.contains(i){return None;}
        remaining.push(*i);
    }
    let mut exited=Vec::new();
    let mut active_mask=0u32;
    for (i,m) in &active{
        let bit=1u32.checked_shl(*i as u32)?;
        active_mask|=bit;
        let seen=events&bit!=0;
        if remaining.contains(i){
            if seen{return None;}
        }else{
            if !seen{return None;}
            exited.push(*m);
        }
    }
    if events&!active_mask!=0{return None;}
    Some(exited)
}
/// Cross-actor owner/carrier peer TaskSpec actor for boarding an own site.
/// Multi-TaskSpec clients pass this to W15 batch admission (never TaskSpec
/// claims and never a pre-assign/assign_batch in owner code).
fn group_member_actor(enter:bool,site:Site)->Option<ActorId>{
    if enter{site.own}else{None}
}
/// W15 deferred commit callback for one group transfer ask. A cross-actor own
/// carrier is expressed as an extra W15 Actor claim (no peer TaskSpec); the
/// Host order remains the single group command on the participating actor.
/// Collect writes no pending/retry; callback runs exactly once.
struct GroupIntent{mode:Mode,c:Choice,q:Quote,order:Order,
    members:[Option<Identity>;MANIFEST_STORAGE_CAP],now:Tick}
impl DomainIntent for GroupIntent{
    fn on_domain_outcome(&mut self,runtime:&mut Runtime,f:&HostSnapshot,
        outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                let attempt=runtime.specialist.groups.allocate_attempt();
                runtime.specialist.groups.pending.insert(self.mode,Pending{q:self.c,
                    order:self.order,task:*task,peer:None,sent:self.now,attempt,events:0,
                    last_event:None,zero_seen:false,restored:false,timed_out:false,
                    members:self.members});
            }
            DomainCommitOutcome::Deferred|DomainCommitOutcome::Denied{..}
            |DomainCommitOutcome::Failed{..}|DomainCommitOutcome::Rejected
            |DomainCommitOutcome::Dropped{..}=>{
                runtime.specialist.groups.retry.insert(self.q.site.raw,
                    f.now.saturating_add(90));
            }
        }
    }
}
/// W15 atomic multi-TaskSpec batch callback for boarding an own site/carrier:
/// primary actor task + owner-carrier peer task; peer field receives task[1].
struct GroupBatchIntent{mode:Mode,c:Choice,q:Quote,order:Order,
    members:[Option<Identity>;MANIFEST_STORAGE_CAP],now:Tick}
impl DomainIntent for GroupBatchIntent{
    fn on_domain_batch_outcome(&mut self,runtime:&mut Runtime,f:&HostSnapshot,
        outcomes:&[DomainCommitOutcome]){
        let all_ok=!outcomes.is_empty()&&outcomes.iter()
            .all(|o|matches!(o,DomainCommitOutcome::Submitted{..}));
        if all_ok{
            let Some(DomainCommitOutcome::Submitted{task,..})=outcomes.first() else{return;};
            let peer=outcomes.get(1).and_then(|o|match o{
                DomainCommitOutcome::Submitted{task,..}=>Some(*task),_=>None});
            let attempt=runtime.specialist.groups.allocate_attempt();
            runtime.specialist.groups.pending.insert(self.mode,Pending{q:self.c,
                order:self.order,task:*task,peer,sent:self.now,attempt,events:0,
                last_event:None,zero_seen:false,restored:false,timed_out:false,
                members:self.members});
        }else{
            runtime.specialist.groups.retry.insert(self.q.site.raw,
                f.now.saturating_add(90));
        }
    }
}
fn adjacent(a:Post,b:Post)->bool{u32::from(a.xy.0.abs_diff(b.xy.0))+u32::from(a.xy.1.abs_diff(b.xy.1))==1}
fn operations_complete(f:&HostSnapshot)->Option<&super::super::mobility::Frame>{
    f.aux_production.operations.as_ref().filter(|o|o.complete&&o.observed_at==f.now)
}
fn enemy_plan_for<'a>(f:&'a HostSnapshot,carrier:i64,anchor:Pad)->Option<&'a ShoreFerryPlan>{
    operations_complete(f)?.ferry_plans.iter().find(|p|p.carrier==carrier
        &&p.target==anchor.id.native&&p.target_ty==anchor.ty&&p.drop==anchor.at)
}
/// Exact bounded enemy-ferry cohort validation: 1..=storage cap unique
/// positive raw/type rows. Planned and loaded manifests share this gate so a
/// duplicate/over-cap row list can never inflate want or consume capacity.
fn enemy_ferry_cohort_valid(rows:&[(i64,i64)])->bool{
    !rows.is_empty()&&rows.len()<=MANIFEST_STORAGE_CAP
        &&rows.iter().all(|&(raw,ty)|raw>0&&ty>0)
        &&Manifest::new(rows.to_vec()).is_some()
}
/// Bounded scan window over Host mobility enemy-ferry plans. All plans in the
/// window are filtered/validated; plans beyond this cap are conservatively
/// ignored (never unbounded iteration), and valid plans for the same carrier
/// are treated as ambiguous and rejected rather than picked arbitrarily.
const ENEMY_FERRY_PLAN_SCAN_CAP:usize=8;
fn frame_enemy_anchor(frame:&super::Frame,carrier:i64,anchor:Pad)->bool{
    frame.groups.ferry_anchors.iter().any(|e|e.carrier==carrier
        &&e.target==anchor.id.native&&e.target_ty==anchor.ty&&e.drop==anchor.at)
}
fn group_ferry_anchor_ok(f:&HostSnapshot,frame:&super::Frame,groups:&State,site:Site,anchor:Pad,
    enter:bool,actor:Option<Identity>,want:u8,travel:bool)->bool{
    if enter{
        anchor_live(f,anchor)
            ||enemy_ferry_anchor_ok(frame,groups,site,anchor,true,actor,want,travel)
    }else{
        (anchor_live(f,anchor)&&anchor.at==site.at)
            ||enemy_ferry_anchor_ok(frame,groups,site,anchor,false,actor,want,travel)
    }
}
/// Enemy-shore admission is two-source: the accepted complete-mobility plan
/// (cohort/cargo/origin/drop) plus the current complete Host specialist frame
/// (visible target + legal shore projection + own carrier). Missing frame or
/// old Host never admits; no operations frame is required on the specialist
/// phase itself.
fn enemy_ferry_anchor_ok(frame:&super::Frame,groups:&State,site:Site,anchor:Pad,
    enter:bool,actor:Option<Identity>,want:u8,travel:bool)->bool{
    if !frame.complete{return false;}
    let Some(p)=groups.ferry_plan.as_ref()else{return false;};
    if p.carrier!=site.raw||p.carrier_ty!=site.ty||p.target!=anchor.id.native
        ||p.target_ty!=anchor.ty||p.drop!=anchor.at{return false;}
    let Some(e)=frame.groups.ferry_anchors.iter().find(|e|e.carrier==site.raw
        &&e.carrier_ty==site.ty&&e.target==anchor.id.native&&e.target_ty==anchor.ty
        &&e.drop==anchor.at)else{return false;};
    let Some(cargo)=site.cargo else{return false;};
    if enter{
        if travel||e.loaded||p.loaded||p.cargo.is_empty()||p.cargo.len()>MANIFEST_STORAGE_CAP
            ||usize::from(want)!=p.cargo.len()||e.origin!=p.origin{return false;}
        let Some(a)=actor else{return false;};
        if !p.cargo.iter().any(|&(raw,ty)|raw==a.id.native&&ty==a.ty){return false;}
        if site.space<1||cargo.rows().iter().any(|row|!p.cargo.contains(row)){return false;}
        distance(site.at,p.origin)<=1
    }else{
        if !travel||!e.loaded||cargo.len()==0||e.cargo!=cargo.rows(){return false;}
        if p.loaded&&p.cargo!=cargo.rows(){return false;}
        distance(site.at,anchor.at)<=1
    }
}
fn current_member(a:&Actor,m:Identity,f:&HostSnapshot,at:Post,radius:u16)->bool{
    a.who.id.native==m.id.native&&a.who.ty==m.ty&&a.who.id!=m.id&&a.hp>0&&own(f,a.who)&&distance(a.at,at)<=radius
}
impl Runtime{
    pub fn group_plans(&self)->Vec<Plan>{self.specialist.groups.plans()}
    pub fn group_sites(&self)->Vec<Site>{self.specialist.groups.sites()}
    pub fn group_attempt(&self,mode:Mode)->Option<u64>{
        self.specialist.groups.pending.get(&mode).map(|p|p.attempt)
    }
    /// Exact current group generation for a raw native receipt, or None when
    /// no single pending group matches its carrier/garrison flag. Passing the
    /// result to group_transport_event preserves generation-correlated
    /// receipt admission across retired attempts.
    pub fn group_event_attempt(&self,e:TransferEvent)->Option<u64>{
        self.specialist.groups.event_attempt_for(e)
            .or_else(||self.detached.iter().find_map(|s|s.group_event_attempt(e)))
    }
    pub fn group_plan_attempt(&self,mode:Mode)->Option<u64>{
        self.specialist.groups.trips.get(&mode).map(|t|t.attempt)
    }
    /// Exact-generation group transfer receipt. Old/retired generations are
    /// rejected and counted as stale diagnostics; they never set pending bits.
    /// Only the context that still owns `attempt` may settle it, active first,
    /// otherwise a detached archive from an older origin.
    pub fn group_transport_event(&mut self,e:TransferEvent,attempt:u64)->bool{
        if self.specialist.groups.event_attempt_for(e)==Some(attempt){
            return self.specialist.groups.event_attempt(e,attempt);
        }
        if let Some(record)=self.detached.iter_mut()
            .find(|s|s.group_event_attempt(e)==Some(attempt)){
            return record.group_transport_event(e,attempt);
        }
        // No live generation owns this attempt: preserve the active stale-event
        // diagnostic without ever settling it into current pending state.
        self.specialist.groups.event_attempt(e,attempt)
    }
    pub fn group_stale_events(&self)->u64{self.specialist.groups.stale_events}
    /// F4: retire one timed-out group scope and clear its local pending/trip/
    /// ferry-goal obligation. Gateway archives exact ticket identity; no
    /// delivery/success is credited and later attempts are admitted normally.
    fn abandon_group_pending(&mut self,mode:Mode,p:Pending){
        let carrier=match p.q.action{Action::GroupBoard{q}|Action::GroupUnload{q}=>q.site.raw,_=>0};
        self.specialist.groups.retire(mode,p.attempt,carrier);
        self.gateway.retire_timeout(mode.scope());
        if !p.restored{self.l2.cancel(p.task);if let Some(peer)=p.peer{self.l2.cancel(peer);}}
        self.specialist.groups.pending.remove(&mode);
        if let Some(t)=self.specialist.groups.trips.remove(&mode){
            if let Some(id)=t.site.own{self.clear_ferry_goal(id);}
            if mode==Mode::Ferry{
                self.specialist.groups.ferry_enemy=false;
                self.specialist.groups.ferry_plan=None;
            }
        }
        if let Action::GroupBoard{q}|Action::GroupUnload{q}=p.q.action{
            if let Some(id)=q.site.own{self.clear_ferry_goal(id);}
        }
    }
    /// F6/W13: consume Host mobility enemy-shore ferry plans as the single
    /// cohort/loaded producer for a Mode::Ferry trip. Only own live idle
    /// carriers, complete exact cargo (loaded) or an already-at-pickup carrier
    /// (empty; generic carrier pickup Move/assembly Stage is not yet exposed),
    /// bounded unique cohort/cargo rows and a legal Host plan are accepted.
    fn enemy_ferry_carrier_conflict(&self,id:ActorId)->bool{
        // Conservative conflict check: never ingest an enemy-shore ferry plan
        // for a carrier already bound to the single M07 trip or a pending
        // Board/Unload SpecialistTransport obligation.
        if self.specialist.trip.is_some_and(|t|t.carrier.id==id)
            ||self.specialist.detached_trip.is_some_and(|t|t.carrier.id==id){return true;}
        self.specialist.pending.get(&CommandScope::SpecialistTransport).is_some_and(|p|
            match p.choice.action{
                Action::Board{carrier,..}=>carrier.id==id,
                Action::Unload{..}=>p.choice.who.id==id,
                _=>false,
            })
    }
    fn enemy_ferry_plan_candidate(&self,f:&HostSnapshot,ops:&super::super::mobility::Frame,
        p:&ShoreFerryPlan,now:Tick)->Option<(i64,Plan,ShoreFerryPlan)>{
        if p.carrier<=0||p.carrier_ty<=0||p.target<=0||p.target_ty<=0
            ||p.drop.cell.0==0||p.origin.cell.0==0{return None;}
        let (id,_)=f.own_types.iter().find(|(id,ty)|id.native==p.carrier&&*ty==p.carrier_ty)?;
        if id.session!=self.session||!own(f,Identity{id:*id,ty:p.carrier_ty})
            ||!f.auth.permits(*id,Domain::Forces)
            ||self.enemy_ferry_carrier_conflict(*id){return None;}
        let u=ops.units.iter().find(|u|u.id==*id&&u.ty==p.carrier_ty
            &&u.kind==MobilityKind::Ferry)?;
        if !u.cargo_complete||u.native.hp==0||u.native.intent!=MobilityIntent::Idle
            ||u.native.target!=0||u.native.destination!=0{return None;}
        let rows=u.cargo.clone();
        if !enemy_ferry_cohort_valid(&p.cargo){return None;}
        if p.loaded{
            if rows!=p.cargo||!enemy_ferry_cohort_valid(&rows)
                ||u.native.passengers!=rows.len() as i64{return None;}
        }else{
            if !rows.is_empty()||distance(u.at,p.origin)>1{return None;}
        }
        let cargo=Manifest::new(rows.clone())?;
        let want=if p.loaded{rows.len()}else{p.cargo.len()};
        if want==0||want>MANIFEST_STORAGE_CAP{return None;}
        let cap=want.max(rows.len()).clamp(1,MANIFEST_STORAGE_CAP);
        let site=Site{mode:Mode::Ferry,raw:p.carrier,ty:p.carrier_ty,owner:1,at:p.origin,
            own:Some(*id),hp:u.native.hp.clamp(1,100),cargo:Some(cargo),
            space:(cap-rows.len()) as i64,capacity:cap as u8};
        if !site.valid(f){return None;}
        let mut members=[None;MANIFEST_STORAGE_CAP];
        if p.loaded{
            for (i,&(raw,ty)) in rows.iter().enumerate(){
                members[i]=Some(Identity{id:ActorId{session:self.session,native:raw,incarnation:0},ty});
            }
        }
        let anchor=Pad{id:ActorId{session:0,native:p.target,incarnation:0},ty:p.target_ty,at:p.drop};
        Some((id.native,Plan{site,anchor:Some(anchor),members,want:want as u8,
            started:now,travel:p.loaded,attempt:0},p.clone()))
    }
    fn ingest_enemy_ferry_plan(&mut self,f:&HostSnapshot,now:Tick){
        if self.specialist.groups.pending.contains_key(&Mode::Ferry){return;}
        let Some(ops)=operations_complete(f)else{return;};
        if let Some(t)=self.specialist.groups.trips.get(&Mode::Ferry).copied(){
            if self.specialist.groups.ferry_enemy{
                if let Some(anchor)=t.anchor{
                    // Refresh the stored plan only when exactly one matching
                    // plan in the bounded window is valid; ambiguity, invalid
                    // or absent plans preserve the previous ferry_plan.
                    let matching:Vec<&ShoreFerryPlan>=ops.ferry_plans.iter()
                        .take(ENEMY_FERRY_PLAN_SCAN_CAP).filter(|p|p.carrier==t.site.raw
                            &&p.carrier_ty==t.site.ty&&p.target==anchor.id.native
                            &&p.target_ty==anchor.ty&&p.drop==anchor.at).collect();
                    if matching.len()==1{
                        let p=matching[0];
                        if enemy_ferry_cohort_valid(&p.cargo){
                            let unit=ops.units.iter().find(|u|u.id.native==t.site.raw
                                &&u.ty==t.site.ty&&u.kind==MobilityKind::Ferry);
                            let ok=if p.loaded{
                                unit.is_some_and(|u|u.cargo_complete&&u.cargo==p.cargo)
                                    &&t.travel&&p.cargo==t.manifest().rows()
                            }else{!t.travel};
                            if ok{self.specialist.groups.ferry_plan=Some(p.clone());}
                        }
                    }
                }
            }
            return;
        }
        // Bounded scan of the full producer window. Invalid/non-own/conflict
        // plans are filtered out; valid candidates are grouped by carrier and
        // any carrier with more than one valid plan is ambiguous and rejected.
        let mut candidates:Vec<(i64,Plan,ShoreFerryPlan)>=Vec::new();
        let mut counts:BTreeMap<i64,usize>=BTreeMap::new();
        for p in ops.ferry_plans.iter().take(ENEMY_FERRY_PLAN_SCAN_CAP){
            if let Some((carrier,plan,norm))=self.enemy_ferry_plan_candidate(f,ops,p,now){
                *counts.entry(carrier).or_insert(0)+=1;
                candidates.push((carrier,plan,norm));
            }
        }
        if let Some((_,mut plan,norm))=candidates.into_iter()
            .find(|c|counts.get(&c.0).copied()==Some(1)){
            let attempt=self.specialist.groups.allocate_attempt();
            plan.attempt=attempt;
            self.specialist.groups.trips.insert(Mode::Ferry,plan);
            self.specialist.groups.ferry_enemy=true;
            self.specialist.groups.ferry_plan=Some(norm);
        }
    }
    pub(super) fn observe_groups(&mut self,f:&HostSnapshot,frame:&super::Frame)->Report{
        let now=f.now;let mut report=Report::Waiting;
        self.specialist.groups.retry.retain(|_,t|now<*t);
        self.specialist.groups.losses.retain(|_,at|now.saturating_sub(*at)<=1200);
        while self.specialist.groups.losses.len()>256{
            if let Some(k)=self.specialist.groups.losses.iter().min_by_key(|(_,at)|**at).map(|(k,_)|*k){
                self.specialist.groups.losses.remove(&k);
            }else{break;}
        }
        self.ingest_enemy_ferry_plan(f,now);
        for mode in [Mode::Garrison,Mode::Ferry,Mode::Combat,Mode::Transport]{
            let Some(mut p)=self.specialist.groups.pending.get(&mode).copied()else{continue;};
            if now<=p.sent{continue;}
            let (q,enter)=match p.q.action{
                Action::GroupBoard{q}=>(q,true),Action::GroupUnload{q}=>(q,false),_=>continue};
            {
                // Birth/Deployed/PassengerRemoved facts can end an impossible
                // group obligation early; they are never transfer completion.
                let mut raws=vec![p.q.who.id.native,q.site.raw];
                raws.extend(p.members.iter().flatten().map(|m|m.id.native));
                let changed=!p.restored
                    &&super::identity_changed(self.lifecycle(),f,p.sent,&raws);
                let left=enter&&!p.restored
                    &&super::passenger_left_after(self.lifecycle(),f,q.site.raw,p.q.who.id.native,p.sent);
                if changed||left{
                    self.gateway.retire_timeout(mode.scope());
                    if !p.restored{
                        self.l2.cancel(p.task);
                        if let Some(peer)=p.peer{self.l2.cancel(peer);}
                    }
                    self.specialist.groups.pending.remove(&mode);
                    self.specialist.groups.retire(mode,p.attempt,q.site.raw);
                    if enter{if let Some(id)=q.site.own{self.clear_ferry_goal(id);}}
                    self.specialist.groups.retry.insert(q.site.raw,now.saturating_add(300));
                    report=Report::Observed;
                    continue;
                }
            }
            {
                let losses=&self.specialist.groups.losses;
                let lost=super::lost_own(losses,f,p.sent,p.q.who.id.native)
                    ||super::lost_own(losses,f,p.sent,q.site.raw)
                    ||p.members.iter().flatten().any(|m|super::lost_own(losses,f,p.sent,m.id.native));
                if lost&&gateway_settle_lost(&mut self.gateway,mode.scope(),p.task,&p.order,now){
                    if !p.restored{
                        self.l2.cancel(p.task);
                        if let Some(peer)=p.peer{self.l2.cancel(peer);}
                    }
                    self.specialist.groups.pending.remove(&mode);
                    self.specialist.groups.retire(mode,p.attempt,q.site.raw);
                    if enter{if let Some(id)=q.site.own{self.clear_ferry_goal(id);}}
                    self.specialist.groups.retry.insert(q.site.raw,now.saturating_add(300));
                    report=Report::Observed;
                    continue;
                }
            }
            let site=frame.groups.sites.iter().find(|s|s.same(q.site)&&s.valid(f)
                &&s.at==q.site.at&&(p.restored||q.site.own.is_none()||s.own==q.site.own
                    ||!enter&&mode==Mode::Garrison&&s.own.is_none()));
            let Some(expected)=members_manifest(p.members)else{continue;};
            let done=p.last_event.is_some_and(|at|at<=now)&&if enter{
                p.events==1&&p.members.iter().flatten().all(|m|!f.own_handles.contains(&m.id.native))
                    &&site.is_some_and(|s|s.own.is_some()&&s.cargo==Some(expected))
            }else{
                let keep_cap=if mode==Mode::Garrison{0}else{
                    frame.groups.unload_keep.get(&q.site.raw).copied().unwrap_or(0)
                };
                if mode==Mode::Garrison&&site.is_some_and(|s|s.own.is_none()){
                    // Neutral garrison: no own cargo manifest is observable;
                    // all occupant exit receipts and zero_seen still required.
                    let mask=(1u32<<expected.len())-1;
                    p.events==mask&&site.is_some()&&p.zero_seen
                        &&p.members.iter().flatten().all(|m|frame.actors.iter().any(|a|current_member(a,*m,f,q.site.at,6)))
                }else{
                    // Own carrier/garrison: accept only exact exit receipts plus
                    // at most the bounded UnloadKeep remainder (0/1), and require
                    // every exited member to be a fresh current on-map actor.
                    site.is_some_and(|s|unload_completion(expected,p.members,p.events,s.cargo,keep_cap)
                        .is_some_and(|exited|exited.iter().all(|m|
                            frame.actors.iter().any(|a|current_member(a,*m,f,q.site.at,6)))))
                }
            };
            if done&&gateway_effect(&mut self.gateway,mode.scope(),p.task,&p.order,now){
                if !p.restored{
                    self.l2.observe(p.task,Evidence::Satisfied,now);self.l2.cancel(p.task);
                    if let Some(peer)=p.peer{self.l2.cancel(peer);}
                }
                self.specialist.groups.pending.remove(&mode);
                if enter{
                    let started=self.specialist.groups.trips.get(&mode).map_or(now,|t|t.started);
                    let old_origin=(mode==Mode::Ferry&&q.anchor.is_some_and(|a|
                        frame_enemy_anchor(frame,q.site.raw,a)))
                        .then(||self.specialist.groups.trips.get(&mode).map(|t|t.site.at)).flatten();
                    if let Some(site)=site{
                        let mut ns=*site;
                        if let Some(origin)=old_origin{ns.at=origin;}
                        self.specialist.groups.trips.insert(mode,Plan{site:ns,anchor:q.anchor,members:p.members,
                            want:q.want,started,travel:false,attempt:p.attempt});
                    }
                }else{
                    self.specialist.groups.trips.remove(&mode);
                    if mode==Mode::Ferry{
                        self.specialist.groups.ferry_enemy=false;
                        self.specialist.groups.ferry_plan=None;
                    }
                    if let Some(id)=q.site.own{self.clear_ferry_goal(id);}
                    if let Some(id)=site.and_then(|s|s.own){self.clear_ferry_goal(id);}
                    self.specialist.groups.retry.insert(q.site.raw,now.saturating_add(600));
                }
                report=Report::Observed;
            }else if p.timed_out||now.saturating_sub(p.sent)>=900{
                // F4: retire the shared scope and clear the local group
                // obligation/trip/ferry goal instead of keeping a permanent
                // pending quarantine. Never credits delivery.
                p.timed_out=true;
                self.abandon_group_pending(mode,p);
                report=Report::Observed;
                continue;
            }else{
                self.specialist.groups.pending.insert(mode,p);
            }
        }
        // No new identity or ferry lease is restored from a remembered raw.
        // Rebind only against the positive current own manifest and anchor.
        for mode in [Mode::Garrison,Mode::Ferry,Mode::Combat,Mode::Transport]{
            if self.specialist.groups.pending.contains_key(&mode){continue;}
            let Some(mut t)=self.specialist.groups.trips.get(&mode).copied()else{continue;};
            if !f.own_types.iter().any(|(id,ty)|id.native==t.site.raw&&*ty==t.site.ty){
                self.specialist.groups.trips.remove(&mode);
                if mode==Mode::Ferry{
                    self.specialist.groups.ferry_enemy=false;
                    self.specialist.groups.ferry_plan=None;
                }
                if let Some(id)=t.site.own{self.clear_ferry_goal(id);}
                continue; // lost site is abandonment, NOT delivery
            }
            // Authenticated loss of a manifest member or the carrier/site
            // cancels the tracked trip; it is never treated as an arrival or
            // delivery. The trip is not restored blindly from a remembered raw.
            {
                let losses=&self.specialist.groups.losses;
                let lost=super::lost_own(losses,f,t.started,t.site.raw)
                    ||t.members.iter().flatten().any(|m|super::lost_own(losses,f,t.started,m.id.native));
                if lost{
                    self.specialist.groups.trips.remove(&mode);
                    if mode==Mode::Ferry{
                        self.specialist.groups.ferry_enemy=false;
                        self.specialist.groups.ferry_plan=None;
                    }
                    if let Some(id)=t.site.own{self.clear_ferry_goal(id);}
                    report=Report::Observed;
                    continue;
                }
            }
            {
                // A member's carrier-side PassengerRemoved mirror or a
                // Birth/Deployed identity change ends the tracked manifest;
                // disappearance/removal is abandonment, never delivery.
                let mut raws=vec![t.site.raw];
                raws.extend(t.members.iter().flatten().map(|m|m.id.native));
                let changed=super::identity_changed(self.lifecycle(),f,t.started,&raws)
                    ||t.members.iter().flatten().any(|m|
                        super::passenger_left_after(self.lifecycle(),f,t.site.raw,m.id.native,t.started));
                if changed{
                    self.specialist.groups.trips.remove(&mode);
                    if mode==Mode::Ferry{
                        self.specialist.groups.ferry_enemy=false;
                        self.specialist.groups.ferry_plan=None;
                    }
                    if let Some(id)=t.site.own{self.clear_ferry_goal(id);}
                    report=Report::Observed;
                    continue;
                }
            }
            let Some(site)=frame.groups.sites.iter().find(|s|s.same(t.site)&&s.own.is_some()&&s.valid(f))else{continue;};
            if site.cargo!=Some(t.manifest()){
                // A positively changed group is no longer exclusively ours.
                self.specialist.groups.trips.remove(&mode);
                if mode==Mode::Ferry{
                    self.specialist.groups.ferry_enemy=false;
                    self.specialist.groups.ferry_plan=None;
                }
                if let Some(id)=t.site.own{self.clear_ferry_goal(id);}
                continue;
            }
            let mut enemy_trip=false;
            if mode==Mode::Ferry{
                let stored=t.anchor;
                let enemy_flag=self.specialist.groups.ferry_enemy;
                let host_anchor=stored.is_some_and(|a|frame_enemy_anchor(frame,t.site.raw,a));
                let ops_plan=stored.and_then(|a|enemy_plan_for(f,t.site.raw,a));
                if enemy_flag{
                    // Enemy-shore trip: target/drop validity must come from the
                    // current Host specialist frame or complete mobility plan.
                    // Observation-only frames keep Unknown; positively lost
                    // target/plan retires without success credit.
                    if frame.complete&&!host_anchor&&ops_plan.is_none(){
                        self.specialist.groups.trips.remove(&mode);
                        self.specialist.groups.ferry_enemy=false;
                        self.specialist.groups.ferry_plan=None;
                        if let Some(id)=t.site.own{self.clear_ferry_goal(id);}
                        report=Report::Observed;
                        continue;
                    }
                    let Some(anchor)=stored else{
                        self.specialist.groups.trips.remove(&mode);
                        self.specialist.groups.ferry_enemy=false;
                        self.specialist.groups.ferry_plan=None;
                        continue;
                    };
                    let Some(id)=site.own else{continue;};
                    t.anchor=Some(anchor);
                    enemy_trip=true;
                    if t.travel||t.manifest().len()>=usize::from(t.want){
                        t.travel=true;
                        self.seed_ferry_manifest(id,anchor,t.manifest().rows());
                    }
                }else{
                    let anchor=if let Some(a)=stored.and_then(|a|super::rebound_anchor(f,a)){a}
                        else if frame.complete&&let Some(q)=frame.groups.diversions.iter().find(|q|q.admissible(f,t,*site))
                            &&site.own.is_some_and(|id|self.l2.holder(&Resource::Actor(id)).is_none()){
                            // Change only the destination. Preserve every manifest
                            // member, travel state, and original start tick.
                            q.to
                        }else{continue;};
                    let Some(id)=site.own else{continue;};
                    t.anchor=Some(anchor);
                    if t.travel||t.manifest().len()>=usize::from(t.want)||now.saturating_sub(t.started)>=240{
                        t.travel=true;
                        self.seed_ferry_manifest(id,anchor,t.manifest().rows());
                    }
                }
            }
            if enemy_trip{
                let mut ns=*site;
                ns.at=t.site.at; // preserve pickup origin for Host group projection/admission
                t.site=ns;
            }else{t.site=*site;}
            self.specialist.groups.trips.insert(mode,t);
        }
        report
    }
    pub(super) fn group_step(&mut self,f:&HostSnapshot,frame:&super::Frame,_sink:&mut impl CommandSink<Order>)->(Report,bool){
        if !frame.complete||!self.specialist.enabled{return(Report::Waiting,false);}
        // Existing M07 transport and group convoys must never operate on the
        // same carrier or passenger. Both share the regular actor arbiter.
        let blocked=self.specialist_base_blocked();
        let mut choices:Vec<_>=frame.choices.iter().copied().filter(|c|matches!(c.action,Action::GroupBoard{..}|Action::GroupUnload{..})).collect();
        choices.sort_by_key(|q|(std::cmp::Reverse(q.utility),q.who.id));
        for c in choices{
            let (q,enter)=match c.action{Action::GroupBoard{q}=>(q,true),Action::GroupUnload{q}=>(q,false),_=>continue};
            let mode=q.site.mode;let scope=mode.scope();
            if c.who.id.session!=self.session||!own(f,c.who)||blocked.contains(&c.who.id.native)
                ||blocked.contains(&q.site.raw)||!q.site.valid(f)||!frame.groups.sites.contains(&q.site)
                ||self.gateway.pending(scope)||self.specialist.groups.retry.contains_key(&q.site.raw)
                ||self.specialist.groups.pending.contains_key(&mode)
                ||q.want==0||usize::from(q.want)>usize::from(q.site.capacity)
                ||usize::from(q.want)>MANIFEST_STORAGE_CAP
                ||self.specialist.groups.pending.iter().any(|(m,p)|*m!=mode
                    &&(p.q.who.id.native==c.who.id.native||p.q.who.id.native==q.site.raw
                        ||p.members.iter().flatten().any(|a|a.id.native==c.who.id.native)
                        ||matches!(p.q.action,Action::GroupBoard{q:old}|Action::GroupUnload{q:old}
                            if old.site.raw==q.site.raw||old.site.raw==c.who.id.native)))
                ||self.specialist.groups.trips.values().any(|t|t.site.mode!=mode
                    &&(t.site.raw==q.site.raw||t.members.iter().flatten().any(|m|m.id.native==c.who.id.native)))
                ||self.specialist_transfer_manifest().is_some_and(|t|t.carrier.id.native==q.site.raw
                    ||t.passenger.id.native==c.who.id.native){continue;}
            let old=self.specialist.groups.trips.get(&mode).copied();
            let mut members=old.map_or([None;MANIFEST_STORAGE_CAP],|t|t.members);
            if enter{
                let Some(a)=frame.actor(c.who)else{continue;};
                let approach=match mode{
                    Mode::Garrison=>a.kind==Kind::Infantry&&q.anchor.is_none()&&distance(a.at,q.site.at)<=4,
                    Mode::Ferry=>matches!(a.kind,Kind::Infantry|Kind::Engineer|Kind::Spy)
                        &&adjacent(a.at,q.site.at)&&q.anchor.is_some_and(|p|
                            group_ferry_anchor_ok(f,frame,&self.specialist.groups,q.site,p,true,
                                Some(c.who),q.want,old.is_some_and(|t|t.travel))),
                    Mode::Combat|Mode::Transport=>matches!(a.kind,Kind::Infantry|Kind::Engineer|Kind::Spy)
                        &&adjacent(a.at,q.site.at)&&q.anchor.is_none(),
                };
                if a.at!=c.at||a.intent!=Intent::Idle||a.target!=0||a.destination!=0||a.hp<80||q.site.hp<80
                    ||c.who.id.native==q.site.raw||!approach{continue;}
                if let Some(t)=old{
                    if !t.site.same(q.site)||t.site.own!=q.site.own||t.anchor!=q.anchor||t.travel
                        ||q.want!=t.want||t.manifest().len()>=usize::from(t.want)
                        ||q.site.cargo!=Some(t.manifest())||q.site.space<1{continue;}
                }else if q.site.own.is_some()&&(q.site.cargo!=Some(Manifest::default())||q.site.space<1
                    ||i64::from(q.want)>q.site.space
                    ||mode==Mode::Ferry&&(q.site.space<2||q.want<2
                        ||frame.actors.iter().filter(|a|matches!(a.kind,Kind::Infantry|Kind::Engineer|Kind::Spy)
                            &&own(f,a.who)&&!blocked.contains(&a.who.id.native)&&a.hp>=80&&a.intent==Intent::Idle
                            &&a.target==0&&a.destination==0&&adjacent(a.at,q.site.at)).count()<2))
                    ||matches!(mode,Mode::Combat|Mode::Transport)&&q.want<1
                    ||q.site.own.is_none()&&mode!=Mode::Garrison{continue;}
                if members.iter().flatten().any(|m|m.id.native==c.who.id.native){continue;}
                let Some(slot)=members.iter_mut().find(|m|m.is_none())else{continue;};*slot=Some(c.who);
            }else{
                if let Some(t)=old{
                    if !t.site.same(q.site)||t.site.own!=q.site.own||q.site.own!=Some(c.who.id)||q.site.ty!=c.who.ty
                        ||c.at!=q.site.at||q.anchor!=t.anchor||q.want!=t.want||q.site.cargo!=Some(t.manifest())
                        ||match mode{
                            Mode::Ferry=>!t.travel||q.anchor.is_none_or(|a|
                                !group_ferry_anchor_ok(f,frame,&self.specialist.groups,q.site,a,false,
                                    None,q.want,t.travel)),
                            Mode::Garrison=>q.site.hp>60||q.site.hp<25,
                            Mode::Combat|Mode::Transport=>q.anchor.is_some(),
                        }{continue;}
                }else{
                    // HOOK-12H-LOADED-RECOVERY-01: no prior Board plan exists
                    // (save/load, Ares InitialPayload, externally preloaded own
                    // carrier). Accept only exact current Site cargo/count/owner
                    // already verified by the Host projection; require the
                    // carrier itself to own the site at the same cell and the
                    // unload quote to cover that exact cargo. No invented ferry
                    // destination or partial/unknown manifest is admitted.
                    if !matches!(mode,Mode::Combat|Mode::Transport)||q.anchor.is_some()
                        ||q.site.own!=Some(c.who.id)||q.site.ty!=c.who.ty||c.at!=q.site.at{continue;}
                    let Some(cargo)=q.site.cargo else{continue;};
                    let rows=cargo.rows();
                    if rows.is_empty()||usize::from(q.want)!=rows.len()
                        ||rows.len()>MANIFEST_STORAGE_CAP{continue;}
                    let Some(recovered)=recovered_members(c.who.id,&cargo)else{continue;};
                    members=recovered;
                }
            }
            let order=Order::Specialist{who:c.who,at:c.at.cell,action:c.action};
            let primary=TaskSpec{actor:c.who.id,domain:Domain::Forces,goal:order,
                claims:vec![Resource::Shared(format!("specialist.target:{}",q.site.raw))],
                deadline:f.now.saturating_add(1200),no_progress_limit:1200};
            let site_raw=q.site.raw;
            if let Some(owner)=group_member_actor(enter,q.site){
                // Own-site/carrier boarding: primary actor + owner carrier peer
                // TaskSpec admitted atomically via Core HOOK-12H-16 batch API.
                let member=TaskSpec{actor:owner,domain:Domain::Forces,goal:order,
                    claims:vec![],deadline:f.now.saturating_add(1200),no_progress_limit:1200};
                let intent=Box::new(GroupBatchIntent{mode,c,q,order,members,now:f.now});
                let tasks=vec![
                    (primary,order,Some(intent as Box<dyn DomainIntent>)),
                    (member,order,None),
                ];
                return match self.w15_collect_new_tasks(f,passes::SPECIALIST,tasks,
                    &std::collections::BTreeSet::new(),DomainCollectOptions::default()){
                    DomainCollectResult::Collected(_)=>(Report::Waiting,true),
                    DomainCollectResult::Deferred=>(Report::Waiting,false),
                    DomainCollectResult::Rejected=>{
                        self.specialist.groups.retry.insert(site_raw,f.now.saturating_add(90));
                        (Report::Waiting,false)
                    }
                };
            }
            // Neutral garrison/unload single-TaskSpec path.
            let intent=Box::new(GroupIntent{mode,c,q,order,members,now:f.now});
            return match self.w15_collect_new_task(f,passes::SPECIALIST,primary,
                &std::collections::BTreeSet::new(),DomainCollectOptions::default(),intent){
                DomainCollectResult::Collected(_)=>(Report::Waiting,true),
                DomainCollectResult::Deferred|DomainCollectResult::Rejected=>{
                    self.specialist.groups.retry.insert(site_raw,f.now.saturating_add(90));
                    (Report::Waiting,false)
                }
            };
        }
        (Report::Waiting,false)
    }
}

#[cfg(test)]
mod combat_carrier_tests{
    use super::*;
    use crate::ra2::{CellKey, runtime::front::rotation::Post};
    fn p(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    #[test]
    fn transport_mode_reuses_bounded_convoy_scope_and_manifest_cap(){
        assert_eq!(Mode::Transport.scope(),CommandScope::SpecialistConvoy);
        assert_ne!(Mode::Transport,Mode::Combat);
        assert!(Manifest::new(vec![(1,10),(2,11),(3,12)]).is_some());
        // Dynamic policy capacity is enforced by Site.capacity/space, not Manifest storage.
        let four=Manifest::new(vec![(1,10),(2,11),(3,12),(4,13)]).expect("four unique storage rows");
        assert_eq!(four.len(),4);
        assert!(four.fits(4));
        assert!(!four.fits(3));
        assert!(Manifest::new((1..=17).map(|n|(n,10)).collect()).is_none());
    }
    #[test]
    fn combat_mode_uses_bounded_convoy_scope_and_tracks_position(){
        assert_eq!(Mode::Combat.scope(),CommandScope::SpecialistConvoy);
        assert_ne!(Mode::Combat.scope(),Mode::Garrison.scope());
        let s=Site{mode:Mode::Combat,raw:30,ty:140,owner:1,at:p(9,10),own:None,hp:100,
            cargo:Some(Manifest::default()),space:3,capacity:3};
        // A combat carrier is position-bound: moving it invalidates the site,
        // unlike a Ferry whose site identity is its cargo/destination plan.
        assert!(!s.same(Site{at:p(10,10),..s}));
        let ferry=Site{mode:Mode::Ferry,..s};
        assert!(ferry.same(Site{at:p(12,12),..ferry}));
    }
    #[test]
    fn abandon_group_pending_retires_scope_and_clears_pending_trip_and_lease(){
        struct T(NativeTicket);
        impl CommandSink<Order> for T{
            fn submit(&mut self,_:ActorId,_:&Order)->bool{true}
            fn submit_with_ticket(&mut self,_:ActorId,_:&Order)->(bool,Option<NativeTicket>){(true,Some(self.0))}
        }
        let who=Identity{id:ActorId{session:1,native:20,incarnation:20},ty:120};
        let site=Site{mode:Mode::Garrison,raw:90,ty:190,owner:1,at:p(9,10),own:Some(ActorId{session:1,native:90,incarnation:90}),hp:100,cargo:Some(Manifest::default()),space:3,capacity:5};
        let q=Quote{site,anchor:None,want:2};
        let action=Action::GroupBoard{q};
        let order=Order::Specialist{who,at:p(8,10).cell,action};
        let auth=Authority{epoch:1,allowed:[(who.id,Domain::Forces)].into()};
        let mut rt=Runtime::new(1,1,1);
        let task=rt.l2.assign(TaskSpec{actor:who.id,domain:Domain::Forces,goal:order,claims:vec![],
            deadline:1200,no_progress_limit:1200},&auth,1).unwrap();
        let revision=rt.l2.task(task).unwrap().revision;
        let ticket=NativeTicket{owner:7,key:1u64<<32};
        assert_eq!(rt.gateway.submit_guarded(CommandScope::SpecialistGarrison,&rt.l2,&auth,1,
            Proposal{task,revision,actor:who.id,domain:Domain::Forces,action:order},
            &mut T(ticket)),Submit::Submitted);
        let mut members=[None;MANIFEST_STORAGE_CAP];members[0]=Some(who);
        rt.specialist.groups.trips.insert(Mode::Garrison,Plan{site,anchor:None,
            members,want:2,started:1,travel:false,attempt:1});
        let p=Pending{q:Choice{who,at:p(8,10),action,utility:1},order,task,peer:None,sent:1,attempt:1,
            events:0,last_event:None,zero_seen:false,restored:false,timed_out:true,
            members};
        rt.abandon_group_pending(Mode::Garrison,p);
        assert!(!rt.gateway.pending(CommandScope::SpecialistGarrison),"retire releases group scope");
        assert!(rt.specialist.groups.pending.is_empty());
        assert!(rt.specialist.groups.trips.is_empty());
        assert!(rt.l2.task(task).is_none_or(|t|!t.state.active()));
        assert!(rt.gateway.last(who.id).is_none());
        assert!(rt.mobility_ferry_goals().is_empty());
    }
}

#[cfg(test)]
mod w15_group_collect_tests{
    use super::*;
    use crate::core::snapshot::SnapshotStamp;
    use crate::core::{ActorId,Authority,CommandSink,Domain,Fact,Resource,TaskSpec,Tick};
    use crate::ra2::CellKey;
    use crate::ra2::runtime::{AuxiliaryLines,Line as RuntimeLine};
    fn aid(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:n as u64}}
    fn who(n:i64)->Identity{Identity{id:aid(n),ty:100+n}}
    fn post(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn host(now:Tick)->HostSnapshot{
        let mut auth=Authority::default();auth.epoch=1;
        for n in [20,30]{auth.allowed.insert((aid(n),Domain::Forces));}
        HostSnapshot{native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:vec![20,30],own_types:vec![(aid(20),120),(aid(30),130)],
            own_pages:1,auxiliary:AuxiliaryLines::default(),native_land:None,
            defense:Default::default(),aux_production:Default::default(),
            autonomous:true,power:Some(100),now,auth,assets:vec![],offers:vec![],cash:0,
            line:RuntimeLine::Empty,site:None,front:None,district:None}
    }
    fn site()->Site{Site{mode:Mode::Garrison,raw:30,ty:130,owner:1,at:post(9,10),
        own:Some(aid(30)),hp:100,cargo:Some(Manifest::default()),space:3,capacity:3}}
    fn ask()->(Choice,Order,Quote){
        let q=Quote{site:site(),anchor:None,want:1};
        let action=Action::GroupBoard{q};
        let c=Choice{who:who(20),at:post(8,10),action,utility:1};
        let order=Order::Specialist{who:c.who,at:c.at.cell,action};
        (c,order,q)
    }
    fn ask_neutral()->(Choice,Order,Quote){
        let q=Quote{site:Site{own:None,..site()},anchor:None,want:1};
        let action=Action::GroupBoard{q};
        let c=Choice{who:who(20),at:post(8,10),action,utility:1};
        let order=Order::Specialist{who:c.who,at:c.at.cell,action};
        (c,order,q)
    }
    #[derive(Default)]
    struct Sink{orders:Vec<(ActorId,Order)>,attempts:usize,reject:bool}
    impl CommandSink<Order> for Sink{
        fn submit(&mut self,actor:ActorId,action:&Order)->bool{
            self.attempts+=1;if self.reject{return false;}
            self.orders.push((actor,*action));true
        }
    }
    #[test]
    fn group_member_actor_requires_enter_and_own_site(){
        assert_eq!(group_member_actor(true,site()),Some(aid(30)));
        assert_eq!(group_member_actor(false,site()),None);
        assert_eq!(group_member_actor(true,Site{own:None,..site()}),None);
    }
    #[test]
    fn group_single_task_collect_is_side_effect_free_and_callbacks_once(){
        let f=host(10);let mut r=Runtime::new(1,1,1);
        r.w15_begin_frame(&f).unwrap();
        let (c,order,q)=ask_neutral();let actor=c.who.id;
        let spec=TaskSpec{actor,domain:Domain::Forces,goal:order,
            claims:vec![Resource::Shared("specialist.target:30".into())],
            deadline:1210,no_progress_limit:1200};
        let token=match r.w15_collect_new_task(&f,passes::SPECIALIST,spec,
            &std::collections::BTreeSet::new(),DomainCollectOptions::default(),
            Box::new(GroupIntent{mode:Mode::Garrison,c,q,order,members:[Some(c.who),None,
                None,None,None,None,None,None,None,None,None,None,None,None,None,None],now:10})){
            DomainCollectResult::Collected(t)=>t,other=>panic!("collect failed: {other:?}"),
        };
        assert!(r.specialist.groups.pending.is_empty());
        assert!(r.specialist.groups.trips.is_empty());
        assert!(r.specialist.groups.retry.is_empty());
        assert!(r.l2.task_ids().is_empty());
        assert_eq!(r.l2.reservation_count(),0);
        assert!(r.w15_domain_outcome(token).is_none());
        let mut sink=Sink::default();
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert_eq!(sink.attempts,1);assert_eq!(sink.orders,vec![(actor,order)]);
        let p=r.specialist.groups.pending.get(&Mode::Garrison).copied().unwrap();
        assert_eq!(p.q.action,Action::GroupBoard{q});
        let outcome=r.w15_domain_outcome(token).cloned();
        let task=match outcome{
            Some(DomainCommitOutcome::Submitted{task,revision,..})=>{
                assert_eq!(revision,1);task
            }
            other=>panic!("{other:?}"),
        };
        assert_eq!(p.task,task);
        assert_eq!(p.peer,None);assert_eq!(p.sent,10);assert_eq!(p.attempt,1);
        assert_eq!(p.members[0],Some(c.who));assert_eq!(p.events,0);
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Waiting);
        assert_eq!(sink.attempts,1);assert_eq!(r.specialist.groups.pending.len(),1);
    }
    #[test]
    fn group_host_reject_rolls_back_new_task_and_records_site_retry(){
        let f=host(10);let mut r=Runtime::new(1,1,1);
        r.w15_begin_frame(&f).unwrap();
        let (c,order,q)=ask_neutral();
        let spec=TaskSpec{actor:c.who.id,domain:Domain::Forces,goal:order,
            claims:vec![Resource::Shared("specialist.target:30".into())],
            deadline:1210,no_progress_limit:1200};
        let token=match r.w15_collect_new_task(&f,passes::SPECIALIST,spec,
            &std::collections::BTreeSet::new(),DomainCollectOptions::default(),
            Box::new(GroupIntent{mode:Mode::Garrison,c,q,order,members:[Some(c.who),None,
                None,None,None,None,None,None,None,None,None,None,None,None,None,None],now:10})){
            DomainCollectResult::Collected(t)=>t,other=>panic!("collect failed: {other:?}"),
        };
        let mut sink=Sink{reject:true,..Default::default()};
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Waiting);
        assert_eq!(sink.attempts,1);
        assert_eq!(r.w15_domain_outcome(token),Some(&DomainCommitOutcome::Rejected));
        assert!(sink.orders.is_empty());
        assert!(r.specialist.groups.pending.is_empty());
        assert_eq!(r.specialist.groups.retry.get(&q.site.raw),Some(&100));
        assert!(r.l2.active_ids().is_empty());
        assert!(r.l2.holder(&Resource::Actor(c.who.id)).is_none());
    }
    #[test]
    fn group_own_carrier_batch_creates_peer_task_and_writes_pending_peer(){
        let f=host(10);let mut r=Runtime::new(1,1,1);
        r.w15_begin_frame(&f).unwrap();
        let (c,order,q)=ask();let actor=c.who.id;
        let owner=q.site.own.unwrap();
        let primary=TaskSpec{actor,domain:Domain::Forces,goal:order,
            claims:vec![Resource::Shared("specialist.target:30".into())],
            deadline:1210,no_progress_limit:1200};
        let member=TaskSpec{actor:owner,domain:Domain::Forces,goal:order,
            claims:vec![],deadline:1210,no_progress_limit:1200};
        let tasks=vec![
            (primary,order,Some(Box::new(GroupBatchIntent{mode:Mode::Garrison,c,q,order,
                members:[Some(c.who),None,None,None,None,None,None,None,None,None,None,None,
                    None,None,None,None],now:10}) as Box<dyn DomainIntent>)),
            (member,order,None),
        ];
        let token=match r.w15_collect_new_tasks(&f,passes::SPECIALIST,tasks,
            &std::collections::BTreeSet::new(),DomainCollectOptions::default()){
            DomainCollectResult::Collected(t)=>t,other=>panic!("collect failed: {other:?}"),
        };
        assert!(r.l2.task_ids().is_empty());
        assert!(r.l2.holder(&Resource::Actor(actor)).is_none());
        assert!(r.l2.holder(&Resource::Actor(owner)).is_none());
        assert!(r.specialist.groups.pending.is_empty());
        let mut sink=Sink::default();
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert_eq!(sink.attempts,1);
        assert_eq!(sink.orders,vec![(actor,order)]);
        let outcomes=r.w15_domain_batch_outcomes(token).map(|v|v.to_vec()).unwrap();
        assert_eq!(outcomes.len(),2);
        let task0=match &outcomes[0]{DomainCommitOutcome::Submitted{task,revision,..}=>{
            assert_eq!(*revision,1);*task},other=>panic!("primary: {other:?}")};
        let task1=match &outcomes[1]{DomainCommitOutcome::Submitted{task,revision,..}=>{
            assert_eq!(*revision,1);*task},other=>panic!("member: {other:?}")};
        assert_ne!(task0,task1);
        assert_eq!(r.l2.holder(&Resource::Actor(actor)),Some(task0));
        assert_eq!(r.l2.holder(&Resource::Actor(owner)),Some(task1));
        let p=r.specialist.groups.pending.get(&Mode::Garrison).copied().unwrap();
        assert_eq!(p.task,task0);assert_eq!(p.peer,Some(task1));
        assert_eq!(p.q.action,Action::GroupBoard{q});
        assert_eq!(p.attempt,1);assert_eq!(p.sent,10);assert_eq!(p.members[0],Some(c.who));
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Waiting);
        assert_eq!(sink.attempts,1);assert_eq!(r.specialist.groups.pending.len(),1);
    }
    #[test]
    fn group_own_carrier_batch_reject_rolls_back_both_and_records_retry(){
        let f=host(10);let mut r=Runtime::new(1,1,1);
        r.w15_begin_frame(&f).unwrap();
        let (c,order,q)=ask();let actor=c.who.id;
        let owner=q.site.own.unwrap();
        let primary=TaskSpec{actor,domain:Domain::Forces,goal:order,
            claims:vec![Resource::Shared("specialist.target:30".into())],
            deadline:1210,no_progress_limit:1200};
        let member=TaskSpec{actor:owner,domain:Domain::Forces,goal:order,
            claims:vec![],deadline:1210,no_progress_limit:1200};
        let tasks=vec![
            (primary,order,Some(Box::new(GroupBatchIntent{mode:Mode::Garrison,c,q,order,
                members:[Some(c.who),None,None,None,None,None,None,None,None,None,None,None,
                    None,None,None,None],now:10}) as Box<dyn DomainIntent>)),
            (member,order,None),
        ];
        let token=match r.w15_collect_new_tasks(&f,passes::SPECIALIST,tasks,
            &std::collections::BTreeSet::new(),DomainCollectOptions::default()){
            DomainCollectResult::Collected(t)=>t,other=>panic!("collect failed: {other:?}"),
        };
        let mut sink=Sink{reject:true,..Default::default()};
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Waiting);
        assert_eq!(sink.attempts,1);assert!(sink.orders.is_empty());
        let outcomes=r.w15_domain_batch_outcomes(token).map(|v|v.to_vec()).unwrap();
        assert_eq!(outcomes.len(),2);
        assert!(outcomes.iter().all(|o|!matches!(o,DomainCommitOutcome::Submitted{..})));
        assert!(matches!(outcomes[0],DomainCommitOutcome::Rejected));
        assert_eq!(outcomes[0],outcomes[1]);
        assert!(r.specialist.groups.pending.is_empty());
        assert_eq!(r.specialist.groups.retry.get(&q.site.raw),Some(&100));
        assert!(r.l2.active_ids().is_empty());
        assert!(r.l2.holder(&Resource::Actor(actor)).is_none());
        assert!(r.l2.holder(&Resource::Actor(owner)).is_none());
    }
    #[test]
    fn group_traveling_ferry_plan_sources_real_sea_landing_and_returning(){
        let f=host(10);let mut r=Runtime::new(1,1,1);
        let drop=post(9,10);let mut members=[None;MANIFEST_STORAGE_CAP];
        members[0]=Some(who(20));
        let site=Site{mode:Mode::Ferry,raw:30,ty:130,owner:1,at:post(8,10),
            own:Some(aid(30)),hp:100,cargo:Some(Manifest::default()),space:3,capacity:3};
        let plan=Plan{site,anchor:Some(Pad{id:aid(30),ty:130,at:drop}),members,
            want:1,started:10,travel:true,attempt:1};
        r.specialist.groups.trips.insert(Mode::Ferry,plan);
        assert!(r.specialist.groups.sea_landing_source(30).is_some());
        let fr=crate::ra2::runtime::specialist::Frame{groups:Default::default(),at:10,
            complete:true,actors:vec![],carriers:vec![],targets:vec![],choices:vec![],
            sea_landings:vec![(30,drop)]};
        r.sync_sea_landings(&f,&fr,10);
        assert_eq!(r.specialist_sea_landings(),vec![(30,drop)]);
        let sl=r.specialist.sea_landings.get(&30).unwrap();
        assert_eq!(sl.carrier,Identity{id:aid(30),ty:130});
        assert_eq!(sl.target,aid(30));
        assert!(sl.shuttle.passengers.iter().any(|p|p.actor==aid(20)&&p.boarded));
        // Removing the real group trip (unload/loss/timeout) ends active export.
        r.specialist.groups.trips.remove(&Mode::Ferry);
        let empty=crate::ra2::runtime::specialist::Frame{sea_landings:vec![],..fr};
        r.sync_sea_landings(&f,&empty,11);
        assert!(r.specialist_sea_landings().is_empty());
        let sl=r.specialist.sea_landings.get(&30).unwrap();
        assert!(sl.shuttle.returning);assert_eq!(sl.retired_at,Some(11));
        assert_eq!(sl.shuttle.sea_landing(),None);
        r.sync_sea_landings(&f,&empty,191);
        assert!(r.specialist.sea_landings.is_empty());
    }
    #[test]
    fn group_plan_sea_landing_source_requires_travel_mode_and_members(){
        let mut members=[None;MANIFEST_STORAGE_CAP];members[0]=Some(who(20));
        let drop=post(9,10);
        let site=Site{mode:Mode::Ferry,raw:30,ty:130,owner:1,at:post(8,10),
            own:Some(aid(30)),hp:100,cargo:Some(Manifest::default()),space:3,capacity:3};
        let base=Plan{site,anchor:Some(Pad{id:aid(30),ty:130,at:drop}),members,
            want:1,started:10,travel:false,attempt:1};
        let state=|p:Plan|{let mut s=State::default();s.trips.insert(Mode::Ferry,p);s};
        assert!(state(base).sea_landing_source(30).is_none());
        assert!(state(Plan{travel:true,..base}).sea_landing_source(30).is_some());
        let mut empty_members=[None;MANIFEST_STORAGE_CAP];empty_members[0]=None;
        assert!(state(Plan{travel:true,members:empty_members,..base}).sea_landing_source(30).is_none());
        assert!(state(Plan{travel:true,..base}).sea_landing_source(31).is_none());
        let mut neutral=base.site;neutral.own=None;
        assert!(state(Plan{travel:true,site:neutral,..base}).sea_landing_source(30).is_none());
    }
}
#[cfg(test)]
mod enemy_ferry_tests{
    use super::*;
    use crate::core::snapshot::SnapshotStamp;
    use crate::core::{ActorId,Authority,CommandSink,Domain,Fact,Tick};
    use crate::ra2::CellKey;
    use crate::ra2::runtime::{AuxiliaryLines,Line as RuntimeLine};
    use crate::ra2::runtime::mobility::{self as mob,ShoreFerryPlan};
    use crate::ra2::runtime::specialist::{Frame as SpecFrame,Trip};
    #[derive(Default)]struct GroupSink{reject:bool,attempts:usize}
    impl CommandSink<Order> for GroupSink{
        fn submit(&mut self,_:ActorId,_:&Order)->bool{self.attempts+=1;!self.reject}
    }
    fn aid(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:n as u64}}
    fn who(n:i64)->Identity{Identity{id:aid(n),ty:120}}
    fn post(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn host(now:Tick)->HostSnapshot{
        let mut auth=Authority::default();auth.epoch=1;
        for n in [20,30]{auth.allowed.insert((aid(n),Domain::Forces));}
        HostSnapshot{native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:vec![20,30],own_types:vec![(aid(20),120),(aid(30),130)],
            own_pages:1,auxiliary:AuxiliaryLines::default(),native_land:None,
            defense:Default::default(),aux_production:Default::default(),
            autonomous:true,power:Some(100),now,auth,assets:vec![],offers:vec![],cash:0,
            line:RuntimeLine::Empty,site:None,front:None,district:None}
    }
    fn carrier_site(cargo:Vec<(i64,i64)>,at:Post)->Site{
        let c=Manifest::new(cargo).expect("unique cargo");
        let len=c.len();
        Site{mode:Mode::Ferry,raw:30,ty:130,owner:1,at,own:Some(aid(30)),hp:100,
            cargo:Some(c),space:3-len as i64,capacity:3}
    }
    fn ferry_unit(at:Post,cargo:Vec<(i64,i64)>,passengers:i64)->mob::Unit{
        mob::Unit{id:aid(30),ty:130,at,kind:mob::Kind::Ferry,
            native:mob::Native{intent:mob::Intent::Idle,target:0,destination:0,landed:true,
                ammo:0,capacity:0,ready:true,hp:100,passengers,zone:1},
            pad:None,cargo_complete:true,cargo,choices:vec![],risk_excluded:false}
    }
    fn plan(loaded:bool,cargo:Vec<(i64,i64)>,origin:Post,drop:Post)->ShoreFerryPlan{
        ShoreFerryPlan{carrier:30,carrier_ty:130,target:90,target_ty:190,capture:true,
            origin,drop,cargo,eta:100,loaded}
    }
    fn enemy_pad(drop:Post)->Pad{Pad{id:ActorId{session:0,native:90,incarnation:0},ty:190,at:drop}}
    fn ops(now:Tick,complete:bool,p:ShoreFerryPlan,u:mob::Unit)->mob::Frame{
        mob::Frame{observed_at:now,complete,contacts:vec![],units:vec![u],ferry_plans:vec![p]}
    }
    fn spec_frame(now:Tick,complete:bool,site:Option<Site>)->SpecFrame{
        let groups=Frame{sites:site.into_iter().collect(),..Default::default()};
        SpecFrame{at:now,complete,groups,sea_landings:vec![],..Default::default()}
    }
    fn empty_plan()->ShoreFerryPlan{plan(false,vec![(20,120)],post(10,10),post(20,20))}
    fn anchor_entry(loaded:bool,cargo:Vec<(i64,i64)>)->EnemyFerryAnchor{
        EnemyFerryAnchor{carrier:30,carrier_ty:130,target:90,target_ty:190,drop:post(20,20),
            origin:post(10,10),loaded,cargo}
    }
    #[test]
    fn enemy_ferry_ingest_requires_own_live_idle_carrier_at_origin_and_exact_cargo(){
        let fbase=host(10);
        let site=carrier_site(vec![],post(10,10));
        let mut f=host(10);
        f.aux_production.operations=Some(ops(10,true,empty_plan(),ferry_unit(post(10,10),vec![],0)));
        let mut r=Runtime::new(1,1,1);
        let frame=spec_frame(10,true,Some(site));
        let _=r.observe_groups(&f,&frame);
        let t=r.specialist.groups.trips.get(&Mode::Ferry).copied().expect("trip");
        assert_eq!(t.want,1);assert!(!t.travel);assert_eq!(t.site.at,post(10,10));
        assert!(r.specialist.groups.ferry_enemy);
        assert!(r.specialist.groups.ferry_plan.as_ref().is_some_and(|p|!p.loaded));
        let attempt=t.attempt;
        // Repeated ingest/observation is idempotent and does not reset attempts.
        let _=r.observe_groups(&f,&frame);
        assert_eq!(r.specialist.groups.trips.len(),1);
        assert_eq!(r.specialist.groups.trips.get(&Mode::Ferry).map(|t|t.attempt),Some(attempt));
        // Far from Host pickup origin: no pickup Move order exists yet, so no fake boarding plan.
        let mut far=host(10);
        far.aux_production.operations=Some(ops(10,true,empty_plan(),ferry_unit(post(15,15),vec![],0)));
        let mut r2=Runtime::new(1,1,1);
        let _=r2.observe_groups(&far,&spec_frame(10,true,Some(site)));
        assert!(r2.specialist.groups.trips.is_empty());
        // Old Host (no operations/ferry_plans) and incomplete observation stay conservative.
        let mut r3=Runtime::new(1,1,1);
        let _=r3.observe_groups(&fbase,&spec_frame(10,true,Some(site)));
        assert!(r3.specialist.groups.trips.is_empty());
        let mut incomplete=host(10);
        incomplete.aux_production.operations=Some(ops(10,false,empty_plan(),ferry_unit(post(10,10),vec![],0)));
        let mut r4=Runtime::new(1,1,1);
        let _=r4.observe_groups(&incomplete,&spec_frame(10,true,Some(site)));
        assert!(r4.specialist.groups.trips.is_empty());
        // Loaded plans require exact current cargo/count and match the real site cargo.
        let loaded=plan(true,vec![(40,120)],post(10,10),post(20,20));
        let mut lf=host(10);
        lf.aux_production.operations=Some(ops(10,true,loaded.clone(),
            ferry_unit(post(10,10),vec![(40,120)],1)));
        let lsite=carrier_site(vec![(40,120)],post(10,10));
        let mut r5=Runtime::new(1,1,1);
        let _=r5.observe_groups(&lf,&spec_frame(10,true,Some(lsite)));
        let lt=r5.specialist.groups.trips.get(&Mode::Ferry).copied().expect("loaded trip");
        assert!(lt.travel);assert!(r5.specialist.groups.ferry_plan.as_ref().is_some_and(|p|p.loaded));
        assert!(r5.specialist.groups.sea_landing_source(30).is_some());
        // A loaded plan whose cargo disagrees with the carrier is rejected.
        let mut bad=host(10);
        bad.aux_production.operations=Some(ops(10,true,loaded,ferry_unit(post(10,10),vec![(41,120)],1)));
        let mut r6=Runtime::new(1,1,1);
        let _=r6.observe_groups(&bad,&spec_frame(10,true,Some(lsite)));
        assert!(r6.specialist.groups.trips.is_empty());
    }
    #[test]
    fn enemy_ferry_boarding_and_unload_admission_are_exact_and_bounded(){
        let base=empty_plan();
        let anchor=enemy_pad(post(20,20));
        let site=carrier_site(vec![],post(10,10));
        let mut st=State::default();st.ferry_enemy=true;st.ferry_plan=Some(base.clone());
        let mut frame=SpecFrame::default();frame.complete=true;
        frame.groups.ferry_anchors.push(anchor_entry(false,vec![]));
        assert!(enemy_ferry_anchor_ok(&frame,&st,site,anchor,true,Some(who(20)),1,false));
        assert!(!enemy_ferry_anchor_ok(&frame,&st,site,anchor,true,Some(who(21)),1,false),
            "non-cohort actor/other side never admitted");
        assert!(!enemy_ferry_anchor_ok(&frame,&st,site,anchor,true,Some(who(20)),2,false),
            "want must equal Host cohort size");
        assert!(!enemy_ferry_anchor_ok(&frame,&st,carrier_site(vec![],post(12,12)),
            anchor,true,Some(who(20)),1,false),"carrier must be at pickup origin");
        assert!(!enemy_ferry_anchor_ok(&frame,&st,site,anchor,true,Some(who(20)),1,true));
        let mut unknown=frame.clone();unknown.complete=false;
        assert!(!enemy_ferry_anchor_ok(&unknown,&st,site,anchor,true,Some(who(20)),1,false));
        let mut no_anchor=frame.clone();no_anchor.groups.ferry_anchors.clear();
        assert!(!enemy_ferry_anchor_ok(&no_anchor,&st,site,anchor,true,Some(who(20)),1,false));
        // Loaded unload: exact manifest/cargo and carrier within 1 of enemy drop.
        let loaded_site=carrier_site(vec![(40,120)],post(20,20));
        let mut uf=SpecFrame::default();uf.complete=true;
        uf.groups.ferry_anchors.push(anchor_entry(true,vec![(40,120)]));
        assert!(enemy_ferry_anchor_ok(&uf,&st,loaded_site,anchor,false,None,1,true));
        assert!(enemy_ferry_anchor_ok(&uf,&st,carrier_site(vec![(40,120)],post(21,20)),
            anchor,false,None,1,true),"drop-adjacent carrier may unload");
        assert!(!enemy_ferry_anchor_ok(&uf,&st,carrier_site(vec![(40,120)],post(22,22)),
            anchor,false,None,1,true),"far carrier cannot unload");
        assert!(!enemy_ferry_anchor_ok(&uf,&st,carrier_site(vec![(41,120)],post(20,20)),
            anchor,false,None,1,true),"cargo must equal loaded plan");
        assert!(!enemy_ferry_anchor_ok(&uf,&st,loaded_site,anchor,false,None,1,false));
        let mut uunknown=uf.clone();uunknown.complete=false;
        assert!(!enemy_ferry_anchor_ok(&uunknown,&st,loaded_site,anchor,false,None,1,true));
        let mut uclear=uf.clone();uclear.groups.ferry_anchors.clear();
        assert!(!enemy_ferry_anchor_ok(&uclear,&st,loaded_site,anchor,false,None,1,true));
        // A loaded plan cannot board and an empty plan cannot unload.
        let mut lst=State::default();lst.ferry_enemy=true;lst.ferry_plan=Some(plan(true,vec![(40,120)],post(10,10),post(20,20)));
        assert!(!enemy_ferry_anchor_ok(&frame,&lst,site,anchor,true,Some(who(20)),1,false));
    }
    #[test]
    fn enemy_ferry_cohort_capacity_unique_rows_and_multi_plan_fallback(){
        assert!(enemy_ferry_cohort_valid(&[(20,120)]));
        assert!(enemy_ferry_cohort_valid(&[(20,120),(21,121)]));
        let sixteen:Vec<(i64,i64)>=(1..=16).map(|i|(20+i,120)).collect();
        assert!(enemy_ferry_cohort_valid(&sixteen));
        assert!(!enemy_ferry_cohort_valid(&[]));
        assert!(!enemy_ferry_cohort_valid(&[(20,120),(20,120)]),"duplicate rows never inflate cohort");
        assert!(!enemy_ferry_cohort_valid(&[(0,120)]));
        assert!(!enemy_ferry_cohort_valid(&[(20,0)]));
        assert!(!enemy_ferry_cohort_valid(&[(-1,120)]));
        let seventeen:Vec<(i64,i64)>=(1..=17).map(|i|(20+i,120)).collect();
        assert!(!enemy_ferry_cohort_valid(&seventeen));
        let fbase=host(10);
        // 16-row cohort fits the bounded storage capacity and is ingested intact.
        let mut lf=host(10);
        lf.aux_production.operations=Some(ops(10,true,
            plan(false,sixteen.clone(),post(10,10),post(20,20)),ferry_unit(post(10,10),vec![],0)));
        let mut r16=Runtime::new(1,1,1);
        let _=r16.observe_groups(&lf,&spec_frame(10,true,Some(carrier_site(vec![],post(10,10)))));
        let t16=r16.specialist.groups.trips.get(&Mode::Ferry).copied().expect("16 cohort");
        assert_eq!(t16.want,16);assert_eq!(r16.specialist.groups.ferry_plan.as_ref().unwrap().cargo.len(),16);
        // 17 rows exceed capacity: no trip, never truncated.
        let mut of=host(10);
        of.aux_production.operations=Some(ops(10,true,
            plan(false,seventeen,post(10,10),post(20,20)),ferry_unit(post(10,10),vec![],0)));
        let mut r17=Runtime::new(1,1,1);
        let _=r17.observe_groups(&of,&spec_frame(10,true,Some(carrier_site(vec![],post(10,10)))));
        assert!(r17.specialist.groups.trips.is_empty());
        // Multi-plan producer: first two invalid/mismatched plans are skipped
        // and the third valid cohort is selected (even for the same carrier).
        let bad_dup=plan(false,vec![(20,120),(20,120)],post(10,10),post(21,21));
        let bad_mismatch=plan(true,vec![(40,120)],post(10,10),post(22,22));
        let good=empty_plan();
        let mut mf=host(10);
        mf.aux_production.operations=Some(mob::Frame{observed_at:10,complete:true,contacts:vec![],
            units:vec![ferry_unit(post(10,10),vec![],0)],
            ferry_plans:vec![bad_dup,bad_mismatch,good.clone()]});
        let mut rm=Runtime::new(1,1,1);
        let _=rm.observe_groups(&mf,&spec_frame(10,true,Some(carrier_site(vec![],post(10,10)))));
        let tm=rm.specialist.groups.trips.get(&Mode::Ferry).copied().expect("third valid plan");
        assert_eq!(tm.anchor.unwrap().at,post(20,20));
        assert_eq!(tm.want,1);
        // Ambiguous valid plans for the same carrier are rejected (both
        // differing targets and duplicate identical plans), never picked by order.
        let g2=plan(false,vec![(20,120)],post(10,10),post(21,21));
        let mut af=host(10);
        af.aux_production.operations=Some(mob::Frame{observed_at:10,complete:true,contacts:vec![],
            units:vec![ferry_unit(post(10,10),vec![],0)],ferry_plans:vec![good.clone(),g2]});
        let mut ra=Runtime::new(1,1,1);
        let _=ra.observe_groups(&af,&spec_frame(10,true,Some(carrier_site(vec![],post(10,10)))));
        assert!(ra.specialist.groups.trips.is_empty(),"same-carrier valid plans are ambiguous");
        let mut a2f=host(10);
        a2f.aux_production.operations=Some(mob::Frame{observed_at:10,complete:true,contacts:vec![],
            units:vec![ferry_unit(post(10,10),vec![],0)],ferry_plans:vec![good.clone(),good.clone()]});
        let mut ra2=Runtime::new(1,1,1);
        let _=ra2.observe_groups(&a2f,&spec_frame(10,true,Some(carrier_site(vec![],post(10,10)))));
        assert!(ra2.specialist.groups.trips.is_empty(),"duplicate valid plans are also ambiguous");
        // Bounded scan: a valid plan beyond ENEMY_FERRY_PLAN_SCAN_CAP is ignored.
        let mut capped:Vec<ShoreFerryPlan>=(0..ENEMY_FERRY_PLAN_SCAN_CAP).map(|_|
            plan(false,vec![(20,120),(20,120)],post(10,10),post(20,20))).collect();
        capped.push(good);
        let mut cf=host(10);
        cf.aux_production.operations=Some(mob::Frame{observed_at:10,complete:true,contacts:vec![],
            units:vec![ferry_unit(post(10,10),vec![],0)],ferry_plans:capped});
        let mut rc=Runtime::new(1,1,1);
        let _=rc.observe_groups(&cf,&spec_frame(10,true,Some(carrier_site(vec![],post(10,10)))));
        assert!(rc.specialist.groups.trips.is_empty(),"plans beyond scan cap stay unconsumed");
        // Unused base snapshot sanity.
        assert_eq!(fbase.now,10);
    }
    #[test]
    fn enemy_ferry_plan_update_preserves_old_on_mismatch_or_ambiguity(){
        let mut lf=host(10);
        let loaded=plan(true,vec![(40,120)],post(10,10),post(20,20));
        lf.aux_production.operations=Some(ops(10,true,loaded.clone(),
            ferry_unit(post(10,10),vec![(40,120)],1)));
        let mut r=Runtime::new(1,1,1);
        let _=r.observe_groups(&lf,&spec_frame(10,true,Some(carrier_site(vec![(40,120)],post(10,10)))));
        let before=r.specialist.groups.ferry_plan.clone().expect("loaded plan");
        assert!(before.loaded);
        // Matching carrier/target/drop plan whose cargo disagrees with current
        // unit cargo does not overwrite the previous stored plan.
        let bad=plan(true,vec![(41,120)],post(10,10),post(20,20));
        let mut f2=host(10);
        f2.aux_production.operations=Some(ops(10,true,bad,ferry_unit(post(10,10),vec![(40,120)],1)));
        let _=r.observe_groups(&f2,&spec_frame(10,false,None));
        assert_eq!(r.specialist.groups.ferry_plan,Some(before.clone()));
        assert!(r.specialist.groups.trips.contains_key(&Mode::Ferry));
        // Two matching plans for the same existing carrier are ambiguous: old
        // stored plan (and trip) are preserved, no arbitrary overwrite.
        let mut f3=host(10);
        f3.aux_production.operations=Some(mob::Frame{observed_at:10,complete:true,contacts:vec![],
            units:vec![ferry_unit(post(10,10),vec![(40,120)],1)],
            ferry_plans:vec![loaded.clone(),loaded]});
        let _=r.observe_groups(&f3,&spec_frame(10,false,None));
        assert_eq!(r.specialist.groups.ferry_plan,Some(before));
        assert!(r.specialist.groups.trips.contains_key(&Mode::Ferry));
    }
    #[test]
    fn enemy_ferry_tracked_m07_conflict_is_conservative(){
        let mut f=host(10);
        f.aux_production.operations=Some(ops(10,true,empty_plan(),ferry_unit(post(10,10),vec![],0)));
        let mut r=Runtime::new(1,1,1);
        r.specialist.trip=Some(Trip{passenger:who(40),
            carrier:Identity{id:aid(30),ty:130},anchor:enemy_pad(post(10,10)),boarded:5});
        let _=r.observe_groups(&f,&spec_frame(10,true,Some(carrier_site(vec![],post(10,10)))));
        assert!(r.specialist.groups.trips.is_empty(),"carrier bound to M07 trip is never double-claimed");
        assert!(!r.specialist.groups.ferry_enemy);
    }
    #[test]
    fn enemy_ferry_loaded_unload_reject_keeps_trip_plan_and_retries_after_backoff(){
        let fbase=host(10);
        let site_at_drop=carrier_site(vec![(40,120)],post(20,20));
        let q=Quote{site:site_at_drop,anchor:Some(enemy_pad(post(20,20))),want:1};
        let action=Action::GroupUnload{q};
        let carrier_who=Identity{id:aid(30),ty:130};
        let choice=Choice{who:carrier_who,at:post(20,20),action,utility:3000};
        let mut frame=spec_frame(10,true,Some(site_at_drop));
        frame.choices.push(choice);
        frame.groups.ferry_anchors.push(anchor_entry(true,vec![(40,120)]));
        let mut r=Runtime::new(1,1,1);
        r.set_transport_events(true);
        let mut members=[None;MANIFEST_STORAGE_CAP];members[0]=Some(who(40));
        let trip=Plan{site:Site{mode:Mode::Ferry,raw:30,ty:130,owner:1,at:post(10,10),
            own:Some(aid(30)),hp:100,cargo:Some(Manifest::default()),space:3,capacity:3},
            anchor:Some(enemy_pad(post(20,20))),members,want:1,started:5,travel:true,attempt:1};
        r.specialist.groups.trips.insert(Mode::Ferry,trip);
        r.specialist.groups.ferry_enemy=true;
        r.specialist.groups.ferry_plan=Some(plan(true,vec![(40,120)],post(10,10),post(20,20)));
        let mut f=fbase;
        r.w15_begin_frame(&f).unwrap();
        let mut reject=GroupSink{reject:true,attempts:0};
        let (_rep,att)=r.group_step(&f,&frame,&mut reject);
        assert!(att);
        assert_eq!(r.w15_commit_main(&f,&mut reject),Report::Waiting);
        assert_eq!(reject.attempts,1);
        assert!(r.specialist.groups.pending.is_empty());
        assert_eq!(r.specialist.groups.retry.get(&30),Some(&100));
        assert!(r.specialist.groups.trips.contains_key(&Mode::Ferry),"trip preserved after unload reject");
        assert!(r.specialist.groups.ferry_plan.is_some());
        // Backoff expires; complete observation prunes retry and the same loaded
        // trip/anchor can be re-submitted exactly once after Host acceptance.
        f.now=101;f.stamp.tick=101;f.stamp.revision=101;frame.at=101;
        let _=r.observe_groups(&f,&frame);
        assert!(r.specialist.groups.retry.is_empty());
        r.w15_begin_frame(&f).unwrap();
        let mut accept=GroupSink{reject:false,attempts:0};
        let (_rep,_att)=r.group_step(&f,&frame,&mut accept);
        assert_eq!(r.w15_commit_main(&f,&mut accept),Report::Submitted);
        assert_eq!(accept.attempts,1);
        assert!(r.specialist.groups.pending.contains_key(&Mode::Ferry));
        assert_eq!(r.specialist.groups.pending.get(&Mode::Ferry).map(|p|p.q.who),
            Some(carrier_who));
        assert!(r.specialist.groups.trips.contains_key(&Mode::Ferry));
    }
    #[test]
    fn enemy_ferry_progress_is_unknown_safe_and_plan_loss_retires_without_success(){
        let fbase=host(10);
        let site=carrier_site(vec![],post(10,10));
        let mut f=host(10);
        f.aux_production.operations=Some(ops(10,true,empty_plan(),ferry_unit(post(10,10),vec![],0)));
        let mut r=Runtime::new(1,1,1);
        let _=r.observe_groups(&f,&spec_frame(10,true,Some(site)));
        assert!(r.specialist.groups.trips.contains_key(&Mode::Ferry));
        // Incomplete observation keeps the trip pending Unknown, never success.
        let _=r.observe_groups(&f,&spec_frame(10,false,None));
        assert!(r.specialist.groups.trips.contains_key(&Mode::Ferry));
        // Manifest complete (one boarded actor) releases empty trip to travel.
        let mut t=r.specialist.groups.trips.get(&Mode::Ferry).copied().unwrap();
        t.members[0]=Some(who(20));
        r.specialist.groups.trips.insert(Mode::Ferry,t);
        let boarded_site=carrier_site(vec![(20,120)],post(10,10));
        let mut boarded=spec_frame(10,true,Some(boarded_site));
        boarded.groups.ferry_anchors.push(anchor_entry(false,vec![]));
        let _=r.observe_groups(&fbase,&boarded);
        let t=r.specialist.groups.trips.get(&Mode::Ferry).copied().expect("traveling trip");
        assert!(t.travel);assert_eq!(t.site.at,post(10,10));
        let src=r.specialist.groups.sea_landing_source(30).expect("sea landing source");
        assert_eq!(src.1.at,post(20,20));assert_eq!(src.2.len(),1);
        assert_eq!(src.2[0].id.native,20);
        assert!(r.mobility_ferry_goals().iter().any(|(id,_)|id.native==30));
        // Complete loaded mobility plan refreshes stored plan with exact cargo.
        let mut lf=host(10);
        lf.aux_production.operations=Some(ops(10,true,
            plan(true,vec![(20,120)],post(10,10),post(20,20)),
            ferry_unit(post(10,10),vec![(20,120)],1)));
        let mut lframe=boarded.clone();
        lframe.groups.ferry_anchors.clear();lframe.groups.ferry_anchors.push(anchor_entry(true,vec![(20,120)]));
        let _=r.observe_groups(&lf,&lframe);
        assert!(r.specialist.groups.ferry_plan.as_ref().is_some_and(|p|p.loaded));
        // Complete frame without anchor entry and no current plan retires trip;
        // no landing success is recorded by group state itself.
        let mut lost=boarded.clone();lost.groups.ferry_anchors.clear();
        let _=r.observe_groups(&fbase,&lost);
        assert!(!r.specialist.groups.trips.contains_key(&Mode::Ferry));
        assert!(!r.specialist.groups.ferry_enemy);assert!(r.specialist.groups.ferry_plan.is_none());
        assert!(r.mobility_ferry_goals().is_empty());
    }
}
#[cfg(test)]
mod receipt_generation_tests{
    use super::*;
    use crate::ra2::runtime::front::rotation::Post;
    use crate::ra2::CellKey;
    fn p(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn aid(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:n as u64}}
    fn who(n:i64)->Identity{Identity{id:aid(n),ty:100+n}}
    fn pending(attempt:u64,site:Site)->Pending{
        let who=who(20);
        let q=Quote{site,anchor:None,want:1};
        let action=Action::GroupBoard{q};
        let mut m=[None;MANIFEST_STORAGE_CAP];
        m[0]=Some(who);
        Pending{q:Choice{who,at:p(8,10),action,utility:1},order:Order::Queue(80),
            task:TaskId(1),peer:None,sent:10,attempt,events:0,last_event:None,
            zero_seen:false,restored:false,timed_out:false,members:m}
    }
    fn site(mode:Mode)->Site{
        Site{mode,raw:90,ty:190,owner:1,at:p(9,10),own:Some(aid(90)),hp:100,
            cargo:Some(Manifest::default()),space:1,capacity:2}
    }
    #[test]
    fn group_receipts_require_exact_attempt_generation_after_retirement(){
        let mut st=State::default();
        st.retired.insert(Mode::Garrison,(1,90));
        st.pending.insert(Mode::Garrison,pending(2,site(Mode::Garrison)));
        let e=TransferEvent{at:20,kind:Transfer::Entered,passenger:20,carrier:90,
            space:1,garrison:true};
        // Legacy uncorrelated path cannot prove generation once retired exists.
        assert!(!st.event(e));
        assert_eq!(st.stale_event_count(),1);
        assert_eq!(st.pending[&Mode::Garrison].events,0);
        // Exact generation path accepts only the live attempt and rejects old ones.
        assert_eq!(st.event_attempt_for(e),Some(2));
        assert!(!st.event_attempt(e,1));
        assert_eq!(st.stale_event_count(),2);
        assert_eq!(st.pending[&Mode::Garrison].events,0);
        assert!(st.event_attempt(e,2));
        assert_eq!(st.pending[&Mode::Garrison].events,1);
        assert_eq!(st.pending[&Mode::Garrison].last_event,Some(20));
        // Wrong passenger, out-of-window tick never becomes a receipt.
        assert!(!st.event_attempt(TransferEvent{passenger:21,..e},2));
        assert!(!st.event_attempt(TransferEvent{at:9,..e},2));
        assert!(!st.event_attempt(TransferEvent{at:1225,..e},2));
        assert_eq!(st.pending[&Mode::Garrison].events,1);
    }
    #[test]
    fn group_event_attempt_is_unique_for_current_carrier_and_flags(){
        let mut st=State::default();
        st.pending.insert(Mode::Garrison,pending(1,site(Mode::Garrison)));
        let e=TransferEvent{at:20,kind:Transfer::Entered,passenger:20,carrier:90,
            space:1,garrison:true};
        assert_eq!(st.event_attempt_for(e),Some(1));
        let vehicle=TransferEvent{garrison:false,..e};
        assert_eq!(st.event_attempt_for(vehicle),None);
        st.pending.insert(Mode::Ferry,pending(2,site(Mode::Ferry)));
        assert_eq!(st.event_attempt_for(vehicle),Some(2));
        // Duplicate matching pending modes are ambiguous: never guess.
        st.pending.insert(Mode::Combat,pending(3,site(Mode::Combat)));
        assert_eq!(st.event_attempt_for(vehicle),None);
    }
    #[test]
    fn detached_group_receipts_forward_by_exact_attempt_generation(){
        let e=TransferEvent{at:20,kind:Transfer::Entered,passenger:20,carrier:90,
            space:1,garrison:true};
        let mut old=Runtime::new(1,1,1);
        old.specialist.groups.pending.insert(Mode::Garrison,pending(7,site(Mode::Garrison)));
        let state=old.suspend_production();
        let mut fresh=Runtime::new(1,2,2);
        fresh.restore_production(state);
        assert_eq!(fresh.detached_len(),1);
        assert_eq!(fresh.group_event_attempt(e),Some(7),"detached generation is discoverable");
        assert!(!fresh.group_transport_event(e,6),"wrong generation never settles");
        assert!(fresh.group_transport_event(e,7),"detached exact generation accepts receipt");
    }
}
