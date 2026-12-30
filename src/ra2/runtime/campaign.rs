//! M15: visibility-limited strategic memory and land campaign discipline.
//! A region or remembered contact is never a target authorization. The
//! existing formation and engagement board consumes only fresh Front contacts.
use super::{HostSnapshot, Role, Runtime, front::{Contact as LandContact, rotation::Post}, mobility::{Contact, TargetDomain}};
use crate::{core::{ActorId,Domain,Tick},ra2::{CellKey,l0::{campaign_policy::{Campaign,Phase,Picture},
    convergence_policy::{self,FrontReview},plan_policy::BuildPlanItem as Item,
    recon_policy}}};
use std::collections::{BTreeMap,BTreeSet};

const MEMORY_LIMIT:usize=192;
const MAX_MARKS:usize=256;
const STATIC_AGE:Tick=5400;
const MOBILE_AGE:Tick=900;
const AIR_AGE:Tick=450;
const FORCE_AGE:Tick=300;
const CLEANUP_DWELL:Tick=180;
const REGION:u16=24;
const RECHECK_AGE:Tick=1200;
const MAX_RECHECK:usize=64;
#[derive(Clone,Copy)]
struct Recheck{post:Post,source_seen:Tick,checked:Tick}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Kind { Production, StaticThreat, Miner, Passive, Combat, Unknown }
impl Kind {
    fn soft(self)->bool{matches!(self,Self::Miner|Self::Passive)}
    fn priority(self)->u8{match self{Self::Production=>0,Self::Passive=>1,Self::Miner=>2,Self::StaticThreat=>3,Self::Combat=>4,Self::Unknown=>5}}
    fn weight(self)->u32{match self{Self::StaticThreat|Self::Unknown=>4,Self::Combat=>2,Self::Production=>1,_=>0}}
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Sight{
    pub contact:Contact,
    // Player-projected owner (including disguise semantics), not hidden owner.
    pub owner:i64,
    pub kind:Kind,
}
impl Sight{
    fn age(self)->Tick{if self.contact.building{STATIC_AGE}else if self.contact.domain==TargetDomain::Air{AIR_AGE}else{MOBILE_AGE}}
    fn key(self)->(i64,i64){(self.contact.id,self.contact.ty)}
    fn matches(self,c:LandContact)->bool{
        self.contact.domain==TargetDomain::Land&&self.contact.id==c.target&&self.contact.ty==c.ty
            &&self.contact.at.cell==c.cell&&self.contact.at.xy==c.xy&&self.contact.hp==c.hp&&self.contact.building==c.building
    }
}
#[derive(Clone,Debug,Default)]
pub struct Frame{
    pub at:Tick,
    /// Complete current visible list, not complete enemy census.
    pub complete:bool,
    pub sightings:Vec<Sight>,
}
#[derive(Clone,Copy,Debug,Default,PartialEq,Eq)]
pub struct Region{
    /// Positive contacts in the latest review; never a declaration of control.
    pub visible:u32,
    pub hostile_assets:u32,
    pub memory_pressure:u32,
    pub own_core:u32,
    pub last_checked:Option<Tick>,
}
impl Region{
    pub fn caution(self)->u32{self.memory_pressure}
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Mode{Hold,Stage,Commit,Cleanup}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct Directive{
    pub at:Tick,pub phase:Phase,pub mode:Mode,
    /// Ordered, current typed targets only. Cleanup may include a mobile miner.
    pub targets:Vec<(i64,i64)>,
    pub owners:BTreeMap<(i64,i64),i64>,
    pub size:usize,pub minimum:usize,
}
impl Directive {
    fn hold(at:Tick,phase:Phase)->Self{Self{at,phase,mode:Mode::Hold,targets:vec![],owners:BTreeMap::new(),size:0,minimum:0}}
    pub fn owner(&self,c:LandContact)->Option<i64>{self.owners.get(&(c.target,c.ty)).copied()}
    pub fn rank(&self,c:LandContact)->Option<usize>{self.targets.iter().position(|&key|key==(c.target,c.ty))}
    pub fn launch(&self)->bool{matches!(self.mode,Mode::Stage|Mode::Commit|Mode::Cleanup)}
    pub fn advance(&self)->bool{matches!(self.mode,Mode::Commit|Mode::Cleanup)}
}
#[derive(Clone,Copy)]
struct Memory { sight:Sight, seen:Tick }
impl Memory{
    fn pressure(self,now:Tick)->u32{
        let age=now.saturating_sub(self.seen);
        let life=self.sight.age();
        // Linear integer decay, positive until expiry for a known threat.
        ((u64::from(self.sight.kind.weight())*(life.saturating_sub(age))).div_ceil(life)) as u32
    }
}
fn distance(a:(u16,u16),b:(u16,u16))->u16{a.0.abs_diff(b.0).max(a.1.abs_diff(b.1))}
pub(super) fn region(at:(u16,u16))->(u16,u16){(at.0/REGION,at.1/REGION)}
/// Merge only nearby core anchors (do not count every building as a separate base).
pub(super) fn homes(points:&[(u16,u16)])->Vec<(u16,u16)>{
    let mut points=points.to_vec();points.sort_unstable();points.dedup();
    let mut homes=vec![];
    for p in points{if homes.iter().all(|&h|distance(h,p)>18){homes.push(p);}}
    homes
}
#[derive(Default)]
pub(super) struct State{
    enabled:bool,
    memory:BTreeMap<i64,Memory>,
    marks:BTreeMap<CellKey,(Tick,(u16,u16))>,
    production_seen:BTreeMap<i64,Tick>,
    rechecks:BTreeMap<CellKey,Recheck>,
    regions:BTreeMap<(u16,u16),Region>,
    campaign:Campaign,
    force_at:Option<Tick>,
    cohort:Vec<(ActorId,i64)>,
    cleanup:Option<((i64,i64,i64),Tick,Tick)>,
    directive:Option<Directive>,
    last:Option<Tick>,
    /// Stalled-front evidence for the current primary building target.
    front_review:FrontReview,
    /// Next tick whose available campaign frame samples the front review.
    review_due:Tick,
    /// W06-3: persistent native recon Director for visible enemy-building
    /// sites and hidden-site revisit proposals. It never authorizes a command;
    /// host/front validates current coordinate visibility before scouting.
    recon:recon_policy::Director,
    /// Post (including real CellKey) for each Director visible site cell.
    recon_posts:BTreeMap<(u16,u16),Post>,
    /// Coordinates positively seen in the current campaign frame/marks.
    recon_visible:BTreeSet<(u16,u16)>,
}
/// W06-2 visible/own battery evidence: current positively visible land
/// buildings near the primary objective whose host-projected Kind is armed
/// (`StaticThreat`) or an unmodeled armed building (`Unknown`). This replaces
/// the stale memory proxy for `Picture.live_batteries`; operational/powered
/// state, base-defense role and rule weapon reach >=7 are still missing Host
/// facts (HOOK W06-2), so the count is conservative demand-side evidence and
/// never authorizes an attack or a standoff claim. Passive/miner/far/out-of-
/// sight sightings are excluded; stale memory is not counted as live.
fn visible_live_battery_risk(objective:Option<&Sight>,sightings:&[Sight])->usize{
    let Some(objective)=objective else{return 0;};
    if objective.contact.domain!=TargetDomain::Land||!objective.contact.building{return 0;}
    sightings.iter().filter(|s|s.contact.building&&s.contact.domain==TargetDomain::Land
        &&matches!(s.kind,Kind::StaticThreat|Kind::Unknown)
        &&distance(s.contact.at.xy,objective.contact.at.xy)<=28).count()
}
/// Map Host's static Kind classification to native recon site interest. This
/// is an observation priority hint only, never an order or a target claim.
fn recon_interest(kind:Kind)->recon_policy::Interest{
    match kind{
        Kind::Production=>recon_policy::Interest::Factory,
        Kind::StaticThreat=>recon_policy::Interest::Other,
        Kind::Combat=>recon_policy::Interest::Mobile,
        _=>recon_policy::Interest::Other,
    }
}
impl State{
    fn review_facts(s:Sight)->convergence_policy::LocalEnemyFacts{
        convergence_policy::LocalEnemyFacts{
            entity:u64::try_from(s.contact.id).unwrap_or(0),
            cell:s.contact.at.xy,
            is_building:s.contact.building,
            spawned:false,engineer:false,agent:false,
            weapon_range_cells:0,mind_control_reach:false,
        }
    }
    /// Native `defer_failed_charge`: repeated low-progress wave failures
    /// on a still-visible front ask target ordering to prefer another line.
    pub(super) fn defer_failed_charge(&mut self,now:Tick,lane:u64,cell:(u16,u16)){
        self.front_review.defer_failed_charge(now,lane,cell);
    }
    fn expire(&mut self,f:&HostSnapshot){
        self.memory.retain(|raw,m|f.now>=m.seen&&f.now-m.seen<m.sight.age()&&!f.own_handles.contains(raw));
        self.production_seen.retain(|_,t|f.now>=*t&&f.now-*t<STATIC_AGE);
        self.rechecks.retain(|_,s|f.now>=s.source_seen&&f.now-s.source_seen<STATIC_AGE);
        self.marks.retain(|_,(t,_)|f.now>=*t&&f.now-*t<STATIC_AGE);
    }
    fn pressure_near(&self,at:(u16,u16),now:Tick)->u32{
        self.memory.values().filter(|m|distance(m.sight.contact.at.xy,at)<=REGION)
            .fold(0u32,|n,m|n.saturating_add(m.pressure(now)))
    }
    fn observe_memory(&mut self,f:&HostSnapshot,frame:&Frame,complete:bool){
        let present=frame.sightings.iter().map(|s|s.contact.id).collect::<BTreeSet<_>>();
        // M19 joins exact current shared sight with the complete visible
        // contact list. Missing contact is only a local origin recheck.
        let shared=f.aux_production.long_game.as_ref().filter(|g|g.at==f.now)
            .map_or(&[][..],|g|g.sight.as_slice());
        let mut checked:BTreeSet<_>=shared.iter().take(48).map(|p|p.cell).collect();
        if let Some(front)=&f.front{checked.extend(front.scout_seen.iter().copied());}
        for &p in shared.iter().take(48).filter(|p|p.cell.0!=0){
            self.marks.insert(p.cell,(f.now,p.xy));
        }
        if complete{
            for m in self.memory.values().filter(|m|m.sight.contact.building
                &&matches!(m.sight.kind,Kind::Production|Kind::StaticThreat)
                &&!present.contains(&m.sight.contact.id)&&checked.contains(&m.sight.contact.at.cell)){
                let post=m.sight.contact.at;
                self.rechecks.insert(post.cell,Recheck{post,source_seen:m.seen,checked:f.now});
            }
            for s in self.rechecks.values_mut().filter(|s|checked.contains(&s.post.cell)){s.checked=f.now;}
        }

        if let Some(front)=&f.front{
            // Only a positive sight-gated Obstructed read counts as checking
            // a cell. A missing target in fog or a partial scan proves nothing.
            for &cell in &front.scout_seen{
                let xy=front.points.iter().find(|(c,_)|*c==cell).map(|(_,xy)|*xy)
                    .or_else(||self.memory.values().find(|m|m.sight.contact.at.cell==cell).map(|m|m.sight.contact.at.xy));
                if let Some(xy)=xy{self.marks.insert(cell,(f.now,xy));}
            }
            if complete{
                self.memory.retain(|raw,m|!m.sight.contact.building||present.contains(raw)||!front.scout_seen.contains(&m.sight.contact.at.cell));
                // A rechecked origin no longer has this visible contact; no kill credit.
            }
        }
        if complete{
            self.memory.retain(|raw,m|!m.sight.contact.building||present.contains(raw)
                ||!shared.iter().take(48).any(|p|*p==m.sight.contact.at));
        }
        while self.rechecks.len()>MAX_RECHECK{
            let Some(cell)=self.rechecks.iter().min_by_key(|(c,s)|(s.source_seen,**c)).map(|(c,_)|*c)else{break;};
            self.rechecks.remove(&cell);
        }
        for &s in &frame.sightings{
            if s.contact.building{self.rechecks.remove(&s.contact.at.cell);}
            if s.kind==Kind::Production{self.production_seen.insert(s.owner,f.now);}
            self.memory.insert(s.contact.id,Memory{sight:s,seen:f.now});
        }
        while self.memory.len()>MEMORY_LIMIT{
            let Some(raw)=self.memory.iter().min_by_key(|(raw,m)|(m.seen,m.sight.contact.building,**raw)).map(|(raw,_)|*raw)else{break;};
            self.memory.remove(&raw);
        }
        while self.marks.len()>MAX_MARKS{
            let Some(cell)=self.marks.iter().min_by_key(|(c,(t,_))|(*t,**c)).map(|(c,_)|*c)else{break;};
            self.marks.remove(&cell);
        }
        // House memory is bounded independently of object memory.
        while self.production_seen.len()>32{
            let Some(owner)=self.production_seen.iter().min_by_key(|(id,t)|(**t,**id)).map(|(id,_)|*id)else{break;};
            self.production_seen.remove(&owner);
        }
    }
    fn rebuild_regions(&mut self,f:&HostSnapshot,frame:Option<&Frame>){
        self.regions.clear();
        for m in self.memory.values(){
            let r=self.regions.entry(region(m.sight.contact.at.xy)).or_default();
            r.memory_pressure=r.memory_pressure.saturating_add(m.pressure(f.now));
            if m.sight.contact.building{r.hostile_assets=r.hostile_assets.saturating_add(1);}
        }
        if let Some(frame)=frame{for s in &frame.sightings{
            self.regions.entry(region(s.contact.at.xy)).or_default().visible+=1;
        }}
        for &(at,xy) in self.marks.values(){
            let r=self.regions.entry(region(xy)).or_default();
            r.last_checked=Some(r.last_checked.map_or(at,|old|old.max(at)));
        }
        if let Some(t)=&f.aux_production.theater{
            for c in t.cores.iter().filter(|c|c.live(f)){self.regions.entry(region(c.at.xy)).or_default().own_core+=1;}
        }
    }
    pub(super) fn observe(&mut self,f:&HostSnapshot,protect:bool,refitting:bool){
        if !f.autonomous{return;}
        if f.aux_production.campaign.is_none()&&!self.enabled{return;} // compatibility for older offline fixtures
        self.enabled=true;
        if self.last.is_some_and(|t|f.now<=t){return;}
        self.last=Some(f.now);
        self.expire(f);
        self.directive=Some(Directive::hold(f.now,self.campaign.phase()));
        let economy=f.assets.iter().any(|a|a.ready&&a.role==Role::Yard)
            &&f.assets.iter().any(|a|a.ready&&a.role==Role::Building(Item::Refinery))
            &&f.assets.iter().any(|a|a.role==Role::Truck);
        let Some(frame)=f.aux_production.campaign.as_ref().filter(|x|x.at==f.now&&f.stamp.tick==f.now&&f.own_pages>0)else{
            if protect||!economy{self.reset(f.now);}
            if self.cleanup.is_some_and(|(_,_,last)|f.now.saturating_sub(last)>150){self.cleanup=None;}
            self.rebuild_regions(f,None);return;
        };
        let Some(theater)=f.aux_production.theater.as_ref().filter(|t|t.at==f.now)else{
            self.cleanup=None;self.rebuild_regions(f,None);return;
        };
        // Reject fabricated, stale or contradictory metadata rather than
        // learning a raw id which was not positively visible this callback.
        if frame.sightings.len()>48||frame.sightings.iter().map(|s|s.contact.id).collect::<BTreeSet<_>>().len()!=frame.sightings.len()
            ||frame.sightings.iter().any(|s|s.owner==0||s.contact.id==0||s.contact.ty==0||s.contact.hp<=0
                ||s.contact.at.cell.0==0||f.own_handles.contains(&s.contact.id)||!theater.contacts.contains(&s.contact)){
            self.cleanup=None;self.rebuild_regions(f,None);return;
        }
        let complete=frame.complete&&theater.contacts_complete&&frame.sightings.len()==theater.contacts.len();
        self.observe_memory(f,frame,complete);
        self.rebuild_regions(f,Some(frame));
        // W06-3: feed only validated current visible enemy buildings into the
        // native Director. Resolution passes run only on complete frames and
        // the native survey cadence; hidden cells are never treated disproved.
        let visible_sites:Vec<_>=frame.sightings.iter().filter_map(|s|{
            if !s.contact.building||s.contact.id<=0||s.contact.ty<=0{return None;}
            let entity=u64::try_from(s.contact.id).ok()?;
            if self.recon_posts.len()<256||self.recon_posts.contains_key(&s.contact.at.xy){
                self.recon_posts.insert(s.contact.at.xy,s.contact.at);
            }
            Some(recon_policy::VisibleSite{entity,cell:s.contact.at.xy,
                interest:recon_interest(s.kind),hostile:true})
        }).collect();
        self.recon_visible=frame.sightings.iter().map(|s|s.contact.at.xy).collect();
        for &(t,xy) in self.marks.values(){if t==f.now{self.recon_visible.insert(xy);}}
        if complete&&self.recon.survey_due(f.now){
            let resolutions:Vec<_>=self.recon.sites().iter().filter_map(|(&entity,site)|{
                let id=i64::try_from(entity).ok();
                let owned=id.is_some_and(|id|f.own_handles.contains(&id));
                let present=id.is_some_and(|id|frame.sightings.iter().any(|s|
                    s.contact.id==id&&s.contact.at.xy==site.cell));
                let cell_visible=self.recon_visible.contains(&site.cell);
                Some(recon_policy::SiteResolution{entity,owned,cell_visible,present,
                    keep_expired_mobile:false})
            }).collect();
            self.recon.observe_sites(f.now,&visible_sites,Some(&resolutions));
        }else{
            self.recon.observe_sites(f.now,&visible_sites,None);
        }
        // Native convergence.rs: a current passive enemy miner is not a base
        // alarm. Only this frame's positive Kind classification may exempt it.
        let passive=|c:Contact|frame.sightings.iter().any(|s|s.contact.id==c.id&&s.contact.ty==c.ty
            &&s.contact.at==c.at&&s.contact.hp==c.hp&&!s.contact.building
            &&matches!(s.kind,Kind::Miner|Kind::Passive));
        let raided=theater.defense_filtered(&passive).is_some();
        let emergency=protect||!economy||raided;
        if emergency{self.reset(f.now);return;}
        if !complete{self.cleanup=None;return;}
        let recent=self.memory.values().any(|m|f.now.saturating_sub(m.seen)<=1800);
        let core_points=theater.cores.iter().filter(|c|c.live(f)).map(|c|c.at.xy).collect::<Vec<_>>();
        let homes=homes(&core_points);
        if homes.is_empty(){self.reset(f.now);return;}
        if self.force_at.is_some_and(|t|f.now.saturating_sub(t)>FORCE_AGE){self.campaign=Campaign::default();self.force_at=None;self.cohort.clear();}
        let known_force=theater.force().is_some()
            &&theater.fighters.iter().all(|u|f.own_types.contains(&(u.id,u.ty))&&f.own_handles.contains(&u.id.native))
            &&self.cohort.iter().all(|old|!f.own_types.contains(old)||theater.fighters.iter().any(|u|(u.id,u.ty)==*old));
        if !known_force&&self.cohort.iter().any(|old|!f.own_types.contains(old)){
            // A completed own census disproves the older ready roster.
            self.reset(f.now);
            return;
        }
        if known_force{
            self.cohort=theater.fighters.iter().map(|u|(u.id,u.ty)).collect();
            let mut ready=theater.fighters.iter().filter(|u|u.domain==TargetDomain::Land&&u.hp>600
                &&f.auth.permits(u.id,Domain::Forces)).collect::<Vec<_>>();
            // Count the expedition, excluding at least two current healthy
            // idle donors for each spatially separated home cluster.
            let mut reserved=BTreeSet::new();
            for home in &homes{
                ready.sort_by_key(|u|(distance(u.at.xy,*home),u.id));
                let donors=ready.iter().filter(|u|u.idle&&distance(u.at.xy,*home)<=18&&!reserved.contains(&u.id))
                    .take(2).map(|u|u.id).collect::<Vec<_>>();
                if donors.len()<2{ready.clear();break;}
                reserved.extend(donors);
            }
            ready.retain(|u|!reserved.contains(&u.id));
            let coherent=ready.iter().map(|u|ready.iter().filter(|v|distance(u.at.xy,v.at.xy)<=20).count()).max().unwrap_or(0);
            let points=ready.iter().fold(0i32,|n,u|n.saturating_add(u.points()));
            // Conservative *risk* proxy for the policy's battery input:
            // recent static/unknown building threats near the best current
            // objective, not a read of their operational or powered status.
            let objective=frame.sightings.iter().filter(|s|s.contact.building&&s.contact.domain==TargetDomain::Land)
                .min_by_key(|s|(self.pressure_near(s.contact.at.xy,f.now),s.kind.priority(),s.contact.id));
            // W06-2: use current visible armed buildings, not remembered stale
            // sightings; exact operational/base-defense/reach facts remain a
            // Host hook (no can_standoff/advanced claim is invented).
            let live_batteries=visible_live_battery_risk(objective,&frame.sightings);
            self.campaign.update(f.now,Picture{has_known_opponent:recent,economy_works:economy,
                economy_surplus:f.cash>=7000&&f.assets.iter().filter(|a|a.role==Role::Truck).count()>=2,
                emergency:false,attack_members:ready.len(),coherent_members:coherent,attack_points:points,
                // W06-2 conservative visible battery demand; can_standoff
                // and advanced_available remain Unknown (false) without Host facts.
                live_batteries,can_standoff:false,advanced_available:false});
            self.force_at=Some(f.now);
        }
        let phase=self.campaign.phase();
        let mut d=Directive::hold(f.now,phase);
        if self.force_at.is_none_or(|t|f.now.saturating_sub(t)>FORCE_AGE){
            self.front_review.pause();
            self.cleanup=None;self.directive=Some(d);return;
        }
        let live_land=|s:&Sight|f.front.as_ref().is_none_or(|front|front.contacts.iter().any(|&c|s.matches(c)));
        let mut targets=frame.sightings.iter().copied().filter(|s|s.contact.domain==TargetDomain::Land&&s.contact.building&&live_land(s))
            .collect::<Vec<_>>();
        targets.sort_by_key(|s|(self.pressure_near(s.contact.at.xy,f.now),
            self.regions.get(&region(s.contact.at.xy)).copied().unwrap_or_default().caution(),s.kind.priority(),s.contact.id));
        // Native convergence.rs front review: sample only the current primary
        // visible building target, only while a land fighter is within 24 cells
        // and no raid alarms the base, and never during refit. The stalled gun
        // line keeps its place as the all-candidate fallback. Sampling is due
        // every OBSERVATION_PERIOD ticks against available current frames; the
        // host projects campaign frames on alternating phases, so a fixed
        // global `now % 90` gate could miss every projected frame.
        if f.now>=self.review_due{
            let primary=targets.first().copied().filter(|_|!raided&&!matches!(phase,Phase::Refit));
            if let Some(s)=primary{
                let target_id=u64::try_from(s.contact.id).unwrap_or(0);
                let nearest=theater.fighters.iter().filter(|u|u.domain==TargetDomain::Land
                        &&distance(u.at.xy,s.contact.at.xy)<=24)
                    .min_by_key(|u|(distance(u.at.xy,s.contact.at.xy),u.id))
                    .and_then(|u|u64::try_from(u.id.native).ok());
                if nearest.is_some(){
                    let hp=i32::try_from(s.contact.hp).ok();
                    self.front_review.observe_due(f.now,target_id,target_id,s.contact.at.xy,hp);
                }else{self.front_review.pause();}
            }else{self.front_review.pause();}
            self.review_due=f.now.saturating_add(convergence_policy::OBSERVATION_PERIOD);
        }
        let deferred=self.front_review.deferred(f.now);
        targets.sort_by_key(|s|(!convergence_policy::outside_deferred(Self::review_facts(*s),deferred),
            self.pressure_near(s.contact.at.xy,f.now),
            self.regions.get(&region(s.contact.at.xy)).copied().unwrap_or_default().caution(),s.kind.priority(),s.contact.id));
        d.targets=targets.iter().map(|s|s.key()).collect();
        d.owners=targets.iter().map(|s|(s.key(),s.owner)).collect();
        d.size=self.campaign.wanted().clamp(7,16);
        d.minimum=7;
        d.mode=match phase{Phase::Contain|Phase::Stockpile=>Mode::Stage,Phase::Commit=>Mode::Commit,_=>Mode::Hold};
        if d.targets.is_empty(){d.mode=Mode::Hold;}
        // Opportunistic regional cleanup, NOT a declaration that the enemy
        // has lost. Each chosen site's 24-cell ring is small, ground-only,
        // positively non-shooting and not covered by remembered pressure.
        // Unrelated visible armies further away need not paralyse a small
        // safe expedition, but cleanup cannot replace a primary staging
        // or committing wave unless the whole visible list is soft.
        let mut soft=frame.sightings.iter().copied().filter(|s|s.kind.soft()&&s.contact.domain==TargetDomain::Land&&live_land(s)
            &&self.production_seen.contains_key(&s.owner)&&self.pressure_near(s.contact.at.xy,f.now)==0
            &&frame.sightings.iter().filter(|v|distance(v.contact.at.xy,s.contact.at.xy)<=REGION).count()<=4
            &&frame.sightings.iter().filter(|v|distance(v.contact.at.xy,s.contact.at.xy)<=REGION)
                .all(|v|v.kind.soft()&&v.contact.domain==TargetDomain::Land)).collect::<Vec<_>>();
        soft.sort_by_key(|s|(s.kind.priority(),s.contact.id));
        let whole_soft=frame.sightings.len()<=4&&soft.len()==frame.sightings.len();
        if !matches!(phase,Phase::Refit)&&!soft.is_empty()&&(d.mode==Mode::Hold||whole_soft){
            let s=soft[0];let key=(s.contact.id,s.contact.ty,s.owner);
            let since=self.cleanup.filter(|(old,_,last)|*old==key&&f.now>*last&&f.now-*last<=150).map_or(f.now,|(_,since,_)|since);
            self.cleanup=Some((key,since,f.now));
            if f.now.saturating_sub(since)>=CLEANUP_DWELL{
                d.mode=Mode::Cleanup;d.targets=vec![s.key()];d.owners=BTreeMap::from([(s.key(),s.owner)]);d.size=4;d.minimum=3;
            }
        }else{self.cleanup=None;}
        if refitting{d.mode=Mode::Hold;d.targets.clear();d.owners.clear();self.cleanup=None;}
        self.directive=Some(d);
    }
    fn reset(&mut self,now:Tick){
        self.campaign=Campaign::default();self.force_at=None;self.cohort.clear();self.cleanup=None;
        self.front_review.pause();
        self.recon.disable_missions(now);
        self.recon_visible.clear();
        self.directive=Some(Directive::hold(now,Phase::Contest));
    }
    pub(super) fn directive(&self,now:Tick)->Option<Directive>{
        if !self.enabled{return None;}
        Some(self.directive.as_ref().filter(|d|d.at==now).cloned().unwrap_or_else(||Directive::hold(now,self.campaign.phase())))
    }
    fn recon_sites(&self,now:Tick)->Vec<Post>{
        let mut sites=self.memory.values().filter(|m|m.sight.contact.building&&now>=m.seen&&now-m.seen>=300)
            .map(|m|(m.seen,m.sight.contact.at)).collect::<Vec<_>>();
        sites.sort_by_key(|(seen,p)|(*seen,p.cell));
        // After a cooldown, revisit a previous production/defence coordinate
        // even if the earlier local origin was empty. No old object handle;
        // a newly visible building starts an ordinary current campaign again.
        let mut out=sites.into_iter().take(8).map(|(_,p)|p).collect::<Vec<_>>();
        let mut rechecks=self.rechecks.values().filter(|s|now>=s.checked&&now-s.checked>=RECHECK_AGE
            &&now>=s.source_seen&&now-s.source_seen<STATIC_AGE).collect::<Vec<_>>();
        rechecks.sort_by_key(|s|(s.checked,s.post.cell));
        for s in rechecks{
            if out.len()>=8{break;}
            if !out.contains(&s.post){out.push(s.post);}
        }
        // W06-3 Director live consumption: a hidden hostile building site seen
        // long enough for native revisit age (180) supplies a coordinate
        // observation objective before the older 300-tick flat memory filter.
        // Only real Posts observed this session are returned; no raw id lookup.
        let mut due:Vec<(u64,u64,Post)>=Vec::new();
        for &entity in self.recon.sites().keys(){
            let Some(site)=self.recon.sites().get(&entity)else{continue;};
            let visible=self.recon_visible.contains(&site.cell);
            let Some((cell,last_seen))=self.recon.hidden_hostile_site(entity,visible)else{continue;};
            if now<last_seen||now.saturating_sub(last_seen)<recon_policy::REVISIT_AGE{continue;}
            let Some(&post)=self.recon_posts.get(&cell)else{continue;};
            if !out.contains(&post){due.push((last_seen,entity,post));}
        }
        due.sort_by_key(|(seen,entity,p)|(*seen,*entity,p.cell));
        for (_,_,post) in due{
            if out.len()>=8{break;}
            out.push(post);
        }
        out
    }
}
impl Runtime{
    pub fn campaign_directive(&self,now:Tick)->Option<Directive>{self.campaign.directive(now)}
    pub fn campaign_regions(&self)->&BTreeMap<(u16,u16),Region>{&self.campaign.regions}
    pub fn campaign_recon_sites(&self,now:Tick)->Vec<Post>{
        let recent=self.long_game_recent(now);let peers=self.long_game_land_peers(now);
        self.campaign.recon_sites(now).into_iter().filter(|&p|
            !super::long_game::near(&recent,p)&&!super::long_game::near(&peers,p)).collect()
    }
}

/// Live wiring contracts for native `convergence.rs`: only the current
/// primary visible building, only with a fighter within 24 cells and no raid.
#[cfg(test)]
mod front_review_wiring {
    use super::*;
    use crate::core::{Authority, CommandSink, Domain, Fact, snapshot};
    use crate::ra2::{l0::plan_policy::BuildPlanItem as Item, runtime::{
        Asset, AuxiliaryLines, HostSnapshot, Line, Order, Role, Runtime,
        front::{Contact, Front, Unit, rotation::Post,
            tactical::{Incoming, Mission, NativeIntent, Pair, Ring, Slice, Victim}},
        mobility::{Contact as Enemy, TargetDomain},
        theater::{self, Core, Fighter},
    }};

    fn id(n: i64) -> ActorId { ActorId { session: 1, native: n, incarnation: n as u64 } }
    fn p(x: u16, y: u16) -> Post { Post { xy: (x, y), cell: CellKey(1 + i64::from(x) + 512 * i64::from(y)) } }
    fn sight(n: i64, x: u16, y: u16, hp: i64, kind: Kind) -> Sight {
        Sight { owner: 1000, kind, contact: Enemy { id: n, ty: 900 + n, hp, at: p(x, y), building: true, domain: TargetDomain::Land } }
    }
    fn land(c: Sight) -> Contact {
        Contact { target: c.contact.id, ty: c.contact.ty, hp: c.contact.hp,
            cell: c.contact.at.cell, xy: c.contact.at.xy, building: c.contact.building }
    }
    fn actor(n: i64, x: u16, y: u16) -> Unit {
        let at = p(x, y);
        Unit { id: id(n), ty: 70, xy: at.xy, cell: at.cell, idle: true, firing: false, target: None,
            hp: 1000, interruptible: true, posts: vec![], native: Some(NativeIntent { mission: Mission::Idle,
                target: 0, destination: 0, weapon_ready: Some(true), target_in_range: None, can_fire: None }),
            tactical: None }
    }
    fn sync_census(f: &mut HostSnapshot) {
        f.own_types = f.assets.iter().map(|a| (a.id, a.ty))
            .chain(f.front.as_ref().unwrap().units.iter().map(|u| (u.id, u.ty))).collect();
        f.own_handles = f.own_types.iter().map(|(a, _)| a.native).collect();
        f.auth.allowed = f.assets.iter().map(|a| (a.id, Domain::Production))
            .chain(f.front.as_ref().unwrap().units.iter().map(|u| (u.id, Domain::Forces))).collect();
    }
    fn snap(contacts: &[Sight]) -> HostSnapshot {
        let assets = [Role::Yard, Role::Building(Item::Power), Role::Building(Item::Barracks),
            Role::Building(Item::Refinery), Role::Building(Item::Weapons), Role::Truck]
            .into_iter().enumerate().map(|(i, role)| Asset { id: id(i as i64 + 1), ty: i as i64 + 100,
                role, cell: p(1, 10).cell, ready: true, radar: false }).collect();
        let mut units = vec![actor(20, 2, 10), actor(21, 3, 10)];
        for i in 0..11u16 { units.push(actor(22 + i64::from(i), 22 + i, 10)); }
        let mut f = HostSnapshot { native_production: None,
            stamp: snapshot::SnapshotStamp { tick: 1, revision: 1, host_generation: Fact::Unknown },
            own_handles: vec![], own_pages: 1, own_types: vec![], auxiliary: AuxiliaryLines::default(),
            native_land: None, defense: Default::default(), aux_production: Default::default(),
            autonomous: true, power: Some(100), now: 1, auth: Authority { epoch: 1, allowed: Default::default() },
            assets, offers: vec![], cash: 0, line: Line::Empty, site: None, district: None,
            front: Some(Front { points: vec![], units, bases: vec![(1, 10)], contacts: vec![],
                complete: true, scout_seen: vec![] }) };
        sync_census(&mut f);
        update(&mut f, 1, contacts);
        f
    }
    fn update(f: &mut HostSnapshot, now: Tick, contacts: &[Sight]) {
        f.now = now; f.stamp.tick = now; f.stamp.revision = now;
        let front = f.front.as_mut().unwrap();
        front.contacts = contacts.iter().copied().filter(|s| s.contact.domain == TargetDomain::Land).map(land).collect();
        front.scout_seen.clear();
        for u in &mut front.units {
            let pairs = front.contacts.iter().copied().map(|c| Pair { engaged_by_target: false,
                victim: Victim { contact: c, ty: c.ty }, hp: c.hp,
                answer: Some(Ring { minimum: 0, maximum: 4 * 256, volley: 50_000, rate90: 50_000 }),
                incoming: Incoming::None, shooting_me: false }).collect();
            u.tactical = Some(Slice { observed_at: now, origin: u.cell, single_weapon: true,
                hazards_complete: true, pairs, extra_threats: vec![],
                posts: vec![p(u.xy.0 + 4, u.xy.1), p(u.xy.0.saturating_sub(4), u.xy.1)] });
        }
        let fighters = front.units.iter().map(|u| Fighter { id: u.id, ty: u.ty,
            at: Post { cell: u.cell, xy: u.xy }, domain: TargetDomain::Land, hp: u.hp, cost: 600,
            strength: 600, idle: u.idle, attacking: false }).collect();
        let cores = f.assets.iter()
            .filter(|a| matches!(a.role, Role::Yard | Role::Building(Item::Refinery | Item::Weapons)))
            .map(|a| Core { id: a.id, ty: a.ty, at: Post { cell: a.cell, xy: (1, 10) }, role: a.role }).collect();
        f.aux_production.theater = Some(theater::Frame { at: now, contacts_complete: true,
            fighters_complete: true, contacts: contacts.iter().map(|s| s.contact).collect(), cores, fighters,
            ..Default::default() });
        f.aux_production.campaign = Some(Frame { at: now, complete: true, sightings: contacts.to_vec() });
    }
    #[derive(Default)]
    struct Sink(Vec<(ActorId, Order)>);
    impl CommandSink<Order> for Sink { fn submit(&mut self, id: ActorId, action: &Order) -> bool { self.0.push((id, *action)); true } }

    #[test]
    fn stalled_primary_front_defers_behind_a_ready_alternative() {
        let a = sight(90, 20, 10, 200, Kind::Production);
        let b = sight(91, 60, 10, 200, Kind::Production);
        let mut f = snap(&[a, b]);
        let mut r = Runtime::new(1, 1, 1);
        let mut s = Sink::default();
        r.advance(&f, &mut s);
        assert_eq!(r.campaign_directive(1).unwrap().targets, vec![(90, 990), (91, 991)]);
        for now in (90..=1170).step_by(90) {
            update(&mut f, now, &[a, b]);
            r.advance(&f, &mut s);
            let targets = r.campaign_directive(now).unwrap().targets;
            if now < 1170 {
                assert_eq!(targets[0], (90, 990), "tick {now}");
            } else {
                // 1080 continuous frames without meaningful damage deprioritize
                // the stalled line while keeping it as the all-candidate fallback.
                assert_eq!(targets, vec![(91, 991), (90, 990)]);
            }
        }
    }

    #[test]
    fn meaningful_damage_and_observation_gaps_reset_the_front_clock() {
        let a = sight(90, 20, 10, 200, Kind::Production);
        let damaged = sight(90, 20, 10, 180, Kind::Production);
        let b = sight(91, 60, 10, 200, Kind::Production);
        let mut f = snap(&[a, b]);
        let mut r = Runtime::new(1, 1, 1);
        let mut s = Sink::default();
        r.advance(&f, &mut s);
        for now in (90..=1170).step_by(90) {
            let current = if now >= 810 { damaged } else { a };
            update(&mut f, now, &[current, b]);
            r.advance(&f, &mut s);
            assert_eq!(r.campaign_directive(now).unwrap().targets[0], (90, 990), "tick {now}");
        }
        // A gap longer than SAMPLE_GAP_LIMIT restarts the continuous sample.
        let mut f = snap(&[a, b]);
        let mut r = Runtime::new(1, 1, 1);
        let mut s = Sink::default();
        r.advance(&f, &mut s);
        for now in [90u64, 180, 450, 540, 630, 720, 810, 900, 990, 1080, 1170] {
            update(&mut f, now, &[a, b]);
            r.advance(&f, &mut s);
            assert_eq!(r.campaign_directive(now).unwrap().targets[0], (90, 990), "tick {now}");
        }
    }

    #[test]
    fn sole_stalled_target_remains_the_all_candidate_fallback() {
        let a = sight(90, 20, 10, 200, Kind::Production);
        let mut f = snap(&[a]);
        let mut r = Runtime::new(1, 1, 1);
        let mut s = Sink::default();
        r.advance(&f, &mut s);
        for now in (90..=1170).step_by(90) {
            update(&mut f, now, &[a]);
            r.advance(&f, &mut s);
        }
        let d = r.campaign_directive(1170).unwrap();
        assert_eq!(d.targets, vec![(90, 990)]);
        assert_ne!(d.mode, Mode::Hold);
    }

    #[test]
    fn visible_armed_building_raises_battery_demand_and_stale_memory_does_not(){
        let target=sight(90,20,10,200,Kind::Production);
        let armed=sight(92,24,10,200,Kind::StaticThreat);
        let mut f=snap(&[target,armed]);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        r.advance(&f,&mut s);
        assert_eq!(r.campaign_directive(1).unwrap().size,12,
            "one current visible armed building near objective raises commitment demand from 11 to 12");
        // Removing the armed sighting clears live battery risk immediately; the
        // old memory-proxy implementation would have kept counting it for 900 ticks.
        update(&mut f,91,&[target]);
        r.advance(&f,&mut s);
        assert_eq!(r.campaign_directive(91).unwrap().size,11);
        // Passive/unarmed and distant armed sights never count as live batteries.
        let passive=sight(93,23,10,200,Kind::Passive);
        let distant=sight(94,60,10,200,Kind::StaticThreat);
        let mut f=snap(&[target,passive,distant]);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();r.advance(&f,&mut s);
        assert_eq!(r.campaign_directive(1).unwrap().size,11);
    }

    #[test]
    fn campaign_director_reports_hidden_aged_enemy_building_as_recon_site(){
        let target=sight(95,20,10,200,Kind::Production);
        let mut f=snap(&[target]);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        r.advance(&f,&mut s);
        assert!(r.campaign_recon_sites(1).is_empty());
        // Lose sight for 199 ticks: Director keeps the hidden site (absence is
        // not destruction) and returns a coordinate objective at revisit age
        // 180, before the old flat 300-tick memory filter would consider it.
        update(&mut f,200,&[]);
        r.advance(&f,&mut s);
        let sites=r.campaign_recon_sites(200);
        assert!(sites.iter().any(|p|p.xy==(20,10)),
            "hidden Director site aged >=180 supplies recon coordinate: {sites:?}");
        // Restored current sight resets last_seen; hidden-site revisit no longer fires.
        update(&mut f,201,&[target]);
        r.advance(&f,&mut s);
        assert!(r.campaign_recon_sites(201).is_empty());
    }
}
