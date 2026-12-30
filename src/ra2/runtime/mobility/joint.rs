//! M17 current-evidence joint target director. This is a bounded allocation
//! policy, not proof that a weapon can engage, that a ground unit has the same
//! actual target, or that the theater has been conquered.
use super::{Contact,TargetDomain,distance};
use super::super::{campaign::Directive,front,theater::Frame,HostSnapshot,Order,Runtime,w15::passes,w15_runtime::{DomainCollectOptions,DomainCollectResult,DomainCommitOutcome,DomainIntent}};
use crate::core::*;
use crate::ra2::{CellKey,l0::capture_access::{Access,CaptureAccessFact,WallBreachInput}};
use crate::ra2::runtime::specialist;
use std::collections::{BTreeSet};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Mode{Defense,ShoreSupport,SeaControl}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Focus{
    pub at:Tick,pub mode:Mode,pub target:Contact,
    /// Current local land fighters and attacking missions, not exact
    /// per-target fire or a promise of damage.
    pub land:u8,pub pressing:u8,
}
fn usable(c:Contact)->bool{c.id!=0&&c.ty!=0&&c.hp>0&&c.at.cell.0!=0}
/// When campaign is absent, this is a projection hint only. The actual
/// Runtime requires a current Commit/Cleanup directive for shore support.
pub fn select(frame:&Frame,campaign:Option<&Directive>,protected:&BTreeSet<i64>,preview:bool)->Option<Focus>{
    // W08: a specialist-reserved target/group is not a joint defense focus;
    // same protected set that already excludes shore/sea candidates.
    if let Some(d)=frame.defense_filtered(&|c:Contact|protected.contains(&c.id))
        .filter(|d|usable(d.target)&&d.target.domain!=TargetDomain::Air){
        return Some(Focus{at:frame.at,mode:Mode::Defense,target:d.target,land:0,pressing:0});
    }
    if !frame.contacts_complete||!frame.fighters_complete||frame.force().is_none(){return None;}
    let shore_allowed=preview||campaign.is_some_and(|c|c.at==frame.at&&c.advance());
    if shore_allowed{
        let shore=frame.contacts.iter().copied().filter(|c|usable(*c)&&c.domain==TargetDomain::Land
            &&!protected.contains(&c.id)&& (preview||campaign.is_some_and(|d|d.targets.contains(&(c.id,c.ty)))))
            .filter_map(|target|{
                let local:Vec<_>=frame.fighters.iter().filter(|u|u.domain==TargetDomain::Land&&u.hp>=700
                    &&distance(u.at,target.at)<=16).collect();
                let pressing=local.iter().filter(|u|u.attacking).count();
                let air_or_sea=frame.fighters.iter().any(|u|u.domain!=TargetDomain::Land&&u.hp>=800
                    &&distance(u.at,target.at)<=32);
                if local.len()<4||pressing<2||!air_or_sea{return None;}
                let rank=campaign.and_then(|d|d.targets.iter().position(|&v|v==(target.id,target.ty))).unwrap_or(usize::MAX);
                Some(((rank,!target.building,std::cmp::Reverse(pressing),std::cmp::Reverse(local.len()),target.id),
                    Focus{at:frame.at,mode:Mode::ShoreSupport,target,land:local.len().min(255) as u8,pressing:pressing.min(255) as u8}))
            }).min_by_key(|x|x.0).map(|x|x.1);
        if shore.is_some(){return shore;}
    }
    frame.contacts.iter().copied().filter(|c|usable(*c)&&c.domain==TargetDomain::Sea&&!protected.contains(&c.id))
        .filter_map(|target|{
            let sea=frame.fighters.iter().filter(|u|u.domain==TargetDomain::Sea&&u.hp>=700&&distance(u.at,target.at)<=24).count();
            if sea<2{return None;}
            Some(((std::cmp::Reverse(sea),target.id),Focus{at:frame.at,mode:Mode::SeaControl,target,land:0,pressing:0}))
        }).min_by_key(|x|x.0).map(|x|x.1)
}
/// Remove only contacts the authenticated campaign frame classifies as
/// passive economic units before joint focus/defense selection. Shared by
/// the live Runtime refresh; the Host preview hint uses the same current Kind
/// fact through 12H-HOOKS W08-2.
pub(super) fn filter_passive(frame:&mut Frame,ignore:&dyn Fn(Contact)->bool){
    frame.contacts.retain(|c|!ignore(*c));
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct JointDispatch {
    pub(super) actor:ActorId, pub(super) task:TaskId, pub(super) revision:u64,
    pub(super) prize:u64, pub(super) order:Order, pub(super) sent:Tick,
}
/// W15 THEATER-pass callback for a joint screen/breaker order. Collect creates
/// no task/owner state; Submitted records the exact backend task/revision, a
/// failed Host attempt applies a bounded joint actor cooldown, and Dropped is
/// a no-op (no owner mutation was staged).
struct JointScreenIntent { actor:ActorId, prize:u64, order:Order }
impl DomainIntent for JointScreenIntent {
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,revision,..}=>{
                rt.mobility.joint_jobs.insert(self.actor.native,JointDispatch{actor:self.actor,
                    task:*task,revision:*revision,prize:self.prize,order:self.order,sent:f.now});
            }
            DomainCommitOutcome::Dropped{..}=>{}
            _=>{rt.mobility.joint_cooldown.insert(self.actor.native,f.now.saturating_add(90));}
        }
    }
}
fn xy_distance(a:(u16,u16),b:(u16,u16))->u16{a.0.abs_diff(b.0).max(a.1.abs_diff(b.1))}
/// Build one legal existing screen order from current Front/tactical evidence.
/// Only a visible threat (never the capture prize itself), positive pair
/// answer and clear post are used; ready pairs fire (Engage), otherwise an
/// admitted approach post yields CombatMove(Close). Missing tactical/unknown
/// evidence returns None and never issues a speculative attack.
fn joint_screen_order(front_frame:&front::Front,unit:&front::Unit,prize:Contact,now:Tick,
    allowed_post:&dyn Fn(front::rotation::Post)->bool)->Option<Order>{
    let slice=unit.tactical.as_ref().filter(|s|s.current(now,unit.cell)&&s.hazards_complete)?;
    let native=unit.native?;
    let mut pairs:Vec<front::tactical::Pair>=slice.pairs.iter().copied()
        .filter(|p|p.answer.is_some()
            &&p.victim.contact.target!=prize.id
            &&p.victim.contact.target!=0&&p.victim.contact.ty!=0&&p.victim.contact.hp>0
            &&front_frame.contacts.contains(&p.victim.contact)
            &&xy_distance(p.victim.contact.xy,prize.at.xy)<=16)
        .collect();
    pairs.sort_by_key(|p|(xy_distance(p.victim.contact.xy,prize.at.xy),p.victim.contact.target));
    for p in pairs{
        if p.ready(unit.xy,native){
            return Some(Order::Engage{ty:unit.ty,at:unit.cell,victim:p.victim});
        }
        if let Some(post)=slice.approach_where(unit,p,|post|allowed_post(post)){
            return Some(Order::CombatMove{ty:unit.ty,at:unit.cell,victim:p.victim,post,
                style:front::tactical::Maneuver::Close});
        }
    }
    None
}
impl Runtime{
    pub fn joint_focus(&self,now:Tick)->Option<Focus>{self.mobility.joint.filter(|f|f.at==now)}
    pub(in crate::ra2::runtime) fn refresh_joint(&mut self,f:&HostSnapshot){
        self.mobility.joint=None;
        let Some(frame)=f.aux_production.theater.as_ref().filter(|t|t.at==f.now&&f.stamp.tick==f.now
            &&f.own_pages>0&&t.cores.iter().all(|c|c.live(f))
            &&t.contacts.iter().all(|c|!f.own_handles.contains(&c.id))
            &&t.fighters.iter().all(|u|f.own_types.contains(&(u.id,u.ty)))) else {
            // Missing/invalid theater frame: withdraw capture joint and release
            // any owned screen tasks; never attack/guard from stale facts.
            let _=self.mobility.joint_director.refresh(f.now,&[],&[],&BTreeSet::new(),&BTreeSet::new(),&[]);
            self.prune_joint_jobs(&BTreeSet::new());
            return;
        };
        let mut current=frame.clone();
        let blocked=self.specialist_blocked();
        let blocked_raw:BTreeSet<i64>=blocked.iter().copied().collect();
        let specialist_raw:BTreeSet<i64>=f.aux_production.specialists.as_ref().map(|s|
            s.actors.iter().filter(|a|matches!(a.kind,specialist::Kind::Engineer|specialist::Kind::Spy))
                .map(|a|a.who.id.native).collect()).unwrap_or_default();
        // A read-only sample of an unauthorized or already tasked formation
        // must not create a new offensive joint force witness.
        current.fighters.retain(|u|f.auth.permits(u.id,Domain::Forces)&&!blocked.contains(&u.id.native));
        // FACTS-02: a current Front projects own parasite/tank-bunker risk as
        // interruptible=false (only positive Ok(true)/Ok(Some) excludes; Err/
        // Unsupported remains Unknown). Such actors cannot enter a joint force.
        if let Some(front)=&f.front{
            let unavailable:BTreeSet<i64>=front.units.iter().filter(|u|!u.interruptible)
                .map(|u|u.id.native).collect();
            current.fighters.retain(|u|!unavailable.contains(&u.id.native));
        }
        // W08: only the campaign frame's current positive Kind classification
        // may exempt a passive economic contact from joint defense/focus. A
        // miner is not a base alarm or a joint capture/attack target.
        let passive=super::super::theater::passive_filter(f,f.now);
        filter_passive(&mut current,&passive);
        let protected=self.mobility_protected(f);
        let d=self.campaign_directive(f.now);
        self.mobility.joint=select(&current,d.as_ref(),&protected,false);
        self.refresh_capture_joint(f,&current,&blocked_raw,&specialist_raw);
    }
    /// F16-b joint capture production path: consume Host-legal capture access
    /// facts, legal visible ground_ops wall plans (or future Host wall inputs)
    /// and current authorized land fighters. JointDirector owns one operation;
    /// tasks are only collected later in joint_step (no effects here).
    fn refresh_capture_joint(&mut self,f:&HostSnapshot,frame:&Frame,blocked_raw:&BTreeSet<i64>,
        specialist_raw:&BTreeSet<i64>)
    {
        let now=f.now;
        if !frame.contacts_complete||!frame.fighters_complete{
            let _=self.mobility.joint_director.refresh(now,&[],&[],&BTreeSet::new(),&BTreeSet::new(),&[]);
            self.prune_joint_jobs(&BTreeSet::new());
            return;
        }
        // Enemy building contacts plus legal visible neutral capture prizes
        // (Host exposes neutral prizes separately so they never enter threat
        // defense/focus/region counts).
        let visible_targets:BTreeSet<u64>=frame.capture_targets()
            .filter_map(|c|u64::try_from(c.id).ok()).collect();
        let facts:Vec<CaptureAccessFact>=frame.capture_access.iter()
            .filter(|fact|fact.visible_prize&&visible_targets.contains(&fact.target))
            .cloned().collect();
        let mut plans:Vec<WallBreachInput>=frame.wall_breach_inputs.iter().copied()
            .filter(|p|visible_targets.contains(&p.target)&&p.wall!=(0,0)&&p.post!=(0,0))
            .collect();
        if let Some(g)=f.aux_production.ground_ops.as_ref().filter(|g|g.at==now&&g.scene){
            for p in &g.wall_breach{
                if let (Ok(target),Ok(actor))=(u64::try_from(p.target),u64::try_from(p.actor.native)){
                    if visible_targets.contains(&target){
                        let wall=(p.wall.xy.0,p.wall.xy.1);
                        let post=(p.post.xy.0,p.post.xy.1);
                        if wall!=(0,0)&&post!=(0,0){
                            let input=WallBreachInput{target,actor,wall,post};
                            if !plans.iter().any(|q|*q==input){plans.push(input);}
                        }
                    }
                }
            }
        }
        let plan_actors:BTreeSet<u64>=plans.iter().map(|p|p.actor).collect();
        let mut authorized:BTreeSet<u64>=BTreeSet::new();
        for &raw_u in &plan_actors{
            let Ok(raw)=i64::try_from(raw_u)else{continue;};
            if blocked_raw.contains(&raw){continue;}
            if let Some((actor,_))=f.own_types.iter().find(|(a,_)|a.native==raw).copied(){
                if f.own_handles.contains(&raw)&&f.auth.permits(actor,Domain::Forces){
                    authorized.insert(raw_u);
                }
            }
        }
        let target_xy:Option<(u16,u16)>=self.mobility.joint_director.active()
            .and_then(|op|frame.capture_target(i64::try_from(op.prize).unwrap_or(0))
                .map(|c|c.at.xy))
            .or_else(||facts.iter().find(|fc|fc.access()==Access::Blocked)
                .and_then(|fc|frame.capture_target(i64::try_from(fc.target).unwrap_or(0))
                    .map(|c|c.at.xy)));
        let mut screen_scored:Vec<(u16,i64)>=Vec::new();
        for u in &frame.fighters{
            if u.domain!=TargetDomain::Land{continue;}
            if !f.auth.permits(u.id,Domain::Forces)||!f.own_types.contains(&(u.id,u.ty))
                ||blocked_raw.contains(&u.id.native)||specialist_raw.contains(&u.id.native){continue;}
            let Ok(raw_u)=u64::try_from(u.id.native)else{continue;};
            if plan_actors.contains(&raw_u){authorized.insert(raw_u);continue;} // breaker is not a screen
            let holder=self.l2.holder(&Resource::Actor(u.id));
            let owned_job=self.mobility.joint_jobs.get(&u.id.native)
                .is_some_and(|j|holder==Some(j.task)&&self.l2.task(j.task).is_some_and(|t|t.state.active()));
            if owned_job{
                authorized.insert(raw_u);
                if u.hp>=600{
                    let dist=target_xy.map_or(u16::MAX,|xy|xy_distance(u.at.xy,xy));
                    screen_scored.push((dist,u.id.native));
                }
            }else if holder.is_none()&&u.idle{
                authorized.insert(raw_u);
                if u.hp>=600{
                    let dist=target_xy.map_or(u16::MAX,|xy|xy_distance(u.at.xy,xy));
                    screen_scored.push((dist,u.id.native));
                }
            }
        }
        screen_scored.sort_by_key(|&(d,raw)|(d,raw));
        let screens:Vec<u64>=screen_scored.into_iter().filter_map(|(_,raw)|u64::try_from(raw).ok()).collect();
        let op=self.mobility.joint_director.refresh(now,&plans,&facts,&visible_targets,&authorized,&screens);
        // F23b: feed the exact current visible wall-cell upper damage nibble
        // from the matching ground_ops plan into the active joint operation.
        // Missing plan/hidden/Err/old Host/budget-shortage yields None (Unknown;
        // clears baseline, never fake progress). Only strictly higher nibble on
        // the same active wall renews progress inside observe_wall_damage.
        if let Some(active)=op.as_ref(){
            if let Some(wall)=active.wall{
                let prize_raw=i64::try_from(active.prize).unwrap_or(i64::MIN);
                let level=f.aux_production.ground_ops.as_ref()
                    .filter(|g|g.at==now&&g.scene)
                    .and_then(|g|g.wall_breach.iter()
                        .find(|p|p.target==prize_raw&&(p.wall.xy.0,p.wall.xy.1)==wall)
                        .and_then(|p|p.wall_damage));
                let _=self.mobility.joint_director.observe_wall_damage(now,wall,level);
            }
        }
        let keep:BTreeSet<i64>=op.as_ref().map(|o|o.screens.iter()
            .filter_map(|raw|i64::try_from(*raw).ok()).collect()).unwrap_or_default();
        self.prune_joint_jobs(&keep);
    }
    fn prune_joint_jobs(&mut self,keep:&BTreeSet<i64>){
        let jobs:Vec<(i64,JointDispatch)>=self.mobility.joint_jobs.iter().map(|(&raw,&job)|(raw,job)).collect();
        for (raw,job) in jobs{
            let alive=keep.contains(&raw)&&self.l2.task(job.task).is_some_and(|t|t.state.active());
            if !alive{
                if self.l2.task(job.task).is_some_and(|t|t.state.active()){self.l2.cancel(job.task);}
                self.mobility.joint_jobs.remove(&raw);
            }
        }
    }
    /// W15 THEATER pass: collect at most one legal screen order for an active
    /// joint capture operation. No L2/assign/sink/owner mutation before commit;
    /// the intent writes exact backend task/revision or failure cooldown. The
    /// breaker wall shot remains the ForceAttackCell Order HOOK (never faked);
    /// existing specialist Capture/GroupBoard tasks remain their owner's path
    /// and are not duplicated here.
    pub(in crate::ra2::runtime) fn joint_step(&mut self,f:&HostSnapshot,frame:&Frame)->bool{
        if !f.autonomous||f.stamp.tick!=f.now||f.own_pages==0||frame.at!=f.now{return false;}
        let now=f.now;
        self.mobility.joint_cooldown.retain(|_,until|now<*until);
        let Some(op)=self.mobility.joint_director.active().cloned()else{
            self.prune_joint_jobs(&BTreeSet::new());
            return false;
        };
        let Some(prize)=i64::try_from(op.prize).ok().and_then(|id|frame.capture_target(id))else{
            self.prune_joint_jobs(&BTreeSet::new());
            return false;
        };
        let Some(front_frame)=f.front.as_ref().filter(|fr|fr.complete)else{return false;};
        let mut ordered:Vec<i64>=op.screens.iter().filter_map(|raw|i64::try_from(*raw).ok()).collect();
        ordered.sort_by_key(|raw|{
            let pos=frame.fighters.iter().find(|u|u.id.native==*raw)
                .map(|u|xy_distance(u.at.xy,prize.at.xy));
            (pos.unwrap_or(u16::MAX),*raw)
        });
        let keep:BTreeSet<i64>=ordered.iter().copied().collect();
        self.prune_joint_jobs(&keep);
        let blocked_xy:BTreeSet<(u16,u16)>=front_frame.bases.iter().copied().collect();
        let occupied_cells:BTreeSet<CellKey>=front_frame.units.iter().map(|u|u.cell).collect();
        for raw in ordered{
            if self.mobility.joint_cooldown.contains_key(&raw){continue;}
            if self.mobility.joint_jobs.get(&raw).is_some_and(|job|
                self.l2.task(job.task).is_some_and(|t|t.state.active())){continue;}
            let Some(fighter)=frame.fighters.iter().find(|u|u.id.native==raw).copied()else{continue;};
            let id=fighter.id;
            if !f.auth.permits(id,Domain::Forces)||!f.own_types.contains(&(id,fighter.ty)){continue;}
            if self.l2.holder(&Resource::Actor(id)).is_some(){continue;}
            let Some(unit)=front_frame.units.iter().find(|u|u.id==id&&u.ty==fighter.ty)else{continue;};
            let Some(slice)=unit.tactical.as_ref()else{continue;};
            let allowed_cells:BTreeSet<CellKey>=slice.posts.iter().filter(|p|
                !blocked_xy.contains(&p.xy)&&!occupied_cells.contains(&p.cell)
                &&self.l2.holder(&Resource::Shared(format!("combat.post:{}",p.cell.0))).is_none())
                .map(|p|p.cell).collect();
            let allowed=|p:front::rotation::Post|allowed_cells.contains(&p.cell);
            let Some(order)=joint_screen_order(front_frame,unit,prize,now,&allowed)else{continue;};
            let claims:Vec<Resource>=match order{
                Order::CombatMove{post,..}=>vec![Resource::Shared(format!("combat.post:{}",post.cell.0))],
                _=>vec![],
            };
            let deadline=now.saturating_add(if matches!(order,Order::Engage{..}){300}else{360});
            let spec=TaskSpec{actor:id,domain:Domain::Forces,goal:order,claims,deadline,no_progress_limit:120};
            match self.w15_collect_new_task(f,passes::THEATER,spec,&BTreeSet::new(),
                DomainCollectOptions::default(),Box::new(JointScreenIntent{actor:id,prize:op.prize,order})){
                DomainCollectResult::Collected(_)=>return true,
                DomainCollectResult::Deferred|DomainCollectResult::Rejected=>continue,
            }
        }
        false
    }
    pub(super) fn mobility_protected(&self,f:&HostSnapshot)->BTreeSet<i64>{
        let mut p:BTreeSet<_>=self.specialist_targets().into_iter().map(|t|t.raw).collect();
        p.extend(self.group_sites().into_iter().map(|s|s.raw));
        if let Some(op)=self.mobility.joint_director.active(){
            if let Ok(raw)=i64::try_from(op.prize){p.insert(raw);}
        }
        if let Some(t)=&f.aux_production.theater{
            p.extend(t.contacts.iter().chain(t.neutral_prizes.iter())
                .filter(|c|self.l2.holder(&Resource::Shared(format!("specialist.target:{}",c.id))).is_some()).map(|c|c.id));
        }
        if let Some(t)=&f.aux_production.operations{
            p.extend(t.contacts.iter().filter(|c|self.l2.holder(&Resource::Shared(format!("specialist.target:{}",c.id))).is_some()).map(|c|c.id));
        }
        p
    }
}

#[cfg(test)]
mod passive_filter_tests{
    use super::*;
    use crate::ra2::runtime::{Role,front::rotation::Post,theater::{Core,Frame}};
    use std::collections::BTreeSet;
    fn p(x:u16,y:u16)->Post{Post{cell:crate::ra2::CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    #[test]
    fn joint_focus_ignores_a_passive_miner_near_a_core(){
        let core=Core{id:ActorId{session:1,native:1,incarnation:1},ty:100,at:p(10,10),role:Role::Yard};
        let miner=Contact{id:7,ty:7,at:p(11,10),hp:100,domain:TargetDomain::Land,building:false};
        let mut f=Frame{at:1,contacts_complete:true,fighters_complete:true,contacts:vec![miner],
            cores:vec![core],..Default::default()};
        assert!(select(&f,None,&BTreeSet::new(),false).is_some());
        filter_passive(&mut f,&|c|c.id==7);
        assert!(select(&f,None,&BTreeSet::new(),false).is_none());
    }
    #[test]
    fn protected_contact_is_not_a_joint_defense_focus(){
        let core=Core{id:ActorId{session:1,native:1,incarnation:1},ty:100,at:p(10,10),role:Role::Yard};
        let raider=Contact{id:9,ty:9,at:p(12,10),hp:100,domain:TargetDomain::Land,building:false};
        let f=Frame{at:1,contacts_complete:true,fighters_complete:true,contacts:vec![raider],
            cores:vec![core],..Default::default()};
        assert_eq!(select(&f,None,&BTreeSet::new(),false).map(|x|x.mode),Some(Mode::Defense));
        assert!(select(&f,None,&BTreeSet::from([9]),false).is_none());
    }
}

#[cfg(test)]
mod joint_capture_runtime_tests{
    use super::*;
    use crate::ra2::runtime::{aux_production::Frame as AuxFrame,AuxiliaryLines,Line,Report};
    use crate::ra2::runtime::ground_ops as g;
    use crate::ra2::runtime::theater as th;
    fn id(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:1}}
    fn p(x:u16,y:u16)->front::rotation::Post{front::rotation::Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn host_joint()->HostSnapshot{
        let unit=front::Unit{id:id(20),ty:70,xy:(7,10),cell:p(7,10).cell,idle:true,firing:false,
            target:None,hp:1000,interruptible:true,posts:vec![],
            native:Some(front::tactical::NativeIntent{mission:front::tactical::Mission::Idle,
                target:0,destination:0,weapon_ready:Some(true),target_in_range:Some(true),can_fire:Some(true)}),
            tactical:Some(front::tactical::Slice{observed_at:1,origin:p(7,10).cell,single_weapon:true,
                hazards_complete:true,extra_threats:vec![],posts:vec![],pairs:vec![
                    front::tactical::Pair{engaged_by_target:false,
                        victim:front::tactical::Victim{contact:front::Contact{target:91,ty:910,hp:100,
                            cell:p(11,10).cell,xy:(11,10),building:false},ty:910},
                        hp:100,answer:Some(front::tactical::Ring{minimum:0,maximum:7*256,volley:50_000,rate90:50_000}),
                        incoming:front::tactical::Incoming::None,shooting_me:false}]})};
        let front_prize=front::Contact{target:90,ty:900,hp:500,cell:p(10,10).cell,xy:(10,10),building:true};
        let front_threat=unit.tactical.as_ref().unwrap().pairs[0].victim.contact;
        let theater_prize=Contact{id:90,ty:900,hp:500,at:p(10,10),domain:TargetDomain::Land,building:true};
        let theater_threat=Contact{id:91,ty:910,hp:100,at:p(11,10),domain:TargetDomain::Land,building:false};
        let own_types=vec![(id(20),70),(id(21),70),(id(30),50)];
        let auth=Authority{epoch:1,allowed:own_types.iter().map(|(a,_)|(*a,Domain::Forces)).collect()};
        let mut aux=AuxFrame::default();
        aux.theater=Some(th::Frame{at:1,contacts_complete:true,fighters_complete:true,
            contacts:vec![theater_prize,theater_threat],
            fighters:vec![th::Fighter{id:id(20),ty:70,at:p(7,10),domain:TargetDomain::Land,
                hp:1000,cost:100,strength:100,idle:true,attacking:false}],
            capture_access:vec![CaptureAccessFact{engineer:30,target:90,visible_prize:true,
                engineer_eligible:true,ready:Some(false),entrances:vec![Some(false),Some(false)],
                breach_open:Some(false),walled:Some(true)}],
            ..Default::default()});
        aux.ground_ops=Some(g::Frame{at:1,scene:true,wall_breach:vec![g::WallBreachPlan{
            actor:id(21),ty:70,at:p(8,10),target:90,target_ty:900,target_at:p(10,10),
            wall:p(11,11),post:p(12,10),minimum_range:0,range:4*256,wall_damage:None}],
            strikes_checked:true,strikes_complete:true,projectile_catalog_complete:Some(true),
            incoming_coverage:Some(std::collections::BTreeMap::from([
                (id(20),g::IncomingTargetCoverage{ty:70,state:g::IncomingCoverage::Empty}),
                (id(21),g::IncomingTargetCoverage{ty:70,state:g::IncomingCoverage::Empty}),
                (id(30),g::IncomingTargetCoverage{ty:50,state:g::IncomingCoverage::Empty}),
            ])),..Default::default()});
        HostSnapshot{native_production:None,
            stamp:snapshot::SnapshotStamp{tick:1,revision:1,host_generation:Fact::Unknown},
            own_handles:own_types.iter().map(|(a,_)|a.native).collect(),own_pages:1,own_types,
            auxiliary:AuxiliaryLines::default(),native_land:None,defense:Default::default(),
            aux_production:aux,autonomous:true,power:Some(100),now:1,auth,assets:vec![],
            offers:vec![],cash:0,line:Line::Empty,site:None,district:None,
            front:Some(front::Front{points:vec![],units:vec![unit],bases:vec![(1,10)],
                contacts:vec![front_prize,front_threat],complete:true,scout_seen:vec![]})}
    }
    fn clone_front(fr:&front::Front)->front::Front{
        front::Front{points:fr.points.clone(),units:fr.units.clone(),bases:fr.bases.clone(),
            contacts:fr.contacts.clone(),complete:fr.complete,scout_seen:fr.scout_seen.clone()}
    }
    fn clone_host(f:&HostSnapshot)->HostSnapshot{
        HostSnapshot{native_production:f.native_production,stamp:f.stamp.clone(),
            own_handles:f.own_handles.clone(),own_types:f.own_types.clone(),
            auxiliary:f.auxiliary,native_land:f.native_land,defense:f.defense.clone(),
            aux_production:f.aux_production.clone(),own_pages:f.own_pages,
            autonomous:f.autonomous,power:f.power,now:f.now,auth:f.auth.clone(),
            assets:f.assets.clone(),offers:f.offers.clone(),cash:f.cash,line:f.line,
            site:f.site,front:f.front.as_ref().map(clone_front),district:None}
    }
    #[derive(Default)] struct Sink(Vec<Order>);
    impl CommandSink<Order> for Sink{fn submit(&mut self,_:ActorId,o:&Order)->bool{self.0.push(*o);true}}
    #[test]
    fn joint_capture_walled_prize_collects_screen_once_without_side_effects(){
        let f=host_joint(); let frame=f.aux_production.theater.clone().unwrap();
        let mut r=Runtime::new(1,1,1); let mut sink=Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        r.refresh_joint(&f);
        assert!(r.mobility.joint_director.active().is_some(),"blocked walled prize creates one op");
        assert!(r.mobility.joint_jobs.is_empty());
        assert!(r.l2.active_ids().is_empty(),"refresh creates no L2 task");
        assert!(r.joint_step(&f,&frame),"legal ready threat pair collects one screen Engage");
        assert!(sink.0.is_empty(),"joint collect must not call sink");
        assert!(r.l2.active_ids().is_empty(),"joint collect must not assign L2 task");
        assert!(r.mobility.joint_jobs.is_empty(),"collect must not write owner dispatch state");
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert_eq!(sink.0.len(),1);
        assert!(matches!(sink.0[0],Order::Engage{ty:70,victim,..} if victim.contact.target==91));
        assert_eq!(r.mobility.joint_jobs.len(),1);
        assert!(r.mobility.joint_jobs.contains_key(&20));
        assert!(r.l2.holder(&Resource::Actor(id(20))).is_some());
        // Duplicate frame: active joint job prevents a second screen task.
        assert!(r.w15_begin_frame(&f).is_ok());
        r.refresh_joint(&f);
        assert!(!r.joint_step(&f,&frame),"active joint screen task blocks duplicate collect");
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Waiting);
        assert_eq!(sink.0.len(),1);
        // Target loss releases the operation, cancels its owned L2 task and clears jobs.
        let mut f2=clone_host(&f); f2.now=2; f2.stamp.tick=2; f2.stamp.revision=2;
        f2.aux_production.theater.as_mut().unwrap().at=2;
        f2.aux_production.theater.as_mut().unwrap().contacts.clear();
        f2.aux_production.theater.as_mut().unwrap().capture_access.clear();
        f2.aux_production.ground_ops.as_mut().unwrap().at=2;
        f2.aux_production.ground_ops.as_mut().unwrap().wall_breach.clear();
        r.refresh_joint(&f2);
        assert!(r.mobility.joint_director.active().is_none());
        assert!(r.mobility.joint_jobs.is_empty());
        assert!(r.l2.holder(&Resource::Actor(id(20))).is_none(),"target loss releases joint task");
    }
    #[test]
    fn joint_capture_unknown_access_never_creates_attack(){
        let mut f=host_joint();
        if let Some(t)=f.aux_production.theater.as_mut(){
            t.capture_access[0].ready=None;
            t.capture_access[0].entrances=vec![None];
            t.capture_access[0].breach_open=None;
            t.capture_access[0].walled=None;
        }
        let frame=f.aux_production.theater.clone().unwrap();
        let mut r=Runtime::new(1,1,1); let mut sink=Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        r.refresh_joint(&f);
        assert!(r.mobility.joint_director.active().is_none(),"Unknown access creates no op");
        assert!(!r.joint_step(&f,&frame));
        assert!(sink.0.is_empty());
        assert!(r.l2.active_ids().is_empty());
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Waiting);
        assert!(sink.0.is_empty());
    }
    #[test]
    fn neutral_prize_merges_into_capture_targets_and_joint_screen(){
        let mut f=host_joint();
        {
            let t=f.aux_production.theater.as_mut().unwrap();
            let prize=t.contacts.iter().find(|c|c.id==90).copied().expect("prize");
            t.contacts.retain(|c|c.id!=90);
            t.neutral_prizes=vec![prize];
            t.neutral_prizes_complete=true;
            t.capture_access=vec![CaptureAccessFact{engineer:30,target:90,visible_prize:true,
                engineer_eligible:true,ready:Some(false),entrances:vec![Some(false),Some(false)],
                breach_open:Some(false),walled:Some(true)}];
        }
        let frame=f.aux_production.theater.clone().unwrap();
        assert_eq!(frame.capture_target(90).map(|c|c.id),Some(90));
        assert!(frame.contacts.iter().all(|c|c.id!=90),"neutral prize is not a hostile contact");
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        r.refresh_joint(&f);
        let op=r.mobility.joint_director.active().cloned().expect("neutral prize joint op");
        assert_eq!(op.prize,90);
        assert_eq!(op.wall,Some((11,11)));
        // Neutral prize is included in mobility protected while active.
        assert!(r.mobility_protected(&f).contains(&90));
        assert!(r.joint_step(&f,&frame),"legal threat pair screens a neutral prize");
        assert!(sink.0.is_empty());
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert_eq!(sink.0.len(),1);
        assert!(matches!(sink.0[0],Order::Engage{ty:70,victim,..} if victim.contact.target==91));
        // Losing the neutral prize from theater contacts/prizes releases it.
        let mut f2=clone_host(&f);f2.now=2;f2.stamp.tick=2;f2.stamp.revision=2;
        {let t=f2.aux_production.theater.as_mut().unwrap();t.at=2;t.neutral_prizes.clear();}
        r.refresh_joint(&f2);
        assert!(r.mobility.joint_director.active().is_none());
        assert!(r.l2.holder(&Resource::Actor(id(20))).is_none());
    }
    #[test]
    fn incomplete_neutral_scan_does_not_expose_capture_targets_or_create_joint(){
        let mut f=host_joint();
        {
            let t=f.aux_production.theater.as_mut().unwrap();
            let prize=t.contacts.iter().find(|c|c.id==90).copied().expect("prize");
            t.contacts.retain(|c|c.id!=90);
            t.neutral_prizes=vec![prize];
            t.neutral_prizes_complete=false; // scan incomplete/Unknown default
            t.capture_access=vec![CaptureAccessFact{engineer:30,target:90,visible_prize:true,
                engineer_eligible:true,ready:Some(false),entrances:vec![Some(false),Some(false)],
                breach_open:Some(false),walled:Some(true)}];
        }
        let frame=f.aux_production.theater.clone().unwrap();
        assert!(frame.capture_target(90).is_none(),"incomplete neutral scan is not a known capture target");
        assert!(frame.capture_targets().all(|c|c.id!=90));
        let mut r=Runtime::new(1,1,1);
        assert!(r.w15_begin_frame(&f).is_ok());
        r.refresh_joint(&f);
        assert!(r.mobility.joint_director.active().is_none(),
            "incomplete neutral scan creates no joint capture operation");
        assert!(r.mobility.joint_jobs.is_empty());
    }
    #[test]
    fn joint_wall_upper_damage_drives_monotonic_progress_and_resets_on_loss_or_regression(){
        let mut f=host_joint();
        f.aux_production.ground_ops.as_mut().unwrap().wall_breach[0].wall_damage=Some(1);
        let mut r=Runtime::new(1,1,1);
        assert!(r.w15_begin_frame(&f).is_ok());
        r.refresh_joint(&f);
        let op=r.mobility.joint_director.active().cloned().expect("active wall op");
        assert_eq!(op.wall,Some((11,11)));
        assert_eq!(op.wall_damage_stage,Some(((11,11),1)));
        assert_eq!(op.progress,1,"first nibble is baseline only");
        fn next(mut base:HostSnapshot,now:u64)->HostSnapshot{
            base.now=now;base.stamp.tick=now;base.stamp.revision=now;
            base.aux_production.theater.as_mut().unwrap().at=now;
            base.aux_production.ground_ops.as_mut().unwrap().at=now;
            base
        }
        // Strictly higher same-wall nibble advances progress to now.
        let mut f2=next(clone_host(&f),2);
        f2.aux_production.ground_ops.as_mut().unwrap().wall_breach[0].wall_damage=Some(2);
        assert!(r.w15_begin_frame(&f2).is_ok());r.refresh_joint(&f2);
        let op2=r.mobility.joint_director.active().cloned().unwrap();
        assert_eq!(op2.wall_damage_stage,Some(((11,11),2)));
        assert_eq!(op2.progress,2);
        // Equal nibble is sticky/no-progress (no double renewal).
        let mut f3=next(clone_host(&f),3);
        f3.aux_production.ground_ops.as_mut().unwrap().wall_breach[0].wall_damage=Some(2);
        assert!(r.w15_begin_frame(&f3).is_ok());r.refresh_joint(&f3);
        let op3=r.mobility.joint_director.active().cloned().unwrap();
        assert_eq!(op3.progress,2);
        // Decreasing nibble (repair/replace) resets baseline to Unknown, no progress.
        let mut f4=next(clone_host(&f),4);
        f4.aux_production.ground_ops.as_mut().unwrap().wall_breach[0].wall_damage=Some(1);
        assert!(r.w15_begin_frame(&f4).is_ok());r.refresh_joint(&f4);
        let op4=r.mobility.joint_director.active().cloned().unwrap();
        assert!(op4.wall_damage_stage.is_none(),"regression resets wall damage Unknown");
        assert_eq!(op4.progress,2,"regression never advances progress");
        // Lost/old Host/Unsupported/Err/budget None clears baseline; no fake progress.
        let mut f5=next(clone_host(&f),5);
        f5.aux_production.ground_ops.as_mut().unwrap().wall_breach[0].wall_damage=None;
        assert!(r.w15_begin_frame(&f5).is_ok());r.refresh_joint(&f5);
        let op5=r.mobility.joint_director.active().cloned().unwrap();
        assert!(op5.wall_damage_stage.is_none());
        assert_eq!(op5.progress,2);
        // Reappearance after loss is only a new baseline (level 0/1 does not jump).
        let mut f6=next(clone_host(&f),6);
        f6.aux_production.ground_ops.as_mut().unwrap().wall_breach[0].wall_damage=Some(0);
        assert!(r.w15_begin_frame(&f6).is_ok());r.refresh_joint(&f6);
        let op6=r.mobility.joint_director.active().cloned().unwrap();
        assert_eq!(op6.wall_damage_stage,Some(((11,11),0)));
        assert_eq!(op6.progress,2);
        let mut f7=next(clone_host(&f),7);
        f7.aux_production.ground_ops.as_mut().unwrap().wall_breach[0].wall_damage=Some(1);
        assert!(r.w15_begin_frame(&f7).is_ok());r.refresh_joint(&f7);
        let op7=r.mobility.joint_director.active().cloned().unwrap();
        assert_eq!(op7.progress,7);
        // Wall redirect/replacement resets baseline (different wall exact plan).
        let mut f8=next(clone_host(&f),8);
        {
            let g=f8.aux_production.ground_ops.as_mut().unwrap();
            g.wall_breach[0].wall=p(12,11);
            g.wall_breach[0].post=p(13,10);
            g.wall_breach[0].wall_damage=Some(9);
        }
        assert!(r.w15_begin_frame(&f8).is_ok());r.refresh_joint(&f8);
        let op8=r.mobility.joint_director.active().cloned().unwrap();
        assert_eq!(op8.wall,Some((12,11)));
        // Wall change resets the damage baseline; refresh's own stage move to
        // Breach sets progress=now(8), not a wall-nibble advance. The new nibble
        // is baseline only and equal next-frame nibble must not renew again.
        assert_eq!(op8.wall_damage_stage,Some(((12,11),9)),"new wall baseline only");
        assert_eq!(op8.progress,8,"wall switch reset via refresh stage move, not old nibble");
        let mut f9=next(clone_host(&f),9);
        {
            let g=f9.aux_production.ground_ops.as_mut().unwrap();
            g.wall_breach[0].wall=p(12,11);
            g.wall_breach[0].post=p(13,10);
            g.wall_breach[0].wall_damage=Some(9);
        }
        assert!(r.w15_begin_frame(&f9).is_ok());r.refresh_joint(&f9);
        let op9=r.mobility.joint_director.active().cloned().unwrap();
        assert_eq!(op9.wall_damage_stage,Some(((12,11),9)));
        assert_eq!(op9.progress,8,"equal new-wall nibble does not advance");
    }
}
