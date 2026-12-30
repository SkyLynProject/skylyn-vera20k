//! 12H crate assist production wiring tests (source-only / NOT_RUN).
//! Native crate visibility, claims and Host admission are exercised without
//! SDK/engine; all cell keys here use the runtime test fixture encoding.
use skylyn::core::{snapshot, ActorId, Authority, CommandSink, CrateUnit, Domain, Fact};
use skylyn::ra2::{CellKey, runtime::{
    AuxiliaryLines, HostSnapshot, Line, Order, Report, Runtime,
    front::{crate_ops::{admit_crate_move, admit_crate_stop, CrateFrame, CrateMoveAdmit},
        rotation::Post},
    mobility::TargetDomain,
    theater::{self, Fighter},
}};
use std::collections::BTreeSet;

fn actor(n: i64) -> ActorId { ActorId { session: 1, native: n, incarnation: 1 } }
fn key(x: u16, y: u16) -> CellKey { CellKey(1 + i64::from(x) + 512 * i64::from(y)) }
fn post(x: u16, y: u16) -> Post { Post { cell: key(x, y), xy: (x, y) } }

const TY: i64 = 70;
const AT: (u16, u16) = (8, 10);
const CRATE: (u16, u16) = (10, 10);
const RALLY: (u16, u16) = (2, 10);

fn fighter(id: ActorId, at: Post) -> Fighter {
    Fighter { id, ty: TY, at, domain: TargetDomain::Land, hp: 1000, cost: 100,
        strength: 100, idle: true, attacking: false }
}
fn crate_frame(now: u64, id: ActorId, crates: &[(u16, u16)], empty: &[(u16, u16)],
    rally: bool, available: bool) -> CrateFrame
{
    let mut unit = CrateUnit::new(id, AT, 6);
    unit.combat = true;
    unit.collector = true;
    let mut frame = CrateFrame { at: now, available, units: vec![unit],
        rally_or_base: rally.then_some(RALLY), ..Default::default() };
    frame.cell_keys.insert(AT, key(AT.0, AT.1));
    for &cell in crates {
        frame.visible_crates.insert(cell);
        frame.cell_keys.insert(cell, key(cell.0, cell.1));
        frame.reachable.insert((id, cell));
        frame.safe_legs.insert((id, cell));
    }
    for &cell in empty {
        frame.visible_empty.insert(cell);
        frame.cell_keys.insert(cell, key(cell.0, cell.1));
    }
    if rally {
        frame.cell_keys.insert(RALLY, key(RALLY.0, RALLY.1));
        frame.reachable.insert((id, RALLY));
        frame.safe_posts.insert((id, RALLY));
    }
    frame
}
fn host(now: u64, id: ActorId, crates: CrateFrame) -> HostSnapshot {
    let at = post(AT.0, AT.1);
    let auth = Authority { epoch: 1,
        allowed: [(id, Domain::Forces)].into_iter().collect() };
    let mut f = HostSnapshot {
        native_production: None,
        stamp: snapshot::SnapshotStamp { tick: now, revision: 1, host_generation: Fact::Unknown },
        own_handles: vec![id.native],
        own_types: vec![(id, TY)],
        auxiliary: AuxiliaryLines::default(),
        native_land: None,
        defense: Default::default(),
        aux_production: Default::default(),
        own_pages: 1,
        autonomous: true,
        power: Some(100),
        now,
        auth,
        assets: vec![],
        offers: vec![],
        cash: 0,
        line: Line::Empty,
        site: None,
        front: None,
        district: None,
    };
    f.aux_production.theater = Some(theater::Frame {
        at: now, contacts_complete: true, fighters_complete: true,
        fighters: vec![fighter(id, at)],
        crates: Some(crates),
        ..Default::default()
    });
    f
}

#[derive(Default)]
struct Sink { orders: Vec<Order>, attempts: usize, reject: bool }
impl CommandSink<Order> for Sink {
    fn submit(&mut self, _: ActorId, action: &Order) -> bool {
        self.attempts += 1;
        if self.reject { return false; }
        self.orders.push(*action);
        true
    }
}

#[test]
fn visible_crate_pickup_submits_once_and_repeated_frame_does_not_duplicate() {
    let id = actor(20);
    let mut rt = Runtime::new(1, 1, 1);
    let mut sink = Sink::default();
    let f1 = host(1, id, crate_frame(1, id, &[CRATE], &[], true, true));
    assert_eq!(rt.advance(&f1, &mut sink), Report::Submitted);
    assert_eq!(sink.orders.len(), 1);
    assert!(matches!(sink.orders[0], Order::CrateMove { ty, at, cell }
        if ty == TY && at == key(AT.0, AT.1) && cell == key(CRATE.0, CRATE.1)));
    // Same visible crate next frame: the established claim suppresses a
    // duplicate pickup order (no new command reaches the sink).
    let f2 = host(2, id, crate_frame(2, id, &[CRATE], &[], true, true));
    assert_eq!(rt.advance(&f2, &mut sink), Report::Waiting);
    assert_eq!(sink.orders.len(), 1);
    assert_eq!(sink.attempts, 1);
}

#[test]
fn visible_empty_cell_disappearance_releases_claim_and_returns() {
    let id = actor(20);
    let mut rt = Runtime::new(1, 1, 1);
    let mut sink = Sink::default();
    let f1 = host(1, id, crate_frame(1, id, &[CRATE], &[], true, true));
    assert_eq!(rt.advance(&f1, &mut sink), Report::Submitted);
    // Visible-empty confirms disappearance; no Stop is emitted because the
    // observed unit destination is not the old crate cell, and the return
    // move to the rally cell is admitted and submitted.
    let f2 = host(2, id, crate_frame(2, id, &[], &[CRATE], true, true));
    assert_eq!(rt.advance(&f2, &mut sink), Report::Submitted);
    assert_eq!(sink.orders.len(), 2);
    assert!(matches!(sink.orders[1], Order::CrateMove { ty, at, cell }
        if ty == TY && at == key(AT.0, AT.1) && cell == key(RALLY.0, RALLY.1)));
}

#[test]
fn hidden_or_unavailable_frames_do_not_confirm_disappearance_or_submit() {
    let id = actor(20);
    let mut rt = Runtime::new(1, 1, 1);
    let mut sink = Sink::default();
    let f1 = host(1, id, crate_frame(1, id, &[CRATE], &[], true, true));
    assert_eq!(rt.advance(&f1, &mut sink), Report::Submitted);
    // Per-cell hidden/Err frame: feature is available but neither crate nor
    // visible-empty cell is asserted (neither set contains it).
    let f2 = host(2, id, crate_frame(2, id, &[], &[], false, true));
    assert_eq!(rt.advance(&f2, &mut sink), Report::Waiting);
    assert_eq!(sink.orders.len(), 1);
    assert_eq!(sink.attempts, 1);
    // Unavailable/unknown capability frame: no state change, no submit.
    let f3 = host(3, id, crate_frame(3, id, &[], &[], false, false));
    assert_eq!(rt.advance(&f3, &mut sink), Report::Waiting);
    assert_eq!(sink.orders.len(), 1);
    assert_eq!(sink.attempts, 1);
    // Later current visible-empty confirmation still releases the original
    // claim/sighting that survived the fog frames and emits the return.
    let f4 = host(4, id, crate_frame(4, id, &[], &[CRATE], true, true));
    assert_eq!(rt.advance(&f4, &mut sink), Report::Submitted);
    assert_eq!(sink.orders.len(), 2);
    assert!(matches!(sink.orders[1], Order::CrateMove { cell, .. } if cell == key(RALLY.0, RALLY.1)));
}

#[test]
fn rejected_submission_rolls_back_claim_and_sets_retry_cooldown() {
    let id = actor(20);
    let mut rt = Runtime::new(1, 1, 1);
    let mut reject = Sink { reject: true, ..Default::default() };
    let f1 = host(1, id, crate_frame(1, id, &[CRATE], &[], true, true));
    assert_eq!(rt.advance(&f1, &mut reject), Report::Waiting);
    assert_eq!(reject.attempts, 1);
    assert!(reject.orders.is_empty());
    // The rollback wrote the 900-frame retry cooldown and released the
    // provisional claim, so the next frame does not immediately retry.
    let mut accept = Sink::default();
    let f2 = host(2, id, crate_frame(2, id, &[CRATE], &[], true, true));
    assert_eq!(rt.advance(&f2, &mut accept), Report::Waiting);
    assert_eq!(accept.attempts, 0);
    assert!(accept.orders.is_empty());
}

fn admission_theater(now: u64, crates: CrateFrame) -> theater::Frame {
    theater::Frame { at: now, contacts_complete: true, fighters_complete: true,
        fighters: vec![fighter(actor(20), post(AT.0, AT.1))],
        crates: Some(crates), ..Default::default() }
}

#[test]
fn host_admission_rejects_illegal_invisible_unavailable_and_mismatched_requests() {
    let now = 5;
    let id = actor(20);
    let at = key(AT.0, AT.1);
    let crate_key = key(CRATE.0, CRATE.1);
    let rally_key = key(RALLY.0, RALLY.1);
    let frame = crate_frame(now, id, &[CRATE], &[], true, true);
    let theater = admission_theater(now, frame.clone());
    assert_eq!(admit_crate_move(&theater, now, id, TY, at, crate_key, at, TY),
        Some(CrateMoveAdmit::PickupMove));
    assert_eq!(admit_crate_move(&theater, now, id, TY, at, rally_key, at, TY),
        Some(CrateMoveAdmit::ReturnMove));
    // Illegal/unknown cell key and a visible-empty cell without a positive
    // safe_post witness are rejected.
    let illegal = key(99, 99);
    assert_eq!(admit_crate_move(&theater, now, id, TY, at, illegal, at, TY), None);
    let mut empty_only = frame.clone();
    empty_only.visible_empty.insert((11, 10));
    empty_only.cell_keys.insert((11, 10), key(11, 10));
    let empty_theater = admission_theater(now, empty_only);
    assert_eq!(admit_crate_move(&empty_theater, now, id, TY, at, key(11, 10), at, TY), None);
    // Visible crate needs BOTH positive reachable and safe_legs.
    let mut no_leg = frame.clone();
    no_leg.safe_legs.clear();
    assert_eq!(admit_crate_move(&admission_theater(now, no_leg), now, id, TY, at, crate_key, at, TY), None);
    let mut no_reach = frame.clone();
    no_reach.reachable.remove(&(id, CRATE));
    assert_eq!(admit_crate_move(&admission_theater(now, no_reach), now, id, TY, at, crate_key, at, TY), None);
    // Return needs reachable+safe_posts and never accepts a visible crate as a return.
    let mut no_post = frame.clone();
    no_post.safe_posts.clear();
    assert_eq!(admit_crate_move(&admission_theater(now, no_post), now, id, TY, at, rally_key, at, TY), None);
    let mut crate_with_post = frame.clone();
    crate_with_post.safe_posts.insert((id, CRATE));
    crate_with_post.safe_legs.clear();
    assert_eq!(admit_crate_move(&admission_theater(now, crate_with_post), now, id, TY, at, crate_key, at, TY), None);
    // Exact actor/type/current cell and current-frame checks.
    assert_eq!(admit_crate_move(&theater, now, id, TY + 1, at, crate_key, at, TY), None);
    assert_eq!(admit_crate_move(&theater, now, id, TY, at, crate_key, key(AT.0 + 1, AT.1), TY), None);
    assert_eq!(admit_crate_move(&theater, now + 1, id, TY, at, crate_key, at, TY), None);
    let mut stale = theater.clone();
    if let Some(c) = stale.crates.as_mut() { c.at = now - 1; }
    assert_eq!(admit_crate_move(&stale, now, id, TY, at, crate_key, at, TY), None);
    let mut unavailable = frame.clone();
    unavailable.available = false;
    let unavailable_theater = admission_theater(now, unavailable);
    assert_eq!(admit_crate_move(&unavailable_theater, now, id, TY, at, crate_key, at, TY), None);
    assert!(!admit_crate_stop(&unavailable_theater, now, id, TY, at, crate_key, at, TY, Some(crate_key)));
    // Stop requires observed and live current destination == exact cell.
    let mut stop_frame = crate_frame(now, id, &[], &[CRATE], true, true);
    stop_frame.units[0].destination = Some(CRATE);
    let stop_theater = admission_theater(now, stop_frame.clone());
    assert!(admit_crate_stop(&stop_theater, now, id, TY, at, crate_key, at, TY, Some(crate_key)));
    assert!(!admit_crate_stop(&stop_theater, now, id, TY, at, crate_key, at, TY, Some(rally_key)));
    assert!(!admit_crate_stop(&stop_theater, now, id, TY, at, crate_key, at, TY, None));
    assert!(!admit_crate_stop(&stop_theater, now + 1, id, TY, at, crate_key, at, TY, Some(crate_key)));
    let mut wrong_at = stop_frame.clone();
    wrong_at.units[0].cell = (AT.0 + 1, AT.1);
    assert!(!admit_crate_stop(&admission_theater(now, wrong_at), now, id, TY, at, crate_key, at, TY, Some(crate_key)));
}
