//! M16 mock-sink contract fixtures; NOT native execution or compile evidence.
use skylyn::{core::*,ra2::{CellKey,l0::plan_policy::BuildPlanItem as Item,
    runtime::{Asset,AuxiliaryLines,HostSnapshot,Line,Order,Report,Role,Runtime,
        specialist::{*,group::{Mode,Site,Manifest,Quote}},mobility::Pad,front::rotation::Post}}};
fn id(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:n as u64}}
fn p(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
fn who(n:i64)->Identity{Identity{id:id(n),ty:100+n}}
fn anchor()->Pad{Pad{id:id(8),ty:8,at:p(22,10)}}
fn actor(n:i64,k:Kind,at:Post)->Actor{Actor{who:who(n),at,kind:k,intent:Intent::Idle,target:0,destination:0,hp:100}}
fn manifest(raws:&[i64])->Manifest{Manifest::new(raws.iter().map(|&n|(n,who(n).ty)).collect()).unwrap()}
fn neutral()->Site{Site{mode:Mode::Garrison,raw:90,ty:190,owner:2,at:p(9,10),own:None,hp:100,cargo:None,space:-1,capacity:8}}
fn owned(mode:Mode,raws:&[i64],hp:u16,at:Post)->Site{
    Site{mode,raw:90,ty:190,owner:1,at,own:Some(id(90)),hp,cargo:Some(manifest(raws)),space:5-raws.len() as i64,capacity:5}
}
fn setup(actors:Vec<Actor>,site:Site)->HostSnapshot{
    let assets:Vec<_>=[Role::Yard,Role::Building(Item::Power),Role::Building(Item::Barracks),
        Role::Building(Item::Refinery),Role::Building(Item::Weapons),Role::Truck,Role::Building(Item::Aircraft),Role::Yard]
        .into_iter().enumerate().map(|(i,role)|Asset{id:id(i as i64+1),ty:i as i64+1,role,
            cell:if i==7{p(22,14).cell}else{p(1,10).cell},ready:true,radar:false}).collect();
    let people=actors.iter().map(|a|a.who).chain(site.own.map(|id|Identity{id,ty:site.ty})).collect::<Vec<_>>();
    let own_handles=assets.iter().map(|a|a.id.native).chain(people.iter().map(|a|a.id.native)).collect();
    let own_types=assets.iter().map(|a|(a.id,a.ty)).chain(people.iter().map(|a|(a.id,a.ty))).collect();
    let auth=Authority{epoch:1,allowed:assets.iter().map(|a|(a.id,Domain::Production))
        .chain(people.iter().map(|a|(a.id,Domain::Forces))).collect()};
    let mut f=HostSnapshot{native_production: None,stamp:snapshot::SnapshotStamp{tick:1,revision:1,host_generation:Fact::Unknown},
        own_handles,own_pages:1,own_types,auxiliary:AuxiliaryLines::default(),native_land:None,defense:Default::default(),
        aux_production:Default::default(),autonomous:true,power:Some(100),now:1,auth,assets,offers:vec![],cash:0,
        line:Line::Empty,site:None,district:None,front:None};
    f.aux_production.specialists=Some(Frame{at:1,complete:true,actors,carriers:vec![],targets:vec![],choices:vec![],
        sea_landings:vec![],groups:group::Frame{sites:vec![site],..Default::default()}});f
}
fn sf(f:&mut HostSnapshot)->&mut Frame{f.aux_production.specialists.as_mut().unwrap()}
fn tick(f:&mut HostSnapshot,d:u64){f.now+=d;f.stamp.tick=f.now;let now=f.now;sf(f).at=now;}
fn rt()->Runtime{let mut r=Runtime::new(1,1,1);r.set_transport_events(true);r.set_spy_events(true);r}
#[derive(Default)]struct Sink(Vec<(ActorId,Order)>);
impl CommandSink<Order> for Sink{fn submit(&mut self,id:ActorId,action:&Order)->bool{self.0.push((id,*action));true}}
fn away(f:&mut HostSnapshot,raw:i64){
    f.own_handles.retain(|&n|n!=raw);f.own_types.retain(|(id,_)|id.native!=raw);
    f.auth.allowed.retain(|(id,_)|id.native!=raw);sf(f).actors.retain(|a|a.who.id.native!=raw);
}
fn show_site(f:&mut HostSnapshot,site:Site){
    f.own_handles.retain(|&n|n!=site.raw);f.own_types.retain(|(id,_)|id.native!=site.raw);
    f.auth.allowed.retain(|(id,_)|id.native!=site.raw);
    if let Some(id)=site.own{f.own_handles.push(site.raw);f.own_types.push((id,site.ty));f.auth.allowed.insert((id,Domain::Forces));}
    sf(f).groups.sites=vec![site];sf(f).choices.clear();
}
fn board(f:&mut HostSnapshot,raw:i64,want:u8){
    let site=sf(f).groups.sites[0];let a=*sf(f).actors.iter().find(|a|a.who.id.native==raw).unwrap();
    let q=Quote{site,anchor:(site.mode==Mode::Ferry).then_some(anchor()),want};
    sf(f).choices=vec![Choice{who:a.who,at:a.at,action:Action::GroupBoard{q},utility:2000}];
}
fn unload(f:&mut HostSnapshot,want:u8){
    let site=sf(f).groups.sites[0];let q=Quote{site,anchor:(site.mode==Mode::Ferry).then_some(anchor()),want};
    sf(f).choices=vec![Choice{who:Identity{id:site.own.unwrap(),ty:site.ty},at:site.at,action:Action::GroupUnload{q},utility:3000}];
}
fn event(at:u64,raw:i64,k:Transfer,mode:Mode,space:i64)->TransferEvent{
    TransferEvent{at,kind:k,passenger:raw,carrier:90,space,garrison:mode==Mode::Garrison}
}
fn returned(f:&mut HostSnapshot,raw:i64,k:Kind,at:Post,fresh:bool){
    let mut a=actor(raw,k,at);if fresh{a.who.id.incarnation+=999;}
    f.own_handles.push(raw);f.own_types.push((a.who.id,a.who.ty));f.auth.allowed.insert((a.who.id,Domain::Forces));sf(f).actors.push(a);
}
fn garrison()->HostSnapshot{
    let mut f=setup(vec![actor(20,Kind::Infantry,p(8,10)),actor(21,Kind::Infantry,p(9,9))],neutral());
    board(&mut f,20,2);f
}
fn convoy()->HostSnapshot{
    let mut f=setup(vec![actor(20,Kind::Engineer,p(8,10)),actor(21,Kind::Spy,p(9,9))],owned(Mode::Ferry,&[],100,p(9,10)));
    board(&mut f,20,2);f
}
fn fill(f:&mut HostSnapshot,r:&mut Runtime,s:&mut Sink,mode:Mode){
    assert_eq!(r.advance(f,s),Report::Submitted);
    tick(f,120);away(f,20);show_site(f,owned(mode,&[20],100,p(9,10)));
    assert!(r.transport_event(event(f.now-1,20,Transfer::Entered,mode,1)));
    assert_eq!(r.advance(f,s),Report::Observed);
    tick(f,120);board(f,21,2);
    assert_eq!(r.advance(f,s),Report::Submitted);
    tick(f,120);away(f,21);show_site(f,owned(mode,&[20,21],100,p(9,10)));
    assert!(r.transport_event(event(f.now-1,21,Transfer::Entered,mode,if mode==Mode::Garrison{2}else{1})));
    assert_eq!(r.advance(f,s),Report::Observed);assert_eq!(r.group_plans()[0].manifest(),manifest(&[20,21]));
}
#[test]fn manifest_is_sorted_unique_and_bounded(){
    assert_eq!(manifest(&[21,20]),manifest(&[20,21]));
    assert!(Manifest::new(vec![(7,4),(7,5)]).is_none(),"identity must remain unique");
    // DR-12H-02: four unique members are no longer rejected by a fixed MAX=3;
    // actual boarding capacity is enforced dynamically per Site (capacity/space/SizeLimit).
    let four=Manifest::new(vec![(1,1),(2,2),(3,3),(4,4)]).expect("four unique rows fit engineering storage");
    assert_eq!(four.len(),4);
    assert!(four.valid());
    // Engineering storage safety bound remains (not a gameplay capacity cap).
    let overflow=(1..=17).map(|n|(n,n)).collect::<Vec<_>>();
    assert!(Manifest::new(overflow).is_none(),"manifest storage safety bound stays finite");
}
#[test]fn dynamic_group_capacity_uses_site_capacity_not_fixed_three(){
    // Native/rule capacity 5 accepts want=5 (the old fixed MAX=3 rejected it).
    let mut f=setup(vec![actor(20,Kind::Infantry,p(8,10))],owned(Mode::Garrison,&[],100,p(9,10)));
    board(&mut f,20,5);
    let mut r=rt();let mut s=Sink::default();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    assert_eq!(s.0.len(),1);
    // Dynamic per-site capacity 2 rejects want=3 without any fixed policy cap.
    let mut f=setup(vec![actor(20,Kind::Infantry,p(8,10))],owned(Mode::Garrison,&[],100,p(9,10)));
    sf(&mut f).groups.sites[0].capacity=2;
    sf(&mut f).groups.sites[0].space=2;
    board(&mut f,20,3);
    let mut r=rt();let mut s=Sink::default();
    assert_ne!(r.advance(&f,&mut s),Report::Submitted);
    assert!(s.0.is_empty());
}
#[test]fn garrison_requires_registered_events_and_complete_domain(){
    let mut f=garrison();let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
    r.advance(&f,&mut s);tick(&mut f,120);r.set_transport_events(true);sf(&mut f).complete=false;
    r.advance(&f,&mut s);assert!(s.0.is_empty());
}
#[test]fn garrison_rejects_transport_form_wrong_passenger_and_wrong_count(){
    let f=garrison();let mut r=rt();let mut s=Sink::default();assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    for e in [event(2,20,Transfer::Entered,Mode::Ferry,1),event(2,21,Transfer::Entered,Mode::Garrison,1),
        event(2,20,Transfer::Entered,Mode::Garrison,2),event(2,20,Transfer::Exited,Mode::Garrison,0)]{
        assert!(!r.transport_event(e));
    }
    assert!(r.group_plans().is_empty());assert_eq!(r.specialist_blocked(),vec![20,90]);
}
#[test]fn garrison_native_hint_and_missing_actor_are_not_occupancy(){
    let mut f=garrison();let mut r=rt();let mut s=Sink::default();r.advance(&f,&mut s);
    assert!(r.receipt(NativeReceipt{command_id:0,tick:1,subject:20,code:17,other:90,cell:0,type_id:0,result:Ok(())}));
    tick(&mut f,120);away(&mut f,20);show_site(&mut f,owned(Mode::Garrison,&[20],100,p(9,10)));
    assert_ne!(r.advance(&f,&mut s),Report::Observed);assert!(r.group_plans().is_empty());
}
#[test]fn garrison_event_needs_positive_exact_manifest(){
    let mut f=garrison();let mut r=rt();let mut s=Sink::default();r.advance(&f,&mut s);
    tick(&mut f,120);away(&mut f,20);show_site(&mut f,owned(Mode::Garrison,&[22],100,p(9,10)));
    assert!(r.transport_event(event(f.now-1,20,Transfer::Entered,Mode::Garrison,1)));
    assert_ne!(r.advance(&f,&mut s),Report::Observed);
    assert!(r.group_plans().is_empty());
}
#[test]fn sequential_two_person_garrison_reserves_site_and_tracks_members(){
    let mut f=garrison();let mut r=rt();let mut s=Sink::default();fill(&mut f,&mut r,&mut s,Mode::Garrison);
    assert_eq!(s.0.len(),2);assert!(r.specialist_blocked().contains(&90));assert!(!r.group_plans()[0].travel);
}
#[test]fn garrison_wont_unload_healthy_or_untracked_building(){
    let mut f=garrison();let mut r=rt();let mut s=Sink::default();fill(&mut f,&mut r,&mut s,Mode::Garrison);
    tick(&mut f,120);unload(&mut f,2);r.advance(&f,&mut s);assert_eq!(s.0.len(),2);
    let mut f=setup(vec![],owned(Mode::Garrison,&[20,21],50,p(9,10)));unload(&mut f,2);
    let mut other=rt();other.advance(&f,&mut s);assert_eq!(s.0.len(),2);
}
#[test]fn garrison_death_or_partial_return_cannot_satisfy_evacuation(){
    let mut f=garrison();let mut r=rt();let mut s=Sink::default();fill(&mut f,&mut r,&mut s,Mode::Garrison);
    tick(&mut f,120);show_site(&mut f,owned(Mode::Garrison,&[20,21],50,p(9,10)));unload(&mut f,2);
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    tick(&mut f,120);show_site(&mut f,neutral());
    assert!(r.transport_event(event(f.now-1,20,Transfer::Exited,Mode::Garrison,1)));
    assert!(r.transport_event(event(f.now-1,21,Transfer::Exited,Mode::Garrison,0)));
    returned(&mut f,20,Kind::Infantry,p(8,10),true);
    assert_ne!(r.advance(&f,&mut s),Report::Observed);assert!(!r.group_plans().is_empty());
}
#[test]fn garrison_needs_every_exit_and_fresh_own_actor_then_releases_group(){
    let mut f=garrison();let mut r=rt();let mut s=Sink::default();fill(&mut f,&mut r,&mut s,Mode::Garrison);
    tick(&mut f,120);show_site(&mut f,owned(Mode::Garrison,&[20,21],50,p(9,10)));unload(&mut f,2);
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    tick(&mut f,120);show_site(&mut f,neutral());
    returned(&mut f,20,Kind::Infantry,p(8,10),true);returned(&mut f,21,Kind::Infantry,p(9,9),true);
    assert!(r.transport_event(event(f.now-1,20,Transfer::Exited,Mode::Garrison,1)));
    assert_ne!(r.advance(&f,&mut s),Report::Observed);tick(&mut f,120);
    assert!(r.transport_event(event(f.now-1,21,Transfer::Exited,Mode::Garrison,0)));
    assert_eq!(r.advance(&f,&mut s),Report::Observed);assert!(r.group_plans().is_empty());
}
#[test]fn convoy_secondary_carrier_requires_current_grant(){
    let mut f=convoy();f.auth.allowed.remove(&(id(90),Domain::Forces));
    let mut r=rt();let mut s=Sink::default();r.advance(&f,&mut s);assert!(s.0.is_empty());
}
#[test]fn two_specialists_board_then_seed_exact_m06_convoy_goal(){
    let mut f=convoy();let mut r=rt();let mut s=Sink::default();fill(&mut f,&mut r,&mut s,Mode::Ferry);
    assert!(r.group_plans()[0].travel);
    assert_eq!(r.mobility_ferry_goals(),vec![(id(90),anchor())]);assert!(!r.specialist_blocked().contains(&90));
}
#[test]fn convoy_requires_destination_and_exact_tracked_cargo(){
    let mut f=convoy();let mut r=rt();let mut s=Sink::default();fill(&mut f,&mut r,&mut s,Mode::Ferry);
    tick(&mut f,120);unload(&mut f,2);r.advance(&f,&mut s);assert_eq!(s.0.len(),2);
    tick(&mut f,120);show_site(&mut f,owned(Mode::Ferry,&[20,22],100,anchor().at));unload(&mut f,2);
    r.advance(&f,&mut s);assert_eq!(s.0.len(),2);assert!(r.group_plans().is_empty());
}
#[test]fn convoy_unload_reconciles_all_returned_members_and_clears_goal(){
    let mut f=convoy();let mut r=rt();let mut s=Sink::default();fill(&mut f,&mut r,&mut s,Mode::Ferry);
    tick(&mut f,120);show_site(&mut f,owned(Mode::Ferry,&[20,21],100,anchor().at));unload(&mut f,2);
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);tick(&mut f,120);show_site(&mut f,owned(Mode::Ferry,&[],100,anchor().at));
    returned(&mut f,20,Kind::Engineer,p(21,10),true);returned(&mut f,21,Kind::Spy,p(23,10),true);
    for n in [20,21]{assert!(r.transport_event(event(f.now-1,n,Transfer::Exited,Mode::Ferry,1)));}
    assert_eq!(r.advance(&f,&mut s),Report::Observed);assert!(r.group_plans().is_empty());
    assert!(r.mobility_ferry_goals().is_empty());
}
#[test]fn timeout_and_suspension_retain_exact_group_raw_quarantine(){
    let mut f=garrison();let mut r=rt();let mut s=Sink::default();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    // DR-12H-08/F4: suspend before timeout so the exact raw quarantine and
    // transport-event filter still survive a same-house restore.
    tick(&mut f,120);
    let mut state=r.suspend_production();
    assert!(state.transport_event(event(f.now+1,20,Transfer::Entered,Mode::Garrison,1)));
    let mut next=rt();next.restore_production(state);tick(&mut f,120);
    assert_eq!(next.specialist_blocked(),vec![20,90]);away(&mut f,20);
    show_site(&mut f,owned(Mode::Garrison,&[20],100,p(9,10)));
    assert_eq!(next.advance(&f,&mut s),Report::Observed);assert_eq!(s.0.len(),1);
}
#[test]
fn group_board_pending_survives_limbo_passenger_without_loss_fact(){
    let mut f=garrison();let mut r=rt();let mut s=Sink::default();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    tick(&mut f,120);sf(&mut f).choices.clear();
    // F3: temporary limbo (absence from own handles/types) is not a loss fact.
    away(&mut f,20);
    assert_ne!(r.advance(&f,&mut s),Report::Observed);
    assert_eq!(r.specialist_blocked(),vec![20,90]);
    assert_eq!(s.0.len(),1);
    // Same ActorId returns on-map; the pending quarantine remains intact.
    returned(&mut f,20,Kind::Infantry,p(8,10),false);
    tick(&mut f,120);
    assert_ne!(r.advance(&f,&mut s),Report::Observed);
    assert_eq!(r.specialist_blocked(),vec![20,90]);
    // Exact Enter event + owned cargo completes the preserved obligation.
    away(&mut f,20);tick(&mut f,120);
    show_site(&mut f,owned(Mode::Garrison,&[20],100,p(9,10)));
    assert!(r.transport_event(event(f.now-1,20,Transfer::Entered,Mode::Garrison,1)));
    assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert!(!r.group_plans().is_empty());
}
#[test]fn group_timeout_retires_scope_clears_pending_and_allows_resubmit(){
    let mut f=garrison();let mut r=rt();let mut s=Sink::default();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    tick(&mut f,1000);sf(&mut f).choices.clear();
    assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert!(r.specialist_blocked().is_empty(),"timed-out group scope must not stay blocked");
    assert!(r.group_plans().is_empty());
    assert_eq!(s.0.len(),1,"timeout never completes or resubmits by itself");
    // Same actor/site can be submitted again as a fresh bounded attempt.
    board(&mut f,20,2);
    tick(&mut f,1);
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    assert_eq!(s.0.len(),2);
}
#[test]
fn timeout_then_late_entered_does_not_reopen_or_match_fresh_group_pending(){
    let mut f=garrison();let mut r=rt();let mut s=Sink::default();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    let old_attempt=r.group_attempt(Mode::Garrison).expect("first pending generation");
    tick(&mut f,1000);sf(&mut f).choices.clear();
    assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert!(r.group_attempt(Mode::Garrison).is_none());
    assert!(r.group_plans().is_empty());
    assert!(!r.active_pending(CommandScope::SpecialistGarrison));
    assert!(r.specialist_blocked().is_empty());
    assert_eq!(r.group_stale_events(),0);
    // Fresh pending receives a distinct exact generation.
    board(&mut f,20,2);
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    let fresh=r.group_attempt(Mode::Garrison).expect("fresh pending generation");
    assert_ne!(fresh,old_attempt);
    assert_eq!(s.0.len(),2);
    // Duplicate submission while fresh pending exists stays blocked.
    board(&mut f,20,2);
    assert_ne!(r.advance(&f,&mut s),Report::Submitted);
    assert_eq!(s.0.len(),2);
    tick(&mut f,120);sf(&mut f).choices.clear();
    // The old Entered carries a timestamp that would fit the fresh attempt;
    // exact generation mismatch rejects it and only bumps diagnostics.
    let late=event(f.now-1,20,Transfer::Entered,Mode::Garrison,1);
    assert!(!r.group_transport_event(late,old_attempt));
    assert_eq!(r.group_stale_events(),1);
    assert_eq!(r.group_attempt(Mode::Garrison),Some(fresh));
    assert!(r.group_plans().is_empty());
    // After retirement, an uncorrelated raw event cannot prove generation.
    assert!(!r.transport_event(late));
    assert_eq!(r.group_stale_events(),2);
    assert_ne!(r.advance(&f,&mut s),Report::Observed);
    assert!(r.group_plans().is_empty());
    // Exact current-generation receipt is still accepted and completes.
    assert!(r.group_transport_event(late,fresh));
    assert_eq!(r.group_stale_events(),2);
    away(&mut f,20);show_site(&mut f,owned(Mode::Garrison,&[20],100,p(9,10)));
    assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert!(r.group_attempt(Mode::Garrison).is_none());
    assert_eq!(r.group_plan_attempt(Mode::Garrison),Some(fresh));
    assert_eq!(r.group_plans()[0].attempt,fresh);
}
#[test]fn enemy_capture_needs_exact_live_ownership_then_records_prize(){
    let mut f=setup(vec![actor(20,Kind::Engineer,p(8,10))],neutral());
    let t=Target{raw:90,ty:190,owner:2,at:p(9,10),hp:100,strength:400,kind:TargetKind::EnemyCapture,own:None};
    sf(&mut f).targets=vec![t];sf(&mut f).choices=vec![Choice{who:who(20),at:p(8,10),action:Action::Capture{target:t},utility:900}];
    let mut r=rt();let mut s=Sink::default();assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    tick(&mut f,120);away(&mut f,20);sf(&mut f).targets.clear();sf(&mut f).choices.clear();
    assert_ne!(r.advance(&f,&mut s),Report::Observed);assert!(r.captured_sites(f.now).is_empty());
    tick(&mut f,120);show_site(&mut f,owned(Mode::Garrison,&[],100,p(9,10)));
    sf(&mut f).targets=vec![Target{owner:1,own:Some(id(90)),..t}];
    assert_eq!(r.advance(&f,&mut s),Report::Observed);assert_eq!(r.captured_sites(f.now)[0].id,id(90));
    assert!(r.captured_sites(f.now+3600).is_empty());
}
#[test]fn combat_carrier_boards_sequentially_without_ferry_travel_and_releases_exact_manifest(){
    let mut f=setup(vec![actor(20,Kind::Engineer,p(8,10)),actor(21,Kind::Infantry,p(9,9))],
        owned(Mode::Combat,&[],100,p(9,10)));
    board(&mut f,20,3);
    let mut r=rt();let mut s=Sink::default();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    assert_eq!(s.0.len(),1);
    match &s.0[0].1{Order::Specialist{action:Action::GroupBoard{q},..}=>{
        assert_eq!(q.site.mode,Mode::Combat);assert!(q.anchor.is_none());},
        _=>panic!("expected a Combat GroupBoard Enter order")}
    tick(&mut f,120);away(&mut f,20);show_site(&mut f,owned(Mode::Combat,&[20],100,p(9,10)));
    assert!(r.transport_event(event(f.now-1,20,Transfer::Entered,Mode::Combat,1)));
    assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert_eq!(r.group_plans()[0].manifest(),manifest(&[20]));
    assert!(!r.group_plans()[0].travel);
    // A loaded combat carrier stays available for ordinary combat.
    assert!(!r.specialist_blocked().contains(&90));
    tick(&mut f,120);board(&mut f,21,3);
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    tick(&mut f,120);away(&mut f,21);show_site(&mut f,owned(Mode::Combat,&[20,21],100,p(9,10)));
    assert!(r.transport_event(event(f.now-1,21,Transfer::Entered,Mode::Combat,1)));
    assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert_eq!(r.group_plans()[0].manifest(),manifest(&[20,21]));
    tick(&mut f,120);unload(&mut f,3);
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    tick(&mut f,120);show_site(&mut f,owned(Mode::Combat,&[],100,p(9,10)));
    returned(&mut f,20,Kind::Engineer,p(8,10),true);returned(&mut f,21,Kind::Infantry,p(9,9),true);
    for n in [20,21]{assert!(r.transport_event(event(f.now-1,n,Transfer::Exited,Mode::Combat,1)));}
    assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert!(r.group_plans().is_empty());
    assert!(r.mobility_ferry_goals().is_empty());
}
#[test]
fn multi_passenger_land_air_transport_tracks_manifest_unload_and_late_receipts(){
    let mut f=setup(vec![actor(20,Kind::Infantry,p(8,10)),actor(21,Kind::Engineer,p(9,9))],
        owned(Mode::Transport,&[],100,p(9,10)));
    board(&mut f,20,3);
    let mut r=rt();let mut s=Sink::default();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    tick(&mut f,120);away(&mut f,20);show_site(&mut f,owned(Mode::Transport,&[20],100,p(9,10)));
    assert!(r.transport_event(event(f.now-1,20,Transfer::Entered,Mode::Transport,1)));
    assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert_eq!(r.group_plans()[0].manifest(),manifest(&[20]));
    tick(&mut f,120);board(&mut f,21,3);
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    tick(&mut f,120);away(&mut f,21);show_site(&mut f,owned(Mode::Transport,&[20,21],100,p(9,10)));
    assert!(r.transport_event(event(f.now-1,21,Transfer::Entered,Mode::Transport,1)));
    assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert_eq!(r.group_plans()[0].manifest(),manifest(&[20,21]));
    // Partial unloading is not completion; a second exact exit is required.
    tick(&mut f,120);unload(&mut f,3);
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    tick(&mut f,120);show_site(&mut f,owned(Mode::Transport,&[],100,p(9,10)));
    returned(&mut f,20,Kind::Infantry,p(8,10),true);returned(&mut f,21,Kind::Engineer,p(9,9),true);
    assert!(r.transport_event(event(f.now-1,20,Transfer::Exited,Mode::Transport,1)));
    assert_ne!(r.advance(&f,&mut s),Report::Observed);
    assert!(!r.group_plans().is_empty());
    tick(&mut f,120);
    assert!(r.transport_event(event(f.now-1,21,Transfer::Exited,Mode::Transport,1)));
    assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert!(r.group_plans().is_empty());
    // A late receipt after the retired/completed group is rejected.
    assert!(!r.transport_event(event(f.now+1,20,Transfer::Exited,Mode::Transport,1)));
}
#[test]
fn transport_recovers_untracked_exact_preload_and_accepts_bounded_turret_keep_remainder(){
    // No prior Board plan (save/load, InitialPayload, externally preloaded own
    // carrier): Host-verified exact cargo/count/owner is sufficient to recover.
    let mut f=setup(vec![],owned(Mode::Transport,&[20,21],100,p(9,10)));
    sf(&mut f).groups.unload_keep.insert(90,1);
    unload(&mut f,2);
    let mut r=rt();let mut s=Sink::default();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    assert_eq!(s.0.len(),1,"exact verified preload must be recoverable without a prior Board plan");
    match &s.0[0].1{Order::Specialist{action:Action::GroupUnload{q},..}=>{
        assert_eq!(q.site.mode,Mode::Transport);assert_eq!(q.want,2);assert!(q.anchor.is_none());
    }_=>panic!("expected recovered GroupUnload order")}
    assert!(r.group_plans().is_empty());
    tick(&mut f,120);
    // One passenger exited; native UnloadKeep may keep the remaining one.
    show_site(&mut f,owned(Mode::Transport,&[21],100,p(9,10)));
    returned(&mut f,20,Kind::Infantry,p(8,10),true);
    assert!(r.transport_event(event(f.now-1,20,Transfer::Exited,Mode::Transport,1)));
    assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert!(r.group_attempt(Mode::Transport).is_none());
    assert!(!r.specialist_blocked().contains(&90));
    // The kept member had no exit receipt and stays cargo; this is bounded
    // remainder completion, never a fabricated all-empty receipt.
    assert!(sf(&mut f).groups.sites[0].cargo.is_some_and(|c|c.len()==1));
}
#[test]
fn recovered_transport_unload_rejects_unexplained_cargo_or_kept_exit_receipt(){
    let mut f=setup(vec![],owned(Mode::Transport,&[20,21],100,p(9,10)));
    sf(&mut f).groups.unload_keep.insert(90,1);
    unload(&mut f,2);
    let mut r=rt();let mut s=Sink::default();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    tick(&mut f,120);
    // Two remain, exceeding the bounded keep capacity of one.
    show_site(&mut f,owned(Mode::Transport,&[20,21],100,p(9,10)));
    returned(&mut f,20,Kind::Infantry,p(8,10),true);
    assert!(r.transport_event(event(f.now-1,20,Transfer::Exited,Mode::Transport,1)));
    assert_ne!(r.advance(&f,&mut s),Report::Observed);
    assert!(r.group_attempt(Mode::Transport).is_some());
    tick(&mut f,120);
    // The remaining member must not carry an exit receipt; an inconsistent
    // kept-exit bit cannot be treated as completion.
    show_site(&mut f,owned(Mode::Transport,&[21],100,p(9,10)));
    returned(&mut f,21,Kind::Engineer,p(9,9),true);
    assert!(r.transport_event(event(f.now-1,21,Transfer::Exited,Mode::Transport,1)));
    assert_ne!(r.advance(&f,&mut s),Report::Observed);
    assert!(r.group_attempt(Mode::Transport).is_some());
}
#[test]
fn specialist_lifecycle_facts_end_impossible_pending_without_success(){
    // (a) carrier-side PassengerRemoved mirror contradicts a pending Board.
    let mut f=setup(vec![actor(20,Kind::Engineer,p(8,10))],owned(Mode::Ferry,&[],100,p(9,10)));
    board(&mut f,20,2);
    let mut r=rt();let mut s=Sink::default();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    tick(&mut f,120);sf(&mut f).choices.clear();
    assert!(r.passenger_changed(f.now-1,90,20,0,false,false));
    assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert!(!r.active_pending(CommandScope::SpecialistConvoy));
    assert_eq!(s.0.len(),1);
    // (b) a post-command Birth on the same raw ends a pending Board identity.
    let mut f=setup(vec![actor(20,Kind::Engineer,p(8,10))],owned(Mode::Ferry,&[],100,p(9,10)));
    board(&mut f,20,2);
    let mut r=rt();let mut s=Sink::default();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    tick(&mut f,120);sf(&mut f).choices.clear();
    assert!(r.object_born(f.now-1,20,None));
    assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert!(!r.active_pending(CommandScope::SpecialistConvoy));
    assert_eq!(s.0.len(),1);
    // (c) a Deployed transition of the carrier ends a pending Board.
    let mut f=setup(vec![actor(20,Kind::Engineer,p(8,10))],owned(Mode::Ferry,&[],100,p(9,10)));
    board(&mut f,20,2);
    let mut r=rt();let mut s=Sink::default();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    tick(&mut f,120);sf(&mut f).choices.clear();
    assert!(r.object_deployed(f.now-1,90,None,true));
    assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert!(!r.active_pending(CommandScope::SpecialistConvoy));
    assert_eq!(s.0.len(),1);
}
#[test]
fn group_lifecycle_removal_fact_abandons_trip_without_delivery(){
    let mut f=convoy();let mut r=rt();let mut s=Sink::default();
    fill(&mut f,&mut r,&mut s,Mode::Ferry);
    assert_eq!(r.group_plans().len(),1);
    tick(&mut f,30);
    assert!(r.passenger_changed(f.now-1,90,20,0,false,false));
    assert_ne!(r.advance(&f,&mut s),Report::Submitted);
    assert!(r.group_plans().is_empty());
    assert!(r.mobility_ferry_goals().is_empty());
    assert_eq!(s.0.len(),2,"removal is not a delivery or a new command");
}
fn single_board_fixture()->HostSnapshot{
    let mut f=setup(vec![actor(20,Kind::Infantry,p(8,10))],owned(Mode::Ferry,&[],100,p(9,10)));
    sf(&mut f).carriers.push(Carrier{who:who(90),at:p(9,10),idle:true,hp:100,count:0,space:5,
        passenger:None,landing:true});
    sf(&mut f).choices=vec![Choice{who:who(20),at:p(8,10),
        action:Action::Board{carrier:Identity{id:id(90),ty:190},anchor:anchor()},utility:1000}];
    f
}
#[test]
fn single_transport_lifecycle_facts_end_pending_and_abandon_trip(){
    // A Born fact with the pending passenger raw ends a single Board scope.
    let mut f=single_board_fixture();
    let mut r=rt();let mut s=Sink::default();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    assert_eq!(s.0.len(),1);
    match &s.0[0].1{Order::Specialist{action:Action::Board{..},..}=>{},
        _=>panic!("expected a single Board Enter order")}
    tick(&mut f,120);sf(&mut f).choices.clear();
    assert!(r.object_born(f.now-1,20,None));
    assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert!(!r.active_pending(CommandScope::SpecialistTransport));
    assert_eq!(s.0.len(),1);
    // A completed Board creates a trip; a PassengerRemoved mirror after
    // boarding abandons the trip without arrival/delivery credit.
    let mut f=single_board_fixture();
    let mut r=rt();let mut s=Sink::default();
    assert_eq!(r.advance(&f,&mut s),Report::Submitted);
    tick(&mut f,120);
    f.aux_production.specialists.as_mut().unwrap().carriers[0].count=1;
    f.aux_production.specialists.as_mut().unwrap().carriers[0].passenger=Some(who(20));
    away(&mut f,20);
    assert!(r.transport_event(TransferEvent{at:f.now-1,kind:Transfer::Entered,passenger:20,
        carrier:90,space:1,garrison:false}));
    assert_eq!(r.advance(&f,&mut s),Report::Observed);
    assert!(r.specialist_trip().is_some());
    tick(&mut f,30);
    assert!(r.passenger_changed(f.now-1,90,20,0,false,false));
    assert_ne!(r.advance(&f,&mut s),Report::Submitted);
    assert!(r.specialist_trip().is_none());
    assert!(r.mobility_ferry_goals().is_empty());
    assert_eq!(s.0.len(),1,"abandonment is not a delivery or new command");
}
