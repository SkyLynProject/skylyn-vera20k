use super::*;
use crate::ra2::l0::advance_policy::{rotation_due, rotation_recovered};
use crate::ra2::runtime::w15::passes;
use crate::ra2::runtime::w15_runtime::{DomainCollectOptions,DomainCollectResult,DomainCommitOutcome,DomainIntent};
#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord)]
pub struct Post {
    pub cell: CellKey,
    pub xy: Point,
}
#[derive(Default)]
pub(super) struct Rotation {
    history: BTreeMap<ActorId, (i64, u16)>,
    rests: BTreeMap<ActorId, (i64, Option<(TaskId, Post)>)>,
}
impl Rotation {
    pub(super) fn resting(&self, id: ActorId) -> bool {
        self.rests.contains_key(&id)
    }
}
/// Same exposure/veto evidence used by both the late rotation pass and the
/// early safety prepass: a visible contact within ten cells or a confirmed
/// observed HP drop. No hidden/remembered object is consulted.
fn fallback_exposure(front:&Front,u:&Unit,prev:Option<(i64,u16)>)->(u16,bool){
    let drop=prev.filter(|(ty,_)|*ty==u.ty).map_or(0,|(_,p)|p.saturating_sub(u.hp));
    let danger=front.contacts.iter().any(|c|dist(c.xy,u.xy)<=10);
    (drop,danger||drop>0)
}
/// Existing rotation post veto/selection: closer to home, farther from every
/// visible contact, not already reserved by another resting unit.
fn fallback_post(front:&Front,r:&Rotation,u:&Unit)->Option<Post>{
    let separation=|xy|front.contacts.iter().map(|c|dist(c.xy,xy)).min().unwrap_or(i32::MAX);
    let home=|xy|front.bases.iter().map(|&b|dist(b,xy)).min().unwrap_or(i32::MAX);
    u.posts.iter().copied().filter(|p|{
        home(p.xy)<home(u.xy)&&separation(p.xy)>separation(u.xy)
            &&!r.rests.values().any(|(_,a)|a.is_some_and(|(_,other)|other==*p))
    }).max_by_key(|p|(separation(p.xy),std::cmp::Reverse(home(p.xy)),p.cell))
}
struct FallbackIntent{actor:ActorId,ty:i64,post:Post}
impl DomainIntent for FallbackIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,_f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                rt.director.active.remove(&self.actor);
                rt.director.rotation.rests.insert(self.actor,(self.ty,Some((*task,self.post))));
            }
            _=>{} // backend rollback restored any replaced old task/active entry
        }
    }
}
struct RotateIntent{actor:ActorId,ty:i64,post:Post}
impl DomainIntent for RotateIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,_f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                rt.director.active.remove(&self.actor);
                rt.director.rotation.rests.insert(self.actor,(self.ty,Some((*task,self.post))));
            }
            // Non-Submitted: backend rolled back any replaced old task; owner
            // active/rests stay unchanged (no premature rest publication).
            _=>{}
        }
    }
}
impl Runtime {
    /// W15 safety prepass: submit a rank-0 FallBack for currently threatened/
    /// damaged units from a complete current Front before weaker economic/
    /// expansion/regroup passes can commit. Reuses the rotation exposure/veto/
    /// post rules and never overrides positive/unknown ground_ops danger,
    /// ballistic, public-strike or incomplete tactical-hazard evidence. Only
    /// interruptible, authorised, own-session, non-deployed (host gate) units
    /// with a host-vetted post are eligible. One early order per call; on
    /// success the committed rank-0 decision makes later weaker same-actor
    /// proposals fail at the W15 Gate. Full pending-input integration remains
    /// Lead HOOK (runtime.rs call site).
    pub(in crate::ra2::runtime) fn start_safety_fallback(&mut self,f:&HostSnapshot,_sink:&mut impl CommandSink<Order>)->Report{
        if f.stamp.tick!=f.now||f.own_pages==0{return Report::Waiting;}
        let Some(front)=f.front.as_ref().filter(|front|front.complete)else{return Report::Waiting;};
        if front.units.is_empty(){return Report::Waiting;}
        let ground=f.aux_production.ground_ops.as_ref().filter(|g|g.at==f.now&&g.scene);
        if let Some(g)=ground{
            if g.hazards_unknown{return Report::Waiting;}
            if g.danger.iter().any(|d|d.choose(|_|true).is_some()){return Report::Waiting;}
            if g.strikes_checked&&!g.strikes_complete{return Report::Waiting;}
        }
        let now=f.now;
        let mut candidates=Vec::new();
        for u in &front.units{
            if !f.auth.permits(u.id,Domain::Forces)||u.id.session!=self.session{continue;}
            if !u.interruptible||u.posts.is_empty(){continue;}
            if self.director.rotation.rests.contains_key(&u.id){continue;}
            // Only our own managed March old task may be held; any other L2
            // holder (engagement/guard/mobility/pose) must never be overwritten.
            let managed_task=self.director.active.get(&u.id).map(|m|m.task);
            if let Some(holder)=self.l2.holder(&Resource::Actor(u.id))
                &&managed_task!=Some(holder){continue;}
            if let Some(slice)=&u.tactical{
                if !slice.complete(){continue;}
            }
            if let Some(g)=ground{
                let at=Post{cell:u.cell,xy:u.xy};
                if g.strikes.iter().any(|z|z.covers(at)){continue;}
                if g.ballistic.iter().any(|p|p.actor==u.id
                    &&(p.covered||p.unknown||p.partial||p.timing_unknown||p.deployed)){continue;}
            }
            let prev=self.director.rotation.history.get(&u.id).copied();
            let (drop,exposed)=fallback_exposure(front,u,prev);
            if !exposed||(!rotation_due(u.hp,drop,false,false,exposed)&&u.hp>600){continue;}
            let managed=self.director.active.get(&u.id).is_some_and(|m|
                m.ty==u.ty&&self.l2.permits(m.task,u.id,Domain::Forces,&f.auth,now));
            if !managed&&!u.idle{continue;}
            candidates.push(u);
        }
        candidates.sort_by_key(|u|(u.hp,u.id));
        for u in candidates{
            let Some(post)=fallback_post(front,&self.director.rotation,u)else{continue;};
            let action=Order::FallBack{ty:u.ty,post};
            let spec=TaskSpec{actor:u.id,domain:Domain::Forces,goal:action,
                claims:vec![Resource::Shared(format!("rally:{}",post.cell.0))],
                deadline:now.saturating_add(450),no_progress_limit:120};
            // W15 P1-4: collect only; old active TaskId is passed as replace and
            // stays untouched until unified commit. Backend atomically retires
            // old on Submitted and rolls it back on Host/L2 failure. No pre
            // pause/checkpoint and no local submit in this pass.
            let old=self.director.active.get(&u.id).map(|m|m.task);
            if let Some(old_task)=old{
                let valid=self.l2.task(old_task).is_some_and(|t|t.state.active()
                    &&t.spec.actor==u.id&&t.spec.domain==Domain::Forces);
                if !valid {continue;}
                if self.l2.holder(&Resource::Actor(u.id))!=Some(old_task){continue;}
            }
            let replace:std::collections::BTreeSet<TaskId>=old.into_iter().collect();
            let result=self.w15_collect_safety_new(f,passes::SAFETY_FALLBACK,spec,&replace,
                DomainCollectOptions::default(),Box::new(FallbackIntent{actor:u.id,ty:u.ty,post}));
            match result{
                DomainCollectResult::Collected(_)=>{return Report::Waiting;}
                DomainCollectResult::Deferred|DomainCollectResult::Rejected=>{continue;}
            }
        }
        Report::Waiting
    }
    pub(super) fn rotate(
        &mut self,
        f: &HostSnapshot,
        front: &Front,
        available: bool,
        _sink: &mut impl CommandSink<Order>,
    ) -> Report {
        let pending: Vec<(Unit, Option<TaskId>)> = {
            let d = &mut self.director;
            let r = &mut d.rotation;
        let now = f.now;
        let mut candidates = vec![];
        r.history
            .retain(|id, _| front.units.iter().any(|u| u.id == *id));
        r.rests.retain(|id, (ty, task)| {
            if !front.units.iter().any(|u| u.id == *id && u.ty == *ty)
                || !f.auth.permits(*id, Domain::Forces)
            {
                if let Some((id, _)) = task {
                    self.l2.cancel(*id)
                }
                return false;
            }
            true
        });
        for u in &front.units {
            if !f.auth.permits(u.id, Domain::Forces) || u.id.session != self.session {
                continue;
            }
            let prev = r.history.get(&u.id).copied();
            r.history.insert(u.id, (u.ty, u.hp));
            let danger = front.contacts.iter().any(|c| dist(c.xy, u.xy) <= 10);
            let (drop, exposed) = fallback_exposure(front, u, prev);
            if let Some((_, pending)) = r.rests.get_mut(&u.id) {
                if let Some((task, post)) = *pending {
                    let left = dist(u.xy, post.xy);
                    self.l2.observe(
                        task,
                        if left <= 1 {
                            Evidence::Satisfied
                        } else {
                            Evidence::Remaining(left as u64)
                        },
                        now,
                    );
                    if self.l2.task(task).is_some_and(|t| t.state.active()) {
                        continue;
                    }
                    *pending = None;
                }
                if front.complete
                    && u.idle
                    && rotation_recovered(u.hp, &Fact::Known(!danger), &Fact::Known(false))
                {
                    r.rests.remove(&u.id);
                    d.cooldown.insert(u.id, now.saturating_add(60));
                }
                continue;
            }
            let managed = d.active.get(&u.id).is_some_and(|m| {
                m.ty == u.ty && self.l2.permits(m.task, u.id, Domain::Forces, &f.auth, now)
            });
            if self.l2.holder(&Resource::Actor(u.id))
                .is_some_and(|holder|Some(holder)!=d.active.get(&u.id).map(|m|m.task)){continue;}
            if !managed && !u.idle {
                continue;
            }
            if !rotation_due(u.hp, drop, false, false, exposed) && u.hp > 600 {
                continue;
            }
            if !available || !front.complete || !exposed || !u.interruptible || u.posts.is_empty() {
                if !exposed || u.posts.is_empty() || !u.interruptible {
                    if let Some(m) = d.active.remove(&u.id) {
                        self.l2.cancel(m.task)
                    }
                    r.rests.insert(u.id, (u.ty, None));
                }
                continue;
            }
            candidates.push(u);
        }

            candidates.sort_by_key(|u| (u.hp, u.id));
            candidates.into_iter().map(|u| {
                let old = d.active.get(&u.id).map(|m| m.task);
                (u.clone(), old)
            }).collect()
        };
        for (u, old) in pending {
            let Some(post) = fallback_post(front, &self.director.rotation, &u) else { continue; };
            let action = Order::FallBack { ty: u.ty, post };
            let spec = TaskSpec { actor: u.id, domain: Domain::Forces, goal: action,
                claims: vec![Resource::Shared(format!("rally:{}", post.cell.0))],
                deadline: f.now.saturating_add(450), no_progress_limit: 120 };
            // W15 P1-4 rotation replacement: old active task goes in replace set;
            // no pre-assign/pause/cancel. Backend restores old task atomically on
            // Host refusal, while Submitted callback replaces active with rest.
            if let Some(old_task) = old {
                let valid = self.l2.task(old_task).is_some_and(|t| t.state.active()
                    && t.spec.actor == u.id && t.spec.domain == Domain::Forces);
                if !valid || self.l2.holder(&Resource::Actor(u.id)) != Some(old_task) { continue; }
            }
            let replace: BTreeSet<TaskId> = old.into_iter().collect();
            let result = self.w15_collect_new_task(f, passes::FRONT_RESPOND, spec, &replace,
                DomainCollectOptions::default(), Box::new(RotateIntent { actor: u.id, ty: u.ty, post }));
            match result {
                DomainCollectResult::Collected(_) => return Report::Waiting,
                DomainCollectResult::Deferred => return Report::Waiting,
                DomainCollectResult::Rejected => {
                    return if f.autonomous { Report::Waiting } else { Report::Stopped("withdrawal refused") };
                }
            }
        }
        Report::Waiting
    }
}

#[cfg(test)]
mod safety_fallback_tests{
    use super::*;
    use crate::core::{Authority,CommandSink,Domain,Fact,TaskId,Submit,Proposal,TaskSpec,Resource,snapshot};
    use crate::ra2::CellKey;
    use crate::ra2::runtime::{Asset,AuxiliaryLines,HostSnapshot,Line,Order,Report,Role,Runtime};
    use crate::ra2::runtime::front::{Contact,Front,Unit};
    use crate::ra2::runtime::ground_ops as g;

    fn id(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:n as u64}}
    fn p(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn host()->HostSnapshot{
        let assets=vec![Asset{id:id(1),ty:100,role:Role::Yard,cell:p(1,10).cell,ready:true,radar:false}];
        let unit=Unit{id:id(20),ty:70,xy:(10,10),cell:p(10,10).cell,idle:true,firing:false,target:None,
            hp:500,interruptible:true,posts:vec![p(5,10)],native:None,tactical:None};
        let contact=Contact{target:90,ty:990,hp:200,cell:p(12,10).cell,xy:(12,10),building:false};
        let own_types=vec![(id(1),100),(id(20),70)];
        let auth=Authority{epoch:1,allowed:own_types.iter().flat_map(|(id,_)|[(*id,Domain::Production),(*id,Domain::Forces)]).collect()};
        HostSnapshot{native_production:None,stamp:snapshot::SnapshotStamp{tick:1,revision:1,host_generation:Fact::Unknown},
            own_handles:own_types.iter().map(|(a,_)|a.native).collect(),own_pages:1,own_types,
            auxiliary:AuxiliaryLines::default(),native_land:None,defense:Default::default(),aux_production:Default::default(),
            autonomous:true,power:Some(100),now:1,auth,assets,offers:vec![],cash:0,line:Line::Empty,
            site:None,district:None,front:Some(Front{units:vec![unit],points:vec![],bases:vec![(1,10)],
                contacts:vec![contact],complete:true,scout_seen:vec![]})}
    }
    #[derive(Default)]struct Sink(Vec<(ActorId,Order)>);
    impl CommandSink<Order> for Sink{fn submit(&mut self,actor:ActorId,action:&Order)->bool{self.0.push((actor,*action));true}}
    fn w15_begin(r:&mut Runtime,f:&HostSnapshot){assert!(r.w15_begin_frame(f).is_ok(),"W15 frame begins");}
    fn commit_fallback(r:&mut Runtime,f:&HostSnapshot,sink:&mut impl CommandSink<Order>)->Report{
        w15_begin(r,f);
        let collect=r.start_safety_fallback(f,sink);
        let commit=r.w15_commit_main(f,sink);
        if commit==Report::Submitted{commit}else{collect}
    }
    fn commit_rotate(r:&mut Runtime,f:&HostSnapshot,front:&Front,sink:&mut impl CommandSink<Order>)->Report{
        w15_begin(r,f);
        let collect=r.rotate(f,front,true,sink);
        let commit=r.w15_commit_main(f,sink);
        if commit==Report::Submitted{commit}else{collect}
    }

    #[test]
    fn safety_fallback_prepass_submits_rank0_and_blocks_later_weak_order(){
        // Manual/non-autonomous path is the existing rotation.rs FallBack
        // consumer; the prepass also works under autonomous mode.
        let mut f=host();f.autonomous=false;
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_safety_fallback(&f,&mut sink),Report::Waiting);
        assert!(sink.0.is_empty(),"safety fallback collect must not call sink");
        assert!(r.director.rotation.rests.is_empty(),"collect must not mutate owner state");
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert_eq!(sink.0.len(),1);
        assert_eq!(sink.0[0].0,id(20));
        assert!(matches!(sink.0[0].1,Order::FallBack{ty:70,post} if post==p(5,10)));
        assert_eq!(r.director.rotation.rests.len(),1);
        // Rank-0 FallBack is committed in W15 Gate; a later weak same-actor
        // ordinary proposal is denied before reaching Gateway/sink.
        let weak=Order::Scout{ty:70,cell:p(2,10).cell};
        let result=r.submit_order(Proposal{task:TaskId(0),revision:0,actor:id(20),domain:Domain::Forces,action:weak},&f,&mut sink);
        assert_eq!(result,Submit::Denied);
        assert_eq!(sink.0.len(),1,"denied weak proposal never reaches the sink");
        // Late rotation observes the already-active rest; no duplicate FallBack.
        let mut late=Sink::default();
        let front=f.front.as_ref().unwrap();
        assert_eq!(commit_rotate(&mut r,&f,front,&mut late),Report::Waiting);
        assert!(late.0.is_empty());
    }

    #[test]
    fn safety_fallback_collect_uses_safety_review_prepend_and_veto_once(){
        let mut f=host();f.autonomous=false;
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_safety_fallback(&f,&mut sink),Report::Waiting);
        assert!(sink.0.is_empty(),"safety collect leaves no sink effect");
        assert!(r.director.rotation.rests.is_empty(),"safety collect leaves owner state untouched");
        assert!(r.l2.holder(&Resource::Actor(id(20))).is_none(),"safety collect creates no task");
        // Safety review prepends the collected urgent replacement and a veto
        // removes weaker winners; the safety ask still commits once with its
        // callback recording the rest lease.
        r.w15_safety_veto(id(20));
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert_eq!(sink.0.len(),1,"unified commit reaches Host once after safety review");
        assert_eq!(sink.0[0].0,id(20));
        assert!(matches!(sink.0[0].1,Order::FallBack{ty:70,post} if post==p(5,10)));
        assert!(r.director.rotation.rests.contains_key(&id(20)),"intent callback ran once after commit");
        assert_eq!(r.director.rotation.rests.len(),1);
    }
    #[test]
    fn safety_fallback_prepass_is_conservative_on_incomplete_or_unknown_evidence(){
        // Incomplete front: no early safety order.
        let mut f=host();f.front.as_mut().unwrap().complete=false;
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        assert_eq!(r.start_safety_fallback(&f,&mut sink),Report::Waiting);
        assert!(sink.0.is_empty());
        // Non-interruptible/deployed host-gated unit: no order.
        let mut f=host();f.front.as_mut().unwrap().units[0].interruptible=false;
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        r.start_safety_fallback(&f,&mut sink);assert!(sink.0.is_empty());
        // No current visible threat and no HP drop: no fallback.
        let mut f=host();f.front.as_mut().unwrap().contacts.clear();
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        r.start_safety_fallback(&f,&mut sink);assert!(sink.0.is_empty());
        // Unknown hazard evidence or incomplete strike review blocks the prepass.
        let mut f=host();f.aux_production.ground_ops=Some(g::Frame{at:1,scene:true,hazards_unknown:true,..Default::default()});
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        r.start_safety_fallback(&f,&mut sink);assert!(sink.0.is_empty());
        let mut f=host();f.aux_production.ground_ops=Some(g::Frame{at:1,scene:true,strikes_checked:true,strikes_complete:false,..Default::default()});
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        r.start_safety_fallback(&f,&mut sink);assert!(sink.0.is_empty());
        // Positive strike zone covering the actor or partial/unknown ballistic
        // plan for the actor: this safety prepass must not override that evidence.
        let mut f=host();f.aux_production.ground_ops=Some(g::Frame{at:1,scene:true,strikes_checked:true,strikes_complete:true,
            strikes:vec![g::StrikeZone{center:p(10,10),kinds:1,radius:0}],..Default::default()});
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        r.start_safety_fallback(&f,&mut sink);assert!(sink.0.is_empty());
        let mut f=host();f.aux_production.ground_ops=Some(g::Frame{at:1,scene:true,
            ballistic:vec![g::BallisticPlan{actor:id(20),ty:70,at:p(10,10),covered:false,unknown:false,partial:true,
                guided:false,timing_unknown:false,timely:None,deadline:None,deployed:false,move_to:None}],..Default::default()});
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        r.start_safety_fallback(&f,&mut sink);assert!(sink.0.is_empty());
    }
    #[derive(Default)]struct RejectSink(Vec<(ActorId,Order)>);
    impl CommandSink<Order> for RejectSink{fn submit(&mut self,actor:ActorId,action:&Order)->bool{self.0.push((actor,*action));false}}
    fn seed_active_march(r:&mut Runtime,f:&HostSnapshot){
        let goal=Contact{target:90,ty:990,hp:200,cell:p(12,10).cell,xy:(12,10),building:false};
        let spec=TaskSpec{actor:id(20),domain:Domain::Forces,goal:Order::Advance{ty:70,goal},
            claims:vec![],deadline:600,no_progress_limit:180};
        let task=r.l2.assign(spec,&f.auth,1).expect("old active lease");
        r.director.active.insert(id(20),super::super::March{task,ty:70,goal});
    }
    #[test]
    fn safety_fallback_failed_submit_preserves_old_lease_and_success_replaces_once(){
        let mut f=host();f.autonomous=false;
        let mut r=Runtime::new(1,1,1);
        seed_active_march(&mut r,&f);
        let old=r.l2.holder(&Resource::Actor(id(20))).expect("seeded old lease");
        let mut reject=RejectSink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_safety_fallback(&f,&mut reject),Report::Waiting);
        assert!(reject.0.is_empty(),"collect must not reach rejecting Host sink");
        assert_eq!(r.w15_commit_main(&f,&mut reject),Report::Waiting);
        assert_eq!(reject.0.len(),1);
        assert!(matches!(reject.0[0].1,Order::FallBack{ty:70,post} if post==p(5,10)));
        // Failed submit: old managed task and lease remain active, Director
        // active entry is intact, and no rest was published for the new task.
        assert!(r.l2.task(old).is_some_and(|t|t.state.active()));
        assert_eq!(r.l2.holder(&Resource::Actor(id(20))),Some(old));
        assert_eq!(r.director.active.get(&id(20)).map(|m|m.task),Some(old));
        let restored = r.l2.task(old).unwrap();
        assert_eq!(restored.revision, 1, "failed admission must restore exact revision");
        assert_eq!(restored.assigned_at, 1);
        assert_eq!(restored.resumed_at, 1);
        assert_eq!(restored.observed_at, 1);
        assert_eq!(restored.last_progress, 1);
        assert!(!r.l2.organization().events().any(|e| e.task == old
            && e.kind == crate::core::organization::OrgEventKind::Resumed));
        assert!(r.director.rotation.rests.is_empty());
        // Same-tick repeat must not duplicate a rejected submission; the old
        // lease still belongs to the original task.
        let mut repeat=RejectSink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_safety_fallback(&f,&mut repeat),Report::Waiting);
        let _=r.w15_commit_main(&f,&mut repeat);
        assert!(repeat.0.is_empty(),"W15/Gateway debounce blocks same-tick duplicate");
        assert_eq!(r.l2.holder(&Resource::Actor(id(20))),Some(old));
        // After the debounce interval, a successful replacement retires the
        // old task once and installs exactly one active rest lease.
        f.now=100;f.stamp.tick=100; // W15 failed-commit auto fail-hold horizon is 90 ticks
        let mut accept=Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_safety_fallback(&f,&mut accept),Report::Waiting);
        assert!(accept.0.is_empty());
        assert_eq!(r.w15_commit_main(&f,&mut accept),Report::Submitted);
        assert_eq!(accept.0.len(),1);
        let new=r.l2.holder(&Resource::Actor(id(20))).expect("new active lease");
        assert_ne!(new,old);
        assert!(r.l2.task(old).is_some_and(|t|t.state==crate::core::TaskState::Cancelled));
        assert!(r.l2.task(new).is_some_and(|t|t.state.active()&&t.spec.goal==accept.0[0].1));
        assert!(!r.director.active.contains_key(&id(20)));
        assert!(matches!(r.director.rotation.rests.get(&id(20)),Some((70,Some((task,_)))) if *task==new));
        // Late/stale old task cannot regain command rights after replacement.
        assert_eq!(r.l2.resume(old,700,&std::collections::BTreeSet::new(),&f.auth,40),Err(crate::core::AssignError::NotPaused));
        let mut late=Sink::default();
        assert_eq!(commit_fallback(&mut r,&f,&mut late),Report::Waiting);
        assert!(late.0.is_empty(),"active rest blocks a duplicate FallBack at the same evidence");
    }
    #[test]
    fn safety_fallback_revoked_authority_leaves_old_lease_untouched_and_no_submit(){
        let mut f=host();f.autonomous=false;
        let mut r=Runtime::new(1,1,1);
        seed_active_march(&mut r,&f);
        let old=r.l2.holder(&Resource::Actor(id(20))).expect("seeded old lease");
        f.auth.allowed.retain(|&(a,d)|!(a==id(20)&&d==Domain::Forces));
        let mut sink=Sink::default();
        assert_eq!(commit_fallback(&mut r,&f,&mut sink),Report::Waiting);
        assert!(sink.0.is_empty(),"revoked actor is never submitted or paused");
        assert!(r.l2.task(old).is_some_and(|t|t.state.active()));
        assert_eq!(r.l2.holder(&Resource::Actor(id(20))),Some(old));
        assert_eq!(r.director.active.get(&id(20)).map(|m|m.task),Some(old));
        // A paused/temporary old lease cannot be resumed after authority is gone
        // (explicit Coordinator boundary; production path leaves it untouched).
        r.l2.pause(old,EndReason::Cancelled);
        assert!(r.l2.resume(old,700,&std::collections::BTreeSet::new(),&f.auth,1).is_err());
        assert!(r.l2.task(old).is_some_and(|t|t.state==crate::core::TaskState::Paused&&t.grant_epoch!=0));
    }

    #[test]
    fn rotation_failed_submit_preserves_old_active_task_and_lease() {
        let f = host();
        let mut r = Runtime::new(1, 1, 1);
        seed_active_march(&mut r, &f);
        let old = r.l2.holder(&Resource::Actor(id(20))).expect("seeded old lease");
        let front = f.front.as_ref().unwrap();
        let mut reject = RejectSink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.rotate(&f, front, true, &mut reject), Report::Waiting);
        assert!(reject.0.is_empty(),"rotate collect must not call sink");
        assert_eq!(r.w15_commit_main(&f, &mut reject), Report::Waiting);
        assert_eq!(reject.0.len(), 1);
        assert!(matches!(reject.0[0].1, Order::FallBack { .. }));
        assert!(r.l2.task(old).is_some_and(|t| t.state.active()));
        assert_eq!(r.l2.task(old).map(|t| t.revision), Some(1));
        assert_eq!(r.l2.holder(&Resource::Actor(id(20))), Some(old));
        assert_eq!(r.director.active.get(&id(20)).map(|m| m.task), Some(old));
        assert!(!r.director.rotation.rests.contains_key(&id(20)));
        // A later accepted replacement retires the old task once and publishes
        // exactly one rest lease.
        let mut f2 = f;
        f2.now = 100; // W15 failed-commit fail-hold horizon is 90 ticks
        f2.stamp.tick = 100;
        let front2 = f2.front.as_ref().unwrap();
        let mut accept = Sink::default();
        assert!(r.w15_begin_frame(&f2).is_ok());
        assert_eq!(r.rotate(&f2, front2, true, &mut accept), Report::Waiting);
        assert!(accept.0.is_empty(),"rotate collect must not call sink");
        assert_eq!(r.w15_commit_main(&f2, &mut accept), Report::Submitted);
        assert_eq!(accept.0.len(), 1);
        let new = r.l2.holder(&Resource::Actor(id(20))).expect("new lease");
        assert_ne!(new, old);
        assert!(r.l2.task(old).is_some_and(|t| t.state == crate::core::TaskState::Cancelled));
        assert!(!r.director.active.contains_key(&id(20)));
        assert!(matches!(r.director.rotation.rests.get(&id(20)), Some((70, Some((task, _)))) if *task == new));
    }
}
