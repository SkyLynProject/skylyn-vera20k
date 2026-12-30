//! M09–M10: one free ordinary infantry hospital transaction. Admission is a
//! current adjacent-cell witness; native Enter remains docking authority.
//! Never infer boarding or discharge from disappearance, a receipt or time.
use super::{HostSnapshot,Order,Report,Runtime,front::rotation::Post,mobility as m,specialist::Identity};
use super::w15::passes;
use super::w15_runtime::{DomainCollectOptions,DomainCollectResult,DomainCommitOutcome,DomainIntent};
use crate::core::*;
fn gateway_effect(gateway:&mut Gateway<Order>,scope:CommandScope,task:TaskId,action:&Order,now:Tick)->bool{
    let bound=gateway.pending_attempt(scope).filter(|a|a.task==task&&&a.action==action)
        .and_then(|a|gateway.pending_actor(scope).map(|actor|(a.revision,actor)));
    let Some((revision,actor))=bound else{return false;};
    gateway.effect_checked_observed(scope,task,revision,actor,action,now,now)
}
fn gateway_settle_refused(gateway:&mut Gateway<Order>,scope:CommandScope,task:TaskId,action:&Order,now:Tick)->bool{
    let bound=gateway.pending_attempt(scope).filter(|a|a.task==task&&&a.action==action)
        .and_then(|a|gateway.pending_actor(scope).map(|actor|(a.revision,actor)));
    let Some((revision,actor))=bound else{return false;};
    gateway.settle_refused_checked(scope,task,revision,actor,action,now)
}
fn gateway_settle_lost(gateway:&mut Gateway<Order>,scope:CommandScope,task:TaskId,action:&Order,now:Tick)->bool{
    let bound=gateway.pending_attempt(scope).filter(|a|a.task==task&&&a.action==action)
        .and_then(|a|gateway.pending_actor(scope).map(|actor|(a.revision,actor)));
    let Some((revision,actor))=bound else{return false;};
    gateway.settle_lost_checked(scope,task,revision,actor,action,now)
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Quote{pub at:Tick,pub patient:Identity,pub from:Post,pub hp:i64,pub strength:i64,
    pub facility:Identity,pub location:Post}
/// A single reversible leg to the positively witnessed hospital apron.
/// Arrival is not medical care; a fresh Enter quote is still mandatory.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Approach{pub q:Quote,pub start:Post}
impl Approach{
    pub fn valid(self,f:&HostSnapshot)->bool{
        let dx=self.start.xy.0.abs_diff(self.q.from.xy.0);
        let dy=self.start.xy.1.abs_diff(self.q.from.xy.1);
        self.q.valid(f)&&(1..=4).contains(&dx.max(dy))&&(dx==0||dy==0||dx==dy)
            &&f.aux_production.theater.as_ref().is_some_and(|t|t.contacts.iter().all(|c|m::distance(c.at,self.start)>18))
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Observation{
    Approached{patient:Identity,at:Post},
    Approaching{patient:Identity,at:Post},
    Inside{patient:i64,ty:i64,facility:i64,facility_ty:i64,hp:i64},
    /// Positive outside observation; return requires a preceding Inside witness.
    Returned{patient:ActorId,ty:i64,facility:ActorId,facility_ty:i64,at:Post,hp:i64,strength:i64,service_clear:bool},
}
#[derive(Clone,Debug,Default)]
pub struct Frame{pub at:Tick,pub quote:Option<Quote>,pub approach:Option<Approach>,pub observation:Option<Observation>}
impl Quote{
    pub fn valid(self,f:&HostSnapshot)->bool{
        self.at==f.now&&self.hp>0&&self.strength>0&&self.hp.saturating_mul(5)<=self.strength.saturating_mul(3)
            &&self.patient.id!=self.facility.id&&f.own_types.contains(&(self.patient.id,self.patient.ty))
            &&f.own_types.contains(&(self.facility.id,self.facility.ty))
            &&f.auth.permits(self.patient.id,Domain::Forces)&&f.auth.permits(self.facility.id,Domain::Forces)
            &&((self.from.xy.0.checked_add(1)==Some(self.location.xy.0)&&self.from.xy.1==self.location.xy.1)
                ||(self.from.xy.1.checked_add(1)==Some(self.location.xy.1)&&self.from.xy.0==self.location.xy.0))
            &&f.aux_production.theater.as_ref().is_some_and(|t|t.at==f.now&&t.contacts_complete
                &&t.contacts.iter().all(|c|m::distance(c.at,self.location)>18&&m::distance(c.at,self.from)>18))
    }
}
#[derive(Clone,Copy)]
struct Pending{q:Quote,task:TaskId,sent:Tick,inside:bool,restored:bool}
#[derive(Clone,Copy)]
struct Leg{q:Approach,task:TaskId,revision:u64,sent:Tick}
#[derive(Default)]
pub(super) struct State{pending:Option<Pending>,leg:Option<Leg>,retry:Tick}
/// W15 deferred commit callback for the two hospital candidates. Collect does
/// not touch hospital/leg/retry state; the callback runs exactly once per
/// Collected token and writes the exact backend task/revision or applies the
/// original retry backoff. The backend has already rolled back failed new
/// tasks, so no owner-side cancel of a new task is required.
enum HospitalIntentKind{Direct(Quote),Approach(Approach)}
struct HospitalIntent{kind:HospitalIntentKind,now:Tick}
impl DomainIntent for HospitalIntent{
    fn on_domain_outcome(&mut self,runtime:&mut Runtime,f:&HostSnapshot,
        outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,revision,..}=>match &self.kind{
                HospitalIntentKind::Direct(q)=>runtime.hospital.pending=Some(Pending{q:*q,
                    task:*task,sent:self.now,inside:false,restored:false}),
                HospitalIntentKind::Approach(a)=>runtime.hospital.leg=Some(Leg{q:*a,
                    task:*task,revision:*revision,sent:self.now}),
            },
            DomainCommitOutcome::Deferred|DomainCommitOutcome::Denied{..}
            |DomainCommitOutcome::Failed{..}|DomainCommitOutcome::Rejected
            |DomainCommitOutcome::Dropped{..}=>{
                runtime.hospital.retry=f.now.saturating_add(180);
            }
        }
    }
}
#[derive(Default)]
pub(super) struct Recovery{pending:Option<Pending>,retry:Tick}
impl State{
    pub(super) fn suspend(&mut self)->Recovery{self.leg=None;Recovery{pending:self.pending.take().map(|mut p|{p.restored=true;p}),retry:self.retry}}
    pub(super) fn restore(&mut self,r:Recovery){self.pending=r.pending;self.retry=r.retry;}
}
impl Runtime{
    pub fn hospital_interest(&self)->Option<Quote>{self.hospital.pending.map(|p|p.q)}
    pub fn hospital_approach_interest(&self)->Option<Approach>{self.hospital.leg.map(|l|l.q)}
    pub(super) fn hospital_step(&mut self,f:&HostSnapshot,frame:&Frame,allow:bool,_sink:&mut impl CommandSink<Order>)->(Report,bool){
        if !f.autonomous||frame.at!=f.now||f.stamp.tick!=f.now{return(Report::Waiting,false);}
        let now=f.now;let scope=CommandScope::HospitalService;
        if let Some(mut p)=self.hospital.pending{
            let q=p.q;
            if now>p.sent{
                match frame.observation{
                    Some(Observation::Inside{patient,ty,facility,facility_ty,hp}) if patient==q.patient.id.native&&ty==q.patient.ty
                        &&facility==q.facility.id.native&&facility_ty==q.facility.ty&&hp>0&&hp<=q.strength
                        &&!f.own_handles.contains(&patient)&&f.own_types.iter().any(|(id,ty)|
                            id.native==facility&&*ty==facility_ty&&(p.restored||*id==q.facility.id))=>{
                        p.inside=true;self.hospital.pending=Some(p);
                    }
                    Some(Observation::Returned{patient,ty,facility,facility_ty,hp,strength,service_clear:true,..})
                        if !p.inside&&f.complete_after(p.sent)
                            &&patient.session==self.session&&facility.session==self.session
                            &&patient.native==q.patient.id.native&&ty==q.patient.ty
                            &&facility.native==q.facility.id.native&&facility_ty==q.facility.ty
                            &&(p.restored||(patient==q.patient.id&&facility==q.facility.id))
                            &&hp>0&&hp<=strength&&strength==q.strength
                            &&f.own_types.contains(&(patient,ty))&&f.own_types.contains(&(facility,facility_ty))
                            &&f.own_handles.contains(&patient.native)&&f.own_handles.contains(&facility.native)
                            &&gateway_settle_refused(&mut self.gateway,scope,p.task,&Order::Hospital{q},now)=>{
                        // A retired token can close the native obligation, but
                        // must never cancel a numerically equal fresh L2 task.
                        if !p.restored{self.l2.cancel(p.task);}
                        self.hospital.pending=None;self.hospital.retry=now.saturating_add(180);
                        return(Report::Observed,false);
                    }
                    Some(Observation::Returned{patient,ty,facility,facility_ty,at,hp,strength,service_clear})
                        if p.inside&&(f.native_production.is_none()||service_clear)
                            &&(p.restored||facility==q.facility.id)
                            &&patient.native==q.patient.id.native&&ty==q.patient.ty
                            &&facility.native==q.facility.id.native&&facility_ty==q.facility.ty
                            &&hp==strength&&strength==q.strength&&m::distance(at,q.location)<=6
                            &&f.own_types.contains(&(patient,ty))&&f.own_types.contains(&(facility,facility_ty))
                            &&gateway_effect(&mut self.gateway,scope,p.task,&Order::Hospital{q},now)=>{
                        if !p.restored{self.l2.observe(p.task,Evidence::Satisfied,now);}
                        self.hospital.pending=None;self.hospital.retry=now.saturating_add(120);
                        return(Report::Observed,false);
                    }
                    _=>{}
                }
            }
            // Facility identity/ownership loss is terminal evidence once an
            // applied dispatch receipt exists; the patient's temporary
            // off-map limbo is not loss. A retired/foreign facility can never
            // be completed by a later stale Inside/Returned observation.
            let facility_lost=f.complete_after(p.sent)
                &&!f.own_types.contains(&(q.facility.id,q.facility.ty));
            if facility_lost
                &&gateway_settle_lost(&mut self.gateway,scope,p.task,&Order::Hospital{q},now){
                if !p.restored{self.l2.cancel(p.task);}
                self.hospital.pending=None;self.hospital.retry=now.saturating_add(180);
                return(Report::Observed,false);
            }
            if now>=p.sent.saturating_add(900){
                // Unknown timeout must release the shared hospital scope and
                // local pending; otherwise one lost service would block every
                // later hospital quote forever. Nothing is reported as healed.
                self.gateway.retire_timeout(scope);
                if !p.restored{self.l2.cancel(p.task);}
                self.hospital.pending=None;self.hospital.retry=now.saturating_add(180);
                return(Report::Observed,false);
            }
            return(Report::Waiting,false);
        }
        if let Some(l)=self.hospital.leg{
            let q=l.q.q;let order=Order::HospitalApproach{a:l.q};
            let arrived=now>l.sent&&f.own_types.contains(&(q.patient.id,q.patient.ty))
                &&frame.observation==Some(Observation::Approached{patient:q.patient,at:q.from});
            if arrived{
                self.gateway.observe_reversible(q.patient.id,l.task,l.revision,&order,now);
                self.l2.observe(l.task,Evidence::Satisfied,now);
                self.hospital.leg=None;
                self.hospital.retry=now.saturating_add(15);
                return(Report::Observed,false);
            }
            if now>l.sent&&f.complete_after(l.sent)
                &&f.own_types.contains(&(q.patient.id,q.patient.ty))
                &&f.own_types.contains(&(q.facility.id,q.facility.ty))
                &&let Some(Observation::Approaching{patient,at})=frame.observation
                &&patient==q.patient {
                self.l2.observe_revision(l.task,1,Evidence::Remaining(u64::from(m::distance(at,q.from))),now);
            }
            if now>=l.sent.saturating_add(240)||!f.own_types.contains(&(q.patient.id,q.patient.ty))
                ||!f.own_types.contains(&(q.facility.id,q.facility.ty)){
                self.l2.cancel(l.task);self.hospital.leg=None;self.hospital.retry=now.saturating_add(180);
            }
            return(Report::Waiting,false);
        }
        if !allow||now<self.hospital.retry||self.gateway.pending(scope){return(Report::Waiting,false);}
        let direct=frame.quote.filter(|q|q.valid(f));
        if direct.is_none()&&let Some(a)=frame.approach.filter(|a|a.valid(f)){
            let q=a.q;let id=q.patient.id;let order=Order::HospitalApproach{a};
            if self.specialist_blocked().contains(&id.native)||self.specialist_blocked().contains(&q.facility.id.native)
                ||self.l2.holder(&Resource::Actor(q.facility.id)).is_some(){return(Report::Waiting,false);}
            let spec=TaskSpec{actor:id,domain:Domain::Forces,goal:order,
                claims:vec![Resource::Shared("house.hospital".into()),Resource::Shared(format!("combat.post:{}",q.from.cell.0))],
                deadline:now.saturating_add(240),no_progress_limit:240};
            let intent=Box::new(HospitalIntent{kind:HospitalIntentKind::Approach(a),now});
            return match self.w15_collect_new_task(f,passes::HOSPITAL,spec,
                &std::collections::BTreeSet::new(),DomainCollectOptions::default(),intent){
                DomainCollectResult::Collected(_)=>(Report::Waiting,true),
                DomainCollectResult::Deferred=>(Report::Waiting,false),
                DomainCollectResult::Rejected=>{
                    self.hospital.retry=now.saturating_add(180);(Report::Waiting,false)
                }
            };
        }
        let Some(q)=direct else{return(Report::Waiting,false);};
        let id=q.patient.id;let order=Order::Hospital{q};
        if self.specialist_blocked().contains(&id.native)||self.specialist_blocked().contains(&q.facility.id.native)
            ||self.l2.holder(&Resource::Actor(q.facility.id)).is_some(){return(Report::Waiting,false);}
        let spec=TaskSpec{actor:id,domain:Domain::Forces,goal:order,
            claims:vec![Resource::Shared("house.hospital".into()),Resource::Shared(format!("hospital.facility:{}",q.facility.id.native))],
            deadline:now.saturating_add(900),no_progress_limit:900};
        let intent=Box::new(HospitalIntent{kind:HospitalIntentKind::Direct(q),now});
        match self.w15_collect_new_task(f,passes::HOSPITAL,spec,
            &std::collections::BTreeSet::new(),DomainCollectOptions::default(),intent){
            DomainCollectResult::Collected(_)=>(Report::Waiting,true),
            DomainCollectResult::Deferred=>(Report::Waiting,false),
            DomainCollectResult::Rejected=>{
                self.hospital.retry=now.saturating_add(180);(Report::Waiting,false)
            }
        }
    }
}

#[cfg(test)]
mod w15_hospital_collect_tests{
    use super::*;
    use crate::core::snapshot::SnapshotStamp;
    use crate::core::{ActorId,Authority,CommandSink,Domain,Fact,Resource,TaskSpec,Tick};
    use crate::ra2::CellKey;
    use crate::ra2::runtime::{AuxiliaryLines,Line as RuntimeLine};
    fn aid(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:n as u64}}
    fn post(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn quote(at:Tick)->Quote{Quote{at,patient:Identity{id:aid(30),ty:130},
        from:post(7,10),hp:40,strength:100,facility:Identity{id:aid(31),ty:131},
        location:post(8,10)}}
    fn host(now:Tick)->HostSnapshot{
        let mut auth=Authority::default();auth.epoch=1;
        for n in [30,31]{auth.allowed.insert((aid(n),Domain::Forces));}
        HostSnapshot{native_production:None,
            stamp:SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles:vec![30,31],own_types:vec![(aid(30),130),(aid(31),131)],
            own_pages:1,auxiliary:AuxiliaryLines::default(),native_land:None,
            defense:Default::default(),aux_production:Default::default(),
            autonomous:true,power:Some(100),now,auth,assets:vec![],offers:vec![],cash:0,
            line:RuntimeLine::Empty,site:None,front:None,district:None}
    }
    #[derive(Default)]
    struct Sink{orders:Vec<(ActorId,Order)>,attempts:usize,reject:bool}
    impl CommandSink<Order> for Sink{
        fn submit(&mut self,actor:ActorId,action:&Order)->bool{
            self.attempts+=1;if self.reject{return false;}
            self.orders.push((actor,*action));true
        }
    }
    fn direct_ask(q:Quote)->(TaskSpec<Order>,Order){
        let order=Order::Hospital{q};
        let spec=TaskSpec{actor:q.patient.id,domain:Domain::Forces,goal:order,
            claims:vec![Resource::Shared("house.hospital".into()),
                Resource::Shared(format!("hospital.facility:{}",q.facility.id.native))],
            deadline:910,no_progress_limit:900};
        (spec,order)
    }
    #[test]
    fn hospital_direct_collect_is_side_effect_free_and_writes_pending_once(){
        let f=host(10);let q=quote(10);let mut r=Runtime::new(1,1,1);
        r.w15_begin_frame(&f).unwrap();
        let (spec,order)=direct_ask(q);
        let token=match r.w15_collect_new_task(&f,passes::HOSPITAL,spec,
            &std::collections::BTreeSet::new(),DomainCollectOptions::default(),
            Box::new(HospitalIntent{kind:HospitalIntentKind::Direct(q),now:10})){
            DomainCollectResult::Collected(t)=>t,other=>panic!("collect failed: {other:?}"),
        };
        assert!(r.hospital.pending.is_none()&&r.hospital.leg.is_none());
        assert_eq!(r.hospital.retry,0);
        assert!(r.l2.task_ids().is_empty());
        assert_eq!(r.l2.reservation_count(),0);
        assert!(r.w15_domain_outcome(token).is_none());
        let mut sink=Sink::default();
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert_eq!(sink.attempts,1);assert_eq!(sink.orders,vec![(q.patient.id,order)]);
        assert_eq!(r.hospital_interest(),Some(q));
        assert!(r.hospital_approach_interest().is_none());
        let p=r.hospital.pending.unwrap();
        assert_eq!(p.sent,10);assert!(!p.inside&&!p.restored);
        let outcome=r.w15_domain_outcome(token).cloned();
        assert!(matches!(outcome,
            Some(DomainCommitOutcome::Submitted{task,revision,..}) if task==p.task&&revision==1));
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Waiting);
        assert_eq!(sink.attempts,1);assert!(r.hospital.pending.is_some());
    }
    #[test]
    fn hospital_approach_collect_writes_leg_with_backend_revision(){
        let f=host(10);let q=quote(10);
        let a=Approach{q,start:post(7,10)};let order=Order::HospitalApproach{a};
        let mut r=Runtime::new(1,1,1);r.w15_begin_frame(&f).unwrap();
        let spec=TaskSpec{actor:q.patient.id,domain:Domain::Forces,goal:order,
            claims:vec![Resource::Shared("house.hospital".into()),
                Resource::Shared(format!("combat.post:{}",q.from.cell.0))],
            deadline:250,no_progress_limit:240};
        let token=match r.w15_collect_new_task(&f,passes::HOSPITAL,spec,
            &std::collections::BTreeSet::new(),DomainCollectOptions::default(),
            Box::new(HospitalIntent{kind:HospitalIntentKind::Approach(a),now:10})){
            DomainCollectResult::Collected(t)=>t,other=>panic!("collect failed: {other:?}"),
        };
        assert!(r.hospital.pending.is_none()&&r.hospital.leg.is_none());
        let mut sink=Sink::default();
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert_eq!(sink.attempts,1);assert_eq!(sink.orders,vec![(q.patient.id,order)]);
        assert_eq!(r.hospital_approach_interest(),Some(a));
        let p=r.hospital.leg.unwrap();
        assert_eq!(p.q,a);assert_eq!(p.sent,10);assert_eq!(p.revision,1);
        let outcome=r.w15_domain_outcome(token).cloned();
        assert!(matches!(outcome,
            Some(DomainCommitOutcome::Submitted{task,revision,..}) if task==p.task&&revision==1));
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Waiting);
        assert_eq!(sink.attempts,1);assert!(r.hospital.leg.is_some());
    }
    #[test]
    fn hospital_host_reject_rolls_back_new_task_and_applies_retry(){
        let f=host(10);let q=quote(10);let mut r=Runtime::new(1,1,1);
        r.w15_begin_frame(&f).unwrap();
        let (spec,order)=direct_ask(q);
        let token=match r.w15_collect_new_task(&f,passes::HOSPITAL,spec,
            &std::collections::BTreeSet::new(),DomainCollectOptions::default(),
            Box::new(HospitalIntent{kind:HospitalIntentKind::Direct(q),now:10})){
            DomainCollectResult::Collected(t)=>t,other=>panic!("collect failed: {other:?}"),
        };
        let mut sink=Sink{reject:true,..Default::default()};
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Waiting);
        assert_eq!(sink.attempts,1);
        assert_eq!(r.w15_domain_outcome(token),Some(&DomainCommitOutcome::Rejected));
        assert!(sink.orders.is_empty());
        assert!(r.hospital.pending.is_none()&&r.hospital.leg.is_none());
        assert_eq!(r.hospital.retry,190);
        assert!(r.l2.active_ids().is_empty());
        assert!(r.l2.holder(&Resource::Actor(q.patient.id)).is_none());
        let _=order;
    }
}
