//! Ground objective allocation and bounded cohort organization.
//! No command, no lease and no native I/O. The existing board retains
//! L1 objective hints and L2-style membership scheduling facts;
//! every actual actor step still passes L2, Gateway and live writer preflight.
use super::{CohortStatus,Contact,Front,Point,Unit,rotation::Post};
use crate::{core::{ActorId,Tick,TeamId as CoreTeamId,TeamOrg,TeamState},ra2::runtime::HostSnapshot};
use crate::ra2::runtime::campaign::{self,Directive,Mode};
use crate::ra2::runtime::Role;
use crate::ra2::runtime::front::intel::intel_board::{ReconCandidate,ReconTier};
use crate::ra2::{CellKey,l0::{
    advance_policy::{central_actor,ARMOUR_ASSEMBLE_FRAMES,FRONT_STALL_FRAMES},
    convergence_policy,
    ordinary_policy::{ASSEMBLY_RADIUS,FRONT_SEPARATION},
    orders_policy,
    recon_policy::{self,COVERAGE_AGE,FAILED_CELL_COOLDOWN,REVISIT_AGE,PROGRESS_FRAMES},
    strategy_policy::{ARMY_TO_ATTACK,BASE_RAID_CELLS},
}};
use std::collections::{BTreeMap,BTreeSet};

const RESERVE:usize=2;
const MIN_ASSEMBLED:usize=6;
const MAX_FRONTS:usize=2;
const MAX_DEFENDERS:usize=3;
const MAX_RAIDS:usize=4;
const MAX_SCOUTS:usize=2;
const MAX_MEMORY:usize=128;
const FRONT_RETRY:Tick=900;

pub(super) fn dist(a:Point,b:Point)->i32{i32::from(a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)))}
#[derive(Clone,Copy,Debug,PartialEq,Eq,PartialOrd,Ord)]
pub(super) struct Target { pub handle:i64,pub ty:i64 }
impl Target {
    pub fn of(c:Contact)->Self{Self{handle:c.target,ty:c.ty}}
    fn find(self,f:&Front)->Option<Contact>{f.contacts.iter().copied().find(|c|Self::of(*c)==self&&c.hp>0)}
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(super) enum Duty { Defense, Muster(Point), Advance }
#[derive(Clone,Copy)]
pub(super) struct Assignment { pub target:Target,pub duty:Duty }
#[derive(Clone,Copy,PartialEq,Eq)]
enum Phase { Muster, Advance }

struct Wave {
    target:Target,
    members:BTreeMap<ActorId,i64>,
    joined:BTreeMap<ActorId,Tick>,
    started:Tick,
    desired:usize,
    confirmed_losses:usize,
    replacements:usize,
    anchor:Point,
    phase:Phase,
    until:Tick,
    progress_at:Tick,
    best:BTreeMap<ActorId,i32>,
    target_hp:i64,
    initial_hp:i64,
    minimum:usize,
    cleanup:bool,
    owner:Option<i64>,
}
impl Wave {
    fn new(target:Contact,members:&[&Unit],now:Tick,minimum:usize,cleanup:bool,staging:bool,owner:Option<i64>)->Self{
        let cells=members.iter().map(|u|u.xy).collect::<Vec<_>>();
        let anchor=central_actor(&cells,target.xy);
        Self{target:Target::of(target),members:members.iter().map(|u|(u.id,u.ty)).collect(),
            joined:members.iter().map(|u|(u.id,now)).collect(),
            started:now,desired:members.len(),confirmed_losses:0,replacements:0,
            anchor,phase:Phase::Muster,until:now.saturating_add(if staging{3600}else{ARMOUR_ASSEMBLE_FRAMES}),
            progress_at:now,best:BTreeMap::new(),target_hp:target.hp,initial_hp:target.hp,minimum,cleanup,owner}
    }
    fn live<'a>(&self,front:&'a Front,eligible:&BTreeSet<ActorId>)->Vec<&'a Unit>{
        front.units.iter().filter(|u|self.members.get(&u.id)==Some(&u.ty)
            &&eligible.contains(&u.id)).collect()
    }
    /// Compute confirmed loss vacancies only; Board applies them through
    /// TeamOrg::detach and then syncs this cached membership view.
    fn reconcile_losses(&self, f:&HostSnapshot, losses:&BTreeMap<ActorId,Tick>)->Vec<ActorId>{
        if !f.complete_after(self.started){return Vec::new();}
        self.members.keys().copied().filter(|id|
            !f.own_handles.contains(&id.native)
            &&!f.own_types.iter().any(|(actor,_)|actor.native==id.native)
            &&losses.get(id).is_some_and(|&at|at<f.now
                &&self.joined.get(id).is_some_and(|&joined|at>joined))).collect()
    }
    fn status(&self)->CohortStatus{
        CohortStatus{target:(self.target.handle,self.target.ty),started:self.started,
            desired:self.desired,anchor:self.anchor,deadline:self.until,
            members:self.members.keys().copied().collect(),
            confirmed_losses:self.confirmed_losses,replacements:self.replacements,
            assembling:self.phase==Phase::Muster}
    }
    /// A lower target HP or closer member is progress, NOT damage
    /// attribution. Replacements never reset the original progress clock.
    fn review(&mut self,front:&Front,eligible:&BTreeSet<ActorId>,now:Tick,advance:bool)->bool{
        let Some(target)=self.target.find(front)else{return false;};
        let live=self.live(front,eligible);
        if now>=self.until||live.is_empty(){return false;}
        // Only authenticated losses create vacancies. Preserve the original
        // muster during a bounded refill window, never turn an omitted or
        // temporarily unavailable member into a replacement slot.
        if live.len()<self.minimum && !(self.phase==Phase::Muster
            &&self.members.len()<self.desired&&live.len()==self.members.len()){
            return false;
        }
        let goal=if self.phase==Phase::Muster{self.anchor}else{target.xy};
        for u in &live{
            let d=dist(u.xy,goal);
            if self.best.get(&u.id).is_some_and(|old|d<*old){self.progress_at=now;}
            self.best.entry(u.id).and_modify(|old|*old=(*old).min(d)).or_insert(d);
        }
        if target.hp<self.target_hp{
            self.progress_at=now;self.target_hp=target.hp;
        }
        if self.phase==Phase::Muster
            &&live.iter().filter(|u|dist(u.xy,self.anchor)<=ASSEMBLY_RADIUS).count()>=self.minimum{
            // Waiting in a positively assembled staging position is not
            // outward advance, and is not invented progress.
            if !advance{return true;}
            self.phase=Phase::Advance;
            self.best.clear();
            self.progress_at=now;
            self.until=now.saturating_add(1800);
        }
        now.saturating_sub(self.progress_at)<FRONT_STALL_FRAMES
    }
}
#[derive(Clone,Copy)]
struct Site { post:Post,last_seen:Tick }
#[derive(Clone,Copy)]
struct Recon {
    post:Post,
    best:i32,
    progress_at:Tick,
    until:Tick,
}
#[derive(Default)]
pub(super) struct Board {
    waves:Vec<Wave>,
    losses:BTreeMap<ActorId,Tick>,
    blocked:BTreeMap<Target,Tick>,
    region_blocked:BTreeMap<(u16,u16),Tick>,
    pub assignments:BTreeMap<ActorId,Assignment>,
    pub reserve:BTreeSet<ActorId>,
    recon:BTreeMap<ActorId,Recon>,
    memory:BTreeMap<Target,Site>,
    coverage:BTreeMap<CellKey,Tick>,
    recon_blocked:BTreeMap<CellKey,Tick>,
    shared_sight:Vec<Post>,
    peer_claims:Vec<Post>,
    pub raided:bool,
    /// Repeated failed charges of the same visible target (native
    /// `convergence::defer_failed_charge`). Reset by meaningful damage.
    charge_failures:BTreeMap<Target,u8>,
    charge_failed:Option<(Target,Point)>,
    /// W07: single authoritative membership/ownership/slot-window store for
    /// live waves. Wave.members/joined/best remain derived caches refreshed
    /// only after TeamOrg writes; TeamOrg never mints TaskIds or commands.
    org:TeamOrg,
    /// Stable current-team identity per live wave target.
    wave_teams:BTreeMap<Target,CoreTeamId>,
    /// F4 HOOK-4B: current-frame intel frontier candidates (ranked by the
    /// intel shadow; still filtered by the existing recon gates below).
    intel_candidates:Vec<ReconCandidate>,
}
impl Board {
    pub(super) fn shared_recon(&mut self,sight:Vec<Post>,peers:Vec<Post>){self.shared_sight=sight;self.peer_claims=peers;}
    /// Offer current IntelShadow frontier candidates. Clearing/replacing each
    /// frame prevents stale candidates; no movement permission is granted here.
    pub(super) fn offer_intel_candidates(&mut self,candidates:&[ReconCandidate]){
        self.intel_candidates.clear();
        self.intel_candidates.extend_from_slice(candidates);
    }
    pub(super) fn organization(&self)->&TeamOrg{&self.org}
    pub(super) fn wave_team(&self,target:Target)->Option<CoreTeamId>{self.wave_teams.get(&target).copied()}
    fn wave_slot_limit()->Tick{FRONT_STALL_FRAMES.max(1)}
    fn assemble_wave_team(&mut self,wave:&Wave,epoch:u64,now:Tick)->Option<CoreTeamId>{
        let members:BTreeSet<ActorId>=wave.members.keys().copied().collect();
        if members.is_empty(){return None;}
        let source=u64::try_from(wave.target.handle).unwrap_or(0);
        match self.org.assemble(source,&members,&members,&members,epoch,now,
            wave.until.max(now.saturating_add(1)),Self::wave_slot_limit()){
            Ok(team)=>{self.wave_teams.insert(wave.target,team);Some(team)}
            Err(_)=>None,
        }
    }
    fn ensure_wave_team(&mut self,wave:&Wave,epoch:u64,now:Tick)->Option<CoreTeamId>{
        if let Some(team)=self.wave_teams.get(&wave.target).copied()
            &&self.org.get(team).is_some(){return Some(team);}
        let members:BTreeSet<ActorId>=wave.members.keys().copied().collect();
        if members.is_empty(){return None;}
        let source=u64::try_from(wave.target.handle).unwrap_or(0);
        match self.org.assemble(source,&members,&members,&members,epoch,now,
            wave.until.max(now.saturating_add(1)),Self::wave_slot_limit()){
            Ok(team)=>{self.wave_teams.insert(wave.target,team);Some(team)}
            Err(_)=>None,
        }
    }
    fn clear_wave_teams(&mut self,now:Tick){
        let teams:Vec<CoreTeamId>=self.wave_teams.values().copied().collect();
        self.wave_teams.clear();
        for team in teams{let _=self.org.disband(team,now);}
    }
    fn drop_stale_wave_teams(&mut self,now:Tick){
        let active:BTreeSet<Target>=self.waves.iter().map(|w|w.target).collect();
        let stale:Vec<Target>=self.wave_teams.keys().filter(|target|!active.contains(*target)).copied().collect();
        for target in stale{
            if let Some(team)=self.wave_teams.remove(&target){let _=self.org.disband(team,now);}
        }
    }
    fn detach_wave_members(&mut self,wave:&mut Wave,team:Option<CoreTeamId>,gone:Vec<ActorId>,now:Tick){
        if gone.is_empty(){return;}
        if let Some(team)=team{
            for &actor in &gone{let _=self.org.detach(team,actor,now);}
            if let Some(org_team)=self.org.get(team){
                wave.members.retain(|id,_|org_team.members.contains(id));
                wave.joined.retain(|id,_|org_team.members.contains(id));
                wave.best.retain(|id,_|org_team.members.contains(id));
            }else{
                for id in &gone{wave.members.remove(id);wave.joined.remove(id);wave.best.remove(id);}
            }
        }else{
            for id in &gone{wave.members.remove(id);wave.joined.remove(id);wave.best.remove(id);}
        }
        wave.confirmed_losses=wave.confirmed_losses.saturating_add(gone.len());
    }
    /// A confirmed low-progress wave failure observed this frame, for L1 to
    /// deprioritize the blocked front (not an attack prohibition).
    pub(super) fn failed_charge(&self)->Option<(u64,Point)>{
        self.charge_failed.map(|(target,xy)|(u64::try_from(target.handle).unwrap_or(0),xy))
    }
    /// A coordinated advance wave with at least three members is the
    /// commander's synchronized charge path. It may close on a dangerous
    /// battery that a solo short-ranged actor must avoid (native
    /// `siege_counter::avoid_solo_tower_attack`).
    pub(super) fn synchronized_advance(&self,id:ActorId,target:i64)->bool{
        self.waves.iter().any(|w|w.target.handle==target&&w.phase==Phase::Advance
            &&w.members.len()>=3&&w.members.contains_key(&id))
    }
    pub fn cohort_status(&self)->Vec<CohortStatus>{self.waves.iter().map(Wave::status).collect()}
    pub fn cohort_actors(&self)->impl Iterator<Item=ActorId>+'_{
        self.waves.iter().flat_map(|w|w.members.keys().copied())
    }
    pub fn record_loss(&mut self,at:Tick,raw:i64)->bool{
        if raw<=0{return false;}
        let Some(id)=self.waves.iter().find_map(|w|w.joined.iter()
            .find(|(id,joined)|id.native==raw&&at>**joined).map(|(&id,_)|id))else{return false;};
        self.losses.entry(id).and_modify(|old|*old=(*old).min(at)).or_insert(at);
        true
    }
    pub fn objective_hints(&self)->Vec<(ActorId,i64)>{
        self.assignments.iter().map(|(&id,a)|(id,a.target.handle)).collect()
    }
    pub fn scout_hints(&self)->Vec<Post>{self.recon.values().map(|r|r.post).collect()}
    pub fn assigned_target(&self, id: ActorId, front: &Front) -> Option<Contact> {
        self.assignments.get(&id).and_then(|a| a.target.find(front))
    }
    pub fn scout_actors(&self)->impl Iterator<Item=ActorId>+'_ {self.recon.keys().copied()}
    pub fn scout_goal(&self,id:ActorId)->Option<Post>{self.recon.get(&id).map(|r|r.post)}
    pub fn local(front:&Front,c:Contact)->bool{
        front.bases.iter().any(|&home|dist(home,c.xy)<=BASE_RAID_CELLS)
    }
    /// Native `convergence::mobile_threat`: a currently observed passive
    /// enemy miner is an economic target, not a base-emergency alarm. Only
    /// the current campaign frame's classification may prove it passive;
    /// an unclassified contact remains a raid.
    fn soft_economic(f:&HostSnapshot,now:Tick,c:Contact)->bool{
        f.aux_production.campaign.as_ref().filter(|frame|frame.at==now).is_some_and(|frame|
            frame.sightings.iter().any(|s|s.contact.id==c.target&&s.contact.ty==c.ty
                &&s.contact.at.cell==c.cell&&s.contact.at.xy==c.xy&&s.contact.hp==c.hp
                &&!s.contact.building&&!convergence_policy::mobile_threat(
                    convergence_policy::LocalEnemyFacts{
                        entity:u64::try_from(c.target).unwrap_or(0),cell:c.xy,is_building:false,
                        spawned:false,engineer:false,agent:false,
                        weapon_range_cells:i32::from(!matches!(s.kind,campaign::Kind::Miner|campaign::Kind::Passive)),
                        mind_control_reach:false,
                    })))
    }
    pub fn update(&mut self,f:&HostSnapshot,front:&Front,now:Tick,protect:bool,free:&[&Unit],
        movable:&[&Unit],eligible:&BTreeSet<ActorId>,engaged:&BTreeMap<Target,usize>,focus:Option<(i64,i64)>,directive:Option<&Directive>){
        self.assignments.clear();
        self.reserve.clear();
        self.charge_failed=None;
        self.charge_failures.retain(|target,_|target.find(front).is_some());
        self.blocked.retain(|_,until|now<*until);
        self.region_blocked.retain(|_,until|now<*until);
        self.coverage.retain(|_,until|now<*until);
        self.recon_blocked.retain(|_,until|now<*until);
        let mut raids:Vec<_>=front.contacts.iter().copied()
            .filter(|&c|c.ty!=0&&c.hp>0&&Self::local(front,c)&&!Self::soft_economic(f,now,c)).collect();
        // Native convergence::local_rank prefers threats to the resource
        // chain (near a refinery within 12 or a yard within 14, up to 24 from
        // the anchor) over unrelated contacts beyond 12 cells. Only a current
        // strategic frame can prove own income positions; without it the
        // existing deterministic base-distance order is preserved.
        let current=f.aux_production.theater.as_ref().filter(|t|t.at==now);
        let refineries:Vec<(u16,u16)>=current.map(|t|t.cores.iter()
            .filter(|c|c.role==Role::Building(crate::ra2::l0::plan_policy::BuildPlanItem::Refinery))
            .map(|c|c.at.xy).collect()).unwrap_or_default();
        let yards:Vec<(u16,u16)>=current.map(|t|t.cores.iter()
            .filter(|c|c.role==Role::Yard).map(|c|c.at.xy).collect()).unwrap_or_default();
        let localized=current.is_some()&&!(refineries.is_empty()&&yards.is_empty());
        let sites=convergence_policy::IncomeSites{refineries:&refineries,harvesters:&[],yards:&yards};
        raids.sort_by_key(|c|{
            let nearest=front.bases.iter().copied().min_by_key(|&b|(dist(b,c.xy),b));
            let rank=if localized{nearest.and_then(|anchor|convergence_policy::local_rank(sites,anchor,
                convergence_policy::LocalEnemyFacts{
                    entity:u64::try_from(c.target).unwrap_or(0),cell:c.xy,is_building:c.building,
                    spawned:false,engineer:false,agent:false,
                    weapon_range_cells:i32::from(!c.building),mind_control_reach:false,
                }))}else{None};
            let rank_key=if !localized{(0,false,0,0)}else{match rank{
                Some((asset,d,id))=>(1,asset,d,id),
                None=>(2,true,i32::MAX,u64::MAX),
            }};
            (focus!=Some((c.target,c.ty)),rank_key,
                front.bases.iter().map(|&p|dist(p,c.xy)).min(),c.building,c.target)
        });
        // Distinct local contacts, not one closest threat for every unit.
        // Defend the first several raids round-robin, up to three each.
        raids.truncate(MAX_RAIDS);
        self.raided=!raids.is_empty();
        if self.raided||protect {
            self.clear_wave_teams(now);
            self.waves.clear();
            let mut used=BTreeSet::new();
            let mut load=engaged.clone();
            // Native orders.rs defence_mobile_reserve: a bounded defensive
            // response drawn from the free mobile pool, not every idle unit.
            let committed:usize=engaged.values().copied().sum();
            let response=orders_policy::defence_mobile_reserve(movable.len(),raids.len(),committed,self.raided);
            let mut assigned=0usize;
            'rounds: for _ in 0..MAX_DEFENDERS{
                for &c in &raids{
                    if assigned>=response{break 'rounds;}
                    let key=Target::of(c);
                    if load.get(&key).copied().unwrap_or(0)>=MAX_DEFENDERS{continue;}
                    if let Some(u)=movable.iter().copied().filter(|u|!used.contains(&u.id)
                        &&dist(u.xy,c.xy)<=BASE_RAID_CELLS*2)
                        .min_by_key(|u|{
                            // Prefer positive current matching pair when
                            // available; an unreviewed actor is just a hint.
                            let capable=u.tactical.as_ref().is_some_and(|s|s.current(now,u.cell)
                                &&s.pairs.iter().any(|p|p.victim.contact==c&&p.answer.is_some()));
                            (!capable,dist(u.xy,c.xy),std::cmp::Reverse(u.hp),u.id)
                        }){
                        used.insert(u.id);
                        *load.entry(key).or_default()+=1;
                        assigned+=1;
                        self.assignments.insert(u.id,Assignment{target:key,duty:Duty::Defense});
                    }
                }
            }
        }else{
            // Positive current complete front required to expand an
            // offensive cohort. Partial observations do not launch waves.
            let mut remaining=vec![];
            let mode=directive.map_or(Mode::Commit,|d|d.mode);
            let allow=directive.is_none_or(|d|d.launch());
            let advance=directive.is_none_or(|d|d.advance());
            for mut wave in std::mem::take(&mut self.waves){
                let team=self.ensure_wave_team(&wave,f.auth.epoch,now);
                // Drop obsolete strategic cohort identities, never cancel a
                // native order by merely clearing this L1 scheduling hint.
                let target=wave.target.find(front);
                if let Some(d)=directive{
                    if matches!(d.phase,crate::ra2::l0::campaign_policy::Phase::Refit)
                        || (!allow || mode == Mode::Hold) {continue;}
                    if !allow{
                        if now<wave.until{
                            if let Some(team)=team{
                                if self.org.get(team).is_some_and(|t|t.state==TeamState::Active){
                                    let _=self.org.pause(team,now);
                                }
                            }
                            remaining.push(wave);
                        }
                        continue;
                    }
                    if target.is_some_and(|c|d.rank(c).is_none()||wave.owner!=d.owner(c))
                        || wave.cleanup != (mode == Mode::Cleanup)
                        || !wave.cleanup && mode == Mode::Commit && d.phase != crate::ra2::l0::campaign_policy::Phase::Commit
                    {
                        if wave.target.find(front).is_some() { self.blocked.insert(wave.target, now.saturating_add(FRONT_RETRY)); }
                        continue;
                    }
                }
                if let Some(team)=team{
                    if self.org.get(team).is_some_and(|t|t.state==TeamState::Paused){
                        let _=self.org.resume(team,now);
                    }
                }
                if front.complete{
                    let gone=wave.reconcile_losses(f,&self.losses);
                    if !gone.is_empty(){self.detach_wave_members(&mut wave,team,gone,now);}
                }
                let before_until=wave.until;
                if front.complete&&wave.review(front,eligible,now,advance){
                    if let Some(team)=team{
                        if wave.until!=before_until{
                            let _=self.org.renew_deadline(team,now,wave.until,Self::wave_slot_limit());
                        }
                    }
                    if target.is_some_and(|c|c.hp.saturating_mul(5)<=wave.initial_hp.saturating_mul(4)){
                        self.charge_failures.remove(&wave.target);
                    }
                    remaining.push(wave);
                }
                else if !front.complete&&now<wave.until{
                    if let Some(team)=team{
                        if self.org.get(team).is_some_and(|t|t.state==TeamState::Active){
                            let _=self.org.pause(team,now);
                        }
                    }
                    remaining.push(wave);
                }
                else {
                    // Lost sight or expired/stalled cohort is not a victory.
                    self.blocked.insert(wave.target,now.saturating_add(FRONT_RETRY));
                    // Native convergence.rs defer_failed_charge: two failed
                    // charges that left most of the visible target intact ask
                    // L1 to change front instead of repeating the same one.
                    // A partial or lost observation is never charge failure.
                    if front.complete&&let Some(c)=target.filter(|_|!wave.cleanup&&wave.initial_hp>0){
                        if c.hp.saturating_mul(5)<=wave.initial_hp.saturating_mul(4){
                            self.charge_failures.remove(&wave.target);
                        }else{
                            let failures=self.charge_failures.entry(wave.target).or_insert(0);
                            *failures=failures.saturating_add(1);
                            if *failures>=2{
                                *failures=0;
                                self.charge_failed=Some((wave.target,c.xy));
                            }
                        }
                    }
                    // A visible, actually stalled/expired advance may justify
                    // a brief regional pivot. Loss of sight alone cannot.
                    if directive.is_some()&&!wave.cleanup&&wave.phase==Phase::Advance
                        &&(now>=wave.until||now.saturating_sub(wave.progress_at)>=FRONT_STALL_FRAMES)
                        &&let Some(c)=target{
                        self.region_blocked.insert(campaign::region(c.xy),now.saturating_add(450));
                    }
                }
            }
            self.waves=remaining;
            self.drop_stale_wave_teams(now);
            let mut claimed:BTreeSet<_>=self.waves.iter().flat_map(|w|w.members.keys().copied()).collect();
            // For the actual campaign leave two independent idle reserves
            // at each separated home. Historical fixtures keep M05's two
            // closest reserve contract when no strategic frame is supplied.
            let mut sorted=free.to_vec();
            let homes=if directive.is_some(){campaign::homes(&front.bases)}else{vec![]};
            let mut reserves_ok=true;
            if directive.is_some(){
                for home in homes {
                    sorted.sort_by_key(|u|(dist(home,u.xy),u.id));
                    let local=sorted.iter().filter(|u|!claimed.contains(&u.id)&&!self.reserve.contains(&u.id)
                        &&dist(home,u.xy)<=BASE_RAID_CELLS).take(RESERVE).map(|u|u.id).collect::<Vec<_>>();
                    reserves_ok&=local.len()>=RESERVE;
                    self.reserve.extend(local);
                }
            }else{
                sorted.sort_by_key(|u|(front.bases.iter().map(|&p|dist(p,u.xy)).min().unwrap_or(i32::MAX),u.id));
                for u in sorted.iter().filter(|u|!claimed.contains(&u.id)
                    &&front.bases.iter().any(|&home|dist(u.xy,home)<=BASE_RAID_CELLS)).take(RESERVE){
                    self.reserve.insert(u.id);
                }
            }
            // Native squads.rs theater_garrison: between raids the peacetime
            // standing garrison is bounded by real sites/hostile-house profile
            // and keeps the main fist surplus. Extend (never reduce) the
            // established per-home RESERVE floor from currently free units
            // near a real base ring; without a strategic directive the legacy
            // fixture contract stays untouched. Unproven house count is 0.
            if directive.is_some()&&!front.bases.is_empty(){
                let sites=current.map(|t|t.cores.iter().filter(|c|matches!(c.role,
                    Role::Yard|Role::Building(crate::ra2::l0::plan_policy::BuildPlanItem::Refinery))).count())
                    .filter(|n|*n>0).unwrap_or(front.bases.len()).max(1);
                let hostile_houses=f.aux_production.campaign.as_ref().filter(|x|x.at==now)
                    .map(|x|x.sightings.iter().map(|s|s.owner).collect::<BTreeSet<_>>().len()).unwrap_or(0);
                let profile=crate::ra2::l0::doctrine_policy::theater_profile(false,hostile_houses);
                let want=crate::ra2::l0::doctrine_policy::theater_garrison(free.len(),sites,profile);
                if self.reserve.len()<want{
                    sorted.sort_by_key(|u|(front.bases.iter().map(|&p|dist(p,u.xy)).min().unwrap_or(i32::MAX),u.id));
                    let mut total=self.reserve.len();
                    let candidates:Vec<ActorId>=sorted.iter().filter(|u|!claimed.contains(&u.id)&&!self.reserve.contains(&u.id)
                        &&front.bases.iter().any(|&home|dist(u.xy,home)<=BASE_RAID_CELLS)).map(|u|u.id).collect();
                    for id in candidates{
                        if total>=want{break;}
                        self.reserve.insert(id);total+=1;
                    }
                }
            }
            if front.complete&&allow&&reserves_ok&&!front.bases.is_empty(){
                let max_fronts=if mode==Mode::Cleanup||mode==Mode::Stage{1}else{MAX_FRONTS};
                let minimum=directive.map_or(ARMY_TO_ATTACK,|d|d.minimum);
                let size=directive.map_or(ARMY_TO_ATTACK,|d|d.size);
                // L2 organization: fill only explicit loss vacancies of an
                // assembling cohort, with currently free actors. Preserve
                // home reserves, scouts and every other cohort's members.
                // No lease or command is created here; per-actor admission
                // still runs through the existing engagement coordinator.
                if f.stamp.tick==now&&f.own_pages>0&&self.reserve.len()>=RESERVE{
                    let delivered:BTreeSet<ActorId>=free.iter().map(|u|u.id).collect();
                    for index in 0..self.waves.len().min(max_fronts){
                        let target=self.waves[index].target;
                        let Some(team)=self.wave_teams.get(&target).copied() else{continue;};
                        let (anchor,desired,members_len,phase,live_len,has_target)={
                            let wave=&self.waves[index];
                            (wave.anchor,wave.desired,wave.members.len(),wave.phase,
                                wave.live(front,eligible).len(),wave.target.find(front).is_some())
                        };
                        if phase!=Phase::Muster||members_len>=desired
                            ||live_len!=members_len||!has_target{continue;}
                        let pool:Vec<_>={
                            let mut pool:Vec<_>=free.iter().copied().filter(|u|
                                !claimed.contains(&u.id)&&!self.reserve.contains(&u.id)
                                &&!self.recon.contains_key(&u.id)
                                &&f.own_handles.contains(&u.id.native)
                                &&dist(u.xy,anchor)<=FRONT_SEPARATION).collect();
                            pool.sort_by_key(|u|(dist(u.xy,anchor),std::cmp::Reverse(u.hp),u.id));
                            pool.truncate(desired-members_len);
                            pool
                        };
                        for u in pool{
                            if !claimed.insert(u.id){continue;}
                            if self.org.fill_vacancy(team,u.id,&delivered,&delivered,
                                f.auth.epoch,now).is_err(){
                                claimed.remove(&u.id);
                                continue;
                            }
                            let d=dist(u.xy,anchor);
                            let wave=&mut self.waves[index];
                            wave.members.insert(u.id,u.ty);wave.joined.insert(u.id,now);
                            wave.best.insert(u.id,d);
                            wave.replacements=wave.replacements.saturating_add(1);
                        }
                    }
                }
                while self.waves.len()<max_fronts&&self.reserve.len()>=RESERVE{
                    let mut pool:Vec<_>=free.iter().copied().filter(|u|!claimed.contains(&u.id)
                        &&!self.reserve.contains(&u.id)&&!self.recon.contains_key(&u.id)).collect();
                    if pool.len()<minimum{break;}
                    let cells=pool.iter().map(|u|u.xy).collect::<Vec<_>>();
                    let center=central_actor(&cells,cells[0]);
                    let target=front.contacts.iter().copied().filter(|c|c.hp>0&&c.ty!=0
                        &&directive.map_or(c.building,|d|d.rank(*c).is_some()
                            &&(mode==Mode::Cleanup||!self.region_blocked.contains_key(&campaign::region(c.xy))))
                        &&!self.blocked.contains_key(&Target::of(*c))
                        &&self.waves.iter().all(|w|w.target!=Target::of(*c)
                            &&w.target.find(front).is_some_and(|other|dist(c.xy,other.xy)>=FRONT_SEPARATION)))
                        .min_by_key(|c|(directive.and_then(|d|d.rank(*c)).unwrap_or(0),focus!=Some((c.target,c.ty)),dist(center,c.xy),c.target));
                    let Some(target)=target else{break;};
                    pool.sort_by_key(|u|(dist(u.xy,target.xy),dist(u.xy,center),u.id));
                    pool.truncate(size);
                    let mut wave=Wave::new(target,&pool,now,directive.map_or(MIN_ASSEMBLED,|d|d.minimum),mode==Mode::Cleanup,mode==Mode::Stage,directive.and_then(|d|d.owner(target)));
                    // An already assembled group may launch in this very
                    // frame; otherwise only staging moves are proposed.
                    wave.review(front,eligible,now,advance);
                    if self.assemble_wave_team(&wave,f.auth.epoch,now).is_some(){
                        claimed.extend(wave.members.keys().copied());
                        self.waves.push(wave);
                    }else{break;}
                }
                for wave in self.waves.iter().take(max_fronts){
                    let live=wave.live(front,eligible);
                    let cells=live.iter().map(|u|u.xy).collect::<Vec<_>>();
                    let center=central_actor(&cells,wave.anchor);
                    for u in live{
                        let duty=if !advance||wave.phase==Phase::Muster{Duty::Muster(wave.anchor)}
                            else if dist(u.xy,center)>FRONT_SEPARATION{Duty::Muster(center)}
                            else{Duty::Advance};
                        self.assignments.insert(u.id,Assignment{target:wave.target,duty});
                    }
                }
            }
        }
        // Evidence is bounded to currently tracked members, never a
        // global death log. A new cohort does not inherit an old witness.
        let members:BTreeSet<_>=self.cohort_actors().collect();
        self.losses.retain(|id,_|members.contains(id));
        self.update_recon(front,now,protect,free,eligible);
    }
    fn update_recon(&mut self,front:&Front,now:Tick,protect:bool,free:&[&Unit],eligible:&BTreeSet<ActorId>){
        for c in front.contacts.iter().filter(|c|c.building&&c.ty!=0&&c.hp>0){
            let key=Target::of(*c);
            if self.memory.len()<MAX_MEMORY||self.memory.contains_key(&key){
                self.memory.insert(key,Site{post:Post{cell:c.cell,xy:c.xy},last_seen:now});
            }
        }
        self.memory.retain(|_,v|now.saturating_sub(v.last_seen)<recon_policy::MOBILE_REPORT_AGE);
        for &cell in &front.scout_seen{
            self.coverage.insert(cell,now.saturating_add(COVERAGE_AGE));
        }
        let prior=std::mem::take(&mut self.recon);
        for (id,mut r) in prior{
            if self.coverage.contains_key(&r.post.cell)||self.shared_sight.iter().any(|p|p.cell==r.post.cell){continue;}
            if self.raided||protect||self.assignments.contains_key(&id)||!eligible.contains(&id){continue;}
            let Some(u)=front.units.iter().find(|u|u.id==id)else{continue;};
            let d=dist(u.xy,r.post.xy);
            if d<r.best{r.best=d;r.progress_at=now;}
            if now>=r.until||now.saturating_sub(r.progress_at)>=PROGRESS_FRAMES{
                self.recon_blocked.insert(r.post.cell,now.saturating_add(FAILED_CELL_COOLDOWN));
                continue;
            }
            self.recon.insert(id,r);
        }
        if !front.complete||self.raided||protect||front.bases.is_empty(){return;}
        let mut spare:Vec<_>=free.iter().copied().filter(|u|!self.reserve.contains(&u.id)
            &&!self.assignments.contains_key(&u.id)&&!self.recon.contains_key(&u.id)
            &&!self.waves.iter().any(|w|w.members.contains_key(&u.id))).collect();
        if spare.len()+self.recon.len()<4{return;}
        let slots=recon_policy::spare_search_slots(spare.len(),self.recon.len(),!front.contacts.is_empty())
            .min(MAX_SCOUTS.saturating_sub(self.recon.len()));
        let mut occupied:BTreeSet<_>=self.recon.values().map(|r|r.post.xy).collect();
        let mut goals:Vec<(u8,Post)>=front.points.iter().map(|&(cell,xy)|(1,Post{cell,xy})).collect();
        goals.extend(self.memory.iter().filter(|(key,s)|now.saturating_sub(s.last_seen)>=REVISIT_AGE
            &&key.find(front).is_none()).map(|(_,s)|(0,s.post)));
        // F4 HOOK-4B: add ranked intel candidates (Unknown=0 before Explored=2);
        // existing coverage/blocked/occupied/shared_sight/peer_claims/base24/
        // front.complete gates below remain authoritative.
        let intel=std::mem::take(&mut self.intel_candidates);
        goals.extend(intel.into_iter().map(|candidate|(
            match candidate.tier{ReconTier::Unknown=>0u8,ReconTier::Explored=>2u8},
            Post{cell:CellKey(1+i64::from(candidate.destination.0)+512*i64::from(candidate.destination.1)),
                xy:candidate.destination})));
        for _ in 0..slots{
            let mut best=None;
            for &u in &spare{
                for &(kind,post) in &goals{
                    if self.coverage.contains_key(&post.cell)||self.recon_blocked.contains_key(&post.cell)
                        ||crate::ra2::runtime::long_game::near(&self.shared_sight,post)
                        ||crate::ra2::runtime::long_game::near(&self.peer_claims,post)
                        ||!recon_policy::separated(post.xy,&occupied)
                        ||front.bases.iter().any(|&home|dist(home,post.xy)<=24){continue;}
                    let k=(kind,dist(u.xy,post.xy),u.id,post.cell);
                    if best.as_ref().is_none_or(|(old,_,_)|k<*old){best=Some((k,u,post));}
                }
            }
            let Some((_,u,post))=best else{break;};
            self.recon.insert(u.id,Recon{post,best:dist(u.xy,post.xy),progress_at:now,
                until:now.saturating_add(1800)});
            occupied.insert(post.xy);
            spare.retain(|x|x.id!=u.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Authority, Domain, Fact};
    use crate::ra2::l0::plan_policy::BuildPlanItem as Item;
    use crate::ra2::runtime::{Asset, AuxiliaryLines, Line, Role};

    fn cell(x: u16, y: u16) -> CellKey { CellKey(1 + i64::from(x) + 512 * i64::from(y)) }
    fn actor(n: i64) -> ActorId { ActorId { session: 1, native: n, incarnation: n as u64 } }
    fn unit(n: i64, x: u16, y: u16) -> Unit {
        Unit { id: actor(n), ty: 70, xy: (x, y), cell: cell(x, y), idle: true, firing: false,
            target: None, hp: 1000, interruptible: true, posts: vec![], native: None, tactical: None }
    }
    fn contact(n: i64, x: u16, y: u16, building: bool) -> Contact {
        Contact { target: n, ty: 990, hp: 200, cell: cell(x, y), xy: (x, y), building }
    }
    fn snapshot(units: &[Unit], contacts: Vec<Contact>, bases: Vec<Point>, now: Tick) -> HostSnapshot {
        let assets: Vec<Asset> = [Role::Yard, Role::Building(Item::Refinery), Role::Truck]
            .into_iter().enumerate().map(|(i, role)| Asset { id: actor(i as i64 + 1),
                ty: i as i64 + 100, role, cell: cell(1, 10), ready: true, radar: false }).collect();
        let own_handles = assets.iter().map(|a| a.id.native).chain(units.iter().map(|u| u.id.native)).collect();
        let own_types: Vec<_> = assets.iter().map(|a| (a.id, a.ty)).chain(units.iter().map(|u| (u.id, u.ty))).collect();
        let allowed = assets.iter().map(|a| (a.id, Domain::Production))
            .chain(units.iter().map(|u| (u.id, Domain::Forces))).collect();
        HostSnapshot { native_production: None,
            stamp: crate::core::snapshot::SnapshotStamp { tick: now, revision: now, host_generation: Fact::Unknown },
            own_handles, own_pages: 1, own_types, auxiliary: AuxiliaryLines::default(),
            native_land: None, defense: Default::default(), aux_production: Default::default(),
            autonomous: true, power: Some(100), now, auth: Authority { epoch: 1, allowed },
            assets, offers: vec![], cash: 0, line: Line::Empty, site: None, district: None,
            front: Some(Front { points: vec![], units: units.to_vec(), bases, contacts, complete: true, scout_seen: vec![] }) }
    }

    #[test]
    fn defence_response_is_capped_by_mobile_reserve_and_covers_both_raids() {
        let contacts = vec![contact(90, 12, 10, false), contact(91, 12, 50, false)];
        let units = vec![unit(20, 3, 10), unit(21, 5, 10), unit(22, 3, 50), unit(23, 5, 50)];
        let f = snapshot(&units, contacts.clone(), vec![(1, 10), (1, 50)], 1);
        let front = f.front.as_ref().unwrap();
        let free: Vec<&Unit> = units.iter().collect();
        let movable = free.clone();
        let eligible: BTreeSet<ActorId> = units.iter().map(|u| u.id).collect();
        let mut board = Board::default();
        board.update(&f, front, 1, false, &free, &movable, &eligible, &BTreeMap::new(), None, None);
        assert_eq!(orders_policy::defence_mobile_reserve(4, 2, 0, true), 2);
        assert_eq!(board.assignments.len(), 2, "a 4-unit pool keeps the reserve floor");
        let targets: BTreeSet<i64> = board.assignments.values().map(|a| a.target.handle).collect();
        assert_eq!(targets, BTreeSet::from([90, 91]));
        assert!(board.assignments.values().all(|a| a.duty == Duty::Defense));
    }

    #[test]
    fn two_low_progress_wave_failures_report_a_deferred_front_but_damage_clears_it() {
        let mut f = snapshot(&{
            let mut rows = vec![unit(20, 2, 10), unit(21, 3, 10)];
            for i in 0..10u16 { rows.push(unit(22 + i64::from(i), 20 + i, 10)); }
            rows
        }, vec![contact(90, 60, 10, true)], vec![(1, 10)], 1);
        let units = f.front.as_ref().unwrap().units.clone();
        let free: Vec<&Unit> = units.iter().collect();
        let movable = free.clone();
        let eligible: BTreeSet<ActorId> = units.iter().map(|u| u.id).collect();
        let mut board = Board::default();
        let tick = |board: &mut Board, f: &mut HostSnapshot, now: Tick| {
            f.now = now; f.stamp.tick = now; f.stamp.revision = now;
            let front = f.front.as_ref().unwrap();
            board.update(f, front, now, false, &free, &movable, &eligible, &BTreeMap::new(), None, None);
        };
        tick(&mut board, &mut f, 1);
        assert_eq!(board.waves.len(), 1);
        board.waves[0].until = 0;
        tick(&mut board, &mut f, 2);
        assert!(board.failed_charge().is_none(), "one failed charge is not enough");
        board.blocked.clear();
        tick(&mut board, &mut f, 3);
        assert_eq!(board.waves.len(), 1);
        board.waves[0].until = 0;
        tick(&mut board, &mut f, 4);
        assert_eq!(board.failed_charge(), Some((90, (60, 10))));

        // Negative: meaningful damage on the visible target clears the count
        // and never manufactures a failed-charge deferral.
        board.blocked.clear();
        board.charge_failed = None;
        tick(&mut board, &mut f, 5);
        assert_eq!(board.waves.len(), 1);
        f.front.as_mut().unwrap().contacts[0].hp = 150;
        board.waves[0].until = 0;
        tick(&mut board, &mut f, 6);
        assert!(board.failed_charge().is_none());
        assert!(board.charge_failures.is_empty());
    }

    #[test]
    fn current_passive_miner_is_not_a_raid_alarm_but_combat_and_stale_frames_are() {
        use crate::ra2::runtime::{campaign, mobility::{Contact as Enemy, TargetDomain}};
        let c = contact(90, 12, 10, false);
        let units = vec![unit(20, 3, 10)];
        let mut f = snapshot(&units, vec![c], vec![(1, 10)], 1);
        let sight = |kind: campaign::Kind| campaign::Sight { owner: 1000, kind,
            contact: Enemy { id: c.target, ty: c.ty, hp: c.hp, at: Post { cell: c.cell, xy: c.xy },
                building: false, domain: TargetDomain::Land } };
        f.aux_production.campaign = Some(campaign::Frame { at: 1, complete: true,
            sightings: vec![sight(campaign::Kind::Miner)] });
        let free: Vec<&Unit> = units.iter().collect();
        let movable = free.clone();
        let eligible: BTreeSet<ActorId> = units.iter().map(|u| u.id).collect();
        let mut board = Board::default();
        {
            let front = f.front.as_ref().unwrap();
            board.update(&f, front, 1, false, &free, &movable, &eligible, &BTreeMap::new(), None, None);
        }
        assert!(!board.raided);
        assert!(board.assignments.is_empty());
        // Negative: the same contact classified as a combat unit stays an alarm.
        f.aux_production.campaign.as_mut().unwrap().sightings = vec![sight(campaign::Kind::Combat)];
        {
            let front = f.front.as_ref().unwrap();
            board.update(&f, front, 1, false, &free, &movable, &eligible, &BTreeMap::new(), None, None);
        }
        assert!(board.raided);
        assert_eq!(board.assignments.len(), 1);
        // A stale campaign frame can never prove that a contact is passive.
        f.aux_production.campaign.as_mut().unwrap().sightings = vec![sight(campaign::Kind::Miner)];
        f.aux_production.campaign.as_mut().unwrap().at = 0;
        {
            let front = f.front.as_ref().unwrap();
            board.update(&f, front, 1, false, &free, &movable, &eligible, &BTreeMap::new(), None, None);
        }
        assert!(board.raided);
    }

    #[test]
    fn local_raid_rank_prefers_income_threat_only_with_a_current_strategic_frame() {
        use crate::ra2::runtime::theater::{self, Core};
        let contacts = vec![contact(91, 4, 10, false), contact(92, 75, 10, false)];
        let units = vec![unit(20, 40, 10)];
        let mut f = snapshot(&units, contacts, vec![(1, 10), (80, 10)], 1);
        let post = |x: u16, y: u16| Post { cell: cell(x, y), xy: (x, y) };
        let cores = vec![
            Core { id: actor(30), ty: 130, at: post(80, 10), role: Role::Building(Item::Refinery) },
            Core { id: actor(31), ty: 131, at: post(50, 50), role: Role::Yard },
        ];
        f.aux_production.theater = Some(theater::Frame { at: 1, contacts_complete: true,
            fighters_complete: true, contacts: vec![], cores, ..Default::default() });
        let free: Vec<&Unit> = units.iter().collect();
        let movable = free.clone();
        let eligible: BTreeSet<ActorId> = units.iter().map(|u| u.id).collect();
        let mut board = Board::default();
        {
            let front = f.front.as_ref().unwrap();
            board.update(&f, front, 1, false, &free, &movable, &eligible, &BTreeMap::new(), None, None);
        }
        // Contact 92 threatens the refinery (asset) and is 5 cells from it;
        // contact 91 is closer to a base (3) but near neither refinery nor yard.
        let first: Vec<i64> = board.assignments.values().map(|a| a.target.handle).collect();
        assert_eq!(first, vec![92]);
        // Negative: without a current strategic frame the income positions are
        // unproven, so the established base-distance order (contact 91) stays.
        f.aux_production.theater = None;
        let front = f.front.as_ref().unwrap();
        board.update(&f, front, 1, false, &free, &movable, &eligible, &BTreeMap::new(), None, None);
        let fallback: Vec<i64> = board.assignments.values().map(|a| a.target.handle).collect();
        assert_eq!(fallback, vec![91]);
    }

    #[test]
    fn synchronized_advance_requires_three_members_and_an_advancing_wave() {
        let target = Target { handle: 90, ty: 990 };
        let members = BTreeMap::from([(actor(20), 70i64), (actor(21), 70), (actor(22), 70)]);
        let joined: BTreeMap<ActorId, Tick> = members.keys().map(|&id| (id, 1)).collect();
        let wave = |phase: Phase| Wave { target, members: members.clone(), joined: joined.clone(),
            started: 1, desired: 3, confirmed_losses: 0, replacements: 0, anchor: (20, 10), phase,
            until: 1800, progress_at: 1, best: BTreeMap::new(), target_hp: 200, initial_hp: 200,
            minimum: 3, cleanup: false, owner: None };
        let mut board = Board::default();
        board.waves.push(wave(Phase::Advance));
        assert!(board.synchronized_advance(actor(20), 90));
        assert!(!board.synchronized_advance(actor(99), 90));
        assert!(!board.synchronized_advance(actor(20), 91));
        board.waves.clear();
        board.waves.push(wave(Phase::Muster));
        assert!(!board.synchronized_advance(actor(20), 90));
        let small = BTreeMap::from([(actor(20), 70i64), (actor(21), 70)]);
        let small_joined: BTreeMap<ActorId, Tick> = small.keys().map(|&id| (id, 1)).collect();
        board.waves.clear();
        board.waves.push(Wave { members: small, joined: small_joined, ..wave(Phase::Advance) });
        assert!(!board.synchronized_advance(actor(20), 90));
    }
    #[test]
    fn theater_garrison_extends_peacetime_reserve_between_raids(){
        let units:Vec<_>=(20..40).map(|i|unit(i,(2+(i-20) as u16%3) as u16,10)).collect();
        let f=snapshot(&units,vec![],vec![(1,10),(1,50)],1);
        let free:Vec<&Unit>=units.iter().collect();
        let movable=free.clone();
        let eligible:BTreeSet<ActorId>=units.iter().map(|u|u.id).collect();
        let directive=Directive{at:1,phase:crate::ra2::l0::campaign_policy::Phase::Contain,
            mode:Mode::Stage,targets:vec![],owners:BTreeMap::new(),size:10,minimum:7};
        let mut board=Board::default();
        let front=f.front.as_ref().unwrap();
        board.update(&f,front,1,false,&free,&movable,&eligible,&BTreeMap::new(),None,Some(&directive));
        // peacetime standing garrison(20)=7; only 2 units near the first home
        // were reserved by the legacy floor, and the second home is empty.
        assert_eq!(crate::ra2::l0::doctrine_policy::standing_garrison(20),7);
        assert_eq!(board.reserve.len(),7,"real garrison reserve extends to standing_garrison");
        // Without a strategic directive the legacy M05 two-reserve fixture stays.
        let mut legacy=Board::default();
        let front=f.front.as_ref().unwrap();
        legacy.update(&f,front,1,false,&free,&movable,&eligible,&BTreeMap::new(),None,None);
        assert_eq!(legacy.reserve.len(),2);
    }

    #[test]
    fn board_wave_membership_is_team_org_owned_and_pauses_resumes_on_incomplete_front(){
        let mut units=vec![unit(20,2,10),unit(21,3,10)];
        for i in 0..10u16{units.push(unit(22+i64::from(i),20+i,10));}
        let mut f=snapshot(&units,vec![contact(90,60,10,true)],vec![(1,10)],1);
        let free:Vec<&Unit>=units.iter().collect();
        let movable=free.clone();
        let eligible:BTreeSet<ActorId>=units.iter().map(|u|u.id).collect();
        let mut board=Board::default();
        {
            let front=f.front.as_ref().unwrap();
            board.update(&f,front,1,false,&free,&movable,&eligible,&BTreeMap::new(),None,None);
        }
        assert_eq!(board.waves.len(),1);
        let target=board.waves[0].target;
        let team=board.wave_team(target).expect("wave team assembled");
        let before=board.organization().get(team).expect("TeamOrg owns wave").clone();
        let expected_members:BTreeSet<ActorId>=board.waves[0].members.keys().copied().collect();
        assert_eq!(before.state,TeamState::Active);
        assert_eq!(before.members,expected_members);
        assert_eq!(before.deadline,board.waves[0].until);
        assert_eq!(before.epoch,1);
        for &actor in &expected_members{
            assert_eq!(board.organization().owner(actor),Some(team));
        }
        // Partial front temporarily pauses the exact team without rewriting membership.
        f.front.as_mut().unwrap().complete=false;
        f.now=2;f.stamp.tick=2;f.stamp.revision=2;
        {
            let front=f.front.as_ref().unwrap();
            board.update(&f,front,2,false,&free,&movable,&eligible,&BTreeMap::new(),None,None);
        }
        assert_eq!(board.organization().get(team).unwrap().state,TeamState::Paused);
        assert_eq!(board.wave_team(target),Some(team));
        assert_eq!(board.organization().get(team).unwrap().members,expected_members);
        // Complete front resumes the same TeamId and membership derives from TeamOrg.
        f.front.as_mut().unwrap().complete=true;
        f.now=3;f.stamp.tick=3;f.stamp.revision=3;
        {
            let front=f.front.as_ref().unwrap();
            board.update(&f,front,3,false,&free,&movable,&eligible,&BTreeMap::new(),None,None);
        }
        assert_eq!(board.organization().get(team).unwrap().state,TeamState::Active);
        assert_eq!(board.wave_team(target),Some(team));
        let current:BTreeSet<ActorId>=board.waves[0].members.keys().copied().collect();
        assert_eq!(current,board.organization().get(team).unwrap().members);
    }
    #[test]
    fn board_loss_vacancy_refill_is_written_through_team_org_fill_vacancy(){
        let mut units=vec![unit(20,2,10),unit(21,3,10)];
        for i in 0..10u16{units.push(unit(22+i64::from(i),20+i,10));}
        units.push(unit(40,24,10));
        units.push(unit(41,25,10));
        let f=snapshot(&units,vec![contact(90,60,10,true)],vec![(1,10)],1);
        let free:Vec<&Unit>=units.iter().collect();
        let movable=free.clone();
        let eligible:BTreeSet<ActorId>=units.iter().map(|u|u.id).collect();
        let directive=Directive{at:1,phase:crate::ra2::l0::campaign_policy::Phase::Contain,
            mode:Mode::Stage,targets:vec![(90,990)],owners:BTreeMap::new(),size:10,minimum:6};
        let mut board=Board::default();
        {
            let front=f.front.as_ref().unwrap();
            board.update(&f,front,1,false,&free,&movable,&eligible,&BTreeMap::new(),None,Some(&directive));
        }
        assert_eq!(board.waves.len(),1);
        assert!(matches!(board.waves[0].phase,Phase::Muster));
        let target=board.waves[0].target;
        let team=board.wave_team(target).expect("wave team assembled");
        let initial_members:BTreeSet<ActorId>=board.waves[0].members.keys().copied().collect();
        assert_eq!(initial_members.len(),10);
        let lost=*initial_members.iter().next().unwrap();
        assert!(board.record_loss(2,lost.native));
        let remaining_units:Vec<Unit>=units.iter().filter(|u|u.id!=lost).cloned().collect();
        let f2=snapshot(&remaining_units,vec![contact(90,60,10,true)],vec![(1,10)],3);
        let free2:Vec<&Unit>=remaining_units.iter().collect();
        let movable2=free2.clone();
        let eligible2:BTreeSet<ActorId>=remaining_units.iter().map(|u|u.id).collect();
        {
            let front=f2.front.as_ref().unwrap();
            board.update(&f2,front,3,false,&free2,&movable2,&eligible2,&BTreeMap::new(),None,Some(&directive));
        }
        assert_eq!(board.waves.len(),1);
        let wave=&board.waves[0];
        assert_eq!(wave.confirmed_losses,1);
        assert_eq!(wave.replacements,1);
        assert_eq!(wave.members.len(),10);
        assert!(!wave.members.contains_key(&lost));
        let org_team=board.organization().get(team).expect("same team keeps the live slot");
        assert_eq!(org_team.members,wave.members.keys().copied().collect::<BTreeSet<_>>());
        assert_eq!(board.organization().owner(lost),None);
        let replacement=wave.members.keys().copied()
            .find(|id|!initial_members.contains(id)).expect("TeamOrg filled vacancy");
        assert_eq!(board.organization().owner(replacement),Some(team));
        assert!(board.organization().events().any(|event|
            event.kind==crate::core::TeamEventKind::MemberAdded&&event.actor==Some(replacement)));
    }
    #[test]
    fn board_raid_disbands_wave_teams_and_releases_owners(){
        let mut units=vec![unit(20,2,10),unit(21,3,10)];
        for i in 0..10u16{units.push(unit(22+i64::from(i),20+i,10));}
        let f=snapshot(&units,vec![contact(90,60,10,true)],vec![(1,10)],1);
        let free:Vec<&Unit>=units.iter().collect();
        let movable=free.clone();
        let eligible:BTreeSet<ActorId>=units.iter().map(|u|u.id).collect();
        let mut board=Board::default();
        {
            let front=f.front.as_ref().unwrap();
            board.update(&f,front,1,false,&free,&movable,&eligible,&BTreeMap::new(),None,None);
        }
        assert_eq!(board.waves.len(),1);
        let target=board.waves[0].target;
        let team=board.wave_team(target).expect("wave team assembled");
        let members:BTreeSet<ActorId>=board.organization().get(team).unwrap().members.clone();
        let f2=snapshot(&units,vec![contact(91,12,10,false)],vec![(1,10)],2);
        let free2:Vec<&Unit>=units.iter().collect();
        let movable2=free2.clone();
        {
            let front=f2.front.as_ref().unwrap();
            board.update(&f2,front,2,false,&free2,&movable2,&eligible,&BTreeMap::new(),None,None);
        }
        assert!(board.raided);
        assert!(board.waves.is_empty());
        assert_eq!(board.wave_team(target),None);
        assert_eq!(board.organization().get(team).unwrap().state,TeamState::Disbanded);
        assert_eq!(board.organization().active_teams(),0);
        for actor in members{
            assert_eq!(board.organization().owner(actor),None);
        }
    }
    #[test]
    fn intel_candidates_prioritize_unknown_over_explored_and_keep_existing_gates(){
        use crate::ra2::runtime::front::intel::intel_board::{ReconCandidate,ReconTier};
        use crate::ra2::l0::intelligence_policy::TileKnowledge as FieldKnowledge;
        use crate::ra2::l0::recon_policy::Purpose;
        let units=vec![unit(20,3,10),unit(21,4,10),unit(22,5,10),unit(23,6,10),unit(24,7,10),unit(25,8,10)];
        let f=snapshot(&units,vec![],vec![(1,10)],1);
        let front=f.front.as_ref().unwrap();
        let eligible:BTreeSet<ActorId>=units.iter().map(|u|u.id).collect();
        let mut board=Board::default();
        let explored=ReconCandidate{destination:(41,41),purpose:Purpose::Frontier,utility:100,
            knowledge:FieldKnowledge::Explored,tier:ReconTier::Explored};
        let unknown=ReconCandidate{destination:(40,40),purpose:Purpose::Frontier,utility:50,
            knowledge:FieldKnowledge::Unknown,tier:ReconTier::Unknown};
        board.offer_intel_candidates(&[explored,unknown]);
        let free:Vec<&Unit>=units.iter().collect();
        board.update_recon(front,1,false,&free,&eligible);
        assert!(board.intel_candidates.is_empty(),"offered candidates consumed once per update");
        let chosen:Vec<Post>=board.recon.values().map(|r|r.post).collect();
        assert_eq!(chosen.len(),1,"six idle units give one bounded scout slot");
        assert_eq!(chosen[0].xy,(40,40),"Unknown tier ranks before Explored");
        // Existing blocked/coverage/base24 gate still rejects an otherwise preferred intel goal.
        board.recon.clear();
        board.recon_blocked.insert(cell(40,40),100);
        let explored=ReconCandidate{destination:(41,41),purpose:Purpose::Frontier,utility:100,
            knowledge:FieldKnowledge::Explored,tier:ReconTier::Explored};
        board.offer_intel_candidates(&[explored]);
        board.update_recon(front,2,false,&free,&eligible);
        assert!(board.recon.values().all(|r|r.post.xy!=(40,40)),"blocked intel cell never selected");
        assert_eq!(board.recon.values().next().map(|r|r.post.xy),Some((41,41)));
    }
}
