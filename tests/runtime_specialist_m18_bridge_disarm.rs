//! Round 15: bridge repair and own-bomb disarm runtime contract tests.
//! Source-only contract fixtures; no native execution or compilation is performed.
use skylyn::{core::*,ra2::{CellKey,l0::plan_policy::BuildPlanItem as Item,
    runtime::{Asset,AuxiliaryLines,HostSnapshot,Line,Order,Report,Role,Runtime,
        specialist::*,mobility::Pad,front::rotation::Post}}};
fn id(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:n as u64}}
fn p(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
fn who(n:i64)->Identity{Identity{id:id(n),ty:100+n}}
fn infantry(k:Kind)->Actor{Actor{who:who(20),at:p(8,10),kind:k,intent:Intent::Idle,target:0,destination:0,hp:100}}
fn frame(a:Actor,action:Action,targets:Vec<Target>)->HostSnapshot{
    let assets:Vec<_>=[Role::Yard,Role::Building(Item::Power),Role::Building(Item::Barracks),
        Role::Building(Item::Refinery),Role::Building(Item::Weapons),Role::Truck,Role::Building(Item::Aircraft),Role::Yard]
        .into_iter().enumerate().map(|(i,role)|Asset{id:id(i as i64+1),ty:i as i64+1,role,
            cell:if i==7{p(22,14).cell}else{p(1,10).cell},ready:true,radar:false}).collect();
    let people=[a.who].into_iter().collect::<Vec<_>>();
    let own_handles=assets.iter().map(|a|a.id.native).chain(people.iter().map(|a|a.id.native)).collect();
    let own_types=assets.iter().map(|a|(a.id,a.ty)).chain(people.iter().map(|a|(a.id,a.ty))).collect();
    let auth=Authority{epoch:1,allowed:assets.iter().map(|a|(a.id,Domain::Production))
        .chain(people.iter().map(|a|(a.id,Domain::Forces))).collect()};
    let mut f=HostSnapshot{native_production: None,stamp:snapshot::SnapshotStamp{tick:1,revision:1,host_generation:Fact::Unknown},
        own_handles,own_pages:1,own_types,auxiliary:AuxiliaryLines::default(),native_land:None,defense:Default::default(),
        aux_production:Default::default(),autonomous:true,power:Some(100),now:1,auth,assets,offers:vec![],cash:0,
        line:Line::Empty,site:None,district:None,front:None};
    f.aux_production.specialists=Some(Frame{groups:Default::default(),at:1,complete:true,actors:vec![a],carriers:vec![],
        targets,choices:vec![Choice{who:a.who,at:a.at,action,utility:500}]});f
}
fn sf(f:&mut HostSnapshot)->&mut Frame{f.aux_production.specialists.as_mut().unwrap()}
fn tick(f:&mut HostSnapshot,d:u64){f.now+=d;f.stamp.tick=f.now;let now=f.now;sf(f).at=now;}
fn actor_away(f:&mut HostSnapshot){
    f.own_handles.retain(|&raw|raw!=20);f.own_types.retain(|(a,_)|a.native!=20);
    f.auth.allowed.remove(&(id(20),Domain::Forces));sf(f).actors.clear();
}
fn target(k:TargetKind)->Target{Target{raw:91,ty:191,owner:2,at:p(9,10),hp:200,strength:400,kind:k,own:None}}
fn bridge_target()->Target{target(TargetKind::Bridge)}
fn bridge_done()->Target{target(TargetKind::BridgeDone)}
fn disarm_target()->Target{let mut t=target(TargetKind::Disarm);t.own=Some(id(91));t.owner=1;t}
fn disarm_done()->Target{target(TargetKind::DisarmDone)}
fn add_own_carrier(f:&mut HostSnapshot,t:Target){f.own_handles.push(t.raw);f.own_types.push((id(t.raw),t.ty));}
fn bridge_frame()->HostSnapshot{let t=bridge_target();frame(infantry(Kind::Engineer),Action::Capture{target:t},vec![t])}
fn disarm_frame()->HostSnapshot{let t=disarm_target();let mut f=frame(infantry(Kind::Engineer),Action::Capture{target:t},vec![t]);add_own_carrier(&mut f,t);f}
fn rt()->Runtime{Runtime::new(1,1,1)}
#[derive(Default)]struct Sink{orders:Vec<(ActorId,Order)>,reject:bool}
impl CommandSink<Order> for Sink{fn submit(&mut self,id:ActorId,action:&Order)->bool{self.orders.push((id,*action));!self.reject}}

#[test]
fn bridge_repair_submits_once_and_requires_positive_done_witness_in_complete_frame(){
    let mut f=bridge_frame();let mut r=rt();let mut s=Sink::default();
    let t=bridge_target();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    assert_eq!(s.orders,(vec![(id(20),Order::Specialist{who:who(20),at:p(8,10).cell,action:Action::Capture{target:t}})]));
    assert_eq!(r.advance(&f,&mut s),Report::Waiting);
    assert_eq!(s.orders.len(),1);
    assert!(r.specialist_blocked().contains(&20));
    // Still-damaged target (no done witness) is never success.
    tick(&mut f,120);sf(&mut f).choices.clear();
    assert_ne!(r.advance(&f,&mut s),Report::Observed);
    // A done witness with wrong target identity is not success.
    let mut wrong=bridge_done();wrong.raw=92;sf(&mut f).targets=vec![t,wrong];
    assert_ne!(r.advance(&f,&mut s),Report::Observed);
    // Incomplete scan cannot settle even with the exact done witness.
    sf(&mut f).targets=vec![t,bridge_done()];sf(&mut f).complete=false;
    assert_ne!(r.advance(&f,&mut s),Report::Observed);
    // Complete positive visible non-damaged witness settles without own capture claim.
    tick(&mut f,1);sf(&mut f).complete=true;
    assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert!(r.specialist_blocked().is_empty());
    assert!(r.captured_sites(f.now).is_empty());
}

#[test]
fn bridge_target_disappearance_or_actor_loss_is_not_success(){
    let mut f=bridge_frame();let mut r=rt();let mut s=Sink::default();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    tick(&mut f,120);sf(&mut f).choices.clear();sf(&mut f).targets.clear();
    assert_ne!(r.advance(&f,&mut s),Report::Observed);
    assert!(r.captured_sites(f.now).is_empty());
    // Actor loss without a complete own census/proof cannot settle either.
    let mut f2=bridge_frame();let mut r2=rt();let mut s2=Sink::default();
    assert_eq!(r2.advance(&f2,&mut s2),Report::Submitted);
    tick(&mut f2,120);actor_away(&mut f2);sf(&mut f2).choices.clear();sf(&mut f2).targets=vec![bridge_done()];
    assert_ne!(r2.advance(&f2,&mut s2),Report::Observed);
    assert!(r2.captured_sites(f2.now).is_empty());
}

#[test]
fn disarm_submits_once_and_requires_positive_done_witness_on_same_own_carrier(){
    let mut f=disarm_frame();let mut r=rt();let mut s=Sink::default();
    let t=disarm_target();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    assert_eq!(s.orders,(vec![(id(20),Order::Specialist{who:who(20),at:p(8,10).cell,action:Action::Capture{target:t}})]));
    assert_eq!(r.advance(&f,&mut s),Report::Waiting);
    assert_eq!(s.orders.len(),1);
    assert!(r.specialist_blocked().contains(&20));
    // Bomb still attached: no done witness, no success.
    tick(&mut f,120);sf(&mut f).choices.clear();
    assert_ne!(r.advance(&f,&mut s),Report::Observed);
    // DisarmDone bound to another own carrier identity is not success.
    let mut wrong=disarm_done();wrong.own=Some(id(92));sf(&mut f).targets=vec![t,wrong];
    assert_ne!(r.advance(&f,&mut s),Report::Observed);
    // DisarmDone without own carrier binding is not success.
    let mut unbound=disarm_done();unbound.own=None;sf(&mut f).targets=vec![t,unbound];
    assert_ne!(r.advance(&f,&mut s),Report::Observed);
    // Incomplete scan cannot settle even with the exact bound done witness.
    let mut moved=disarm_done();moved.at=p(10,10);
    sf(&mut f).targets=vec![t,moved];sf(&mut f).complete=false;
    assert_ne!(r.advance(&f,&mut s),Report::Observed);
    // Own carrier may have moved: exact raw/type/own identity still settles.
    tick(&mut f,1);sf(&mut f).complete=true;
    assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert!(r.specialist_blocked().is_empty());
    assert!(r.captured_sites(f.now).is_empty());
}

#[test]
fn exploded_or_lost_bomb_carrier_never_credits_disarm_success(){
    let mut f=disarm_frame();let mut r=rt();let mut s=Sink::default();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    tick(&mut f,120);sf(&mut f).choices.clear();sf(&mut f).targets=vec![disarm_done()];
    // Carrier exploded: no longer an own live row; done marker cannot be live.
    f.own_handles.retain(|&raw|raw!=91);f.own_types.retain(|(a,_)|a.native!=91);
    assert_ne!(r.advance(&f,&mut s),Report::Observed);
    assert!(r.captured_sites(f.now).is_empty());
}

#[test]
fn pending_scope_timeout_releases_engineer_and_allows_single_retry(){
    let mut f=bridge_frame();let mut r=rt();let mut s=Sink::default();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    assert_eq!(s.orders.len(),1);
    // Deadline 900 is an uncertain failure, never bridge success.
    tick(&mut f,900);assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert_eq!(s.orders.len(),1);
    assert!(r.captured_sites(f.now).is_empty());
    assert!(r.specialist_blocked().is_empty());
    // Same objective can be retried after the uncertain cooldown expires.
    tick(&mut f,301);assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    assert_eq!(s.orders.len(),2);
}

#[test]
fn capture_action_requires_engineer_and_exact_own_binding_for_bridge_disarm(){
    let cases:Vec<HostSnapshot>=vec![
        {let mut t=bridge_target();t.own=Some(id(91));frame(infantry(Kind::Engineer),Action::Capture{target:t},vec![t])},
        frame(infantry(Kind::Engineer),Action::Capture{target:disarm_done()},vec![disarm_done()]),
        frame(infantry(Kind::Engineer),Action::Capture{target:disarm_done()},vec![disarm_done()]),
        frame(infantry(Kind::Infantry),Action::Capture{target:bridge_target()},vec![bridge_target()]),
        {let mut a=infantry(Kind::Engineer);a.hp=79;frame(a,Action::Capture{target:bridge_target()},vec![bridge_target()])},
        {let mut a=infantry(Kind::Engineer);a.hp=79;let t=disarm_target();let mut f=frame(a,Action::Capture{target:t},vec![t]);add_own_carrier(&mut f,t);f},
    ];
    for f in &cases{let mut r=rt();let mut s=Sink::default();r.advance(f,&mut s);assert!(s.orders.is_empty(),"invalid capture action must not send an order");}
}

#[test]
fn stage_accepts_only_pre_action_bridge_or_disarm_targets(){
    let post=p(8,9);
    let bridge=bridge_target();
    let mut f=frame(infantry(Kind::Engineer),Action::Stage{target:bridge,post},vec![bridge]);
    let mut r=rt();let mut s=Sink::default();assert_eq!(r.advance(&f,&mut s),Report::Submitted);assert_eq!(s.orders.len(),1);
    let disarm=disarm_target();
    let mut f=frame(infantry(Kind::Engineer),Action::Stage{target:disarm,post},vec![disarm]);add_own_carrier(&mut f,disarm);
    let mut r=rt();let mut s=Sink::default();assert_eq!(r.advance(&f,&mut s),Report::Submitted);assert_eq!(s.orders.len(),1);
    // Done witnesses and wrong ownership are never staged.
    let mut bad_bridge=bridge_target();bad_bridge.own=Some(id(91));
    let mut bad_disarm=disarm_target();bad_disarm.own=None;
    let cases:Vec<HostSnapshot>=vec![
        frame(infantry(Kind::Engineer),Action::Stage{target:bridge_done(),post},vec![bridge_done()]),
        frame(infantry(Kind::Engineer),Action::Stage{target:disarm_done(),post},vec![disarm_done()]),
        frame(infantry(Kind::Engineer),Action::Stage{target:bad_bridge,post},vec![bad_bridge]),
        frame(infantry(Kind::Engineer),Action::Stage{target:bad_disarm,post},vec![bad_disarm]),
    ];
    for f in &cases{let mut r=rt();let mut s=Sink::default();r.advance(f,&mut s);assert!(s.orders.is_empty(),"non-actionable bridge/disarm stage must not send");}
}
