use super::*;
use super::front::{rotation::Post, tactical::{Mission, NativeIntent}};
use std::collections::BTreeSet;

struct Send<F>(F);
impl<F: FnMut() -> bool> CommandSink<Order> for Send<F> {
    fn submit(&mut self, _: ActorId, _: &Order) -> bool { (self.0)() }
}

#[test]
fn native_refusal_is_hinted_for_the_issuing_house_with_activity_credit_only_for_train() {
    let sender = ActorId { session: 7, native: 706, incarnation: 1 };
    let event = NativeReceipt {
        command_id: 0, tick: 31, subject: 0, code: 9, other: 0, cell: 0, type_id: 36,
        result: Err(5),
    };
    fn actions(actor: ActorId, action: &Order, receipt: NativeReceipt) -> Option<Option<(ActorId, Order)>> {
        Runtime::receipt_matches(actor, action, receipt)
            .and_then(|matched| matched.then_some(
                matches!(action, Order::Train(..)).then_some((actor, *action))))
    }
    for action in [Order::Train(36, Product::Miner), Order::Queue(36), Order::Deploy{from:36,into:36,at:CellKey(100)}] {
        // Each native category has its own refusal signature: queue/train
        // are subjectless category-9 events, while Deploy is a category-6
        // event scoped to the issuing object handle.
        let event = if matches!(action, Order::Deploy{..}) {
            NativeReceipt { subject: sender.native, code: 6, ..event }
        } else { event };
        let authority = Authority { epoch: 1, allowed: [(sender, Domain::Production)].into() };
        let mut coordinator = Coordinator::default();
        let task = coordinator.assign(TaskSpec {
            actor: sender, domain: Domain::Production, goal: action, claims: vec![],
            deadline: 400, no_progress_limit: 200,
        }, &authority, 30).unwrap();
        let mut gateway = Gateway::new(1);
        let mut sink = || true;
        assert_eq!(gateway.submit(&coordinator, &authority, 30, Proposal {
            task, revision: 1, actor: sender, domain: Domain::Production, action,
        }, &mut Send(&mut sink)), Submit::Submitted);
        assert!(gateway.receipt_matching_house(707, event, |a, o, r| actions(a, o, r)).is_none());
        assert_eq!(gateway.last(sender).unwrap().state, AttemptState::Sent);
        let result = gateway.receipt_matching_house(706, event, |a, o, r| actions(a, o, r));
        assert_eq!(result.map(|(_, credit)| credit), Some(if matches!(action, Order::Train(..)) {
            Some((sender, action))
        } else { None }));
        assert_eq!(gateway.last(sender).unwrap().state, AttemptState::NativeRefusedHint(5));
    }
}

#[test]
fn observation_binds_to_the_exact_task_revision_and_only_the_current_reversible_action() {
    let sender = ActorId { session: 7, native: 706, incarnation: 1 };
    let auth = Authority { epoch: 1, allowed: [(sender, Domain::Forces)].into() };
    let post = crate::ra2::runtime::front::rotation::Post { cell: CellKey(909), xy: (10,12) };
    for action in [Order::ReconMove { ty: 36, at: CellKey(707), post, goal: post }, Order::Queue(36)] {
        let mut l2 = Coordinator::default();
        let task = l2.assign(TaskSpec { actor: sender, domain: Domain::Forces, goal: action, claims: vec![],
            deadline: 400, no_progress_limit: 200 }, &auth, 30).unwrap();
        let rev = l2.task(task).unwrap().revision;
        let mut gateway = Gateway::new(1);
        let mut sink = || true;
        assert_eq!(gateway.submit(&l2, &auth, 30, Proposal { task, revision: rev, actor: sender,
            domain: Domain::Forces, action:action.clone() }, &mut Send(&mut sink)), Submit::Submitted);
        let destination = matches!(action, Order::ReconMove {..}).then_some(909);
        for (id, revision, at) in [(TaskId(999), rev, 35), (task, rev+1, 35), (task, rev, 30)] {
            assert!(!gateway.observe_reversible_matching(sender, id, revision, at,
                |candidate|destination.is_some() && matches!(candidate, Order::ReconMove{..})));
        }
        assert_eq!(gateway.last(sender).unwrap().state, AttemptState::Sent);
        if destination.is_some() {
            assert!(gateway.observe_reversible_matching(sender, task, rev, 31,
                |candidate|matches!(candidate, Order::ReconMove{..})));
            assert_eq!(gateway.last(sender).unwrap().state, AttemptState::EffectObserved);
        } else {
            assert!(!gateway.observe_reversible_matching(sender, task, rev, 31,
                |candidate|matches!(candidate, Order::ReconMove{..})));
            assert_eq!(gateway.last(sender).unwrap().state, AttemptState::Sent);
        }
    }
}

#[test]
fn native_lease_observation_is_not_replaced_by_an_old_same_shape_receipt_or_foreign_ownership() {
    let actor = ActorId { session: 1, native: 808, incarnation: 1 };
    let auth = Authority { epoch: 1, allowed: [(actor, Domain::Forces)].into() };
    let task = |l2: &mut Coordinator<Order>, now| l2.assign(TaskSpec {actor, domain: Domain::Forces,
        goal: Order::ReconMove{ty:24,at:CellKey(910),goal:Post{cell:CellKey(900),xy:(12,10)},post:Post{cell:CellKey(900),xy:(12,10)}}, claims: vec![Resource::Actor(actor)], deadline: 400, no_progress_limit: 200 },
        &auth, now).unwrap();
    let mut l2 = Coordinator::default();
    let old = task(&mut l2, 30);
    let mut gateway = Gateway::<Order>::new(1);
    let initial_sink = || true;
    let submit = |gateway: &mut Gateway<Order>, l2: &Coordinator<Order>, id, revision, order, at, sink: &mut _| {
        gateway.submit(l2, &auth, at, Proposal {actor, task: id, revision, domain: Domain::Forces, action: order}, sink)
    };
    assert_eq!(submit(&mut gateway, &l2, old, 1, l2.task(old).unwrap().spec.goal.clone(), 30, &mut Send(&initial_sink)), Submit::Submitted);
    let old_event = NativeReceipt {command_id:0, tick:35, subject:0, code:65,
        other:0, cell:0, type_id:24, result:Ok(())};
    assert!(gateway.receipt(old_event, |_, _, _| true));
    let old_grant = Authority { epoch: 1, allowed: [(actor, Domain::Forces)].into() };
    l2.pause(old,EndReason::Deadline);
    let replacement = l2.assign(TaskSpec {actor, domain: Domain::Forces, goal: Order::ReconMove{ty:24,at:CellKey(910),goal:Post{cell:CellKey(900),xy:(12,10)},post:Post{cell:CellKey(900),xy:(12,10)}}, claims:vec![], deadline:400,no_progress_limit:200}, &old_grant, 36).map_err(|e|format!("{e:?}")).unwrap();
    let revision = l2.resume(old, 400, &BTreeSet::from([replacement]), &old_grant, 36).map_err(|e|format!("{e:?}")).unwrap();
    let auth = Authority { epoch: 1, allowed: [(actor, Domain::Forces)].into() };
    let mut engine = Runtime::new(0, 1, 2);
    let mut f = HostSnapshot { native_production: None, stamp: crate::core::snapshot::SnapshotStamp {tick:36,revision:1,host_generation:Fact::Known(1)}, own_handles: vec![], own_types: vec![],
        auxiliary: Default::default(), native_land: None, defense: Default::default(), aux_production: Default::default(), own_pages: 1,
        autonomous: true, power: None, now: 36, auth:auth.clone(), assets: vec![], offers: vec![], cash: 1000, line: Line::Empty, front: None, district:None,site:None };
    f.front=Some(crate::ra2::runtime::front::Front {points: vec![], units: vec![], contacts: vec![], complete: false,bases:vec![],scout_seen:vec![] });
    engine.test_install_l2(l2, gateway);
    assert!(old_event.result.is_ok());
    assert!(!engine.test_observe_event(old_event, actor.native));
    f.own_types.push((actor, 24));
    f.auth.allowed.insert((actor, Domain::Forces));
    let front = f.front.as_mut().unwrap();
    front.units.push(crate::ra2::runtime::front::Unit { id:actor,ty:24,xy:(10,12),cell:CellKey(910),hp:1000,idle:true,
        firing:false,interruptible:true,target:None,posts:vec![],native:Some(NativeIntent {mission:Mission::Move,target:0,
            destination:0,weapon_ready:None,target_in_range:None,can_fire:None}),tactical:None});
    for (matching,for_force) in [(true,true),(false,true),(true,false)] {
        engine.test_install_lease_worker(actor,old,revision,30,true);
        engine.test_renew_authority(1);
        if for_force { f.auth.allowed.insert((actor,Domain::Forces)); } else { f.auth.allowed.remove(&(actor,Domain::Forces)); }
        let native=f.front.as_mut().unwrap().units[0].native.as_mut().unwrap();
        native.mission=if matching {Mission::Move} else {Mission::Idle};
        native.destination=if matching {900} else {0};
        let mut sink = || true;
        let outcome=engine.advance(&f, &mut Send(&mut sink));
        assert_eq!(engine.test_l2_revision(old), Some(revision));
        assert_eq!(engine.test_l2_active(old),matching && for_force,"matching={matching} force={for_force}");
        assert_eq!(engine.test_was_observed(actor),false);
    }
}

#[test]
fn round10_bounded_review_omission_is_not_actor_loss(){
    let actor=ActorId{session:1,native:808,incarnation:1};
    let auth=Authority{epoch:1,allowed:[(actor,Domain::Forces)].into()};
    let mut runtime=Runtime::new(1,1,1);
    let mut l2=Coordinator::default();
    let post=Post{cell:CellKey(900),xy:(12,10)};
    let order=Order::ReconMove{ty:24,at:CellKey(910),goal:post,post};
    let task=l2.assign(TaskSpec{actor,domain:Domain::Forces,goal:order,
        claims:vec![],deadline:400,no_progress_limit:200},&auth,1).unwrap();
    runtime.test_install_l2(l2,Gateway::new(1));
    runtime.test_install_lease_worker(actor,task,1,1,false);
    let mut f=HostSnapshot{
        native_production:Some(super::production::Facts([super::production::FactoryFact::Empty;6])),
        stamp:crate::core::snapshot::SnapshotStamp{tick:16,revision:1,host_generation:Fact::Unknown},
        own_handles:vec![actor.native],own_types:vec![(actor,24)],own_pages:1,
        auxiliary:Default::default(),native_land:Some((Line::Empty,Line::Empty)),
        defense:Default::default(),aux_production:Default::default(),
        autonomous:true,power:None,now:16,auth:auth.clone(),assets:vec![],
        offers:vec![],cash:0,line:Line::Empty,site:None,district:None,
        front:Some(super::front::Front{points:vec![],units:vec![],bases:vec![],
            contacts:vec![],complete:false,scout_seen:vec![]}),
    };
    let mut sink=Send(|| -> bool {panic!("omitted actor cannot submit")});
    runtime.advance(&f,&mut sink);
    assert!(runtime.test_l2_active(task));
    assert_eq!(runtime.l2.task(task).unwrap().state,TaskState::Blocked);
    assert!(runtime.test_has_priority(actor));
    assert_eq!(runtime.l2.task(task).unwrap().last_progress,1);
    f.now=31;f.stamp.tick=31;f.stamp.revision+=1;
    f.own_types.push((actor,24));
    runtime.advance(&f,&mut sink);
    assert!(runtime.test_l2_active(task));
    assert_eq!(runtime.l2.task(task).unwrap().observed_at,16);
    f.own_types.pop();
    f.now=201;f.stamp.tick=201;f.stamp.revision+=1;
    runtime.advance(&f,&mut sink);
    assert!(!runtime.test_l2_active(task));
    assert!(runtime.l2.holder(&Resource::Actor(actor)).is_none());
}

#[test]
fn receipt_for_actor_refuses_handle_scoped_generic_hints_without_incarnation_evidence() {
    let old = ActorId { session: 1, native: 706, incarnation: 1 };
    let new = ActorId { session: 1, native: 706, incarnation: 2 };
    let auth = Authority { epoch: 1, allowed: [(old, Domain::Production), (new, Domain::Production)].into() };
    let mut runtime = Runtime::new(0, 1, 1);
    let action = Order::Deploy { from: 36, into: 36, at: CellKey(100) };
    let spec = TaskSpec { actor: old, domain: Domain::Production, goal: action,
        claims: vec![], deadline: 400, no_progress_limit: 200 };
    let task = runtime.l2.assign(spec, &auth, 0).unwrap();
    let scope = CommandScope::Deployment(old.native);
    let mut sink = || true;
    let (l2, gateway) = (&runtime.l2, &mut runtime.gateway);
    assert_eq!(gateway.submit_guarded(scope, l2, &auth, 1, Proposal {
        actor: old, task, revision: 1, domain: Domain::Production, action,
    }, &mut Send(&mut sink)), Submit::Submitted);
    let accepted = NativeReceipt { command_id: 0, tick: 5, subject: 706, code: 6,
        other: 0, cell: 0, type_id: 0, result: Ok(()) };
    let refused = NativeReceipt { result: Err(1), ..accepted };
    // Without incarnation evidence (ledger gap / unknown) as well as when an
    // old or replacement identity is supplied, a handle-scoped issuer-less
    // hint is conservatively abandoned; only subjectless hints or exact
    // tickets/ids remain usable through the Host ingress.
    for event in [accepted, refused] {
        assert!(!runtime.receipt_for_actor(None, event));
        assert!(!runtime.receipt_for_actor(Some(new), event));
        assert!(!runtime.receipt_for_actor(Some(old), event));
        assert_eq!(runtime.gateway.last(old).unwrap().state, AttemptState::Sent);
        assert!(runtime.gateway.pending(scope));
    }
}

#[test]
fn old_handle_event_cannot_hint_replacement_incarnations_unique_attempt() {
    let old = ActorId { session: 1, native: 706, incarnation: 1 };
    let new = ActorId { session: 1, native: 706, incarnation: 2 };
    let auth = Authority { epoch: 1, allowed: [(old, Domain::Production), (new, Domain::Production)].into() };
    let mut runtime = Runtime::new(0, 1, 1);
    let action = Order::Queue(80);
    let task = runtime.l2.assign(TaskSpec { actor: new, domain: Domain::Production, goal: action,
        claims: vec![], deadline: 400, no_progress_limit: 200 }, &auth, 0).unwrap();
    let scope = CommandScope::Building;
    let ticket = NativeTicket { owner: 42, key: 7_u64 << 32 };
    assert_eq!(runtime.gateway.submit_guarded(scope, &runtime.l2, &auth, 1, Proposal {
        actor: new, task, revision: 1, domain: Domain::Production, action,
    }, &mut TicketSend(ticket)), Submit::Submitted);
    // Old incarnation's event carries only handle 706 and falls inside the
    // 120-tick window of the replacement's unique pending attempt.
    let old_event = NativeReceipt { command_id: 0, tick: 5, subject: new.native,
        code: 6, other: 0, cell: 0, type_id: 0, result: Ok(()) };
    assert!(!runtime.receipt_for_actor(None, old_event));
    assert!(!runtime.receipt_for_actor(Some(new), old_event));
    assert!(!runtime.receipt_for_actor(Some(old), old_event));
    assert_eq!(runtime.gateway.last(new).unwrap().state, AttemptState::Sent);
    assert!(runtime.gateway.pending(scope));
    // Exact dispatch ticket remains the precise native result path.
    let dispatch = crate::core::NativeDispatchReceipt { ticket, tick: 6,
        state: crate::core::NativeDispatchState::ReceiverResults, requested: 1,
        applied: 1, refused: 0, product_entity: None };
    assert!(runtime.dispatch_receipt(dispatch));
    assert_eq!(runtime.gateway.last(new).unwrap().state, AttemptState::NativeAcceptedHint);
}

#[test]
fn restored_runtime_rearm_does_not_reuse_old_task_id_or_settle_old_attempt() {
    let actor = ActorId { session: 1, native: 706, incarnation: 1 };
    let old_auth = Authority { epoch: 1, allowed: [(actor, Domain::Production)].into() };
    let mut old = Runtime::new(1, 1, 1);
    let order = Order::Queue(80);
    let spec = TaskSpec { actor, domain: Domain::Production, goal: order,
        claims: vec![], deadline: 400, no_progress_limit: 200 };
    let old_task = old.l2.assign(spec, &old_auth, 1).unwrap();
    let mut sink = || true;
    let (l2, gateway) = (&old.l2, &mut old.gateway);
    assert_eq!(gateway.submit_guarded(CommandScope::Building, l2, &old_auth, 1,
        Proposal { actor, task: old_task, revision: 1, domain: Domain::Production, action: order },
        &mut Send(&mut sink)), Submit::Submitted);
    let pending = old.take_pending_orders();
    let mut fresh = Runtime::new(2, 2, 2);
    fresh.restore_pending_orders(pending);
    let new_auth = Authority { epoch: 2, allowed: [(actor, Domain::Production)].into() };
    let spec = TaskSpec { actor, domain: Domain::Production, goal: order,
        claims: vec![], deadline: 800, no_progress_limit: 200 };
    let new_task = fresh.l2.assign(spec, &new_auth, 2).unwrap();
    assert_ne!(old_task, new_task);
    assert!(fresh.l2.task(old_task).is_none());
    // A session/grant change must isolate the old pending attempt from current
    // active pending/budget decisions; it is retained only in the detached
    // archive for late exact reconciliation.
    assert!(!fresh.gateway.pending(CommandScope::Building));
    assert_eq!(fresh.detached_len(), 1);
    assert!(fresh.detached_pending(CommandScope::Building));
    assert_eq!(fresh.committed(), 0);
    assert!(!fresh.gateway.effect_checked(CommandScope::Building, new_task, 1, actor,
        &order, 5));
    assert!(!fresh.gateway.effect_checked(CommandScope::Building, old_task, 1, actor,
        &order, 5));
    assert!(!fresh.gateway.pending(CommandScope::Building));
    assert!(fresh.l2.task(new_task).is_some_and(|t| t.state.active()));
}

#[test]
fn deadline_sweep_pauses_an_active_task_without_a_tactical_projection() {
    let actor = ActorId { session: 1, native: 808, incarnation: 1 };
    let auth = Authority { epoch: 1, allowed: [(actor, Domain::Forces)].into() };
    let mut runtime = Runtime::new(1, 1, 1);
    let post = Post { cell: CellKey(900), xy: (12, 10) };
    let order = Order::ReconMove { ty: 24, at: CellKey(910), goal: post, post };
    let spec = TaskSpec { actor, domain: Domain::Forces, goal: order,
        claims: vec![], deadline: 5, no_progress_limit: 4 };
    let task = runtime.l2.assign(spec, &auth, 1).unwrap();
    let f = HostSnapshot {
        native_production: None,
        stamp: crate::core::snapshot::SnapshotStamp { tick: 6, revision: 1, host_generation: Fact::Unknown },
        own_handles: vec![], own_types: vec![], own_pages: 0,
        auxiliary: Default::default(), native_land: None,
        defense: Default::default(), aux_production: Default::default(),
        autonomous: false, power: None, now: 6, auth: auth.clone(), assets: vec![],
        offers: vec![], cash: 0, line: Line::Empty, site: None, front: None, district: None,
    };
    let mut sink = Send(|| -> bool { panic!("expired lease cannot submit") });
    runtime.advance(&f, &mut sink);
    assert_eq!(runtime.l2.task(task).unwrap().state, TaskState::Paused);
    assert_eq!(runtime.l2.task(task).unwrap().end, Some(EndReason::Deadline));
    assert_eq!(runtime.l2.holder(&Resource::Actor(actor)), None);
    assert!(runtime.l2.task(task).is_some(), "stub retained until explicit removal");
}


#[test]
fn archived_stubs_and_oa_history_survive_rearm_without_authority_or_active_leases() {
    let a = ActorId { session: 1, native: 706, incarnation: 1 };
    let b = ActorId { session: 1, native: 707, incarnation: 1 };
    let c = ActorId { session: 1, native: 708, incarnation: 1 };
    let auth = Authority { epoch: 1, allowed: [(a, Domain::Production),
        (b, Domain::Production), (c, Domain::Production)].into() };
    let mut runtime = Runtime::new(1, 1, 1);
    let order = Order::Queue(80);
    let stub = runtime.l2.assign(TaskSpec { actor: a, domain: Domain::Production, goal: order,
        claims: vec![], deadline: 100, no_progress_limit: 50 }, &auth, 1).unwrap();
    runtime.l2.observe_revision(stub, 1, Evidence::Satisfied, 2);
    let live = runtime.l2.assign(TaskSpec { actor: b, domain: Domain::Production, goal: order,
        claims: vec![], deadline: 100, no_progress_limit: 50 }, &auth, 3).unwrap();
    let paused = runtime.l2.assign(TaskSpec { actor: c, domain: Domain::Production, goal: order,
        claims: vec![], deadline: 100, no_progress_limit: 50 }, &auth, 4).unwrap();
    runtime.l2.pause_at(paused, EndReason::Deadline, 5);
    let archive = runtime.suspend_organization();
    let mut fresh = Runtime::new(2, 2, 2);
    fresh.restore_organization(archive);
    assert_eq!(fresh.l2.task(stub).unwrap().state, TaskState::Satisfied);
    assert_eq!(fresh.l2.task(paused).unwrap().state, TaskState::Paused);
    assert!(fresh.l2.task(live).is_none(), "active work is not portable authority");
    assert_eq!(fresh.l2.holder(&Resource::Actor(b)), None);
    assert_eq!(fresh.l2.holder(&Resource::Actor(a)), None);
    assert_eq!(fresh.l2.holder(&Resource::Actor(c)), None);
    let new_auth = Authority { epoch: 2, allowed: [(a, Domain::Production),
        (c, Domain::Production)].into() };
    assert!(!fresh.l2.permits(stub, a, Domain::Production, &new_auth, 6));
    assert_eq!(fresh.l2.task(paused).unwrap().grant_epoch, 0);
    let narrowed = Authority { epoch: 2, allowed: Default::default() };
    // Archived paused stub: never resumable, only explicitly removable by a
    // currently permitted positive-epoch authority.
    assert_eq!(fresh.l2.resume(paused, 500, &BTreeSet::new(), &new_auth, 6),
        Err(AssignError::Unauthorized));
    assert_eq!(fresh.l2.remove_stub(paused, &narrowed, 6), Err(AssignError::Unauthorized));
    assert!(fresh.l2.task(paused).is_some());
    // Terminal stubs keep exact-grant-epoch + current-permission checks: a
    // newer epoch authority cannot clean an older terminal stub.
    assert_eq!(fresh.l2.remove_stub(stub, &new_auth, 6), Err(AssignError::Unauthorized));
    assert!(fresh.l2.task(stub).is_some());
    assert_eq!(fresh.l2.remove_stub(paused, &new_auth, 7), Ok(()));
    assert!(fresh.l2.task(paused).is_none());
    assert!(fresh.l2.organization().events().any(|e| e.task == paused
        && e.kind == OrgEventKind::StubRemoved));
    assert!(fresh.l2.organization().events().any(|e| e.task == stub
        && e.kind == OrgEventKind::Ended));
    assert!(fresh.l2.organization().events().any(|e| e.task == stub
        && e.kind == OrgEventKind::Assigned));
}


#[test]
fn passive_economic_contact_requires_current_complete_matching_campaign_kind() {
    let post = super::front::rotation::Post { cell: CellKey(10), xy: (5, 5) };
    let contact = super::front::Contact { target: 50, ty: 99, hp: 500,
        cell: CellKey(10), xy: (5, 5), building: false };
    let sight = |kind, building| super::campaign::Sight {
        contact: super::mobility::Contact { id: 50, ty: 99, at: post, hp: 500,
            domain: super::mobility::TargetDomain::Land, building },
        owner: 2, kind };
    let make = |aux: super::aux_production::Frame| HostSnapshot {
        native_production: None,
        stamp: crate::core::snapshot::SnapshotStamp { tick: 10, revision: 1, host_generation: Fact::Unknown },
        own_handles: vec![], own_types: vec![], own_pages: 0,
        auxiliary: Default::default(), native_land: None,
        defense: Default::default(), aux_production: aux,
        autonomous: false, power: None, now: 10,
        auth: Authority { epoch: 1, allowed: Default::default() }, assets: vec![],
        offers: vec![], cash: 0, line: Line::Empty, site: None, front: None, district: None,
    };
    let mut aux = super::aux_production::Frame::default();
    aux.campaign = Some(super::campaign::Frame { at: 10, complete: true,
        sightings: vec![sight(super::campaign::Kind::Miner, false)] });
    assert!(Runtime::passive_economic_contact(&make(aux), &contact));
    let mut stale = super::aux_production::Frame::default();
    stale.campaign = Some(super::campaign::Frame { at: 9, complete: true,
        sightings: vec![sight(super::campaign::Kind::Miner, false)] });
    assert!(!Runtime::passive_economic_contact(&make(stale), &contact));
    let mut partial = super::aux_production::Frame::default();
    partial.campaign = Some(super::campaign::Frame { at: 10, complete: false,
        sightings: vec![sight(super::campaign::Kind::Miner, false)] });
    assert!(!Runtime::passive_economic_contact(&make(partial), &contact));
    let mut combat = super::aux_production::Frame::default();
    combat.campaign = Some(super::campaign::Frame { at: 10, complete: true,
        sightings: vec![sight(super::campaign::Kind::Combat, false)] });
    assert!(!Runtime::passive_economic_contact(&make(combat), &contact));
    let mut building = super::aux_production::Frame::default();
    building.campaign = Some(super::campaign::Frame { at: 10, complete: true,
        sightings: vec![sight(super::campaign::Kind::Passive, true)] });
    assert!(!Runtime::passive_economic_contact(&make(building), &contact));
}


#[test]
fn own_lifecycle_events_are_bounded_exact_facts_without_task_completion() {
    let a = ActorId { session: 1, native: 706, incarnation: 1 };
    let auth = Authority { epoch: 1, allowed: [(a, Domain::Production)].into() };
    let mut r = Runtime::new(10, 1, 1);
    let order = Order::Queue(80);
    let task = r.l2.assign(TaskSpec { actor: a, domain: Domain::Production, goal: order,
        claims: vec![], deadline: 400, no_progress_limit: 200 }, &auth, 10).unwrap();
    assert!(r.object_born(12, 900, Some(706)));
    assert_eq!(r.born_fact(900), Some((12, Some(706))));
    assert!(!r.object_born(12, 900, Some(707)));
    assert!(!r.object_born(11, 900, Some(706)));
    assert!(!r.object_born(9, 901, None));
    assert!(!r.object_born(12, 0, None));
    assert!(!r.object_born(12, 902, Some(902)));
    assert!(!r.object_born(12, 903, Some(0)));
    assert!(r.object_born(13, 900, Some(707)));
    assert_eq!(r.born_fact(900), Some((13, Some(707))));
    assert!(r.object_deployed(12, 706, Some(901), true));
    assert_eq!(r.deployed_fact(706), Some((12, Some(901), true)));
    assert!(!r.object_deployed(12, 706, Some(902), true));
    assert!(!r.object_deployed(12, 706, Some(706), true));
    assert!(!r.object_deployed(12, 0, None, true));
    assert!(r.object_deployed(14, 706, None, false));
    assert_eq!(r.deployed_fact(706), Some((14, None, false)));
    assert!(r.object_gained(12, 950));
    assert_eq!(r.gained_fact(950), Some(12));
    assert!(!r.object_gained(12, 950));
    assert!(!r.object_gained(11, 950));
    assert!(!r.object_gained(12, 0));
    assert!(r.passenger_changed(12, 706, 707, 1, false, true));
    assert_eq!(r.passenger_fact(706, 707), Some((12, 1, false, true)));
    assert!(!r.passenger_changed(12, 706, 707, 1, false, true));
    assert!(!r.passenger_changed(12, 706, 706, 1, false, false));
    assert!(!r.passenger_changed(12, 706, 707, -1, false, true));
    assert!(!r.passenger_changed(11, 706, 707, 1, false, true));
    assert_eq!(r.l2.task(task).unwrap().state, TaskState::Assigned);
    assert_eq!(r.l2.holder(&Resource::Actor(a)), Some(task));
    assert!(r.gateway.last(a).is_none());
    for n in 0..300i64 { assert!(r.object_born(20u64 + n as u64, 10_000 + n, None)); }
    assert!(r.born_fact(10_000).is_none());
    assert_eq!(r.born_fact(10_299), Some((319, None)));
    assert!(r.lifecycle().dropped() > 0);
    let archive = r.suspend_lifecycle();
    assert!(r.born_fact(10_299).is_none());
    let mut fresh = Runtime::new(400, 2, 2);
    fresh.restore_lifecycle(archive);
    assert_eq!(fresh.born_fact(10_299), Some((319, None)));
    assert!(!fresh.object_born(399, 77, None));
    assert!(fresh.object_born(400, 77, None));
}


struct TicketSend(NativeTicket);
impl CommandSink<Order> for TicketSend {
    fn submit(&mut self, _: ActorId, _: &Order) -> bool { true }
    fn submit_with_ticket(&mut self, _: ActorId, _: &Order)
        -> (bool, Option<NativeTicket>) { (true, Some(self.0)) }
}

fn old_pending_with_quote() -> (SuspendedProduction, ActorId, TaskId, Order, NativeTicket) {
    let actor = ActorId { session: 1, native: 706, incarnation: 1 };
    let hist_actor = ActorId { session: 1, native: 707, incarnation: 1 };
    let auth = Authority { epoch: 1, allowed: [(actor, Domain::Production),
        (hist_actor, Domain::Production)].into() };
    let mut old = Runtime::new(1, 1, 1);
    let order = Order::Queue(80);
    let task = old.l2.assign(TaskSpec { actor, domain: Domain::Production, goal: order,
        claims: vec![], deadline: 400, no_progress_limit: 200 }, &auth, 1).unwrap();
    let ticket = NativeTicket { owner: 1, key: 7_u64 << 32 };
    assert_eq!(old.gateway.submit_guarded(CommandScope::Building, &old.l2, &auth, 1,
        Proposal { actor, task, revision: 1, domain: Domain::Production, action: order },
        &mut TicketSend(ticket)), Submit::Submitted);
    // A non-pending completed/historical attempt must move to the archive, not
    // be discarded when the pending set is suspended.
    let hist_order = Order::QueueDefense(80);
    let hist_task = old.l2.assign(TaskSpec { actor: hist_actor, domain: Domain::Production,
        goal: hist_order, claims: vec![], deadline: 400, no_progress_limit: 200 },
        &auth, 1).unwrap();
    let mut hist_sink = || true;
    assert_eq!(old.gateway.submit(&old.l2, &auth, 1, Proposal { actor: hist_actor,
        task: hist_task, revision: 1, domain: Domain::Production, action: hist_order },
        &mut Send(&mut hist_sink)), Submit::Submitted);
    old.recovered.record(CommandScope::Building, 80, 1500, 1);
    let suspended = old.suspend_production();
    (suspended, actor, task, order, ticket)
}

#[test]
fn same_session_grant_restore_keeps_active_pending_and_ledger() {
    let (suspended, actor, task, order, ticket) = old_pending_with_quote();
    // Same session+grant, including the same start tick, remains an active
    // legitimate restore; pending ids are reserved so new tasks cannot alias.
    let mut revived = Runtime::new(1, 1, 1);
    revived.restore_production(suspended);
    let scope = CommandScope::Building;
    assert!(revived.gateway.pending(scope));
    assert_eq!(revived.committed(), 1500);
    assert_eq!(revived.detached_len(), 0);
    assert_eq!(revived.detached_reserved(), 0);
    assert!(!revived.detached_pending(scope));
    // Ticketed attempt must not settle effect before its exact fully-applied
    // dispatch receipt; late receipt then permits exact settlement.
    assert!(!revived.gateway.effect_checked(scope, task, 1, actor, &order, 5));
    assert!(revived.gateway.pending(scope));
    let receipt = crate::core::NativeDispatchReceipt {
        ticket, tick: 2, state: crate::core::NativeDispatchState::ReceiverResults,
        requested: 1, applied: 1, refused: 0, product_entity: None };
    assert!(revived.gateway.dispatch_receipt(receipt).is_some());
    assert!(revived.gateway.effect_checked(scope, task, 1, actor, &order, 5));
    assert!(!revived.gateway.pending(scope));
    let auth = Authority { epoch: 1, allowed: [(actor, Domain::Production)].into() };
    let fresh_task = revived.l2.assign(TaskSpec { actor, domain: Domain::Production, goal: order,
        claims: vec![], deadline: 400, no_progress_limit: 200 }, &auth, 5).unwrap();
    assert_ne!(fresh_task, task);
}

#[test]
fn cross_session_or_grant_restore_detaches_pending_and_ledger_from_current_budget() {
    for (now, session, grant) in [(5_u64, 2_u64, 2_u64), (5, 1, 2)] {
        let (suspended, old_actor, old_task, old_order, old_ticket) = old_pending_with_quote();
        let mut fresh = Runtime::new(now, session, grant);
        fresh.restore_production(suspended);
        let scope = CommandScope::Building;
        assert!(!fresh.gateway.pending(scope));
        assert!(fresh.l2.task_ids().is_empty());
        assert_eq!(fresh.committed(), 0);
        assert_eq!(fresh.detached_len(), 1);
        assert!(fresh.detached_pending(scope));
        assert_eq!(fresh.detached_reserved(), 1500);
        assert_eq!(fresh.detached_attempt_state(old_actor), Some(AttemptState::Sent));
        assert!(fresh.detached_history_len() >= 2, "pending plus archived history retained");
        // Old detached pending must not block or defer a current submission on
        // the same scope, even when the handle reuses the same raw native id.
        let new_actor = ActorId { session, native: 706, incarnation: 2 };
        let auth = Authority { epoch: grant, allowed: [(new_actor, Domain::Production)].into() };
        let new_order = Order::Queue(80);
        let new_task = fresh.l2.assign(TaskSpec { actor: new_actor, domain: Domain::Production,
            goal: new_order, claims: vec![], deadline: 400, no_progress_limit: 200 },
            &auth, now).unwrap();
        assert_ne!(new_task, old_task);
        let mut sink = || true;
        assert_eq!(fresh.gateway.submit_guarded(scope, &fresh.l2, &auth, now,
            Proposal { actor: new_actor, task: new_task, revision: 1,
                domain: Domain::Production, action: new_order },
            &mut Send(&mut sink)), Submit::Submitted);
        assert!(fresh.gateway.pending(scope));
        assert_eq!(fresh.gateway.last(new_actor).unwrap().state, AttemptState::Sent);
        // A late old ticket can settle only the detached record; current
        // attempt/task/budget stay untouched.
        let old_receipt = crate::core::NativeDispatchReceipt {
            ticket: old_ticket, tick: now + 1,
            state: crate::core::NativeDispatchState::ReceiverResults,
            requested: 1, applied: 1, refused: 0, product_entity: None };
        assert!(fresh.dispatch_receipt(old_receipt));
        assert_eq!(fresh.gateway.last(new_actor).unwrap().state, AttemptState::Sent);
        assert!(fresh.gateway.pending(scope));
        assert!(fresh.l2.task(new_task).is_some_and(|t| t.state.active()));
        assert_eq!(fresh.detached_attempt_state(old_actor), Some(AttemptState::NativeAcceptedHint));
        assert_eq!(fresh.committed(), 0);
        assert_eq!(fresh.detached_reserved(), 1500);
        // Old effect identity cannot settle current or stale attempts.
        assert!(!fresh.gateway.effect_checked(scope, old_task, 1, old_actor, &old_order, now + 2));
        assert!(!fresh.gateway.effect_checked(scope, new_task, 1, old_actor, &new_order, now + 2));
        assert!(fresh.gateway.pending(scope));
        assert_eq!(fresh.gateway.last(new_actor).unwrap().state, AttemptState::Sent);
        assert!(fresh.l2.task(new_task).is_some_and(|t| t.state.active()));
    }
}

#[test]
fn same_origin_reused_task_id_and_revision_conflict_cannot_restore_stale_pending() {
    let actor = ActorId { session: 1, native: 706, incarnation: 1 };
    let auth = Authority { epoch: 1, allowed: [(actor, Domain::Production)].into() };
    let order = Order::Queue(80);
    let mut old = Runtime::new(1, 1, 1);
    let old_task = old.l2.assign(TaskSpec { actor, domain: Domain::Production, goal: order,
        claims: vec![], deadline: 400, no_progress_limit: 200 }, &auth, 1).unwrap();
    let old_ticket = NativeTicket { owner: 1, key: 11_u64 << 32 };
    assert_eq!(old.gateway.submit_guarded(CommandScope::Building, &old.l2, &auth, 1,
        Proposal { actor, task: old_task, revision: 1, domain: Domain::Production, action: order },
        &mut TicketSend(old_ticket)), Submit::Submitted);
    let pending = old.take_pending_orders();
    // Reuse the same session/grant/start namespace in a non-fresh Runtime and
    // give the live task a new revision. Old pending must be detached, not
    // overwrite or settle against the current task/lease.
    let mut fresh = Runtime::new(1, 1, 1);
    let current = fresh.l2.assign(TaskSpec { actor, domain: Domain::Production, goal: order,
        claims: vec![], deadline: 400, no_progress_limit: 200 }, &auth, 1).unwrap();
    assert_eq!(current, old_task);
    fresh.l2.pause_at(current, EndReason::Deadline, 2);
    assert_eq!(fresh.l2.resume(current, 400, &BTreeSet::new(), &auth, 3), Ok(2));
    fresh.restore_pending_orders(pending);
    assert!(!fresh.gateway.pending(CommandScope::Building));
    assert_eq!(fresh.detached_len(), 1);
    assert!(fresh.detached_pending(CommandScope::Building));
    assert_eq!(fresh.l2.task(current).unwrap().revision, 2);
    assert!(fresh.l2.task(current).unwrap().state.active());
    assert_eq!(fresh.l2.holder(&Resource::Actor(actor)), Some(current));
    // A late old ticket for the same numeric TaskId can settle only the
    // detached revision-1 attempt; the current revision-2 task and lease stay.
    let old_receipt = crate::core::NativeDispatchReceipt {
        ticket: old_ticket, tick: 2,
        state: crate::core::NativeDispatchState::ReceiverResults,
        requested: 1, applied: 1, refused: 0, product_entity: None };
    assert!(fresh.dispatch_receipt(old_receipt));
    assert_eq!(fresh.detached_attempt_state(actor), Some(AttemptState::NativeAcceptedHint));
    assert_eq!(fresh.l2.task(current).unwrap().revision, 2);
    assert!(fresh.l2.task(current).unwrap().state.active());
    assert_eq!(fresh.l2.holder(&Resource::Actor(actor)), Some(current));
    assert!(!fresh.gateway.effect_checked(CommandScope::Building, current, 1, actor, &order, 5));
    assert_eq!(fresh.l2.task(current).unwrap().revision, 2);
    assert!(fresh.l2.task(current).unwrap().state.active());
}

#[test]
fn ambiguous_issuerless_order_refused_hint_is_dropped_but_exact_id_remains() {
    let a = ActorId { session: 1, native: 706, incarnation: 1 };
    let b = ActorId { session: 1, native: 706, incarnation: 2 };
    let auth = Authority { epoch: 1, allowed: [(a, Domain::Production), (b, Domain::Production)].into() };
    let mut runtime = Runtime::new(1, 1, 1);
    let queue = Order::Queue(80);
    let defense = Order::QueueDefense(80);
    let ta = runtime.l2.assign(TaskSpec { actor: a, domain: Domain::Production, goal: queue,
        claims: vec![], deadline: 400, no_progress_limit: 200 }, &auth, 1).unwrap();
    let tb = runtime.l2.assign(TaskSpec { actor: b, domain: Domain::Production, goal: defense,
        claims: vec![], deadline: 400, no_progress_limit: 200 }, &auth, 1).unwrap();
    let mut sink = || true;
    assert_eq!(runtime.gateway.submit_guarded(CommandScope::Building, &runtime.l2, &auth, 1,
        Proposal { actor: a, task: ta, revision: 1, domain: Domain::Production, action: queue },
        &mut Send(&mut sink)), Submit::Submitted);
    let ticket = NativeTicket { owner: 1, key: 9_u64 << 32 };
    assert_eq!(runtime.gateway.submit_guarded(CommandScope::Defense, &runtime.l2, &auth, 1,
        Proposal { actor: b, task: tb, revision: 1, domain: Domain::Production, action: defense },
        &mut TicketSend(ticket)), Submit::Submitted);
    let event = NativeReceipt { command_id: 0, tick: 5, subject: 0, code: 9,
        other: 0, cell: 0, type_id: 80, result: Err(5) };
    assert!(!runtime.receipt_for_actor(None, event));
    assert_eq!(runtime.gateway.last(a).unwrap().state, AttemptState::Sent);
    assert_eq!(runtime.gateway.last(b).unwrap().state, AttemptState::Sent);
    assert!(runtime.gateway.pending(CommandScope::Building));
    assert!(runtime.gateway.pending(CommandScope::Defense));
    let exact = NativeReceipt { command_id: runtime.gateway.last(a).unwrap().id, ..event };
    assert!(runtime.receipt_for_actor(None, exact));
    assert_eq!(runtime.gateway.last(a).unwrap().state, AttemptState::NativeRefusedHint(5));
    assert_eq!(runtime.gateway.last(b).unwrap().state, AttemptState::Sent);
}


#[test]
fn detached_records_are_bounded_with_explicit_oldest_eviction() {
    let mut target = Runtime::new(2, 2, 2);
    for _ in 0..(MAX_DETACHED_RECORDS + 4) {
        let mut old = Runtime::new(1, 1, 1);
        target.restore_production(old.suspend_production());
    }
    assert_eq!(target.detached_len(), MAX_DETACHED_RECORDS);
    assert_eq!(target.detached_dropped(), 4);
    assert_eq!(target.committed(), 0);
    assert!(target.l2.task_ids().is_empty());
    assert!(!target.active_pending(CommandScope::Building));
    // Suspending a Runtime that already holds detached history flattens and
    // carries both records and the explicit dropped counter forward.
    let mut next = Runtime::new(2, 2, 2);
    next.restore_production(target.suspend_production());
    assert_eq!(next.detached_len(), MAX_DETACHED_RECORDS);
    assert_eq!(next.detached_dropped(), 4);
    assert_eq!(next.committed(), 0);
}


#[test]
fn single_pass_receipt_candidates_merge_active_detached_origins_and_stay_pure() {
    let old_actor = ActorId { session: 1, native: 706, incarnation: 1 };
    let dummy_actor = ActorId { session: 1, native: 707, incarnation: 1 };
    let old_auth = Authority { epoch: 1, allowed: [(old_actor, Domain::Production),
        (dummy_actor, Domain::Production)].into() };
    let order = Order::Queue(80);
    let spec = |actor: ActorId, goal: Order| TaskSpec { actor, domain: Domain::Production, goal,
        claims: vec![], deadline: 400, no_progress_limit: 200 };
    let mut old = Runtime::new(1, 1, 1);
    let dummy_task = old.l2.assign(spec(dummy_actor, Order::Queue(81)), &old_auth, 1).unwrap();
    let mut sink0 = || true;
    assert_eq!(old.gateway.submit_guarded(CommandScope::Vehicle, &old.l2, &old_auth, 1,
        Proposal { actor: dummy_actor, task: dummy_task, revision: 1,
            domain: Domain::Production, action: Order::Queue(81) },
        &mut Send(&mut sink0)), Submit::Submitted);
    let old_task = old.l2.assign(spec(old_actor, order), &old_auth, 1).unwrap();
    let mut sink = || true;
    assert_eq!(old.gateway.submit_guarded(CommandScope::Building, &old.l2, &old_auth, 1,
        Proposal { actor: old_actor, task: old_task, revision: 1,
            domain: Domain::Production, action: order },
        &mut Send(&mut sink)), Submit::Submitted);
    assert_eq!(old.gateway.last(old_actor).unwrap().id, 2);
    let suspended = old.suspend_production();
    // Same native handle/session, new grant and new incarnation: cross-grant
    // restore detaches old authority; new actor and old actor remain distinct.
    let mut fresh = Runtime::new(2, 1, 2);
    fresh.restore_production(suspended);
    assert_eq!(fresh.detached_len(), 1);
    assert!(fresh.detached_pending(CommandScope::Building));
    let new_actor = ActorId { session: 1, native: 706, incarnation: 2 };
    let new_auth = Authority { epoch: 2, allowed: [(new_actor, Domain::Production)].into() };
    let new_task = fresh.l2.assign(spec(new_actor, order), &new_auth, 2).unwrap();
    let mut sink2 = || true;
    assert_eq!(fresh.gateway.submit_guarded(CommandScope::Building, &fresh.l2, &new_auth, 2,
        Proposal { actor: new_actor, task: new_task, revision: 1,
            domain: Domain::Production, action: order },
        &mut Send(&mut sink2)), Submit::Submitted);
    assert_eq!(fresh.gateway.last(new_actor).unwrap().id, 1);
    let event = NativeReceipt { command_id: 0, tick: 5, subject: 0, code: 9,
        other: 0, cell: 0, type_id: 80, result: Err(5) };
    let matches = |_: ActorId, action: &Order, _: NativeReceipt|
        matches!(*action, Order::Queue(80));
    let mut merged = fresh.gateway.receipt_candidates(None, event, matches);
    for record in &fresh.detached {
        merged.merge(record.receipt_candidates(None, event, &matches));
    }
    assert_eq!(merged.blockers, 2);
    assert_eq!(merged.attributable.len(), 2);
    let active = merged.attributable.iter().find(|c| c.actor == new_actor).unwrap();
    assert!(!active.detached);
    assert_eq!(active.attempt_id, 1);
    let detached = merged.attributable.iter().find(|c| c.actor == old_actor).unwrap();
    assert!(detached.detached);
    assert_eq!(detached.attempt_id, 2);
    assert_eq!(detached.origin.map(|o| (o.session, o.grant)), Some((1, 1)));
    assert!(merged.clone().unique(event).is_none(),
        "same-signature active+detached issuer-less hint must be diagnostic/unknown");
    assert!(fresh.gateway.pending(CommandScope::Building));
    assert!(fresh.detached_pending(CommandScope::Building));
    assert_eq!(fresh.gateway.last(new_actor).unwrap().state, AttemptState::Sent);
    assert_eq!(fresh.detached_attempt_state(old_actor), Some(AttemptState::Sent));
    let exact_old = NativeReceipt { command_id: 2, ..event };
    let mut merged_old = fresh.gateway.receipt_candidates(None, exact_old, matches);
    for record in &fresh.detached {
        merged_old.merge(record.receipt_candidates(None, exact_old, &matches));
    }
    assert_eq!(merged_old.attributable.len(), 1);
    let chosen_old = merged_old.unique(exact_old).expect("unique detached exact candidate");
    assert_eq!(chosen_old.actor, old_actor);
    assert!(chosen_old.detached);
    assert_eq!(chosen_old.origin.map(|o| (o.session, o.grant)), Some((1, 1)));
    let exact_new = NativeReceipt { command_id: 1, ..event };
    let mut merged_new = fresh.gateway.receipt_candidates(None, exact_new, matches);
    for record in &fresh.detached {
        merged_new.merge(record.receipt_candidates(None, exact_new, &matches));
    }
    let chosen_new = merged_new.unique(exact_new).expect("unique active exact candidate");
    assert_eq!(chosen_new.actor, new_actor);
    assert!(!chosen_new.detached);
    assert!(fresh.gateway.pending(CommandScope::Building));
    assert_eq!(fresh.gateway.last(new_actor).unwrap().state, AttemptState::Sent);
    assert_eq!(fresh.detached_attempt_state(old_actor), Some(AttemptState::Sent));
}


#[test]
fn dispatch_candidates_merge_active_detached_and_isolate_old_ticket() {
    let old_actor = ActorId { session: 1, native: 708, incarnation: 1 };
    let old_auth = Authority { epoch: 1, allowed: [(old_actor, Domain::Production)].into() };
    let order = Order::Queue(80);
    let spec = |actor: ActorId| TaskSpec { actor, domain: Domain::Production, goal: order,
        claims: vec![], deadline: 400, no_progress_limit: 200 };
    let old_ticket = NativeTicket { owner: 88, key: 31_u64 << 32 };
    let mut old = Runtime::new(1, 1, 1);
    let old_task = old.l2.assign(spec(old_actor), &old_auth, 1).unwrap();
    assert_eq!(old.gateway.submit_guarded(CommandScope::Building, &old.l2, &old_auth, 1,
        Proposal { actor: old_actor, task: old_task, revision: 1,
            domain: Domain::Production, action: order },
        &mut TicketSend(old_ticket)), Submit::Submitted);
    let suspended = old.suspend_production();
    let mut fresh = Runtime::new(2, 1, 2);
    fresh.restore_production(suspended);
    assert_eq!(fresh.detached_len(), 1);
    let new_actor = ActorId { session: 1, native: 708, incarnation: 2 };
    let new_auth = Authority { epoch: 2, allowed: [(new_actor, Domain::Production)].into() };
    let new_ticket = NativeTicket { owner: 88, key: 32_u64 << 32 };
    let new_task = fresh.l2.assign(spec(new_actor), &new_auth, 2).unwrap();
    assert_eq!(fresh.gateway.submit_guarded(CommandScope::Building, &fresh.l2, &new_auth, 2,
        Proposal { actor: new_actor, task: new_task, revision: 1,
            domain: Domain::Production, action: order },
        &mut TicketSend(new_ticket)), Submit::Submitted);
    let old_receipt = NativeDispatchReceipt { ticket: old_ticket, tick: 3,
        state: NativeDispatchState::ReceiverResults, requested: 1, applied: 1,
        refused: 0, product_entity: None };
    let mut merged = fresh.gateway.dispatch_candidates(old_receipt);
    for record in &fresh.detached {
        merged.merge(record.dispatch_candidates(old_receipt));
    }
    assert_eq!(merged.attributable.len(), 1);
    let chosen = merged.clone().unique_exact_prefer_active().expect("unique detached ticket");
    assert_eq!(chosen.actor, old_actor);
    assert!(chosen.detached);
    assert_eq!(chosen.origin.map(|o| (o.session, o.grant)), Some((1, 1)));
    assert_eq!(chosen.action, order);
    // Pure enumeration left both active and detached attempts unsettled.
    assert!(fresh.gateway.pending(CommandScope::Building));
    assert_eq!(fresh.gateway.last(new_actor).unwrap().dispatch, None);
    assert_eq!(fresh.gateway.last(new_actor).unwrap().state, AttemptState::Sent);
    assert_eq!(fresh.detached_attempt_state(old_actor), Some(AttemptState::Sent));
    assert!(fresh.detached_pending(CommandScope::Building));
    // Existing exact settlement (Lead runtime can route by chosen.detached)
    // updates only the detached old record; active new attempt stays untouched.
    assert!(fresh.dispatch_receipt(old_receipt));
    assert_eq!(fresh.detached_attempt_state(old_actor), Some(AttemptState::NativeAcceptedHint));
    assert_eq!(fresh.gateway.last(new_actor).unwrap().state, AttemptState::Sent);
    assert_eq!(fresh.gateway.last(new_actor).unwrap().dispatch, None);
    assert!(fresh.gateway.pending(CommandScope::Building));
    // Old ticket now has no candidate; new ticket remains a unique active candidate.
    let dup = fresh.gateway.dispatch_candidates(old_receipt);
    let mut dup_all = dup;
    for record in &fresh.detached { dup_all.merge(record.dispatch_candidates(old_receipt)); }
    assert!(dup_all.unique_exact_prefer_active().is_none());
    let new_receipt = NativeDispatchReceipt { ticket: new_ticket, tick: 4, ..old_receipt };
    let mut new_all = fresh.gateway.dispatch_candidates(new_receipt);
    for record in &fresh.detached { new_all.merge(record.dispatch_candidates(new_receipt)); }
    let chosen_new = new_all.unique_exact_prefer_active().expect("unique active ticket");
    assert_eq!(chosen_new.actor, new_actor);
    assert!(!chosen_new.detached);
}


#[test]
fn runtime_receipt_single_pass_handles_cross_generation_hint_and_exact_contexts() {
    let old_actor = ActorId { session: 1, native: 706, incarnation: 1 };
    let dummy_actor = ActorId { session: 1, native: 707, incarnation: 1 };
    let old_auth = Authority { epoch: 1, allowed: [(old_actor, Domain::Production),
        (dummy_actor, Domain::Production)].into() };
    let order = Order::Queue(80);
    let spec = |actor: ActorId, goal: Order| TaskSpec { actor, domain: Domain::Production, goal,
        claims: vec![], deadline: 400, no_progress_limit: 200 };
    let mut old = Runtime::new(1, 1, 1);
    let dummy_task = old.l2.assign(spec(dummy_actor, Order::Queue(81)), &old_auth, 1).unwrap();
    let mut sink0 = || true;
    assert_eq!(old.gateway.submit_guarded(CommandScope::Vehicle, &old.l2, &old_auth, 1,
        Proposal { actor: dummy_actor, task: dummy_task, revision: 1,
            domain: Domain::Production, action: Order::Queue(81) },
        &mut Send(&mut sink0)), Submit::Submitted);
    let old_task = old.l2.assign(spec(old_actor, order), &old_auth, 1).unwrap();
    let mut sink = || true;
    assert_eq!(old.gateway.submit_guarded(CommandScope::Building, &old.l2, &old_auth, 1,
        Proposal { actor: old_actor, task: old_task, revision: 1,
            domain: Domain::Production, action: order },
        &mut Send(&mut sink)), Submit::Submitted);
    let suspended = old.suspend_production();
    let mut fresh = Runtime::new(2, 1, 2);
    fresh.restore_production(suspended);
    let new_actor = ActorId { session: 1, native: 706, incarnation: 2 };
    let new_auth = Authority { epoch: 2, allowed: [(new_actor, Domain::Production)].into() };
    let new_task = fresh.l2.assign(spec(new_actor, order), &new_auth, 2).unwrap();
    let mut sink2 = || true;
    assert_eq!(fresh.gateway.submit_guarded(CommandScope::Building, &fresh.l2, &new_auth, 2,
        Proposal { actor: new_actor, task: new_task, revision: 1,
            domain: Domain::Production, action: order },
        &mut Send(&mut sink2)), Submit::Submitted);
    let hint = NativeReceipt { command_id: 0, tick: 5, subject: 0, code: 9,
        other: 0, cell: 0, type_id: 80, result: Err(5) };
    // Same-signature issuer-less hint across active new incarnation + detached
    // old grant is ambiguous: neither runtime receipt ingress settles anything.
    assert!(!fresh.receipt_for_actor(None, hint));
    assert!(!fresh.observe_native_event(hint, 706));
    assert_eq!(fresh.gateway.last(new_actor).unwrap().state, AttemptState::Sent);
    assert_eq!(fresh.detached_attempt_state(old_actor), Some(AttemptState::Sent));
    assert!(fresh.gateway.pending(CommandScope::Building));
    assert!(fresh.detached_pending(CommandScope::Building));
    // Exact id 1 exists only on active new incarnation; an expected old
    // incarnation must not collect the new actor's attempt.
    let exact_new = NativeReceipt { command_id: 1, ..hint };
    assert!(!fresh.receipt_for_actor(Some(old_actor), exact_new));
    assert_eq!(fresh.gateway.last(new_actor).unwrap().state, AttemptState::Sent);
    assert_eq!(fresh.detached_attempt_state(old_actor), Some(AttemptState::Sent));
    assert!(fresh.receipt_for_actor(None, exact_new));
    assert_eq!(fresh.gateway.last(new_actor).unwrap().state,
        AttemptState::NativeRefusedHint(5));
    assert_eq!(fresh.detached_attempt_state(old_actor), Some(AttemptState::Sent));
    // Exact id 2 exists only on detached old generation: settle detached only;
    // active old-identity/new-attempt isolation remains.
    let exact_old = NativeReceipt { command_id: 2, ..hint };
    assert!(fresh.receipt_for_actor(Some(old_actor), exact_old));
    assert_eq!(fresh.detached_attempt_state(old_actor),
        Some(AttemptState::NativeRefusedHint(5)));
    assert_eq!(fresh.gateway.last(new_actor).unwrap().state,
        AttemptState::NativeRefusedHint(5));
}

#[test]
fn runtime_receipt_rejects_multiple_active_signatures_and_checks_expected_actor() {
    let a = ActorId { session: 1, native: 720, incarnation: 1 };
    let b = ActorId { session: 1, native: 721, incarnation: 1 };
    let auth = Authority { epoch: 1, allowed: [(a, Domain::Production),
        (b, Domain::Production)].into() };
    let order = Order::Queue(80);
    let spec = |actor: ActorId| TaskSpec { actor, domain: Domain::Production, goal: order,
        claims: vec![], deadline: 400, no_progress_limit: 200 };
    let mut runtime = Runtime::new(1, 1, 1);
    let ta = runtime.l2.assign(spec(a), &auth, 1).unwrap();
    let tb = runtime.l2.assign(spec(b), &auth, 1).unwrap();
    let mut sink_a = || true;
    let mut sink_b = || true;
    assert_eq!(runtime.gateway.submit_guarded(CommandScope::Building, &runtime.l2, &auth, 1,
        Proposal { actor: a, task: ta, revision: 1, domain: Domain::Production, action: order },
        &mut Send(&mut sink_a)), Submit::Submitted);
    assert_eq!(runtime.gateway.submit_guarded(CommandScope::Vehicle, &runtime.l2, &auth, 1,
        Proposal { actor: b, task: tb, revision: 1, domain: Domain::Production, action: order },
        &mut Send(&mut sink_b)), Submit::Submitted);
    let hint = NativeReceipt { command_id: 0, tick: 5, subject: 0, code: 9,
        other: 0, cell: 0, type_id: 80, result: Err(5) };
    assert!(!runtime.receipt_for_actor(None, hint),
        "two active same-signature pending asks must be ambiguous");
    assert_eq!(runtime.gateway.last(a).unwrap().state, AttemptState::Sent);
    assert_eq!(runtime.gateway.last(b).unwrap().state, AttemptState::Sent);
    assert!(runtime.gateway.pending(CommandScope::Building));
    assert!(runtime.gateway.pending(CommandScope::Vehicle));
    // Expected actor narrows attribution precisely; other actor stays unknown.
    assert!(runtime.receipt_for_actor(Some(a), hint));
    assert_eq!(runtime.gateway.last(a).unwrap().state,
        AttemptState::NativeRefusedHint(5));
    assert_eq!(runtime.gateway.last(b).unwrap().state, AttemptState::Sent);
    let id_b = runtime.gateway.last(b).unwrap().id;
    let exact_b = NativeReceipt { command_id: id_b, ..hint };
    assert!(!runtime.receipt_for_actor(Some(a), exact_b),
        "expected a must reject b's exact attempt");
    assert_eq!(runtime.gateway.last(b).unwrap().state, AttemptState::Sent);
    assert!(runtime.receipt_for_actor(Some(b), exact_b));
    assert_eq!(runtime.gateway.last(b).unwrap().state,
        AttemptState::NativeRefusedHint(5));
}


#[test]
fn disarm_target_receipt_is_native_attack_not_capture_building() {
    let actor = ActorId { session: 1, native: 730, incarnation: 1 };
    let post = Post { cell: CellKey(101), xy: (1, 2) };
    let target = specialist::Target { raw: 900, ty: 55, owner: 1, at: post, hp: 100,
        strength: 100, kind: specialist::TargetKind::Disarm, own: Some(actor) };
    let disarm = Order::Specialist { who: specialist::Identity { id: actor, ty: 55 },
        at: CellKey(101), action: specialist::Action::Capture { target } };
    let mut capture_target = target;
    capture_target.kind = specialist::TargetKind::Capture;
    let capture = Order::Specialist { who: specialist::Identity { id: actor, ty: 55 },
        at: CellKey(101), action: specialist::Action::Capture { target: capture_target } };
    // Capture/disarm receipts name the exact target in `other`, like every
    // other targeted category in Runtime::receipt_matches.
    let receipt = |code: i64| NativeReceipt { command_id: 0, tick: 10, subject: actor.native,
        code, other: target.raw, cell: 0, type_id: 0, result: Ok(()) };
    assert_eq!(Runtime::receipt_matches(actor, &disarm, receipt(3)), Some(true));
    assert_eq!(Runtime::receipt_matches(actor, &disarm, receipt(17)), Some(false));
    assert_eq!(Runtime::receipt_matches(actor, &capture, receipt(17)), Some(true));
    assert_eq!(Runtime::receipt_matches(actor, &capture, receipt(3)), Some(false));
}
