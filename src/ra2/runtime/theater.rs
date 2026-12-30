//! M08: current local theater board, typed cross-domain priorities and
//! donor-reserved regional relief. Region labels are scheduling hints only.
use super::{HostSnapshot,Order,Report,Role,Runtime,mobility::{self as m,Contact,TargetDomain}};
use super::front::rotation::Post;
use crate::ra2::runtime::front::intel::intel_board::IntelBoardView;
use crate::{core::*,ra2::l0::{plan_policy::BuildPlanItem as Item,policy::composition_policy::core_contact_rank,strategic_board_policy::{self as board,RegionChannels,RegionTile,TileKnowledge,RegionPolicy},strategy_policy::BASE_RAID_CELLS,capture_access::{CaptureAccessFact,WallBreachInput}}};
use std::collections::{BTreeMap,BTreeSet};
use super::w15::passes;
use super::w15_runtime::{DomainCollectOptions,DomainCollectResult,DomainCommitOutcome,DomainIntent};
const RAID:u16=BASE_RAID_CELLS as u16;
const MEMORY:Tick=300;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Core {pub id:ActorId,pub ty:i64,pub at:Post,pub role:Role}
impl Core {
    pub fn important(self)->bool{matches!(self.role,Role::Yard|Role::Building(Item::Refinery|Item::Weapons))}
    pub fn live(self,f:&HostSnapshot)->bool{f.assets.iter().any(|a|a.id==self.id&&a.ty==self.ty&&a.cell==self.at.cell&&a.role==self.role&&a.ready)}
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Fighter{
    pub id:ActorId,pub ty:i64,pub at:Post,pub domain:TargetDomain,
    pub hp:u16,pub cost:i64,pub strength:i32,pub idle:bool,pub attacking:bool,
}
impl Fighter {
    /// AP022 census material points: native Strength scaled by health.
    /// Keep cost as a separate economic property; price modifiers do not
    /// change this measure of the modeled game cohort.
    pub fn points(self)->i32{
        crate::ra2::census::fight_points(self.strength,self.hp,true)
            .min(i32::MAX as u32) as i32
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Focus{pub target:Contact,pub threatened:Option<Core>}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Relief{pub actor:ActorId,pub ty:i64,pub donor:Core,pub destination:Core}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Support{
    pub actor:Fighter,pub donor:Core,pub destination:Core,pub threat:Contact,pub post:Post,
}
#[derive(Clone,Debug,Default)]
pub struct Frame{
    pub at:Tick,pub contacts_complete:bool,pub fighters_complete:bool,
    pub contacts:Vec<Contact>,pub cores:Vec<Core>,pub fighters:Vec<Fighter>,pub support:Vec<Support>,pub relief:Option<Relief>,
    /// Positive current visible enemy contacts whose native Target is one of
    /// our live core assets (lawful visible Prop::Target read in Host). Absence
    /// means no proven direct core attacker, never a hidden-target guess.
    pub core_contacts:BTreeSet<i64>,
    /// F16-b Host-projected capture access facts (Enemy + legal visible
    /// neutral capture prizes; unknown/old Host omitted/Unresolved).
    pub capture_access:Vec<CaptureAccessFact>,
    /// Future/current Host wall-breach inputs (wall/post exact visible facts).
    pub wall_breach_inputs:Vec<WallBreachInput>,
    /// Legal currently visible neutral capture-prize buildings (owner != me,
    /// visible/current, capturable, not occupiable/bridge hut). Kept separate
    /// from hostile contacts so defense/focus/region threat counts never treat
    /// neutral prizes as attackers.
    pub neutral_prizes:Vec<Contact>,
    /// True only when the bounded visible-neutral scan completed without
    /// page/budget/field/rules truncation. Default false = Unknown; neutral
    /// prizes are never used as capture targets while incomplete/old Host.
    pub neutral_prizes_complete:bool,
    /// Current Host-projected crate observations for Front crate assist
    /// (VisibleCrate Ok(true)/Ok(false) only; hidden/Err omitted).
    pub crates:Option<crate::ra2::runtime::front::crate_ops::CrateFrame>,
}
#[derive(Clone,Copy,Debug,Default,PartialEq,Eq)]
pub struct Force{pub members:usize,pub attacking:usize,pub points:i32}
fn region(p:Post)->(u16,u16){(p.xy.0/24,p.xy.1/24)}
impl Frame {
    /// Current visible capture-prize building contacts: hostile building
    /// contacts plus legal visible neutral prizes, never hidden/unknown rows.
    pub fn capture_targets(&self)->impl Iterator<Item=Contact>+'_ {
        let neutral_ok=self.neutral_prizes_complete;
        self.contacts.iter().chain(self.neutral_prizes.iter().filter(move |_|neutral_ok)).copied()
            .filter(|c|c.building&&c.hp>0&&c.id>0)
    }
    pub fn capture_target(&self,id:i64)->Option<Contact>{
        self.capture_targets().find(|c|c.id==id)
    }
    pub fn force(&self)->Option<Force>{
        if !self.fighters_complete||self.fighters.iter().any(|u|u.cost<=0||u.strength<=0||u.hp>1000||u.hp==0)
            ||self.fighters.iter().map(|u|u.id).collect::<BTreeSet<_>>().len()!=self.fighters.len(){return None;}
        Some(Force{members:self.fighters.len(),attacking:self.fighters.iter().filter(|u|u.attacking).count(),
            points:self.fighters.iter().fold(0i32,|n,u|n.saturating_add(u.points()))})
    }
    pub fn regions(&self)->board::RegionSummary{
        let mut rows=BTreeMap::<(u16,u16),RegionChannels>::new();
        for c in &self.cores{rows.entry(region(c.at)).or_default().own_asset+=1;}
        for u in &self.fighters{rows.entry(region(u.at)).or_default().friendly+=1;}
        for c in &self.contacts{
            let r=rows.entry(region(c.at)).or_default();
            if c.building{r.hostile_asset+=1;}
            else if c.domain==TargetDomain::Air{r.air+=1;}
            else if c.domain==TargetDomain::Land{r.ground+=1;}
            else{r.unresolved+=1;} // naval pressure isn't a land route proof
        }
        let tiles=rows.into_iter().map(|(cell,channels)|RegionTile{cell,channels,knowledge:TileKnowledge::Visible,ore:0}).collect::<Vec<_>>();
        board::classify_regions(&tiles)
    }
    pub fn defense(&self)->Option<Focus>{
        self.defense_filtered(&|_|false)
    }
    /// Native convergence.rs treats a currently observed passive enemy miner
    /// as an economic target, not a base alarm. The caller supplies the
    /// current Kind evidence; unclassified contacts remain threats.
    pub fn defense_filtered(&self,ignore:&dyn Fn(Contact)->bool)->Option<Focus>{
        let core_enabled=!self.core_contacts.is_empty();
        self.cores.iter().copied().filter(|c|c.important()).flat_map(|core|
            self.contacts.iter().copied().filter(move |c|c.id!=0&&c.ty!=0&&c.hp>0&&!ignore(*c)&&m::distance(c.at,core.at)<=RAID)
                .map(move |target|Focus{target,threatened:Some(core)}))
            .min_by_key(|f|{let core=f.threatened.unwrap();
                (core_contact_rank(core_enabled,self.core_contacts.contains(&f.target.id)),
                 core.role!=Role::Yard,m::distance(core.at,f.target.at),core.id,f.target.id)})
    }
    pub fn focus(&self)->Option<Focus>{
        self.focus_filtered(&|_|false)
    }
    pub fn focus_filtered(&self,ignore:&dyn Fn(Contact)->bool)->Option<Focus>{
        self.focus_filtered_with_regions(ignore,&self.regions())
    }
    /// F4 HOOK-4A: use a conservative IntelBoardView RegionSummary (Unknown/
    /// Explored/Visible 1:1 and partial/unknown Bypass downgraded) when an
    /// intel snapshot is available; callers without one fall back to regions().
    pub fn focus_filtered_with_regions(&self,ignore:&dyn Fn(Contact)->bool,
        regions:&board::RegionSummary)->Option<Focus>{
        if let Some(f)=self.defense_filtered(ignore){return Some(f);}
        if !self.contacts_complete||self.force()?.members<10{return None;}
        self.contacts.iter().copied().filter(|c|c.building&&c.hp>0&&c.ty!=0&&c.id!=0&&!ignore(*c))
            .filter_map(|c|{
                let policy=regions.regions.get(&region(c.at))?.policy;
                if matches!(policy,RegionPolicy::Hold|RegionPolicy::Contain|RegionPolicy::Scout){return None;}
                let nearby=self.fighters.iter().filter(|u|u.hp>=800&&m::distance(u.at,c.at)<=32).collect::<Vec<_>>();
                let land=nearby.iter().filter(|u|u.domain==TargetDomain::Land).count();
                if land<6||!nearby.iter().any(|u|u.domain!=TargetDomain::Land){return None;}
                Some((std::cmp::Reverse(nearby.len()),c.id,c))
            }).min_by_key(|x|(x.0,x.1)).map(|(_,_,target)|Focus{target,threatened:None})
    }
    pub fn donors(&self,destination:Core)->Vec<(Core,Fighter)>{
        if !self.contacts_complete||!self.fighters_complete{return vec![];}
        let mut out=vec![];
        for &d in &self.cores{
            if d.id==destination.id||!matches!(d.role,Role::Yard|Role::Building(Item::Weapons))
                ||!(24..=72).contains(&m::distance(d.at,destination.at))
                ||self.contacts.iter().any(|c|m::distance(c.at,d.at)<=RAID){continue;}
            let local:Vec<_>=self.fighters.iter().copied().filter(|u|u.domain==TargetDomain::Land&&u.hp>=800&&u.idle
                &&m::distance(u.at,d.at)<=12&&m::distance(u.at,destination.at)>RAID).collect();
            // Do not strip the donor: two healthy idle members remain.
            if let Some(r)=self.relief {
                if r.donor!=d||r.destination!=destination{continue;}
                let reserves=local.iter().filter(|u|u.id!=r.actor).count();
                if reserves>=2{
                    if let Some(u)=self.fighters.iter().copied().find(|u|u.id==r.actor&&u.ty==r.ty&&u.domain==TargetDomain::Land
                        &&u.hp>=800&&u.idle&&m::distance(u.at,destination.at)>RAID){out.push((d,u));}
                }
            }else if local.len()>=3{out.extend(local.into_iter().map(|u|(d,u)));}
        }
        out.sort_by_key(|(d,u)|(m::distance(u.at,destination.at),d.id,u.id));
        out
    }
    pub fn admits(&self,s:Support)->bool{
        self.admits_filtered(s,&|_|false)
    }
    pub fn admits_filtered(&self,s:Support,ignore:&dyn Fn(Contact)->bool)->bool{
        self.defense_filtered(ignore)==Some(Focus{target:s.threat,threatened:Some(s.destination)})
            &&self.contacts_complete&&self.fighters_complete&&self.donors(s.destination).contains(&(s.donor,s.actor))
            &&(1..=4).contains(&m::distance(s.actor.at,s.post))
            &&m::distance(s.post,s.destination.at)<m::distance(s.actor.at,s.destination.at)
    }
}
#[derive(Clone,Copy)]
struct Leg{task:TaskId,revision:u64,s:Support,order:Order,sent:Tick}
/// Only the current campaign frame's positive Kind classification may prove
/// a visible non-building contact to be a passive economic unit.
pub(super) fn passive_filter(f:&HostSnapshot,now:Tick)->impl Fn(Contact)->bool+'_ {
    move |c:Contact| f.aux_production.campaign.as_ref()
        .filter(|x|x.at==now&&x.complete)
        .is_some_and(|x|x.sightings.iter().any(|s|s.contact.id==c.id&&s.contact.ty==c.ty
            &&s.contact.at==c.at&&s.contact.hp==c.hp&&!s.contact.building
            &&matches!(s.kind,super::campaign::Kind::Miner|super::campaign::Kind::Passive)))
}
/// W15 THEATER domain intent: writes active Leg / regional goal / failure
/// cooldown exactly once after unified commit; collect touches no owner state.
struct TheaterIntent { actor:ActorId, ty:i64, s:Support, order:Order, sent:Tick }
impl DomainIntent for TheaterIntent {
    fn on_domain_outcome(&mut self, rt:&mut Runtime, f:&HostSnapshot, outcome:&DomainCommitOutcome) {
        match outcome {
            DomainCommitOutcome::Submitted { task, revision, .. } => {
                rt.theater.goal.get_or_insert((self.sent, Relief{actor:self.actor, ty:self.ty,
                    donor:self.s.donor, destination:self.s.destination}));
                rt.theater.active.insert(self.actor, Leg{task:*task, revision:*revision,
                    s:self.s, order:self.order, sent:self.sent});
            }
            DomainCommitOutcome::Dropped { .. } => {}
            _ => { rt.theater.cooldown.insert(self.actor, f.now.saturating_add(90)); }
        }
    }
}
#[derive(Default)]
pub(super) struct State {
    alarm:Option<(Tick,Focus)>,focus:Option<(Tick,Focus)>,
    force:Option<(Tick,Force)>,cohort:Vec<(ActorId,i64)>,goal:Option<(Tick,Relief)>,active:BTreeMap<ActorId,Leg>,cooldown:BTreeMap<ActorId,Tick>,
}
impl State{
    pub(super) fn observe(&mut self,f:&HostSnapshot){ self.observe_with_intel(f,None); }
    pub(super) fn observe_with_intel(&mut self,f:&HostSnapshot,intel:Option<&IntelBoardView>){
        let now=f.now;
        self.alarm=self.alarm.filter(|(t,a)|now>=*t&&now-*t<=MEMORY&&a.threatened.is_some_and(|c|c.live(f)));
        self.focus=None;
        self.goal=self.goal.filter(|(at,r)|now>=*at&&now-*at<=1200&&r.donor.live(f)&&r.destination.live(f)
            &&f.own_types.contains(&(r.actor,r.ty)));
        if let Some(frame)=&f.aux_production.theater
            &&frame.at==now&&f.stamp.tick==now
            &&frame.cores.iter().all(|c|c.live(f))
            &&frame.contacts.iter().all(|c|!f.own_handles.contains(&c.id))
            &&frame.fighters.iter().all(|u|f.own_types.contains(&(u.id,u.ty))){
            let passive=passive_filter(f,now);
            if let Some(a)=frame.defense_filtered(&passive){self.alarm=Some((now,a));}
            else if frame.contacts_complete{self.alarm=None;}
            if let Some(force)=frame.force().filter(|_|self.cohort.iter().all(|old|
                !f.own_types.contains(old)||frame.fighters.iter().any(|u|(u.id,u.ty)==*old))){
                self.force=Some((now,force));self.cohort=frame.fighters.iter().map(|u|(u.id,u.ty)).collect();
            }
            if frame.contacts_complete&&self.goal.is_some_and(|(_,r)|frame.defense_filtered(&passive).is_none_or(|a|a.threatened!=Some(r.destination))
                ||frame.contacts.iter().any(|c|m::distance(c.at,r.donor.at)<=RAID)
                ||frame.fighters.iter().any(|u|u.id==r.actor&&u.ty==r.ty&&m::distance(u.at,r.destination.at)<=RAID)){
                self.goal=None;
            }
            let regions=intel.map(|view|view.summary.clone()).unwrap_or_else(||frame.regions());
            self.focus=frame.focus_filtered_with_regions(&passive,&regions).map(|a|(now,a));
        }
    }
    pub(super) fn force(&self,now:Tick)->Option<Force>{self.force.filter(|(t,_)|now>=*t&&now-*t<=MEMORY).map(|(_,f)|f)}
    pub(super) fn new_points(&self,now:Tick)->Option<i32>{self.force.filter(|(t,_)|*t==now).map(|(_,f)|f.points)}
    pub(super) fn alarm(&self,now:Tick)->bool{self.alarm.is_some_and(|(t,_)|now>=t&&now-t<=MEMORY)}
    fn focus(&self,now:Tick)->Option<Focus>{self.focus.filter(|(t,_)|*t==now).map(|(_,f)|f)}
}
impl Runtime{
    pub fn theater_focus(&self,now:Tick)->Option<(i64,i64)>{
        self.joint_focus(now).filter(|f|f.mode!=super::mobility::joint::Mode::SeaControl).map(|f|(f.target.id,f.target.ty))
            .or_else(||self.theater.focus(now).map(|f|(f.target.id,f.target.ty)))
    }
    pub fn theater_relief(&self,now:Tick)->Option<Relief>{self.theater.goal.filter(|(t,_)|now>=*t&&now-*t<=1200).map(|(_,r)|r)}
    pub fn theater_priority(&self)->Vec<ActorId>{self.theater.active.keys().copied().chain(self.theater.goal.iter().map(|(_,r)|r.actor)).collect()}
    pub(super) fn theater_step(&mut self,f:&HostSnapshot,frame:&Frame,allow:bool,_sink:&mut impl CommandSink<Order>)->(Report,bool){
        if !f.autonomous||frame.at!=f.now||f.stamp.tick!=f.now{return(Report::Waiting,false);}
        let now=f.now;
        // F16-b joint capture screen path shares the THEATER pass; collect-only
        // (no L2/sink/owner writes) before regional support candidates.
        let joint_collected=self.joint_step(f,frame);
        let blocked=self.specialist_blocked();
        let mut report=Report::Waiting;
        let candidates:Vec<Support>={
            let state=&mut self.theater;
            state.cooldown.retain(|_,t|now<*t);
            for (&id,&leg) in &state.active.clone(){
                let s=leg.s;
                let u=frame.fighters.iter().find(|u|u.id==id&&u.ty==s.actor.ty);
                let present=f.own_types.contains(&(id,s.actor.ty));
                let arrived=now>leg.sent&&u.is_some_and(|u|u.at==s.post&&u.idle);
                let evidence=if !present||!s.destination.live(f){Evidence::Impossible}
                    else if arrived{Evidence::Satisfied}else if let Some(u)=u{Evidence::Remaining(u64::from(m::distance(u.at,s.post)))}else{Evidence::Unknown};
                if arrived&&evidence==Evidence::Satisfied{
                    self.gateway.observe_reversible(id,leg.task,leg.revision,&leg.order,now);
                    report=Report::Observed;
                }
                self.l2.observe(leg.task,evidence,now);
                if !self.l2.task(leg.task).is_some_and(|t|t.state.active()){
                    state.active.remove(&id);self.l2.cancel(leg.task);
                    state.cooldown.insert(id,now.saturating_add(if arrived{30}else{180}));
                    if !arrived{state.goal=None;}
                }
            }
            if !allow||!state.active.is_empty(){return(report,joint_collected);} // one regional leg at a time
            let passive=passive_filter(f,now);
            let mut out=Vec::new();
            for &s in &frame.support{
                let id=s.actor.id;
                if !frame.admits_filtered(s,&passive)||!s.donor.live(f)||!s.destination.live(f)||!f.own_types.contains(&(id,s.actor.ty))
                    ||!f.auth.permits(id,Domain::Forces)||id.session!=self.session||blocked.contains(&id.native)
                    ||f.own_handles.contains(&s.threat.id)
                    ||frame.fighters.iter().filter(|u|u.id!=id&&u.domain==TargetDomain::Land&&u.hp>=800&&u.idle
                        &&m::distance(u.at,s.donor.at)<=12&&m::distance(u.at,s.destination.at)>RAID
                        &&f.auth.permits(u.id,Domain::Forces)&&!blocked.contains(&u.id.native)
                        &&self.l2.holder(&Resource::Actor(u.id)).is_none()).count()<2
                    ||state.cooldown.contains_key(&id)||self.l2.holder(&Resource::Actor(id)).is_some(){continue;}
                out.push(s);
            }
            out
        };
        // W15 THEATER: collect-only over the prefiltered candidates; no L2 assign,
        // no sink and no owner state mutation here. The domain intent writes
        // active Leg/goal or failure cooldown exactly once after unified commit.
        for s in candidates{
            let id=s.actor.id;
            let order=Order::RegionalSupport{s};
            let spec=TaskSpec{actor:id,domain:Domain::Forces,goal:order,
                claims:vec![Resource::Shared(format!("combat.post:{}",s.post.cell.0))],
                deadline:now.saturating_add(300),no_progress_limit:180};
            let result=self.w15_collect_new_task(f,passes::THEATER,spec,&BTreeSet::new(),
                DomainCollectOptions::default(),Box::new(TheaterIntent{actor:id,ty:s.actor.ty,
                    s,order,sent:now}));
            if matches!(result,DomainCollectResult::Collected(_)){return(report,true);}
        }
        (report,joint_collected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ra2::CellKey;
    use crate::ra2::runtime::{front::rotation::Post, mobility::{Contact, TargetDomain}};
    fn p(x: u16, y: u16) -> Post { Post { cell: CellKey(1 + i64::from(x) + 512 * i64::from(y)), xy: (x, y) } }
    fn contact(id: i64, x: u16, y: u16, building: bool) -> Contact {
        Contact { id, ty: 900 + id, at: p(x, y), hp: 300, domain: TargetDomain::Land, building }
    }
    fn frame(contacts: Vec<Contact>) -> Frame {
        let core = Core { id: ActorId { session: 1, native: 1, incarnation: 1 }, ty: 100, at: p(1, 10), role: Role::Yard };
        Frame { at: 1, contacts_complete: true, fighters_complete: true, contacts,
            cores: vec![core], ..Default::default() }
    }

    #[test]
    fn passive_miner_is_not_a_defense_or_focus_alarm_but_a_combat_unit_is() {
        let f = frame(vec![contact(91, 10, 10, false)]);
        // Unfiltered framing still sees the local contact as a threat fact...
        assert_eq!(f.defense().map(|x| x.target.id), Some(91));
        // ...while current Kind evidence lets callers exclude a passive miner.
        assert_eq!(f.defense_filtered(&|c| c.id == 91).map(|x| x.target.id), None);
        assert!(f.focus_filtered(&|c| c.id == 91).is_none());
        // Negative: the same filter never hides a classified combat unit.
        let g = frame(vec![contact(92, 10, 10, false)]);
        assert_eq!(g.defense_filtered(&|c| c.id == 91).map(|x| x.target.id), Some(92));
    }

    #[test]
    fn direct_core_attacker_precedes_closer_non_direct_contact(){
        let core=Core{id:ActorId{session:1,native:1,incarnation:1},ty:100,at:p(10,10),role:Role::Yard};
        let close=contact(92,12,10,false);
        let direct=contact(91,20,10,false);
        let mut f=Frame{at:1,contacts_complete:true,fighters_complete:true,
            contacts:vec![close,direct],cores:vec![core],..Default::default()};
        // No positive direct relation: ordinary nearest-core distance wins.
        assert_eq!(f.defense().map(|x|x.target.id),Some(92));
        // Positive visible attack_target == own live core relation promotes 91
        // before class/distance, even though it is farther from the core.
        f.core_contacts.insert(91);
        assert_eq!(f.defense().map(|x|x.target.id),Some(91));
        // A passive-filter veto still applies to direct contacts (no bypass).
        assert_eq!(f.defense_filtered(&|c|c.id==91).map(|x|x.target.id),Some(92));
    }
    #[test]
    fn focus_filtered_with_intel_regions_uses_conservative_summary(){
        use crate::ra2::l0::strategic_board_policy::{Region,RegionPolicy,RegionSummary};
        use std::collections::BTreeMap;
        let c=contact(90,10,10,true);
        let aid=|n:i64|ActorId{session:1,native:n,incarnation:1};
        let mut f=Frame{at:1,contacts_complete:true,fighters_complete:true,contacts:vec![c],cores:vec![],..Default::default()};
        for i in 0..10i64{f.fighters.push(Fighter{id:aid(20+i),ty:70,at:p(9,10),domain:TargetDomain::Land,
            hp:900,cost:100,strength:100,idle:true,attacking:false});}
        f.fighters.push(Fighter{id:aid(40),ty:80,at:p(9,10),domain:TargetDomain::Air,
            hp:900,cost:100,strength:100,idle:true,attacking:false});
        let summary=|policy|RegionSummary{counts:[0;7],regions:BTreeMap::from([((0,0),Region{policy,ore:0})])};
        assert!(f.focus_filtered_with_regions(&|_|false,&summary(RegionPolicy::Bypass)).is_some(),
            "Bypass region permits joint focus");
        assert!(f.focus_filtered_with_regions(&|_|false,&summary(RegionPolicy::Scout)).is_none(),
            "intel Unknown/Scout conservative summary suppresses focus even with visible contacts");
        // No snapshot fallback remains the original frame.regions() policy selection.
        let fallback=f.focus_filtered(&|_|false);
        let expected=f.focus_filtered_with_regions(&|_|false,&f.regions());
        assert_eq!(fallback,expected);
    }
}
