//! 12H W15 integration tests (source-only / NOT_RUN).
//! Covers the Runtime submit_order gates through the public `advance` path,
//! plus the pure public W15 arbiter Gate. No existing test is modified.
use skylyn::{
    core::*,
    ra2::{CellKey, l0::plan_policy::BuildPlanItem as Item, runtime::{
        Asset, AuxiliaryLines, HostSnapshot, Line, Order, Report, Role, Runtime,
        arbiter::{self, FairnessBook, Gate, GateResult, ResourceKey},
        economy_ops,
        front::{Contact as FrontContact, Front, Unit as FrontUnit,
            rotation::Post,
            tactical::{Mission, NativeIntent, Victim}},
        ground_ops as g,
        mobility::{Action, Choice, Contact, Frame as MobilityFrame, Intent, Kind, Native, TargetDomain, Unit},
    }},
};

fn id(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:n as u64}}
fn p(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
fn front_idle()->NativeIntent{NativeIntent{mission:Mission::Idle,target:0,destination:0,
    weapon_ready:Some(true),target_in_range:None,can_fire:None}}

#[derive(Default)]
struct Sink{orders:Vec<(ActorId,Order)>,reject:bool}
impl CommandSink<Order> for Sink{
    fn submit(&mut self,actor:ActorId,action:&Order)->bool{self.orders.push((actor,*action));!self.reject}
}

fn mobility_unit(actor:i64)->Unit{
    Unit{id:id(actor),ty:70,at:p(8,10),kind:Kind::Sea,
        native:Native{intent:Intent::Idle,target:0,destination:0,landed:true,ammo:0,
            capacity:0,ready:true,hp:100,passengers:0,zone:3},
        pad:None,cargo_complete:false,cargo:vec![],
        choices:vec![Choice{action:Action::Patrol{goal:p(20,10),post:p(12,10)},utility:100}],
        risk_excluded:false}
}

fn mobility_host(now:u64,actor:i64,plan:Option<g::BallisticPlan>,
    handoffs:Vec<(i64,i64)>,contacts:Vec<Contact>)->HostSnapshot{
    let assets:Vec<_>=[Role::Yard,Role::Building(Item::Power),Role::Building(Item::Barracks),
        Role::Building(Item::Refinery),Role::Building(Item::Weapons),Role::Truck,
        Role::Building(Item::Aircraft),Role::Yard]
        .into_iter().enumerate().map(|(i,role)|Asset{id:id(i as i64+1),ty:i as i64+1,role,
            cell:if i==6{p(4,4).cell}else if i==7{p(22,14).cell}else{p(1,10).cell},
            ready:true,radar:false}).collect();
    let units=vec![mobility_unit(actor)];
    let own_handles:Vec<_>=assets.iter().map(|a|a.id.native).chain(units.iter().map(|u|u.id.native)).collect();
    let own_types:Vec<_>=assets.iter().map(|a|(a.id,a.ty)).chain(units.iter().map(|u|(u.id,u.ty))).collect();
    let auth=Authority{epoch:1,allowed:assets.iter().map(|a|(a.id,Domain::Production))
        .chain(units.iter().map(|u|(u.id,Domain::Forces))).collect()};
    let mut f=HostSnapshot{native_production:None,
        stamp:snapshot::SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
        own_handles,own_pages:1,own_types,auxiliary:AuxiliaryLines::default(),native_land:None,
        defense:Default::default(),aux_production:Default::default(),autonomous:true,
        power:Some(100),now,auth,assets,offers:vec![],cash:0,line:Line::Empty,site:None,
        district:None,front:None};
    f.aux_production.operations=Some(MobilityFrame{observed_at:now,complete:true,contacts,units});
    if let Some(plan)=plan{
        f.aux_production.ground_ops=Some(g::Frame{at:now,scene:true,ballistic:vec![plan],
            ballistics_complete:true,..Default::default()});
    }
    if !handoffs.is_empty(){
        f.aux_production.economy=Some(economy_ops::Frame{at:now,handoffs,..Default::default()});
    }
    f
}

fn plan(actor:i64,covered:bool,unknown:bool,partial:bool)->g::BallisticPlan{
    g::BallisticPlan{actor:id(actor),ty:70,at:p(8,10),covered,unknown,partial,
        guided:false,timing_unknown:false,timely:None,deadline:None,deployed:false,move_to:None}
}

fn mobility_orders(sink:&Sink,actor:i64)->usize{
    sink.orders.iter().filter(|(a,o)|*a==id(actor)&&matches!(o,Order::Mobility{..})).count()
}

#[test]
fn w15_submit_order_ballistic_gate_denies_ordinary_orders_and_allows_evade_ground(){
    // Current grounded frame: covered / unknown / partial each deny the
    // ordinary mobility order before Gateway (no sink order).
    for (covered,unknown,partial) in [(true,false,false),(false,true,false),(false,false,true)]{
        let f=mobility_host(1,20,Some(plan(20,covered,unknown,partial)),vec![],vec![]);
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        r.advance(&f,&mut sink);
        assert_eq!(mobility_orders(&sink,20),0,"ordinary order must be denied",);
    }
    // A plan for another actor, a stale/absent frame, or ordinary contact data
    // must not block the acting unit (no false ballistic trigger).
    let f=mobility_host(1,20,Some(plan(99,true,false,false)),vec![],vec![]);
    let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();r.advance(&f,&mut sink);
    assert_eq!(mobility_orders(&sink,20),1,"another actor's plan is unrelated");
    let mut f=mobility_host(2,20,Some(plan(20,true,false,false)),vec![],vec![]);
    f.aux_production.ground_ops.as_mut().unwrap().at=1; // stale for f.now=2
    let mut r=Runtime::new(2,1,1);let mut sink=Sink::default();r.advance(&f,&mut sink);
    assert_eq!(mobility_orders(&sink,20),1,"stale frame must not deny");
    let ordinary=Contact{id:91,ty:990,at:p(10,10),hp:300,domain:TargetDomain::Sea,building:false};
    let f=mobility_host(1,20,None,vec![],vec![ordinary]);
    let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();r.advance(&f,&mut sink);
    assert_eq!(mobility_orders(&sink,20),1,"ordinary enemy/contact data is not ballistic");
    // Current covered+partial plan allows the actor-local EvadeGround marker
    // through the same submit_order W15 gate (Host admit revalidates later).
    let f=evade_host();
    let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
    let report=r.advance(&f,&mut sink);
    assert_eq!(report,Report::Submitted);
    assert!(sink.orders.iter().any(|(actor,order)|*actor==id(20)
        &&matches!(order,Order::EvadeGround{source,post,..} if *post==p(5,10)
            &&*source==g::projectile_source())),"EvadeGround must pass the W15 ballistic gate");
}

#[test]
fn w15_economy_handoff_guest_filter_denies_only_handoff_actors(){
    let denied=mobility_host(1,20,None,vec![(20,91)],vec![]);
    let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();r.advance(&denied,&mut sink);
    assert_eq!(mobility_orders(&sink,20),0,"handoff actor's new order is denied");
    // Same handoff table, actor 21 is not held: its order still reaches sink.
    let allowed=mobility_host(1,21,None,vec![(20,91)],vec![]);
    let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();r.advance(&allowed,&mut sink);
    assert_eq!(mobility_orders(&sink,21),1,"non-handoff actor is not denied");
}

#[test]
fn w15_rule_gate_denies_unknown_or_updating_after_digest_seen_and_recovers_ready(){
    // Legacy host that never delivered a digest keeps its old behaviour.
    let legacy=mobility_host(1,20,None,vec![],vec![]);
    let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
    assert!(!r.rule_version_seen());
    r.advance(&legacy,&mut sink);
    assert_eq!(mobility_orders(&sink,20),1,"legacy unseen digest stays allowed");

    // Digest seen then Unknown (None/incomplete): new decision denied.
    let mut r=Runtime::new(1,1,1);
    let _=r.observe_rule_version(1,Some(0xaaaa),true);
    assert!(r.rule_publish_allowed());
    let _=r.observe_rule_version(2,None,false);
    assert!(!r.rule_publish_allowed(),"Unknown after seen digest blocks publication");
    let unknown=mobility_host(2,20,None,vec![],vec![]);
    let mut sink=Sink::default();r.advance(&unknown,&mut sink);
    assert_eq!(mobility_orders(&sink,20),0,"Unknown rules must deny submit_order");
    // Complete matching digest restores Ready; the failed attempt did not
    // poison Gateway and its cooldown has elapsed at tick 100.
    let _=r.observe_rule_version(100,Some(0xbbbb),true);
    assert!(r.rule_publish_allowed(),"complete digest restores Ready");
    let ready=mobility_host(100,20,None,vec![],vec![]);
    let mut sink=Sink::default();r.advance(&ready,&mut sink);
    assert_eq!(mobility_orders(&sink,20),1,"Ready permits a new decision");

    // Digest seen then a different partial digest: Updating phase denied.
    let mut r=Runtime::new(1,1,1);
    let _=r.observe_rule_version(1,Some(0xaaaa),true);
    let _=r.observe_rule_version(2,Some(0xbbbb),false);
    assert!(!r.rule_publish_allowed(),"Updating after seen digest blocks publication");
    let updating=mobility_host(2,20,None,vec![],vec![]);
    let mut sink=Sink::default();r.advance(&updating,&mut sink);
    assert_eq!(mobility_orders(&sink,20),0,"Updating rules deny submit_order");
}

#[test]
fn w15_arbiter_gate_strongest_wins_failure_withdraw_and_cross_actor_operations(){
    let a=id(1);let b=id(2);let c=id(3);
    let fairness=FairnessBook::default();
    let mut gate:Gate<&'static str>=Gate::new(10);
    // Order independence within an actor: ordinary accepted first, stronger
    // special later supersedes it; a weaker/equal later ask is denied.
    let GateResult::Accepted{id:first,..}=gate.admit(a,arbiter::RANK_ORDINARY,"march","march",vec![],&fairness)else{panic!("first ask accepted")};
    let GateResult::Accepted{id:stronger,superseded}=gate.admit(a,arbiter::RANK_SPECIAL,"mobility","mobility",vec![],&fairness)else{panic!("stronger ask accepted")};
    assert_eq!(superseded.len(),1);
    assert_eq!(superseded[0].order,"march");
    assert_eq!(gate.decisions().len(),1);
    assert_eq!(gate.decisions()[0].order,"mobility");
    assert!(matches!(gate.admit(a,arbiter::RANK_ORDINARY,"late","late",vec![],&fairness),GateResult::Denied{..}));
    // A failed host submit withdraws the admitted decision; retry is not blocked.
    assert!(gate.withdraw(stronger));
    assert!(gate.decisions().is_empty());
    let GateResult::Accepted{..}=gate.admit(a,arbiter::RANK_ORDINARY,"retry","retry",vec![],&fairness)else{panic!("retry after withdraw accepted")};
    // Cross-actor operations with distinct claims coexist in one frame.
    let mut multi:Gate<&'static str>=Gate::new(11);
    let claim=ResourceKey::Shared("combat.post:1".into());
    let GateResult::Accepted{..}=multi.admit(a,arbiter::RANK_ORDINARY,"a","a",vec![claim.clone()],&fairness)else{panic!("a accepted")};
    let GateResult::Accepted{..}=multi.admit(b,arbiter::RANK_ORDINARY,"b","b",vec![ResourceKey::Shared("combat.post:2".into())],&fairness)else{panic!("b distinct accepted")};
    assert_eq!(multi.decisions().len(),2);
    // Same shared claim at equal rank: earlier admission wins (fairness tied).
    assert!(matches!(multi.admit(c,arbiter::RANK_ORDINARY,"c","c",vec![claim],&fairness),GateResult::Denied{..}));
    // Fairness can let a different actor's equal-rank claim supersede an older winner.
    let mut fair=FairnessBook::default();
    fair.served(a,5); // a was served most recently; b has never been served
    let mut fg:Gate<&'static str>=Gate::new(12);
    let GateResult::Accepted{..}=fg.admit(a,arbiter::RANK_ORDINARY,"a","a",vec![ResourceKey::Target(a)],&fair)else{panic!("a fair accepted")};
    let GateResult::Accepted{superseded}=fg.admit(b,arbiter::RANK_ORDINARY,"b","b",vec![ResourceKey::Target(a)],&fair)else{panic!("b fairness supersedes")};
    assert_eq!(superseded.len(),1);
    assert_eq!(fg.decisions().len(),1);
    assert_eq!(fg.decisions()[0].order,"b");
    // Public rank ladder matches real Order variants.
    assert_eq!(arbiter::rank_of_order(&Order::Scout{ty:70,cell:CellKey(1)}),arbiter::RANK_ORDINARY);
    assert_eq!(arbiter::rank_of_order(&Order::Mobility{ty:70,at:CellKey(1),
        action:Action::Patrol{goal:p(20,10),post:p(12,10)}}),arbiter::RANK_SPECIAL);
}

fn evade_host()->HostSnapshot{
    let assets:Vec<_>=[Role::Yard,Role::Building(Item::Power),Role::Building(Item::Barracks),
        Role::Building(Item::Refinery),Role::Building(Item::Weapons),Role::Truck]
        .into_iter().enumerate().map(|(i,role)|Asset{id:id(i as i64+1),ty:i as i64+1,role,
            cell:p(1,10).cell,ready:true,radar:false}).collect();
    let u=FrontUnit{id:id(20),ty:70,xy:(7,10),cell:p(7,10).cell,idle:true,firing:false,
        target:None,hp:1000,interruptible:true,posts:vec![],native:Some(front_idle()),tactical:None};
    let own_types:Vec<_>=assets.iter().map(|a|(a.id,a.ty)).chain([(u.id,u.ty)]).collect();
    let auth=Authority{epoch:1,allowed:own_types.iter().flat_map(|(id,_)|
        [(*id,Domain::Production),(*id,Domain::Forces)]).collect()};
    let actor=g::Actor{id:id(20),ty:70,at:p(7,10),hp:1000,mission:g::Intent::Guard,
        target:0,destination:0,moving:false,deployed:false,controllable:true,
        pose_capable:false,deploy_target:None,quiet:false,elite:false,irreplaceable:false};
    let ballistic=g::BallisticPlan{actor:id(20),ty:70,at:p(7,10),covered:true,
        unknown:false,partial:false,guided:false,timing_unknown:false,timely:None,
        deadline:None,deployed:false,move_to:Some(p(5,10))};
    let mut f=HostSnapshot{native_production:None,
        stamp:snapshot::SnapshotStamp{tick:1,revision:1,host_generation:Fact::Unknown},
        own_handles:own_types.iter().map(|(a,_)|a.native).collect(),own_types,own_pages:1,
        now:1,auth,assets,auxiliary:AuxiliaryLines::default(),native_land:None,
        defense:Default::default(),aux_production:Default::default(),autonomous:true,
        power:Some(100),offers:vec![],cash:0,line:Line::Empty,site:None,district:None,
        front:Some(Front{units:vec![u],points:vec![],bases:vec![(1,10)],contacts:vec![],
            complete:true,scout_seen:vec![]})};
    f.aux_production.ground_ops=Some(g::Frame{at:1,scene:true,actors:vec![actor],
        ballistic:vec![ballistic],ballistics_complete:true,..Default::default()});
    f
}

#[test]
fn facts02_risk_excluded_unit_is_refused_by_mobility_admission_and_runtime(){
    let action=Action::Patrol{goal:p(20,10),post:p(12,10)};
    let frame=MobilityFrame{observed_at:1,complete:true,contacts:vec![],units:vec![]};
    let mut u=mobility_unit(20);
    assert!(u.admissible(&frame,action));
    u.risk_excluded=true;
    assert!(!u.admissible(&frame,action),"parasite/tank-bunker flag excludes own mobility");
    // Runtime path: a host-projected risk_excluded actor never submits Mobility.
    let mut f=mobility_host(1,20,None,vec![],vec![]);
    f.aux_production.operations.as_mut().unwrap().units[0].risk_excluded=true;
    let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();r.advance(&f,&mut sink);
    assert_eq!(mobility_orders(&sink,20),0,"risk-excluded actor receives no Ferry/Sail/Patrol/Recover order");
}

#[test]
fn strike_warning_or_incomplete_scan_blocks_speculative_ground_evacuation_and_pose(){
    // Incomplete/Err bounded visible scan (H-12H-15) is Unknown: even a
    // known projectile plan carrying a vetted move_to must not be submitted.
    let mut f=evade_host();
    {
        let g=f.aux_production.ground_ops.as_mut().unwrap();
        g.strikes_checked=true;g.strikes_complete=false;
    }
    let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();r.advance(&f,&mut sink);
    assert!(sink.orders.iter().all(|(_,o)|!matches!(o,Order::EvadeGround{..})),
        "incomplete strike scan is Unknown, never safe for speculation");
    // Complete positive warning covering the actor: hold, never move.
    let mut f=evade_host();
    {
        let g=f.aux_production.ground_ops.as_mut().unwrap();
        g.strikes_checked=true;g.strikes_complete=true;
        g.strikes=vec![g::StrikeZone{center:p(8,10),kinds:1,radius:1}];
    }
    let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();r.advance(&f,&mut sink);
    assert!(sink.orders.iter().all(|(_,o)|!matches!(o,Order::EvadeGround{..})));
    // Warning covering the planned post (actor outside the radius): never
    // choose a post inside a publicly warned strike zone.
    let mut f=evade_host();
    {
        let g=f.aux_production.ground_ops.as_mut().unwrap();
        g.strikes_checked=true;g.strikes_complete=true;
        g.strikes=vec![g::StrikeZone{center:p(5,10),kinds:2,radius:0}];
    }
    let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();r.advance(&f,&mut sink);
    assert!(sink.orders.iter().all(|(_,o)|!matches!(o,Order::EvadeGround{..})));
}

fn pose_host()->HostSnapshot{
    let assets:Vec<_>=[Role::Yard,Role::Building(Item::Power),Role::Building(Item::Barracks),
        Role::Building(Item::Refinery),Role::Building(Item::Weapons),Role::Truck]
        .into_iter().enumerate().map(|(i,role)|Asset{id:id(i as i64+1),ty:i as i64+1,role,
            cell:p(1,10).cell,ready:true,radar:false}).collect();
    let victim=Victim{ty:90,contact:FrontContact{target:90,ty:90,hp:200,cell:p(10,10).cell,xy:(10,10),building:false}};
    let u=FrontUnit{id:id(20),ty:70,xy:(7,10),cell:p(7,10).cell,idle:true,firing:false,
        target:None,hp:1000,interruptible:true,posts:vec![],native:Some(front_idle()),tactical:None};
    let own_types:Vec<_>=assets.iter().map(|a|(a.id,a.ty)).chain([(u.id,u.ty)]).collect();
    let auth=Authority{epoch:1,allowed:own_types.iter().flat_map(|(id,_)|[(*id,Domain::Production),(*id,Domain::Forces)]).collect()};
    let actor=g::Actor{id:id(20),ty:70,at:p(7,10),hp:1000,mission:g::Intent::Guard,target:0,destination:0,
        moving:false,deployed:false,controllable:true,pose_capable:true,deploy_target:Some(victim),
        quiet:false,elite:false,irreplaceable:false};
    let mut f=HostSnapshot{native_production:None,
        stamp:snapshot::SnapshotStamp{tick:1,revision:1,host_generation:Fact::Unknown},
        own_handles:own_types.iter().map(|(a,_)|a.native).collect(),own_types,own_pages:1,now:1,
        auth,assets,auxiliary:AuxiliaryLines::default(),native_land:None,defense:Default::default(),
        aux_production:Default::default(),autonomous:true,power:Some(100),offers:vec![],cash:0,
        line:Line::Empty,site:None,district:None,front:Some(Front{units:vec![u],points:vec![],bases:vec![(1,10)],
            contacts:vec![victim.contact],complete:true,scout_seen:vec![]})};
    f.aux_production.ground_ops=Some(g::Frame{at:1,scene:true,actors:vec![actor],danger:vec![],..Default::default()});
    f
}

#[test]
fn pose_timeout_retires_scope_clears_pose_interest_and_allows_same_actor_to_retry(){
    let mut f=pose_host();let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
    assert_eq!(r.advance(&f,&mut sink),Report::Submitted);
    assert_eq!(sink.orders.len(),1);
    assert!(matches!(sink.orders[0].1,Order::InfantryPose{..}));
    assert_eq!(r.pose_interests().len(),1);
    assert!(r.active_pending(CommandScope::InfantryPose(20)));
    // No witness for 600 frames: the timeout must retire the Gateway scope
    // and clear recovered.poses (not merely mark it TimedOutUnknown).
    f.now+=600;f.stamp.tick=f.now;f.stamp.revision+=1;
    {
        let frame=f.aux_production.ground_ops.as_mut().unwrap();
        frame.at=f.now;frame.actors[0].pose_capable=false;
    }
    assert_eq!(r.advance(&f,&mut sink),Report::Observed);
    assert!(r.pose_interests().is_empty());
    assert!(!r.active_pending(CommandScope::InfantryPose(20)));
    assert_eq!(sink.orders.len(),1,"timeout never emits a blind opposite toggle");
    // Same actor is not permanently blocked: re-enabling a valid pose fact
    // submits a fresh authorized InfantryPose.
    f.now+=30;f.stamp.tick=f.now;f.stamp.revision+=1;
    {
        let frame=f.aux_production.ground_ops.as_mut().unwrap();
        frame.at=f.now;frame.actors[0].pose_capable=true;
    }
    assert_eq!(r.advance(&f,&mut sink),Report::Submitted);
    assert_eq!(r.pose_interests().len(),1);
    assert_eq!(sink.orders.len(),2);
}

#[test]
fn rule_gate_supported_but_initial_incomplete_fails_closed_legacy_unsupported_stays_legacy(){
    let f=mobility_host(1,20,None,vec![],vec![]);
    // Supported rules properties but initial RulesComplete=false/unreadable:
    // decisions are withheld even before the first complete digest exists.
    let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
    let update=r.observe_rule_status(1,None,false,true);
    assert!(r.rule_version_seen()&&!update.published&&!r.rule_publish_allowed());
    r.advance(&f,&mut sink);
    assert_eq!(mobility_orders(&sink,20),0,"initial incomplete supported rules must fail closed");
    // Legacy Host (properties Unsupported) keeps the documented legacy path.
    let mut legacy=Runtime::new(1,1,1);let mut s2=Sink::default();
    let update=legacy.observe_rule_status(1,None,false,false);
    assert!(!legacy.rule_version_seen()&&!update.published);
    legacy.advance(&f,&mut s2);
    assert_eq!(mobility_orders(&s2,20),1,"legacy unsupported host retains old behavior");
}

#[test]
fn safety_evade_precedes_weaker_same_frame_mobility_order(){
    let mut f=mobility_host(1,20,Some(plan(20,true,false,false)),vec![],vec![]);
    f.front=evade_host().front;
    {
        let frame=f.aux_production.ground_ops.as_mut().unwrap();
        frame.scene=true;
        frame.actors=vec![g::Actor{id:id(20),ty:70,at:p(7,10),hp:1000,mission:g::Intent::Guard,
            target:0,destination:0,moving:false,deployed:false,controllable:true,pose_capable:false,
            deploy_target:None,quiet:false,elite:false,irreplaceable:false}];
        frame.ballistic[0].at=p(7,10);
        frame.ballistic[0].move_to=Some(p(5,10));
    }
    let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
    let report=r.advance(&f,&mut sink);
    assert!(sink.orders.iter().any(|(a,o)|*a==id(20)&&matches!(o,Order::EvadeGround{..})),
        "safety EvadeGround must be submitted before weaker passes (report {report:?})");
    assert_eq!(mobility_orders(&sink,20),0,"committed safety evade must block weaker mobility in same frame");
}

#[test]
fn fatal_l1_conflict_quarantines_only_declared_dependencies_and_authorized_report_resolve(){
    let hand=HandId(7);
    let a=id(20);
    let left=DecisionClaim::l1("assault", [Dependency::Actor(a),Dependency::Shared("front:main".into())],
        "evidence:left");
    let right=DecisionClaim::l1("hold", [Dependency::Actor(id(22)),Dependency::Shared("front:main".into())],
        "evidence:right");
    let f_a=mobility_host(1,20,None,vec![],vec![]);
    let f_other=mobility_host(1,21,None,vec![],vec![]);
    let mut r=Runtime::new(1,1,1);
    let did=r.record_fatal_conflict(1,left.clone(),right.clone(),[DiagnosticRecipient::Player(hand)],None)
        .expect("valid L1 conflict");
    let mut sink=Sink::default();
    r.advance(&f_a,&mut sink);
    assert_eq!(mobility_orders(&sink,20),0,"quarantined actor is not allowed to submit");
    assert!(r.report_fatal(did, DiagnosticRecipient::Player(hand)).is_ok());
    assert!(r.report_fatal(did, DiagnosticRecipient::L2).is_err());
    assert!(r.resolve_fatal(did, DiagnosticRecipient::L2, 2).is_err());
    assert!(r.fatal_diagnostics().blocks_work(&[Dependency::Actor(a)].into_iter().collect()).is_some());
    // Unrelated actors/tasks are never globally blocked by the same FATAL.
    let mut other=Runtime::new(1,1,1);
    let _=other.record_fatal_conflict(1,left,right,[DiagnosticRecipient::Player(hand)],None).expect("record");
    let mut s2=Sink::default();
    other.advance(&f_other,&mut s2);
    assert_eq!(mobility_orders(&s2,21),1,"unrelated actor continues despite active FATAL");
    assert_eq!(r.resolve_fatal(did, DiagnosticRecipient::Player(hand), 2), Ok(()));
    assert!(r.fatal_diagnostics().blocks_work(&[Dependency::Actor(a)].into_iter().collect()).is_none());
}
