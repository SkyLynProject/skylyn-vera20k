//! Exclusive Bot L3: consume the L1 formation/defence/recon board,
//! with L2 actor ownership and bounded reversible recovery. Gateway
//! alone submits. No action is generated from stale/absent target evidence.
use super::{Front, Point, Unit, rotation::Post, formation::{Board,Duty,Target},
    tactical::{Incoming, Maneuver, Mission, NativeIntent, Pair, Victim}};
use crate::core::*;
use crate::ra2::{l0::{advance_policy::rotation_due,
    fallback_policy::VetoLedger, siege_counter, tactical::gun_exposure}};
use crate::ra2::runtime::ability::{ProtectionWindow, StrikeProgress};
use crate::ra2::runtime::{HostSnapshot, Order, Report, Runtime};
use crate::ra2::runtime::w15::passes;
use crate::ra2::runtime::w15_runtime::{DomainCollectOptions,DomainCollectResult,DomainCommitOutcome,DomainIntent};
use std::collections::{BTreeMap, BTreeSet};

const ATTEMPT_GRACE: Tick = 90;
const RETRY_TERM: Tick = 60;
const ENGAGE_DEADLINE: Tick = 900;
const MOVE_DEADLINE: Tick = 360;
const KITE_RESUME_TERM: Tick = 240;
/// Bounded native `micro::March` self-defence window/cooldown (AP022
/// src/sim/strategy/assist/micro.rs:280-317; ENGAGE_WINDOW=120,
/// MARCH_COOLDOWN=60). Only a confirmed non-Retreat CombatMove lease can
/// enter; the original post/target are preserved and restored afterwards.
const MARCH_WINDOW: Tick = 120;
const MARCH_COOLDOWN: Tick = 60;
/// Begin withdrawing this many ticks before a witnessed own Iron Curtain /
/// Force Shield protection window ends, so the unit is not caught exposed.
const PROTECTION_WITHDRAW_MARGIN: Tick = 60;
/// Native AP022 advanced.rs liberation constants/interval.
const LIBERATION_WINDOW: Tick = 210;
const LIBERATION_RETRY: Tick = 450;
const LIBERATION_RECENT: Tick = 900;
const LIBERATION_INTERVAL: Tick = 15;
/// Sentinel tag shared with host/engagement.rs Slice.pairs projection.
const LIBERATION_PAIR_TAG: i64 = i64::MIN;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LiberationPair { victim: i64, controller: i64, control_reach: Option<i32> }
#[derive(Default)]
struct LiberationPrepared {
    active: bool,
    pairs: Vec<LiberationPair>,
    immune: BTreeMap<ActorId, Option<bool>>,
}
/// Public read-only Liberation snapshot for Core W15 review. Fields copy the
/// exact Front engagement state and current Host-projected sentinel channel;
/// no method mutates Front state. `window`/`retry`/`recent` may still contain
/// deadlines relative to `now`; callers check `now < end` or use
/// `liberation_state_at(now)` for the live-only view.
#[derive(Clone, Debug, Default)]
pub(crate) struct LiberationReviewFacts {
    /// At least one current complete marker was projected by Host.
    pub(crate) present: bool,
    /// `present && now % LIBERATION_INTERVAL == 0` (exact `prepare_liberation`
    /// active gate; callers also check `front.complete`/hazards).
    pub(crate) active: bool,
    /// Current `(victim raw, controller raw, control_reach)` pairs.
    pub(crate) pairs: Vec<(i64, i64, Option<i32>)>,
    /// Current own-only Host psychic immunity markers (Unknown when absent).
    pub(crate) immune: BTreeMap<ActorId, Option<bool>>,
    /// Exact `State.liberation_window`: victim -> (controller, end).
    pub(crate) window: BTreeMap<i64, (i64, Tick)>,
    /// Exact `State.liberation_retry`: victim -> retry deadline.
    pub(crate) retry: BTreeMap<i64, Tick>,
    /// Exact `State.liberation_recent`: controller -> (reach, until).
    pub(crate) recent: BTreeMap<i64, (Option<i32>, Tick)>,
}
impl LiberationReviewFacts {
    pub(crate) fn in_window(&self, victim: i64, controller: i64, now: Tick) -> bool {
        self.window.get(&victim).is_some_and(|(c, end)| *c == controller && now < *end)
    }
    pub(crate) fn retry_active(&self, victim: i64, now: Tick) -> bool {
        self.retry.get(&victim).is_some_and(|end| now < *end)
    }
}
/// Live-only (`now < end`) copy of Liberation window/retry/recent state at
/// `now`; read-only and non-mutating.
#[derive(Clone, Debug, Default)]
pub(crate) struct LiberationStateAt {
    pub(crate) window: BTreeMap<i64, (i64, Tick)>,
    pub(crate) retry: BTreeMap<i64, Tick>,
    pub(crate) recent: BTreeMap<i64, (Option<i32>, Tick)>,
}
impl LiberationStateAt {
    pub(crate) fn in_window(&self, victim: i64, controller: i64, now: Tick) -> bool {
        self.window.get(&victim).is_some_and(|(c, end)| *c == controller && now < *end)
    }
    pub(crate) fn retry_active(&self, victim: i64, now: Tick) -> bool {
        self.retry.get(&victim).is_some_and(|end| now < *end)
    }
}
fn open_liberation_window(windows: &mut BTreeMap<i64, (i64, Tick)>,
    victim: i64, controller: i64, now: Tick) {
    windows.entry(victim).or_insert((controller, now.saturating_add(LIBERATION_WINDOW)));
}
/// Native attempt_liberation window bookkeeping: expiry on window end or pair
/// disappearance installs the victim retry window; repeated live pairs never
/// extend an existing window; retry blocks a new window until it expires.
fn advance_liberation_windows(windows: &mut BTreeMap<i64, (i64, Tick)>,
    retry: &mut BTreeMap<i64, Tick>, pairs: &[LiberationPair], now: Tick) {
    let pair_set: BTreeSet<(i64, i64)> = pairs.iter().map(|p| (p.victim, p.controller)).collect();
    let expired: Vec<i64> = windows.iter().filter(|(victim, (controller, end))|
        now >= *end || !pair_set.contains(&(**victim, *controller)))
        .map(|(victim, _)| *victim).collect();
    for victim in expired {
        windows.remove(&victim);
        retry.insert(victim, now.saturating_add(LIBERATION_RETRY));
    }
    retry.retain(|_, end| now < *end);
    for p in pairs {
        if !retry.contains_key(&p.victim) && !windows.contains_key(&p.victim) {
            open_liberation_window(windows, p.victim, p.controller, now);
        }
    }
}
/// Native prefer_liberation truth table.
fn prefer_liberation(in_window: bool, ready_controller: bool, self_defence: bool) -> bool {
    (in_window || ready_controller) && (!self_defence || ready_controller)
}
/// Native controller_review_batch: bounded fair rotation for rescue/other
/// priority classes.
fn controller_review_batch(targets: &mut [(bool, i32, u64)], round: u64) -> Vec<(bool, i32, u64)> {
    let split = targets.iter().take_while(|(ordinary, _, _)| !*ordinary).count();
    let (rescue, other) = targets.split_at_mut(split);
    let rescue_quota = if other.is_empty() { 12 } else { 8 };
    let n = rescue.len().min(rescue_quota);
    let m = other.len().min(12 - n);
    let n = n + (12 - n - m).min(rescue.len() - n);
    let rescue_len = rescue.len();
    let other_len = other.len();
    if rescue_len > 0 { rescue.rotate_left((round as usize).wrapping_mul(n) % rescue_len); }
    if other_len > 0 { other.rotate_left((round as usize).wrapping_mul(m) % other_len); }
    rescue.iter().take(n).chain(other.iter().take(m)).copied().collect()
}
fn liberation_health_ok(hp: u16, ready: bool) -> bool {
    hp >= 700 || (hp >= 450 && ready)
}
/// A controller pair is attackable only with a positive direct answer and
/// positive HP; answer=None covers visible invulnerability, Unknown weapon
/// mode, out-of-ammo/disabled weapons and non-contributing targets.
fn liberation_pair_attackable(pair: &Pair) -> bool {
    pair.answer.is_some() && pair.hp > 0
}
/// Native condition: distance <= 24 or Engage::Ready.
fn liberation_distance_ok(distance: i32, ready: bool) -> bool {
    distance <= 24 || ready
}
/// Avoid feeding another victim to a mind controller. Psychic immunity is an
/// own-only Host fact; when unknown and control reach is unknown, stay
/// conservative (false) rather than assume safe.
fn liberation_psychic_safe(immune: Option<bool>, control_reach: Option<i32>, distance: i32) -> bool {
    match immune {
        Some(true) => true,
        Some(false) => match control_reach {
            Some(reach) => reach <= 0 || distance > reach.saturating_add(1),
            None => false,
        },
        // Unknown own-only immunity can never prove safety, even at range.
        None => false,
    }
}
fn parse_liberation_marker(p: &Pair) -> Option<Option<bool>> {
    let c = &p.victim.contact;
    if p.victim.ty != LIBERATION_PAIR_TAG || c.ty != LIBERATION_PAIR_TAG
        || c.target != 0 || c.cell.0 != 0 || c.hp < -1 || c.hp > 1
        || p.hp != 0 || p.answer.is_some() || !matches!(p.incoming, Incoming::None)
        || p.engaged_by_target || p.shooting_me { return None; }
    Some(match c.hp { 1 => Some(true), 0 => Some(false), _ => None })
}
fn parse_liberation_pair(p: &Pair) -> Option<LiberationPair> {
    let c = &p.victim.contact;
    if p.victim.ty != LIBERATION_PAIR_TAG || c.ty != LIBERATION_PAIR_TAG
        || c.target <= 0 || c.cell.0 <= 0 || c.target == c.cell.0
        || p.hp != 0 || p.answer.is_some() || !matches!(p.incoming, Incoming::None)
        || p.engaged_by_target || p.shooting_me { return None; }
    let control_reach = if c.hp >= 0 {
        let r = i32::try_from(c.hp.min(i64::from(i32::MAX))).ok()?;
        Some(r)
    } else { None };
    Some(LiberationPair { victim: c.target, controller: c.cell.0, control_reach })
}
/// Read host-projected liberation sentinels from current actor slices. A
/// marker is required to distinguish complete scan/no pairs from a legacy or
/// absent channel (Unknown); markers are per-unit and carry own immunity.
fn collect_liberation_channel(front: &Front, now: Tick)
    -> (bool, Vec<LiberationPair>, BTreeMap<ActorId, Option<bool>>) {
    let mut present = false;
    let mut pairs: BTreeMap<(i64, i64), Option<i32>> = BTreeMap::new();
    let mut immune = BTreeMap::new();
    for u in &front.units {
        let Some(s) = u.tactical.as_ref().filter(|s| s.current(now, u.cell)) else { continue; };
        let mut marker = None;
        let mut found = Vec::new();
        for p in &s.pairs {
            if let Some(imm) = parse_liberation_marker(p) { marker = Some(imm); }
            else if let Some(lp) = parse_liberation_pair(p) { found.push(lp); }
        }
        if let Some(imm) = marker {
            present = true;
            immune.insert(u.id, imm);
            for lp in found {
                pairs.entry((lp.victim, lp.controller)).or_insert(lp.control_reach);
            }
        }
    }
    (present, pairs.into_iter().map(|((victim, controller), control_reach)|
        LiberationPair { victim, controller, control_reach }).collect(), immune)
}
fn prepare_liberation(state: &mut State, front: &Front, now: Tick) -> LiberationPrepared {
    let (present, pairs, immune) = collect_liberation_channel(front, now);
    if !present || now % LIBERATION_INTERVAL != 0 {
        return LiberationPrepared { active: false, pairs: Vec::new(), immune };
    }
    advance_liberation_windows(&mut state.liberation_window, &mut state.liberation_retry, &pairs, now);
    state.liberation_recent.retain(|_, (_, end)| now < *end);
    for p in &pairs {
        state.liberation_recent.insert(p.controller, (p.control_reach, now.saturating_add(LIBERATION_RECENT)));
    }
    LiberationPrepared { active: true, pairs, immune }
}

/// Current visible own positions a controller must answer for: own-only
/// markers exclude positively immune units; when ground_ops is absent the
/// public `Unit.interruptible` fallback is used (no hidden state read).
fn liberation_vulnerable(front: &Front, immune: &BTreeMap<ActorId, Option<bool>>,
    controllable: impl Fn(&Unit) -> bool) -> Vec<Point> {
    front.units.iter().filter(|u| controllable(u)
        && immune.get(&u.id).copied().flatten() != Some(true))
        .map(|u| u.xy).collect()
}
/// Shared controller priority ordering for planner collect and the read-only
/// review API. Rescue controllers (current pairs) sort before prevention
/// controllers threatening vulnerable ground within reach+12; ties by nearest
/// vulnerable distance then raw id, with native controller_review_batch
/// rotation. Controllers without a positive visible contact or with Unknown
/// reach are omitted (never guessed). Returns the ordered raw targets and the
/// reach map used by the psychic-safety gate.
fn liberation_controller_batch(state: &State, front: &Front, now: Tick,
    pairs: &[LiberationPair], vulnerable: &[Point])
    -> (Vec<i64>, BTreeMap<i64, Option<i32>>) {
    let pair_controllers: BTreeSet<i64> = pairs.iter().map(|p| p.controller).collect();
    let mut controller_reach: BTreeMap<i64, Option<i32>> = BTreeMap::new();
    for p in pairs { controller_reach.entry(p.controller).or_insert(p.control_reach); }
    for (&controller, &(reach, until)) in &state.liberation_recent {
        if now < until && !pair_controllers.contains(&controller) {
            controller_reach.entry(controller).or_insert(reach);
        }
    }
    let mut targets: Vec<(bool, i32, u64)> = Vec::new();
    for (&controller, &reach) in &controller_reach {
        let Some(cc) = front.contacts.iter().find(|c| c.target == controller && c.ty != 0 && c.hp > 0)
            else { continue; };
        let Some(reach) = reach else { continue; };
        let rescue = pair_controllers.contains(&controller);
        let near = vulnerable.iter().map(|p| dist(*p, cc.xy)).min();
        if !rescue && !near.is_some_and(|d| d <= reach.saturating_add(12)) { continue; }
        targets.push((!rescue, near.unwrap_or(i32::MAX), controller as u64));
    }
    targets.sort_unstable();
    let batch = controller_review_batch(&mut targets, (now / LIBERATION_INTERVAL) as u64);
    let raws = batch.into_iter().filter_map(|(_, _, raw)| i64::try_from(raw).ok()).collect();
    (raws, controller_reach)
}
fn liberation_controllers_for(pairs: &[LiberationPair], victim: i64) -> Vec<(i64, Option<i32>)> {
    let mut out: Vec<(i64, Option<i32>)> = pairs.iter().filter(|p| p.victim == victim)
        .map(|p| (p.controller, p.control_reach)).collect();
    out.sort_unstable();
    out.dedup();
    out
}
/// Native immediate self-defence witness: the controlled victim is visibly
/// attacking this actor with a ready, damaging pair. The victim unit comes
/// from the public Front roster/projection; absent or unknown stays false.
fn liberation_self_defence(front: &Front, now: Tick, actor: ActorId, victim: i64) -> bool {
    front.units.iter().find(|u| u.id.native == victim).is_some_and(|u| {
        let Some(native) = u.native else { return false; };
        let attacks_actor = (native.mission == Mission::Attack && native.target == actor.native)
            || u.target == Some(actor.native);
        if !attacks_actor { return false; }
        let Some(slice) = u.tactical.as_ref().filter(|s| s.current(now, u.cell)) else { return false; };
        slice.pairs.iter().any(|p| p.victim.contact.target == actor.native
            && liberation_pair_attackable(p) && p.ready(u.xy, native))
    })
}
/// Native ready-controller witness for a concrete actor: visible live
/// controller, positive damaging pair ready from this actor, not vetoed as a
/// solo tower battery, and psychic-safe from the own-only marker/reach.
/// Missing actor unit/pair/native/marker stays false (conservative).
fn liberation_actor_ready_controller(front: &Front, now: Tick, actor: ActorId,
    controller: i64, reach: Option<i32>, immune: Option<bool>) -> bool {
    let Some(cc) = front.contacts.iter().find(|c| c.target == controller && c.ty != 0 && c.hp > 0)
        else { return false; };
    let Some(u) = front.units.iter().find(|u| u.id == actor) else { return false; };
    let Some(native) = u.native else { return false; };
    let Some(slice) = u.tactical.as_ref().filter(|s| s.current(now, u.cell)) else { return false; };
    let Some(pair) = slice.pairs.iter().copied().find(|p|
        p.victim.contact.target == controller && p.victim.ty == cc.ty) else { return false; };
    if !liberation_pair_attackable(&pair) || !front.contacts.contains(&pair.victim.contact) {
        return false;
    }
    if !pair.ready(u.xy, native) || tower_battery_veto(&pair, false) { return false; }
    liberation_psychic_safe(immune, reach, dist(u.xy, cc.xy))
}
impl super::Director {
    /// Read-only live-only snapshot of Liberation window/retry/recent at `now`.
    pub(crate) fn liberation_state_at(&self, now: Tick) -> LiberationStateAt {
        let state = &self.engagement;
        LiberationStateAt {
            window: state.liberation_window.iter().filter(|(_, (_, end))| now < *end)
                .map(|(&v, &w)| (v, w)).collect(),
            retry: state.liberation_retry.iter().filter(|(_, end)| now < **end)
                .map(|(&v, &end)| (v, end)).collect(),
            recent: state.liberation_recent.iter().filter(|(_, (_, end))| now < *end)
                .map(|(&c, &r)| (c, r)).collect(),
        }
    }
    /// Read-only snapshot for W15 Liberation review: exact current channel
    /// pairs/immune plus exact State.window/retry/recent copies. Never mutates
    /// Front state and never treats current pair presence alone as a window.
    pub(crate) fn liberation_review_facts(&self, front: &Front, now: Tick)
        -> LiberationReviewFacts {
        let (present, pairs, immune) = collect_liberation_channel(front, now);
        let state = &self.engagement;
        LiberationReviewFacts {
            present,
            active: present && now % LIBERATION_INTERVAL == 0,
            pairs: pairs.iter().map(|p| (p.victim, p.controller, p.control_reach)).collect(),
            immune,
            window: state.liberation_window.clone(),
            retry: state.liberation_retry.clone(),
            recent: state.liberation_recent.clone(),
        }
    }
    /// Native `protect_controlled_friend` truth table using exact window state
    /// and current public Front facts: `prefer_liberation(in_window,
    /// ready_controller, self_defence)`. Returns true when the review must
    /// block an explicit attack on `victim`; false for ordinary/controller
    /// targets or when no current marker pair exists. Does not mutate state.
    pub(crate) fn liberation_protect_controlled_friend(&self, front: &Front,
        now: Tick, actor: ActorId, victim: i64) -> bool {
        let (present, pairs, immune) = collect_liberation_channel(front, now);
        if !present { return false; }
        let controllers = liberation_controllers_for(&pairs, victim);
        if controllers.is_empty() { return false; }
        let state = &self.engagement;
        let in_window = controllers.iter().any(|&(controller, _)|
            state.liberation_window.get(&victim)
                .is_some_and(|(c, end)| *c == controller && now < *end));
        let self_defence = liberation_self_defence(front, now, actor, victim);
        let immune_actor = immune.get(&actor).copied().flatten();
        let ready_controller = controllers.iter().any(|&(controller, reach)|
            liberation_actor_ready_controller(front, now, actor, controller, reach, immune_actor));
        prefer_liberation(in_window, ready_controller, self_defence)
    }
    /// Read-only controller/rescue priority target for a concrete actor.
    /// Mirrors the collect-stage target batch and unit-local gates. Planner-
    /// only gates not present in Front/Director (l2 holder/auxiliary claims,
    /// ground ballistic/hazards, specialist/ability protection, post search
    /// and global `used` allocation) remain enforced by collect. Returns the
    /// first ordered controller for which this actor has an attackable visible
    /// pair; None when no current marker/complete scan or not an interval tick.
    pub(crate) fn liberation_controller_target(&self, front: &Front, now: Tick,
        actor: ActorId) -> Option<i64> {
        let (present, pairs, immune) = collect_liberation_channel(front, now);
        if !present || !front.complete || now % LIBERATION_INTERVAL != 0 { return None; }
        let state = &self.engagement;
        let vulnerable = liberation_vulnerable(front, &immune, |u| u.interruptible);
        let (batch, reach_map) = liberation_controller_batch(state, front, now, &pairs, &vulnerable);
        if batch.is_empty() { return None; }
        let u = front.units.iter().find(|u| u.id == actor)?;
        if !u.interruptible || state.active.contains_key(&actor) || state.resting.contains(&actor)
            || state.cooldown.contains_key(&actor) || state.recovery.contains_key(&actor)
            || state.resume.contains_key(&actor) || state.march_resume.contains_key(&actor)
            || state.evac_resume.contains_key(&actor) { return None; }
        let native = u.native?;
        if !u.idle || native.mission != Mission::Idle || native.target != 0 || native.destination != 0 {
            return None;
        }
        let slice = u.tactical.as_ref().filter(|s| s.current(now, u.cell))?;
        let immune_actor = immune.get(&actor).copied().flatten();
        for controller in batch {
            let Some(cc) = front.contacts.iter().find(|c| c.target == controller && c.ty != 0 && c.hp > 0)
                else { continue; };
            if state.active.values().any(|l| matches!(l.command, Order::Engage { victim, .. }
                    if victim.contact.target == controller && victim.ty == cc.ty))
                || front.units.iter().any(|u| u.native.is_some_and(|n|
                    n.mission == Mission::Attack && n.target == controller)) { continue; }
            let Some(pair) = slice.pairs.iter().copied().find(|p|
                p.victim.contact.target == controller && p.victim.ty == cc.ty) else { continue; };
            if !liberation_pair_attackable(&pair) || !front.contacts.contains(&pair.victim.contact) {
                continue;
            }
            let ready = pair.ready(u.xy, native);
            if !liberation_health_ok(u.hp, ready)
                || !liberation_distance_ok(dist(u.xy, cc.xy), ready) { continue; }
            let reach = reach_map.get(&controller).copied().flatten();
            if !liberation_psychic_safe(immune_actor, reach, dist(u.xy, cc.xy)) { continue; }
            if !state.vetoes.permits(u64::try_from(u.id.native).unwrap_or(0),
                u64::try_from(controller).unwrap_or(0), now) { continue; }
            if tower_battery_veto(&pair, false) { continue; }
            return Some(controller);
        }
        None
    }
    /// Whether `target` is a currently actionable rescue controller (current
    /// pair) or an active recent controller threatening visible vulnerable
    /// ground within reach+12, with a visible live contact and known reach.
    pub(crate) fn controller_is_rescue_priority(&self, front: &Front, now: Tick,
        target: i64) -> bool {
        let (present, pairs, immune) = collect_liberation_channel(front, now);
        if !present || !front.complete { return false; }
        let Some(cc) = front.contacts.iter().find(|c| c.target == target && c.ty != 0 && c.hp > 0)
            else { return false; };
        if pairs.iter().any(|p| p.controller == target) {
            return pairs.iter().any(|p| p.controller == target && p.control_reach.is_some());
        }
        let state = &self.engagement;
        let Some(&(reach, until)) = state.liberation_recent.get(&target) else { return false; };
        if now >= until { return false; }
        let Some(reach) = reach else { return false; };
        let vulnerable = liberation_vulnerable(front, &immune, |u| u.interruptible);
        vulnerable.iter().map(|p| dist(*p, cc.xy)).min()
            .is_some_and(|d| d <= reach.saturating_add(12))
    }
    /// Review allowance for an explicit target: only a protected controlled
    /// friend is blocked; controllers and ordinary targets are allowed.
    pub(crate) fn liberation_review_allows(&self, front: &Front, now: Tick,
        actor: ActorId, target: i64) -> bool {
        !self.liberation_protect_controlled_friend(front, now, actor, target)
    }
}

#[derive(Clone, Copy)]
struct Lease {
    pub(super) actor: ActorId,
    task: TaskId,
    revision: u64,
    command: Order,
    ty: i64,
    sent: Tick,
    post: Option<Post>,
    confirmed: bool,
    /// Bounded continuation of an earlier confirmed Engage, not authority.
    resume_until: Option<Tick>,
    /// Actual relay activity only, not a damage/kill receipt.
    reload_sample: Option<(Tick, bool, bool)>,
}
impl Lease {
    #[cfg(test)]
    fn test(command:Order)->Self{Self{actor:ActorId{session:0,native:0,incarnation:0},task:TaskId(0),revision:0,command,ty:0,sent:0,post:None,confirmed:false,resume_until:None,reload_sample:None}}
    #[cfg(test)]
    fn attach(&mut self, actor:ActorId, ty:i64, task:TaskId, revision:u64, sent:Tick) {
        self.actor=actor; self.ty=ty; self.task=task; self.revision=revision; self.sent=sent;
        self.confirmed=true;
    }
    fn is_attacking(self)->bool {matches!(self.command,Order::Engage{..})}
    fn victim(self) -> Option<Victim> {
        match self.command {
            Order::Engage { victim, .. } | Order::CombatMove { victim, .. } => Some(victim),
            _ => None,
        }
    }
    fn native_matches(self, native: NativeIntent) -> bool {self.observes_native(native)}
    fn observes_native(self, native: NativeIntent) -> bool {Self::observes_command_native(self.command,native)}
    fn observes_command_native(command:Order, native: NativeIntent) -> bool {
        match command {
            Order::Engage { victim, .. } => native.mission == Mission::Attack && native.target == victim.contact.target,
            // For kite continuation, a cleared NavCom is not a positive
            // observation that our particular short move was accepted.
            Order::CombatMove { post, style:Maneuver::Kite, .. } =>
                native.mission == Mission::Move && native.destination == post.cell.0 && native.target == 0,
            Order::CombatMove { post, .. } | Order::ReconMove { post, .. } | Order::EvadeGround{post,..} | Order::FallBack{post,..} => {
                native.mission == Mission::Move && (native.destination == 0 || native.destination == post.cell.0)
            }
            Order::GuardGround{at,..}=>native.mission==Mission::Idle&&native.target==0&&native.destination==0
                &&(at.0==0||native.destination==at.0),
            Order::Scout { cell, .. } => native.mission == Mission::AttackMove && native.destination == cell.0,
            _ => false,
        }
    }
}
/// A recently confirmed, now released reversible movement. This is not a
/// lease. Only the exact ongoing native intent may be redirected via a
/// fresh L2 claim, current geometry, and a different witnessed post.
#[derive(Clone,Copy)]
struct Recovery { lease:Lease,until:Tick }
/// Advisory target continuity after a confirmed short kite and idle
/// arrival. Does not own an actor, a task, or a native command.
#[derive(Clone,Copy)]
struct ResumeIntent { ty:i64, target:Target, until:Tick, at:Post }
/// Original confirmed walking/engagement order preserved across a bounded
/// projectile evacuation. It is advisory until the EvadeGround task is
/// settled by an observed arrival; restoration still revalidates visibility,
/// range/posts and goes through Runtime::submit_order.
#[derive(Clone,Copy)]
struct EvacResume { ty:i64, order:Order, until:Tick, at:Post }
#[derive(Clone,Copy)]
struct MarchResume { ty:i64, order:Order, post:Post, defend:i64, until:Tick, deadline:Tick }
#[derive(Clone, Copy)]
enum SubmitKind { Normal, March{resume:MarchResume}, Evac{resume:EvacResume} }
struct PendingSubmit {
    actor:ActorId, ty:i64, action:Order,
    post:Option<Post>, resume_until:Option<Tick>, kind:SubmitKind,
    spec:TaskSpec<Order>, replace:BTreeSet<TaskId>,
    special_escape:Option<(Post,bool)>,
    shared_escape:Option<Post>,
}
enum BotRound { Return(Report), Submit(PendingSubmit) }
/// W15 FRONT_RESPOND domain intent: all active/unverified/lease/resume/cooldown
/// mutations happen exactly once after the unified commit or abort, using the
/// backend-assigned task/revision. Collect itself leaves owner state untouched.
struct EngageIntent {
    actor: ActorId, ty: i64, action: Order, post: Option<Post>,
    resume_until: Option<Tick>, kind: SubmitKind,
    special_escape: Option<(Post,bool)>,
    shared_escape: Option<Post>,
}
impl DomainIntent for EngageIntent {
    fn on_domain_outcome(&mut self, runtime: &mut Runtime, f: &HostSnapshot, outcome: &DomainCommitOutcome) {
        let state = &mut runtime.director.engagement;
        if let Some((post,new_attempt))=self.special_escape {
            let submitted=matches!(outcome,DomainCommitOutcome::Submitted{..});
            if new_attempt { state.special.note_attempt(self.actor,post,f.now,submitted); }
            else if !submitted { state.special.attempt_failed(self.actor); }
        }
        if self.shared_escape.is_some() {
            let submitted=matches!(outcome,DomainCommitOutcome::Submitted{..});
            state.special.note_shared_attempt(self.actor,f.now,submitted);
        }
        match outcome {
            DomainCommitOutcome::Submitted { task, revision, .. } => {
                state.active.remove(&self.actor);
                state.resume.remove(&self.actor);
                match self.kind {
                    SubmitKind::Normal => {
                        state.unverified.insert(self.actor);
                        state.recovery.remove(&self.actor);
                        state.evac_resume.remove(&self.actor);
                        state.strike.remove(&self.actor);
                        state.weapon_cycle.remove(&self.actor);
                        if matches!(self.action, Order::CombatMove{style:Maneuver::Retreat,..}) {
                            state.resting.insert(self.actor);
                        }
                        if state.march_resume.remove(&self.actor).is_some() {
                            state.march_cooldown.insert(self.actor, f.now.saturating_add(MARCH_COOLDOWN));
                        }
                        state.active.insert(self.actor, Lease { actor: self.actor,
                            task: *task, revision: *revision, command: self.action,
                            ty: self.ty, sent: f.now, post: self.post, confirmed: false,
                            resume_until: self.resume_until, reload_sample: None });
                    }
                    SubmitKind::March { resume } => {
                        state.unverified.insert(self.actor);
                        state.recovery.remove(&self.actor);
                        state.evac_resume.remove(&self.actor);
                        state.resting.remove(&self.actor);
                        state.strike.remove(&self.actor);
                        state.weapon_cycle.remove(&self.actor);
                        state.march_resume.insert(self.actor, resume);
                        state.active.insert(self.actor, Lease { actor: self.actor,
                            task: *task, revision: *revision, command: self.action,
                            ty: self.ty, sent: f.now, post: self.post, confirmed: false,
                            resume_until: None, reload_sample: None });
                    }
                    SubmitKind::Evac { resume } => {
                        state.unverified.remove(&self.actor);
                        state.recovery.remove(&self.actor);
                        state.resting.remove(&self.actor);
                        state.march_resume.remove(&self.actor);
                        state.cooldown.remove(&self.actor);
                        state.evac_resume.insert(self.actor, resume);
                        state.active.insert(self.actor, Lease { actor: self.actor,
                            task: *task, revision: *revision, command: self.action,
                            ty: self.ty, sent: f.now, post: self.post, confirmed: false,
                            resume_until: None, reload_sample: None });
                    }
                }
            }
            DomainCommitOutcome::Dropped { .. } => {} // not selected: collect made no owner mutation
            _ => {
                if matches!(outcome, DomainCommitOutcome::Rejected | DomainCommitOutcome::Denied{..} | DomainCommitOutcome::Failed{..})
                    && let Order::Engage { victim, .. } = self.action
                {
                    state.vetoes.veto(f.now, u64::try_from(self.actor.native).unwrap_or(0),
                        u64::try_from(victim.contact.target).unwrap_or(0));
                }
                state.cooldown.insert(self.actor, f.now.saturating_add(RETRY_TERM));
                match self.kind {
                    SubmitKind::Normal => {}
                    SubmitKind::March { resume } => { state.march_resume.insert(self.actor, resume); }
                    SubmitKind::Evac { resume } => { state.evac_resume.entry(self.actor).or_insert(resume); }
                }
            }
        }
    }
}
#[derive(Default)]
pub(super) struct State {
    active: BTreeMap<ActorId, Lease>,
    /// A freshly issued moving order is reconciled once by the host before
    /// a worker can lose its production claim and re-enter the combat scan.
    unverified: BTreeSet<ActorId>,
    cooldown: BTreeMap<ActorId, Tick>,
    history: BTreeMap<ActorId, (i64, Tick, u16)>,
    resting: BTreeSet<ActorId>,
    seen: BTreeMap<Point, Tick>,
    board:Board,
    blocked_posts:BTreeMap<(ActorId,crate::ra2::CellKey),Tick>,
    recovery:BTreeMap<ActorId,Recovery>,
    resume:BTreeMap<ActorId,ResumeIntent>,
    evac_resume:BTreeMap<ActorId,EvacResume>,
    /// W09-1 bounded March self-defence continuation: original confirmed
    /// non-Retreat CombatMove order/post retained while a temporary self-
    /// defence Engage runs (or while its replacement was refused/timed out).
    march_resume:BTreeMap<ActorId,MarchResume>,
    march_cooldown:BTreeMap<ActorId,Tick>,
    /// Per-Engage-lease native progress clock (super_ops StrikeProgress):
    /// real advance toward the current objective or own weapon-cycle renewal
    /// only; small pivots/objective churn/other actors never renew it.
    strike:BTreeMap<ActorId,StrikeProgress>,
    /// F31: last legacy known-block observation (Some(false)=known block;
    /// None/Some(true)=not proven block) and monotone cycle counter used only
    /// as the StrikeProgress activity witness. Never a final readiness claim.
    weapon_cycle:BTreeMap<ActorId,(Option<bool>,i32)>,
    /// Targets whose native admission was positively refused while still
    /// visible. A bounded preference only; all-candidate selection remains.
    vetoes:VetoLedger,
    /// Liberation window/retry state (victim -> controller/deadline; victim ->
    /// retry deadline) and recent visible controllers (controller -> reach/
    /// deadline) from native advanced.rs attempt_liberation.
    liberation_window:BTreeMap<i64,(i64,Tick)>,
    liberation_retry:BTreeMap<i64,Tick>,
    liberation_recent:BTreeMap<i64,(Option<i32>,Tick)>,
    /// F16-SPECIAL per-actor bounded escape response (attempts/tried/active).
    pub(super) special: crate::ra2::runtime::ground_ops::SpecialResponseState,
}
impl State {
    pub(super) fn priority(&self)->Vec<ActorId> {
        self.active.keys().chain(self.unverified.iter()).chain(self.resting.iter()).chain(self.recovery.keys())
            .chain(self.evac_resume.keys()).chain(self.march_resume.keys())
            .copied().chain(self.board.scout_actors()).collect::<BTreeSet<_>>().into_iter().collect()
    }
    #[cfg(test)]
    pub(super) fn with_test_lease_worker(&mut self, actor:ActorId, task:TaskId,rev:u64,sent:Tick,old_event:bool) {
        let mut lease=Lease::test(Order::ReconMove{ty:24,at:crate::ra2::CellKey(910),goal:Post{cell:crate::ra2::CellKey(900),xy:(12,10)},post:Post{cell:crate::ra2::CellKey(900),xy:(12,10)}});
        lease.attach(actor,24,task,rev,sent);
        if old_event { self.unverified.insert(actor); } else { self.unverified.remove(&actor); }
        self.active.insert(actor,lease);
    }
    fn remember_stall(&mut self,id:ActorId,lease:Lease,now:Tick,allow_guard:bool){
        if !lease.confirmed{return;}
        if let Some(post)=lease.post{
            self.blocked_posts.insert((id,post.cell),now.saturating_add(900));
        }
        if matches!(lease.command,Order::CombatMove{style:Maneuver::Close|Maneuver::Muster{..}|Maneuver::Support{..},..}
            |Order::ReconMove{..}|Order::EvadeGround{..}|Order::GuardGround{..})||allow_guard&&matches!(lease.command,Order::Engage{..}){
            self.recovery.insert(id,Recovery{lease,until:now.saturating_add(240)});
        }
    }
}
fn dist(a: Point, b: Point) -> i32 {
    i32::from(a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)))
}
/// Ranked recovery/retreat floor from the current Host ground projection
/// (hero=irreplaceable, elite=rank 2). Missing actors/legacy frames keep the
/// ordinary 600 floor; unknown ranked facts are never promoted to hero/elite.
fn ranked_floor(ground:Option<&crate::ra2::runtime::ground_ops::Frame>,id:ActorId,ty:i64)->u16{
    ground.and_then(|g|g.actor(id,ty)).map_or(600,|a|a.recovery_thresholds().1)
}
/// Native `siege_counter::avoid_solo_tower_attack`: a short-ranged ground
/// actor must not take a solo attack/approach on an operational battery
/// whose observed envelope reaches at least seven cells and outranges it
/// (or matches its reach + 1). A synchronized advance wave is the separate
/// commanders' charge path; standoff fire and aircraft are not vetoed.
/// Host positive invulnerability projects Pair.answer=None. Non-Retreat
/// attack movement toward such a target must not be proposed/restored from a
/// stale resume; Retreat remains valid because the contact can still threaten.
fn pair_answer_permits_maneuver(style:Maneuver,pair:&Pair)->bool{
    matches!(style,Maneuver::Retreat)||pair.answer.is_some()
}
fn tower_battery_veto(pair: &Pair, synchronized: bool) -> bool {
    if synchronized || !pair.victim.contact.building { return false; }
    let hostile = match pair.incoming {
        Incoming::Direct(battery) => battery.threat_reach(),
        // A witnessed occupied-structure reach is a real garrison gun reach
        // even when its weapon output/minimum range remain unknown.
        Incoming::Occupied { reach } => reach,
        _ => return false,
    };
    let Some(answer) = pair.answer else { return false; };
    siege_counter::avoid_solo_tower_attack(hostile, answer.threat_reach(), true, false)
}
/// A ballistic plan that is covering, unknown, partial or belongs to a
/// deployed actor holds that actor out of ordinary engagement/guard proposals
/// for this frame (the ground_ops evacuation owns it, including when its own
/// submission is cooling down or was refused).
fn ballistic_blocks(plan:&crate::ra2::runtime::ground_ops::BallisticPlan)->bool{
    plan.covered||plan.unknown||plan.partial||plan.deployed
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Protection { None, Active, Expiring }
/// Classify one actor against current own witnessed protection windows.
/// `Active` lets a protected actor press attacks/approach; `Expiring` (the
/// last margin ticks) arranges withdrawal instead of new pressing.
fn protection_phase(windows: &[ProtectionWindow], raw: i64, now: Tick) -> Protection {
    let mut phase = Protection::None;
    for w in windows {
        if now < w.launched || now >= w.until || !w.actors.contains(&raw) { continue; }
        if now.saturating_add(PROTECTION_WITHDRAW_MARGIN) < w.until {
            phase = Protection::Active;
        } else if phase == Protection::None {
            phase = Protection::Expiring;
        }
    }
    phase
}

/// F4: a worker/engineer actor whose engagement lease was replaced by
/// production work must not keep its shared Infantry scope unresolved or
/// local continuation state alive. Retire only when the pending attempt is
/// this exact actor, cancel this lease, and clear all actor-local hints/clocks
/// so a later new command is admitted normally.
fn retire_engagement_worker(gateway:&mut Gateway<Order>,l2:&mut Coordinator<Order>,
    state:&mut State,id:ActorId,lease:Lease,now:Tick)
{
    if gateway.pending_actor(CommandScope::Infantry)==Some(id){
        gateway.retire_timeout(CommandScope::Infantry);
    }
    l2.cancel(lease.task);
    state.cooldown.insert(id,now.saturating_add(RETRY_TERM));
    state.unverified.remove(&id);
    state.active.remove(&id);
    state.recovery.remove(&id);
    state.resume.remove(&id);
    state.evac_resume.remove(&id);
    state.march_resume.remove(&id);
    state.march_cooldown.remove(&id);
    state.strike.remove(&id);
    state.weapon_cycle.remove(&id);
    state.resting.remove(&id);
}
impl Runtime {
    /// Read-only scheduling hint for the host's bounded round-robin review.
    /// A listed actor has no new command authority without a live L2 lease.

    pub fn combat_priority(&self) -> Vec<ActorId> { self.director.engagement.priority() }
    pub fn combat_objectives(&self)->Vec<(ActorId,i64)>{
        self.director.engagement.board.objective_hints()
    }
    pub fn combat_cohorts(&self)->Vec<super::CohortStatus>{
        self.director.engagement.board.cohort_status()
    }
    pub(in crate::ra2::runtime) fn combat_object_killed(&mut self,at:Tick,raw:i64)->bool{
        self.director.engagement.board.record_loss(at,raw)
    }
    /// Read-only diagnostic of a pending post-kite continuation.
    pub fn combat_resume_target(&self,id:ActorId)->Option<(i64,i64)>{
        self.director.engagement.resume.get(&id).map(|r|(r.target.handle,r.target.ty))
    }
    pub fn combat_recon_goals(&self)->Vec<Post>{
        self.director.engagement.board.scout_hints()
    }

    /// W15 single submission path for the tactical pass. Preparation mutates
    /// only L2/tactical planning state; the one chosen actor order is then
    /// admitted through Runtime::submit_order (arbiter gate + Gateway).
    pub(super) fn respond_bot(&mut self, f: &HostSnapshot, front: &Front,
        available: bool, sink: &mut impl CommandSink<Order>) -> Report
    {
        let pending = match self.respond_bot_prepare(f, front, available) {
            BotRound::Return(report) => return report,
            BotRound::Submit(pending) => pending,
        };
        let PendingSubmit { actor, ty, action, post, resume_until, kind, spec, replace, special_escape, shared_escape } = pending;
        // W15 P1-4: collect only (no L2 assign, no sink, no owner-state mutation).
        // The FRONT_RESPOND pass resolves against all other domain passes in the
        // same frame; unified commit rolls the replaced task back on failure and
        // invokes EngageIntent exactly once with the backend task/revision.
        let result = self.w15_collect_new_task(f, passes::FRONT_RESPOND, spec, &replace,
            DomainCollectOptions::default(), Box::new(EngageIntent { actor, ty, action, post, resume_until, kind, special_escape, shared_escape }));
        let _attempted = matches!(result, DomainCollectResult::Collected(_));
        match result {
            DomainCollectResult::Collected(_) => Report::Waiting,
            DomainCollectResult::Deferred => Report::Waiting,
            DomainCollectResult::Rejected => {
                if let Some((post,new_attempt))=special_escape {
                    if new_attempt {
                        self.director.engagement.special.note_attempt(actor,post,f.now,false);
                    } else {
                        self.director.engagement.special.attempt_failed(actor);
                    }
                }
                if shared_escape.is_some() {
                    self.director.engagement.special.note_shared_attempt(actor,f.now,false);
                }
                Report::Waiting
            }
        }
    }

    fn respond_bot_prepare(&mut self, f: &HostSnapshot, front: &Front,
        available: bool) -> BotRound
    {
        let now = f.now;
        // Observed own protection windows (exact launch event + charge
        // transition witness, never activation alone). Empty in ordinary
        // frames, so the unshielded behaviour is unchanged.
        let windows = self.ability_protection_windows(now);
        let session = self.session;
        let focus=self.theater_focus(f.now);
        let mut campaign=self.campaign_directive(f.now);
        let mut protected=self.specialist_targets().into_iter().map(|t|t.raw).collect::<BTreeSet<_>>();
        protected.extend(self.group_sites().into_iter().map(|s|s.raw));
        protected.extend(front.contacts.iter().filter(|c|self.l2.holder(&Resource::Shared(format!("specialist.target:{}",c.target))).is_some()).map(|c|c.target));
        if let Some(d)=&mut campaign{
            d.targets.retain(|(raw,_)|!protected.contains(raw));
            if d.targets.is_empty(){d.mode=crate::ra2::runtime::campaign::Mode::Hold;}
        }
        let ground=f.aux_production.ground_ops.as_ref().filter(|g|g.at==now&&f.stamp.tick==now&&f.own_pages>0);
        let ballistic_hold:BTreeSet<ActorId>=ground.map(|g|g.ballistic.iter()
            .filter(|p|ballistic_blocks(*p)).map(|p|p.actor).collect()).unwrap_or_default();
        // W15/hazards_unknown: an unproven visible contact hazard envelope is
        // Unknown, never harmless. Hold ordinary engagement/approach/restore
        // proposals for this frame (existing ground safety path also holds);
        // an empty/legacy frame has hazards_unknown=false and is unchanged.
        let hazards_hold=ground.is_some_and(|g|g.hazards_unknown);
        let shared_sight=self.long_game_recent(now);
        let peer_claims=self.long_game_land_peers(now);
        let reserved_worker = self.auxiliary_actor_claims();
        let specialist_blocked = self.specialist_blocked();
        let worker_type = |u: &Unit| reserved_worker.iter().any(|&(id, domain)| {
            id == u.id && domain == Domain::Production
        });
        // F4 HOOK-4B: read current intel frontier candidates before borrowing
        // state; they only extend Board recon goal priorities and still pass
        // every existing coverage/blocked/occupied/shared/claims/base24 gate.
        let intel_origin=front.bases.first().copied().unwrap_or((0,0));
        let intel_occupied:BTreeSet<_>=self.director.engagement.board.scout_hints()
            .into_iter().map(|post|post.xy).collect();
        let intel_candidates=self.intel.recon_candidates(intel_origin,&intel_occupied,
            &BTreeSet::new(),8);
        let invuln_held:BTreeSet<ActorId>=self.director.invuln_escape_hold.iter()
            .filter(|(_,tick)|**tick==now).map(|(id,_)|*id).collect();
        self.sync_escape_presence(f);
        let state = &mut self.director.engagement;
        state.board.offer_intel_candidates(&intel_candidates);
        state.board.shared_recon(shared_sight,peer_claims);
        let owned = |u: &Unit| u.id.session == session && !worker_type(u)
            && f.own_types.contains(&(u.id, u.ty)) && f.auth.permits(u.id, Domain::Forces);
        // Continuation-only prune: revoked/absent live units lose active escape
        // continuation, while unified own-census presence keeps the shared
        // MAX2/cooldown/window budget until true census loss/type rebind.
        let owned_live:BTreeSet<ActorId> = front.units.iter()
            .filter(|u|owned(u)&&u.hp>0).map(|u|u.id).collect();
        state.special.retain_active(&owned_live);
        state.march_resume.retain(|id,r| now<r.deadline
            &&front.units.iter().any(|u|u.id==*id&&u.ty==r.ty&&owned(u)));
        state.march_cooldown.retain(|_,until|now<*until);
        state.cooldown.retain(|_, until| now < *until);
        state.seen.retain(|_, until| now < *until);
        state.blocked_posts.retain(|_,until|now<*until);
        state.vetoes.retain(now);
        state.evac_resume.retain(|id,r| now<r.until
            && front.units.iter().any(|u| u.id==*id&&u.ty==r.ty&&owned(u)&&u.hp>0));
        let vetoes=&state.vetoes;
        state.resume.retain(|id,r|now<r.until
            &&vetoes.permits(u64::try_from(id.native).unwrap_or(0),u64::try_from(r.target.handle).unwrap_or(0),now)
            &&self.l2.holder(&Resource::Actor(*id)).is_none()
            &&front.units.iter().any(|u|u.id==*id&&u.ty==r.ty&&owned(u)
                &&u.cell==r.at.cell&&u.hp>ranked_floor(ground,u.id,u.ty)&&u.interruptible&&u.idle
                &&u.native.is_some_and(|n|n.mission==Mission::Idle&&n.target==0&&n.destination==0))
            &&!front.contacts.iter().any(|c|c.target==r.target.handle&&c.ty!=r.target.ty));
        state.recovery.retain(|id,r|now<r.until&&front.units.iter().any(|u|
            u.id==*id&&u.ty==r.lease.ty&&owned(u)&&u.native.is_some_and(|n|r.lease.native_matches(n))));
        let retained=|id:&ActorId|front.units.iter().any(|u|u.id==*id&&owned(u))
            || (f.native_production.is_some()
                && !front.units.iter().any(|u|u.id==*id)
                && f.own_types.iter().any(|(actor,_)|actor==id)
                && !reserved_worker.iter().any(|(actor,_)|actor==id));
        state.history.retain(|id, _| retained(id));
        state.unverified.retain(|id| retained(id));
        state.resting.retain(|id| retained(id));
        let liberation = prepare_liberation(state, front, now);

        // Reconcile prior actor leases against current native intent, even
        // on frames where no new tactical proposal is affordable/available.
        let mut observed = false;
        let previous = std::mem::take(&mut state.active);
        for (id, mut lease) in previous {
            let Some(u) = front.units.iter().find(|u| u.id == id && u.ty == lease.ty) else {
                let still_owned=f.native_production.is_some() && f.stamp.tick==now
                    && f.own_pages>0 && f.own_handles.contains(&id.native)
                    && f.own_types.contains(&(id,lease.ty))
                    && !reserved_worker.iter().any(|&(actor,_)|actor==id)
                    && self.l2.task(lease.task).is_some_and(|t|
                        t.state.active() && t.revision==lease.revision
                        && t.grant_epoch==f.auth.epoch)
                    && self.l2.holder(&Resource::Actor(id))==Some(lease.task);
                if still_owned {
                    // No fresh local intent or authorization observation:
                    // retain ownership, not execution permission or progress.
                    lease.reload_sample=None;
                    self.l2.observe_revision(lease.task,lease.revision,Evidence::Unknown,now);
                    if self.l2.task(lease.task).is_some_and(|t|t.state.active()) {
                        state.active.insert(id,lease);
                        continue;
                    }
                    state.cooldown.insert(id,now.saturating_add(RETRY_TERM));
                }
                self.l2.cancel(lease.task);
                state.unverified.remove(&id);
                continue;
            };
            lease.actor = id;
            let native_intent = u.native;
            if state.unverified.contains(&id) { state.unverified.remove(&id); }
            if !self.l2.task(lease.task).is_some_and(|t|t.state.active()) {
                state.cooldown.entry(id).or_insert_with(||now.saturating_add(RETRY_TERM));
                continue;
            }
            if worker_type(u) {
                if matches!(lease.command, Order::Engage{..})
                    || self.gateway.last(id).is_some_and(|a| a.tick==now && a.submitted && a.task==lease.task)
                {
                    retire_engagement_worker(&mut self.gateway,&mut self.l2,state,id,lease,now);
                } else {
                    // Stop stale formation and recovery proposals; this lease
                    // is not permission to replace native production work.
                    self.l2.cancel(lease.task);
                    state.recovery.remove(&id);
                    state.resume.remove(&id);
                    state.evac_resume.remove(&id);
                    state.march_resume.remove(&id);
                    state.strike.remove(&id);
                    state.weapon_cycle.remove(&id);
                }
                continue;
            }
            if !self.l2.permits_revision(lease.task, lease.revision, id, Domain::Forces, &f.auth, now) {
                // Expiry of our exact confirmed moving lease can retain a
                // short recovery hint. Authority loss, replacement or a
                // foreign mission cannot.
                if self.l2.task(lease.task).is_some_and(|t|t.revision==lease.revision
                    &&t.state.active()&&now>=t.spec.deadline)
                    &&self.l2.holder(&Resource::Actor(id))==Some(lease.task)
                    &&native_intent.is_some_and(|n|lease.observes_native(n)){
                    if !worker_type(u) {state.remember_stall(id,lease,now,ground.and_then(|g|g.actor(id,lease.ty)).is_some());}
                }
                self.l2.cancel(lease.task);
                state.cooldown.insert(id, now.saturating_add(RETRY_TERM));
                continue;
            }
            let victim_visible=lease.victim().is_none_or(|v|
                front.contacts.iter().any(|c|c.target==v.contact.target&&c.ty==v.ty&&c.hp>0));
            let victim_verified=victim_visible;
            // An unseen enemy is unknown, not defeated. A retreat can
            // finish at its observed post even if the enemy leaves sight.
            let needs_victim = matches!(lease.command, Order::Engage { .. }
                | Order::CombatMove { style: Maneuver::Close | Maneuver::Kite | Maneuver::Muster{..} | Maneuver::Support{..}, .. });
            let matched = native_intent.is_some_and(|n|lease.observes_native(n));
            // W14 native StrikeProgress: only a confirmed Engage lease is
            // sampled; a real advance toward the same observed objective or
            // this actor's own weapon-ready cycle renews progress. Expiry
            // releases only this actor's lease (never another cohort member).
            if let Order::Engage{victim,..}=lease.command
                && let Some(n)=native_intent && victim_visible {
                let cycle=state.weapon_cycle.entry(id).or_insert((n.weapon_ready,0));
                // F31: enter a known legacy block from clear/unknown renews only
                // the activity witness; it is not proof of a completed reload
                // or effective readiness (native target/legality still checked).
                if n.weapon_ready==Some(false)&&cycle.0!=Some(false){
                    cycle.1=cycle.1.saturating_add(1);
                }
                cycle.0=n.weapon_ready;
                let rearm=Some(cycle.1);
                let stalled={
                    let clock=state.strike.entry(id).or_insert_with(||
                        StrikeProgress::new(now,u.xy,rearm,None));
                    clock.sample(now,u.xy,victim.contact.xy,rearm,None,
                        n.target==victim.contact.target)
                };
                if stalled{
                    state.strike.remove(&id);state.weapon_cycle.remove(&id);
                    if lease.confirmed{
                        state.remember_stall(id,lease,now,ground.and_then(|g|g.actor(id,lease.ty)).is_some());
                    }
                    self.l2.cancel(lease.task);
                    state.cooldown.insert(id,now.saturating_add(RETRY_TERM));
                    continue;
                }
            }
            if !matched && lease.post.is_none() && lease.victim().is_none() {
                if lease.confirmed { state.remember_stall(id,lease,now,ground.and_then(|g|g.actor(id,lease.ty)).is_some()); }
                self.l2.cancel(lease.task);
                state.cooldown.insert(id, now.saturating_add(RETRY_TERM));
                continue;
            }
            let guard_reached=matches!(lease.command,Order::GuardGround{..})&&now>lease.sent
                &&ground.and_then(|g|g.actor(id,lease.ty)).is_some_and(|a|
                    a.mission==crate::ra2::runtime::ground_ops::Intent::Guard&&a.idle()
                    &&matches!(lease.command,Order::GuardGround{at,..} if at==a.at.cell));
            let reached = guard_reached||lease.post.is_some_and(|p| {
                if matches!(lease.command,Order::EvadeGround{..})&&(f.stamp.tick!=now||f.own_pages==0){return false;}
                let near = if matches!(lease.command, Order::Scout { .. }) { dist(u.xy, p.xy) <= 4 }
                    else { u.cell == p.cell };
                near && now > lease.sent && u.native.is_some_and(|n|
                    (n.destination == 0 || n.destination == p.cell.0)
                        && (n.mission == Mission::Idle && !matches!(lease.command, Order::Engage{..})
                            || lease.observes_native(n)))
            });
            if reached {
                // Resume only after a separately observed exact native
                // kite step followed by a clear idle arrival. Submission,
                // a cleared destination alone, or a foreign order is not
                // sufficient. The old Engage deadline caps the hint.
                if lease.confirmed&&let Some(until)=lease.resume_until.filter(|&t|now<t)
                    &&let Order::CombatMove{style:Maneuver::Kite,victim,post,..}=lease.command
                    &&u.cell==post.cell&&u.hp>ranked_floor(ground,u.id,u.ty)&&u.interruptible&&u.idle
                    &&u.native.is_some_and(|n|n.mission==Mission::Idle&&n.target==0&&n.destination==0)
                    &&victim_verified{
                    state.resume.insert(id,ResumeIntent{ty:lease.ty,target:Target::of(victim.contact),until,at:post});
                }
                if !lease.confirmed { lease.confirmed=true; }
                if let Some(native)=u.native {
                    self.gateway.observe_reversible_matching(id, lease.task, lease.revision, now,
                        |command| Lease{command:*command,..lease}.observes_native(native));
                }
                self.l2.observe_revision(lease.task, lease.revision, Evidence::Satisfied, now);
                if matches!(lease.command, Order::Scout { .. }) {
                    if let Some(p) = lease.post { state.seen.insert(p.xy, now.saturating_add(1800)); }
                }
                observed = true;
                continue;
            }
            let mut evidence = Evidence::Unknown;
            if matched && (!needs_victim || victim_verified) && now > lease.sent
                &&!matches!(lease.command,Order::GuardGround{..}) {
                let first = !lease.confirmed;
                if first {
                    if let Some(native)=u.native {
                        self.gateway.observe_reversible_matching(id, lease.task, lease.revision, now,
                            |command| Lease{command:*command,..lease}.observes_native(native));
                    }
                    lease.confirmed = true;
                    observed = true;
                }
                evidence = if let Some(p) = lease.post {
                    Evidence::Remaining(dist(u.xy, p.xy) as u64)
                } else {
                    let mut reloaded = false;
                    if u.tactical.as_ref().is_some_and(|s|s.current(now,u.cell)&&s.single_weapon
                        && lease.victim().is_some_and(|v|s.pairs.iter().any(|p|p.victim.contact.target==v.contact.target&&p.victim.ty==v.ty)))
                        && let Some(n) = u.native
                        && let Some(ready) = n.weapon_ready
                        && let Some(can) = n.can_fire
                    {
                        // This is only activity on the same visible TarCom.
                        // A legacy rearm/known-block transition cannot prove a hit
                        // or effective readiness.
                        reloaded = lease.reload_sample.is_some_and(|(at, prev, firing)|
                            now > at && now - at <= 60 && prev && firing && !ready);
                        lease.reload_sample = Some((now, ready, can));
                    } else { lease.reload_sample = None; }
                    if first || reloaded { Evidence::Progress } else { Evidence::Pending }
                };
            } else {
                lease.reload_sample = None;
                if (lease.confirmed && u.native.is_some() && !matched)
                    || now.saturating_sub(lease.sent) >= ATTEMPT_GRACE && (!matched || !victim_visible)
                {
                    // Only our positively confirmed, still exact native intent
                    // can receive a fresh reversible recovery/Guard hint.
                    if matched&&lease.confirmed&&!victim_visible{state.remember_stall(id,lease,now,ground.and_then(|g|g.actor(id,lease.ty)).is_some());}
                    // A visible target whose exact order never materialized
                    // after the bounded grace is a refused winner, not a
                    // candidate to silently re-issue ahead of ready backups.
                    if !matched&&victim_visible&&now.saturating_sub(lease.sent)>=ATTEMPT_GRACE
                        &&let Order::Engage{..}=lease.command
                        &&let Some(v)=lease.victim(){
                        state.vetoes.veto(now,u64::try_from(u.id.native).unwrap_or(0),u64::try_from(v.contact.target).unwrap_or(0));
                    }
                    // No command to override an externally changed mission;
                    // no success/kill credit from a lost or refused attempt.
                    self.l2.cancel(lease.task);
                    state.cooldown.insert(id, now.saturating_add(RETRY_TERM));
                    continue;
                }
            }
                self.l2.observe_revision(lease.task, lease.revision, evidence, now);
            if self.l2.task(lease.task).is_some_and(|t| t.state.active()) {
                state.active.insert(id, lease);
            } else {
                if matched&&(!needs_victim||victim_verified)
                    &&self.l2.task(lease.task).is_some_and(|t|t.end==Some(EndReason::NoProgress)||t.end==Some(EndReason::Deadline)){
                    state.remember_stall(id,lease,now,ground.and_then(|g|g.actor(id,lease.ty)).is_some());
                }
                self.l2.cancel(lease.task);
                state.cooldown.insert(id, now.saturating_add(RETRY_TERM));
            }
        }

        // Progress clocks are bounded to actors that still hold an active
        // engagement lease; arrival/cancel/loss clears them with the lease.
        let active_ids:BTreeSet<ActorId>=state.active.keys().copied().collect();
        state.strike.retain(|id,_|active_ids.contains(id));
        state.weapon_cycle.retain(|id,_|active_ids.contains(id));
        let mut injury = BTreeMap::new();
        for u in front.units.iter().filter(|u| owned(u)) {
            let drop = state.history.insert(u.id, (u.ty, now, u.hp))
                .filter(|(ty, at, _)| *ty == u.ty && now > *at && now - *at <= 90)
                .map_or(0, |(_, _, hp)| hp.saturating_sub(u.hp));
            injury.insert(u.id, drop);
            if u.hp <= ranked_floor(ground,u.id,u.ty)
                && protection_phase(&windows, u.id.native, now) != Protection::Active {
                state.resting.insert(u.id);
            }
            if state.resting.contains(&u.id) && u.idle && !state.active.contains_key(&u.id)
                && u.tactical.as_ref().filter(|s| s.current(now, u.cell) && s.hazards_complete)
                    .is_some_and(|s| s.pairs.iter().all(|p| p.incoming != super::tactical::Incoming::Unknown)
                        && crate::ra2::l0::advance_policy::rotation_recovered(u.hp,
                            &Fact::Known(gun_exposure(u.xy, &s.threats()).covered == 0),
                            &Fact::Known(false)))
            {
                state.resting.remove(&u.id);
            }
        }
        if !available { return BotRound::Return(if observed { Report::Observed } else { Report::Waiting }); }
        // F16-SPECIAL: current legal own/visible controller/crush facts. A
        // complete current frame drives counter (warning band), one-cell crush
        // and a bounded escape response; covered actors without a safe
        // response are held out of ordinary proposals (never fed).
        let special_frame=ground.and_then(|g|g.special.as_ref())
            .filter(|sp|sp.at==now&&sp.complete&&!hazards_hold);
        let mut special_actions:BTreeMap<ActorId,(crate::ra2::runtime::ground_ops::SpecialAction,&Unit)>=BTreeMap::new();
        let mut special_handled:BTreeSet<ActorId>=BTreeSet::new();
        if let Some(sp)=special_frame{
            for su in &sp.units{
                let Some(u)=front.units.iter().find(|u|u.id==su.actor&&u.ty==su.ty
                    &&u.cell==su.at.cell&&u.xy==su.at.xy)else{continue;};
                if !owned(u)||worker_type(u)||specialist_blocked.contains(&u.id.native)
                    ||ballistic_hold.contains(&u.id)||invuln_held.contains(&u.id){continue;}
                let active_lease=state.active.get(&u.id).copied();
                let holder=self.l2.holder(&Resource::Actor(u.id));
                let escape_busy=active_lease.is_some_and(|l|matches!(l.command,Order::EvadeGround{..})
                    &&(holder==Some(l.task)||state.unverified.contains(&u.id)));
                let fixed_target=active_lease.filter(|l|matches!(l.command,Order::Engage{..}))
                    .and_then(|l|l.victim().map(|v|v.contact.target))
                    .or_else(||u.native.filter(|n|n.mission==Mission::Attack&&n.target!=0).map(|n|n.target));
                let free_idle=u.idle&&active_lease.is_none()&&holder.is_none()
                    &&!state.cooldown.contains_key(&u.id);
                let mut action=state.special.plan(sp,now,su,fixed_target,free_idle,escape_busy);
                if state.cooldown.contains_key(&u.id)&&active_lease.is_none()
                    &&action!=crate::ra2::runtime::ground_ops::SpecialAction::None{
                    action=crate::ra2::runtime::ground_ops::SpecialAction::Hold;
                }
                if action!=crate::ra2::runtime::ground_ops::SpecialAction::None{
                    special_handled.insert(u.id);
                    special_actions.insert(u.id,(action,u));
                }
            }
        }
        let special_path_safe=|u:&Unit,p:Post|->bool{
            special_frame.is_none_or(|sp|{
                let Some(su)=sp.units.iter().find(|s|s.actor==u.id&&s.ty==u.ty)else{return true;};
                if su.immune==Fact::Known(true){return true;}
                sp.controllers.iter().all(|c|{
                    if c.operational==Fact::Known(false)||c.controlled_friend==Fact::Known(true){return true;}
                    let Some(reach)=c.reach.known()else{return true;};
                    let r=i32::from(*reach);
                    !crate::ra2::l0::site_risk::path_enters_control_box(u.xy,p.xy,c.at.xy,r.saturating_add(2))
                        &&dist(u.xy,c.at.xy)>r.saturating_add(1)
                        &&dist(p.xy,c.at.xy)>r.saturating_add(1)
                })
            })
        };

        // W10-2(2): a confirmed walking/engagement lease takes precedence over
        // the ordinary proposal loop when the current Host ground frame marks
        // this exact actor under a known non-deployed covering shot with a
        // Host-vetted evacuation post. ground_ops::start_evade intentionally
        // skips actors with an L2 holder, so the tactical pass performs the
        // explicit replacement here and preserves the original order for
        // bounded restoration after an observed arrival.
        if let Some(g)=ground.filter(|g|!g.hazards_unknown){
            let active:Vec<(ActorId,Lease)>=state.active.iter().map(|(&id,&l)|(id,l)).collect();
            for (id,lease) in active{
                if !g.ballistics_resolved_for(id,lease.ty)
                    || invuln_held.contains(&id)
                    || !lease.confirmed
                    || !matches!(lease.command,Order::Engage{..}|Order::CombatMove{..})
                    || !ballistic_hold.contains(&id)
                    || specialist_blocked.contains(&id.native)
                    || front.units.iter().any(|u|u.id==id&&worker_type(u))
                {continue;}
                let Some(u)=front.units.iter().find(|u|u.id==id&&u.ty==lease.ty&&owned(u))else{continue;};
                if !front.complete||u.hp==0||!u.interruptible{continue;}
                let Some(plan)=g.ballistic.iter().find(|p|p.actor==id&&p.ty==lease.ty)else{continue;};
                if !plan.covered||plan.unknown||plan.deployed||plan.timely==Some(false){continue;}
                if plan.at.cell!=u.cell||plan.at.xy!=u.xy{continue;}
                let Some(post)=plan.move_to else{continue;};
                if post.cell.0==0||post.xy==u.xy{continue;}
                if front.bases.contains(&post.xy)||f.assets.iter().any(|a|a.cell==post.cell){continue;}
                if front.units.iter().any(|o|o.id!=id&&o.cell==post.cell){continue;}
                if self.l2.holder(&Resource::Shared(format!("combat.post:{}",post.cell.0))).is_some(){continue;}
                let landing_hit=g.projectiles.iter().any(|p|{
                    if p.homing==Some(true)||p.damage.is_some_and(|d|d<=0){return false;}
                    let Some(imp)=p.impact else{return false;};
                    dist(post.xy,imp)<=i32::from(p.spread.unwrap_or(0))
                });
                if landing_hit{continue;}
                let order=Order::EvadeGround{ty:u.ty,at:u.cell,
                    source:crate::ra2::runtime::ground_ops::projectile_source(),post};
                let claims=vec![Resource::Shared(format!("combat.post:{}",post.cell.0))];
                let spec=TaskSpec{actor:id,domain:Domain::Forces,goal:order,claims,
                    deadline:now.saturating_add(360),no_progress_limit:120};
                let replace=BTreeSet::from([lease.task]);
                let until=now.saturating_add(ENGAGE_DEADLINE).saturating_add(360);
                // If a temporary March self-defence Engage is active, preserve
                // the original CombatMove for post-evacuation restoration and
                // end the March continuation instead of restoring self-defence.
                // Owner state mutations (active/march_resume/resume/etc.) are
                // deferred to EngageIntent; old lease stays untouched until commit.
                let preserved=state.march_resume.get(&id).map_or(lease.command,|m|m.order);
                let resume=EvacResume{ty:lease.ty,order:preserved,until,at:post};
                return BotRound::Submit(PendingSubmit{actor:id,ty:lease.ty,
                    action:order,post:Some(post),resume_until:None,kind:SubmitKind::Evac{resume},
                    spec,replace,special_escape:None,shared_escape:None});
            }
        }

        let eligible:BTreeSet<_>=front.units.iter().filter(|u|owned(u)&&u.interruptible
            &&u.hp>ranked_floor(ground,u.id,u.ty)
            &&!hazards_hold&&!ballistic_hold.contains(&u.id)&&!state.resting.contains(&u.id)
            &&!invuln_held.contains(&u.id)&& !worker_type(u)).map(|u|u.id).collect();
        let free:Vec<_>=front.units.iter().filter(|u|eligible.contains(&u.id)&&u.idle
            &&u.native.is_some_and(|n|n.mission==Mission::Idle)
            &&!state.cooldown.contains_key(&u.id)&&self.l2.holder(&Resource::Actor(u.id)).is_none()).collect();
        let movable:Vec<_>=front.units.iter().filter(|u|eligible.contains(&u.id)
            &&!state.cooldown.contains_key(&u.id)&& (free.iter().any(|f|f.id==u.id)
                ||state.active.get(&u.id).is_some_and(|l|l.confirmed&&l.post.is_some()
                    &&!matches!(l.command,Order::CombatMove{style:Maneuver::Retreat,..})
                    &&u.native.is_some_and(|n|l.native_matches(n))
                    &&self.l2.holder(&Resource::Actor(u.id))==Some(l.task))
                ||state.recovery.contains_key(&u.id)&&self.l2.holder(&Resource::Actor(u.id)).is_none())).collect();
        let mut engaged:BTreeMap<Target,usize>=BTreeMap::new();
        let mut volley:BTreeMap<Target,u64>=BTreeMap::new();
        for (&id,l) in &state.active{
            if let Order::Engage{victim,..}=l.command{
                let key=Target{handle:victim.contact.target,ty:victim.ty};
                *engaged.entry(key).or_default()+=1;
                if l.confirmed&&let Some(u)=front.units.iter().find(|u|u.id==id)
                    &&let Some(slice)=u.tactical.as_ref().filter(|s|s.current(now,u.cell))
                    &&let Some(p)=slice.pairs.iter().find(|p|p.victim.contact.target==key.handle&&p.victim.ty==key.ty)
                    &&let Some(ring)=p.answer{
                    let q=volley.entry(key).or_default();*q=q.saturating_add(ring.volley);
                }
            }
        }
        #[cfg(all(target_arch="wasm32",feature="wasm-api-log"))]
        if now<33{vera20k_sdk::log(&format!("SKYLYN_WASM_TRACE tick={now} stage=engage before-board units={} eligible={} movable={} engaged={}",front.units.len(),eligible.len(),movable.len(),engaged.len()));}
        state.board.update(f,front,now,self.strategy.protecting_base(),&free,&movable,&eligible,&engaged,focus,campaign.as_ref());
        // Native `defer_failed_charge`: a wave that twice withdrew from the
        // same still-intact visible front deprioritizes that front for L1.
        if let Some((target,xy))=state.board.failed_charge(){
            self.campaign.defer_failed_charge(now,target,xy);
        }
        // A changed organization assignment or protected specialist target
        // invalidates continuation. Without a current assignment only local
        // defence may use it. Missing target evidence never issues an order.
        let vetoes=&state.vetoes;
        state.resume.retain(|id,r|!protected.contains(&r.target.handle)
            &&vetoes.permits(u64::try_from(id.native).unwrap_or(0),u64::try_from(r.target.handle).unwrap_or(0),now)
            &&state.board.assignments.get(id).map_or_else(
                ||front.contacts.iter().any(|c|Target::of(*c)==r.target&&Board::local(front,*c)),
                |a|a.target==r.target));
        #[cfg(all(target_arch="wasm32",feature="wasm-api-log"))]
        if now<33{vera20k_sdk::log(&format!("SKYLYN_WASM_TRACE tick={now} stage=engage after-board"));}

        // Each proposal remains a single actor-local order. Formation
        // assignments are not leases. Only our confirmed matching lease or
        // exact bounded recovery hint may redirect a moving actor.
        let mut proposals:Vec<((u8,u16,i32,ActorId),&Unit,Order,Option<Post>,Option<TaskId>)>=vec![];
        let mut special_evade_commit:BTreeMap<ActorId,(Post,bool)>=BTreeMap::new();
        let mut danger_escape_commit:BTreeMap<ActorId,Post>=BTreeMap::new();
        let mut special_evac_resume:BTreeMap<ActorId,EvacResume>=BTreeMap::new();
        let special_snapshot:Vec<(ActorId,crate::ra2::runtime::ground_ops::SpecialAction,&Unit)>=
            special_actions.iter().map(|(&id,&(action,u))|(id,action,u)).collect();
        for (id,action,u) in special_snapshot{
            let active_lease=state.active.get(&id).copied();
            let holder=self.l2.holder(&Resource::Actor(id));
            match action{
                crate::ra2::runtime::ground_ops::SpecialAction::Counter{target}=>{
                    let Some(c)=front.contacts.iter().copied().find(|c|c.target==target&&c.hp>0)else{continue;};
                    let already=active_lease.is_some_and(|l|matches!(l.command,Order::Engage{victim,..}
                            if victim.contact.target==target))
                        ||u.native.is_some_and(|n|n.mission==Mission::Attack&&n.target==target);
                    if already{continue;}
                    let Some(slice)=u.tactical.as_ref().filter(|s|s.current(now,u.cell))else{continue;};
                    let Some(pair)=slice.pairs.iter().copied().find(|p|
                        p.victim.contact.target==target&&p.victim.ty==c.ty)else{continue;};
                    proposals.push(((0,1000u16.saturating_sub(u.hp),0,id),u,
                        Order::Engage{ty:u.ty,at:u.cell,victim:pair.victim},None,None));
                }
                crate::ra2::runtime::ground_ops::SpecialAction::Escape{post,source,new_attempt}=>{
                    let Some(contact)=front.contacts.iter().copied().find(|c|
                        c.target==source&&c.hp>0)else{continue;};
                    if post.cell.0==0||post.xy==u.xy{continue;}
                    if front.bases.contains(&post.xy)
                        ||front.units.iter().any(|o|o.id!=id&&o.cell==post.cell){continue;}
                    if self.l2.holder(&Resource::Shared(format!("combat.post:{}",post.cell.0)))
                        .is_some_and(|old|Some(old)!=active_lease.map(|l|l.task)){continue;}
                    let replace=active_lease.filter(|l|l.confirmed&&holder==Some(l.task)).map(|l|l.task);
                    let order=Order::EvadeGround{ty:u.ty,at:u.cell,source:contact,post};
                    special_evade_commit.insert(id,(post,new_attempt));
                    if let Some(lease)=active_lease.filter(|l|l.confirmed&&holder==Some(l.task)
                        &&matches!(l.command,Order::Engage{..}|Order::CombatMove{..})){
                        let preserved=state.march_resume.get(&id).map_or(lease.command,|m|m.order);
                        special_evac_resume.insert(id,EvacResume{ty:lease.ty,order:preserved,
                            until:now.saturating_add(ENGAGE_DEADLINE).saturating_add(360),at:post});
                    }
                    proposals.push(((0,1000u16.saturating_sub(u.hp),0,id),u,order,Some(post),replace));
                }
                crate::ra2::runtime::ground_ops::SpecialAction::Crush{target,target_ty,cell}=>{
                    let Some(contact)=front.contacts.iter().copied().find(|c|
                        c.target==target&&c.ty==target_ty&&c.hp>0&&c.cell==cell.cell&&c.xy==cell.xy)
                        else{continue;};
                    if active_lease.is_some_and(|l|matches!(l.command,Order::CombatMove{post,victim,..}
                        if post==cell&&victim.contact.target==target)){continue;}
                    let Some(slice)=u.tactical.as_ref().filter(|s|s.current(now,u.cell))else{continue;};
                    let Some(pair)=slice.pairs.iter().copied().find(|p|
                        p.victim.contact.target==target&&p.victim.ty==contact.ty)else{continue;};
                    let replace=active_lease.filter(|l|l.confirmed&&holder==Some(l.task)).map(|l|l.task);
                    if replace.is_none()&&holder.is_some(){continue;}
                    proposals.push(((1,1000u16.saturating_sub(u.hp),dist(u.xy,contact.xy),id),u,
                        Order::CombatMove{ty:u.ty,at:u.cell,victim:pair.victim,post:cell,
                            style:Maneuver::Close},Some(cell),replace));
                }
                _=>{}
            }
        }
        let mut march_start:BTreeMap<ActorId,MarchResume>=BTreeMap::new();
        let own_workers:BTreeMap<_,_>=front.units.iter().filter(|u|owned(u)&&worker_type(u))
            .map(|u|(u.id,state.active.get(&u.id).copied())).collect();
        let mut liberation_actors:BTreeSet<ActorId>=BTreeSet::new();
        let liberation_victims:BTreeSet<i64>=if liberation.active{
            liberation.pairs.iter().filter_map(|p|{
                let in_window=state.liberation_window.get(&p.victim)
                    .is_some_and(|(c,end)|*c==p.controller&&now<*end);
                let cc=front.contacts.iter().find(|c|c.target==p.controller&&c.ty!=0&&c.hp>0);
                let ready_controller=cc.is_some_and(|cc|front.units.iter().any(|u|{
                    let Some(s)=u.tactical.as_ref().filter(|s|s.current(now,u.cell))else{return false;};
                    let Some(n)=u.native else{return false;};
                    s.pairs.iter().any(|q|q.victim.contact.target==p.controller&&q.victim.ty==cc.ty
                        &&liberation_pair_attackable(q)&&q.ready(u.xy,n)&&liberation_health_ok(u.hp,true))
                }));
                // Foreign victim attack_target is not observably projected;
                // unknown self-defence defaults to false (protect the friend).
                prefer_liberation(in_window,ready_controller,false).then_some(p.victim)
            }).collect()
        }else{BTreeSet::new()};
        if liberation.active&&front.complete&&!hazards_hold{
            let vulnerable:Vec<Point>=front.units.iter().filter(|u|{
                let controllable=match ground{
                    Some(g)=>g.actor(u.id,u.ty).is_some_and(|a|a.controllable&&!a.deployed),
                    None=>u.interruptible,
                };
                controllable&&liberation.immune.get(&u.id).copied().flatten()!=Some(true)
            }).map(|u|u.xy).collect();
            let (batch,controller_reach)=liberation_controller_batch(state,front,now,&liberation.pairs,&vulnerable);
            let mut used:BTreeSet<ActorId>=BTreeSet::new();
            for (batch_index,controller) in batch.into_iter().enumerate(){
                let Some(cc)=front.contacts.iter().find(|c|c.target==controller&&c.ty!=0&&c.hp>0)else{continue;};
                // Never resubmit a controller already under our Engage lease or
                // a currently observed native attack.
                if state.active.values().any(|l|matches!(l.command,Order::Engage{victim,..}
                        if victim.contact.target==controller&&victim.ty==cc.ty))
                    ||front.units.iter().any(|u|owned(u)&&u.native.is_some_and(|n|
                        n.mission==Mission::Attack&&n.target==controller)){continue;}
                let mut best:Option<((bool,bool,u64,i32,ActorId),&Unit,Pair,Option<Post>)>=None;
                for u in front.units.iter(){
                    if !owned(u)||!u.interruptible||used.contains(&u.id)||liberation_actors.contains(&u.id)
                        ||special_handled.contains(&u.id){continue;}
                    if state.active.contains_key(&u.id)
                        ||state.cooldown.contains_key(&u.id)||state.recovery.contains_key(&u.id)
                        ||state.resume.contains_key(&u.id)||state.march_resume.contains_key(&u.id)
                        ||state.evac_resume.contains_key(&u.id)
                        ||self.l2.holder(&Resource::Actor(u.id)).is_some()||worker_type(u)
                        ||specialist_blocked.contains(&u.id.native)||ballistic_hold.contains(&u.id)
                        ||invuln_held.contains(&u.id){continue;}
                    let Some(native)=u.native else{continue;};
                    if !u.idle||native.mission!=Mission::Idle||native.target!=0||native.destination!=0{continue;}
                    let controllable=match ground{
                        Some(g)=>g.actor(u.id,u.ty).is_some_and(|a|a.controllable),
                        None=>u.interruptible,
                    };
                    if !controllable{continue;}
                    let Some(slice)=u.tactical.as_ref().filter(|s|s.current(now,u.cell))else{continue;};
                    let Some(pair)=slice.pairs.iter().copied().find(|p|
                        p.victim.contact.target==controller&&p.victim.ty==cc.ty)else{continue;};
                    // answer=None covers invulnerability, unknown weapon mode,
                    // disabled/out-of-ammo and non-contributing targets.
                    if !liberation_pair_attackable(&pair)||!front.contacts.contains(&pair.victim.contact){continue;}
                    let ready=pair.ready(u.xy,native);
                    if !liberation_health_ok(u.hp,ready)||!liberation_distance_ok(dist(u.xy,cc.xy),ready){continue;}
                    let immune=liberation.immune.get(&u.id).copied().flatten();
                    let reach=controller_reach.get(&controller).copied().flatten();
                    if !liberation_psychic_safe(immune,reach,dist(u.xy,cc.xy)){continue;}
                    if !state.vetoes.permits(u64::try_from(u.id.native).unwrap_or(0),u64::try_from(controller).unwrap_or(0),now){continue;}
                    if protected.contains(&controller)&&!pair.shooting_me&&!Board::local(front,*cc){continue;}
                    let active_window=protection_phase(&windows,u.id.native,now)==Protection::Active;
                    if tower_battery_veto(&pair,active_window||state.board.synchronized_advance(u.id,controller)){continue;}
                    // A not-yet-ready healthy responder may only approach to a
                    // witnessed safe post using the normal CombatMove admission.
                    let post=if ready{None}else{
                        let post_allowed=|p:Post|!state.blocked_posts.contains_key(&(u.id,p.cell))
                            &&special_path_safe(u,p)
                            &&!front.units.iter().any(|o|o.id!=u.id&&o.cell==p.cell)
                            &&self.l2.holder(&Resource::Shared(format!("combat.post:{}",p.cell.0)))
                                .is_none_or(|old|state.active.get(&u.id).is_some_and(|l|l.task==old));
                        let Some(post)=slice.approach_where(u,pair,&post_allowed)else{continue;};
                        Some(post)
                    };
                    let shots=(pair.hp.max(1) as u64).saturating_mul(1000)
                        .div_ceil(pair.answer.map_or(1,|r|r.volley.max(1)));
                    let key=(!ready,immune!=Some(true),shots,dist(u.xy,cc.xy),u.id);
                    if best.is_none_or(|(old,..)|key<old){best=Some((key,u,pair,post));}
                }
                if let Some((_,u,pair,post))=best{
                    used.insert(u.id);liberation_actors.insert(u.id);
                    let action=if post.is_none(){
                        Order::Engage{ty:u.ty,at:u.cell,victim:pair.victim}
                    }else{
                        Order::CombatMove{ty:u.ty,at:u.cell,victim:pair.victim,
                            post:post.unwrap(),style:Maneuver::Close}
                    };
                    // Collect-stage controller priority: priority 2 is reserved for the
                    // rescue/prevention controller orders; ordinary combat proposals
                    // start at 3 (safety/retreat/kite/restore remain 0/1 above).
                    proposals.push(((2,batch_index.min(u16::MAX as usize) as u16,
                        dist(u.xy,cc.xy),u.id),u,action,post,None));
                }
            }
        }
        for u in front.units.iter().filter(|u|owned(u)&&u.interruptible&&!state.cooldown.contains_key(&u.id)
            &&!hazards_hold&&!ballistic_hold.contains(&u.id)&&!invuln_held.contains(&u.id)
            &&!liberation_actors.contains(&u.id)&&!special_handled.contains(&u.id)
            &&!own_workers.contains_key(&u.id) && own_workers.values().all(|l|l.is_none_or(|l|!l.is_attacking()))) {
            let Some(native)=u.native else{continue;};
            let active=state.active.get(&u.id).copied();
            let holder=self.l2.holder(&Resource::Actor(u.id));
            let managed=active.filter(|l| l.native_matches(native) && holder == Some(l.task));
            #[cfg(all(target_arch="wasm32",feature="wasm-api-log"))]
            if now<33{vera20k_sdk::log(&format!("SKYLYN_WASM_TRACE tick={now} stage=tactical-check raw={} managed={} ack={} pending={} cooldown={} restart={} rate_test={}",u.id.native,managed.is_some(),active.is_some_and(|l|state.unverified.contains(&u.id)&&holder==Some(l.task)&&l.native_matches(native)),self.gateway.pending(CommandScope::Infantry),state.cooldown.contains_key(&u.id),now>=1800,cfg!(feature="host-probes")));}
            let old_ack=active.filter(|l| state.unverified.contains(&u.id) && holder==Some(l.task)
                && ((l.confirmed || l.sent.saturating_sub(f.now) < ATTEMPT_GRACE) && l.native_matches(native))
                || (self.gateway.last(u.id).is_some_and(|a|a.submitted && a.task==l.task
                        && matches!(a.state, AttemptState::NativeAcceptedHint | AttemptState::EffectObserved))
                    && !self.gateway.pending(CommandScope::Infantry) && matches!(l.command,
                    Order::Engage{..}|Order::CombatMove{..}|Order::ReconMove{..}|Order::EvadeGround{..}|Order::Scout{..}|Order::GuardGround{..})));
            let first_ack=old_ack.filter(|l| state.unverified.contains(&u.id) && holder==Some(l.task)
                &&owned(u) && now>l.sent && l.native_matches(native));
            if !cfg!(feature="host-probes") && managed.is_none() && let Some(lease)=first_ack {
                let same_revision=self.l2.task(lease.task).is_some_and(|t|t.state.active()&&t.revision==lease.revision);
                let authorized=self.l2.permits_revision(lease.task,lease.revision,u.id,Domain::Forces,&f.auth,now);
                if !authorized { self.l2.observe_revision(lease.task,lease.revision,Evidence::Pending,now); }
                if authorized {
                    state.active.insert(lease.actor,lease);
                    state.unverified.remove(&u.id);
                    observed=true;
                } else {
                    if same_revision {self.l2.cancel(lease.task);}
                    state.unverified.remove(&u.id);
                    state.active.remove(&u.id);
                }
                continue;
            }
            let recovering=holder.is_none()&&active.is_none()&&state.recovery.get(&u.id)
                .is_some_and(|r|r.lease.ty==u.ty&&r.lease.native_matches(native));
            if holder.is_some()&&managed.is_none()||active.is_some()&&managed.is_none(){continue;}
            let idle=u.idle&&native.mission==Mission::Idle&&holder.is_none();
            let unverified=state.unverified.contains(&u.id) && holder.is_some();
            let protection=protection_phase(&windows,u.id.native,now);
            let protected_press=protection==Protection::Active;
            let expiring=protection==Protection::Expiring;
            if !idle&&managed.is_none()&&!recovering{continue;}
            let post_allowed=|p:Post|{
                special_path_safe(u,p)&&!state.blocked_posts.contains_key(&(u.id,p.cell))
                    && !front.units.iter().any(|other|other.id!=u.id&&other.cell==p.cell)
                    && self.l2.holder(&Resource::Shared(format!("combat.post:{}",p.cell.0)))
                        .is_none_or(|old|managed.is_some_and(|l|l.task==old&&l.post!=Some(p)))
            };
            let danger_review=ground.filter(|g|g.scene&&front.complete
                &&g.actor(u.id,u.ty).is_some_and(|a|a.controllable&&!a.deployed&&a.at.cell==u.cell))
                .and_then(|g|g.danger.iter().find(|d|d.actor==u.id&&d.ty==u.ty&&d.origin.cell==u.cell));
            if danger_review.is_some()&&!state.special.escape_budget_ready(u.id,now){continue;}
            if unverified || managed.is_some_and(|l|matches!(l.command,Order::EvadeGround{..}|Order::GuardGround{..})){continue;}
            #[cfg(all(target_arch="wasm32",feature="wasm-api-log"))]
            if now<33{vera20k_sdk::log(&format!("SKYLYN_WASM_TRACE tick={now} stage=proposal-precondition raw={} idle={idle} managed={} recovering={recovering} ack={} pending={} guard={}",u.id.native,managed.is_some(),recovering,active.is_some_and(|l|state.unverified.contains(&u.id)&&holder==Some(l.task)),self.gateway.pending(CommandScope::Infantry),state.cooldown.contains_key(&u.id)));}
            if managed.is_none() && let Some((source,post))=danger_review
                .and_then(|d|d.choose(&post_allowed)).filter(|(c,_)|front.contacts.contains(c)){ 
                danger_escape_commit.insert(u.id,post);
                proposals.push(((0,u.hp,0,u.id),u,Order::EvadeGround{ty:u.ty,at:u.cell,source,post},
                    Some(post),managed.map(|l|l.task)));
                continue;
            }
            // Last resort only for a genuinely stalled owned native intent,
            // or a sleeping, threat-free home unit. A new Guard is a fresh
            // task, not a claim of kill/arrival or continuation of old orders.
            let guard=ground.filter(|g|g.scene&&front.complete).and_then(|g|g.actor(u.id,u.ty)).filter(|a|
                a.at.cell==u.cell&&a.guardable()&&a.quiet&&(a.mission!=crate::ra2::runtime::ground_ops::Intent::Attack
                    ||native.can_fire==Some(false))
                &&(recovering||idle&&a.mission==crate::ra2::runtime::ground_ops::Intent::Sleep&&a.quiet
                    &&front.bases.iter().any(|&b|dist(b,u.xy)<=6)));
            if let Some(a)=guard.filter(|_| managed.is_none()) {
                // Lowest priority: a legal new attack/step below wins first.
                proposals.push(((10,1000u16.saturating_sub(u.hp),0,u.id),u,
                    Order::GuardGround{ty:u.ty,at:u.cell,before:a.mission,target:a.target,destination:a.destination},
                    None,None));
            }
            if recovering&&native.mission==Mission::Attack{continue;}
            let Some(slice)=u.tactical.as_ref().filter(|s|s.current(now,u.cell))else{continue;};
            let threats=slice.threats();
            let exposed=gun_exposure(u.xy,&threats).covered>0;
            let drop=injury.get(&u.id).copied().unwrap_or(0);
            let focused=drop>=80&&gun_exposure(u.xy,&threats).covered>=2;
            // A protected unit keeps pressing; when its window is about to
            // expire it withdraws if exposed or already hurt.
            let should_retreat=(rotation_due(u.hp,drop,focused,false,exposed)
                || expiring&&(exposed||u.hp<=ranked_floor(ground,u.id,u.ty)))&&!protected_press;
            if managed.is_some_and(|l|matches!(l.command,Order::CombatMove{style:Maneuver::Retreat,..}|Order::Scout{..})){continue;}
            if should_retreat&&let Some((target,post))=slice.retreat_where(u,&front.bases,&post_allowed)
                && front.contacts.contains(&target.victim.contact){
                proposals.push(((0,u.hp,0,u.id),u,Order::CombatMove{ty:u.ty,at:u.cell,victim:target.victim,post,style:Maneuver::Retreat},Some(post),managed.map(|l|l.task)));
                continue;
            }
            if should_retreat||(state.resting.contains(&u.id)&&!protected_press){continue;}
            if let Some(lease)=managed&&let Order::Engage{victim,..}=lease.command{
                // A temporary March self-defence Engage never kites away: the
                // persisted original CombatMove is restored at window expiry
                // or when this engagement settles.
                if state.march_resume.contains_key(&u.id){continue;}
                if let Some(pair)=slice.pairs.iter().copied().find(|p|p.victim.contact.target==victim.contact.target&&p.victim.ty==victim.ty)
                    && front.contacts.contains(&pair.victim.contact)
                    && let Some(post)=slice.kite_where(u,pair,&post_allowed){
                    proposals.push(((1,u.hp,0,u.id),u,Order::CombatMove{ty:u.ty,at:u.cell,victim:pair.victim,post,style:Maneuver::Kite},Some(post),Some(lease.task)));
                }
                continue;
            }
            // W09-1: a preserved March original order suppresses every ordinary
            // proposal; safety retreat above may still supersede it. Only the
            // restoration block below may reissue the original CombatMove.
            if state.march_resume.contains_key(&u.id){continue;}
            // A confirmed non-Retreat CombatMove lease (Retreat handled above)
            // may be interrupted only by bounded immediate self-defence, never
            // by a proactive target/approach.
            if let Some(lease)=managed
                &&matches!(lease.command,Order::CombatMove{style,..} if !matches!(style,Maneuver::Retreat))
            {
                if lease.confirmed
                    &&!state.march_cooldown.contains_key(&u.id)
                    &&!specialist_blocked.contains(&u.id.native)
                    &&!ballistic_hold.contains(&u.id)
                    &&let Some(pair)=slice.pairs.iter().copied().filter(|p|{
                        let threatened=p.shooting_me||p.engaged_by_target
                            ||matches!(p.incoming,Incoming::Direct(_)|Incoming::Occupied{..}|Incoming::Engaged);
                        threatened&&p.ready(u.xy,native)
                            &&!liberation_victims.contains(&p.victim.contact.target)
                            &&front.contacts.contains(&p.victim.contact)
                            &&!tower_battery_veto(p,protected_press
                                ||state.board.synchronized_advance(u.id,p.victim.contact.target))
                            &&(!protected.contains(&p.victim.contact.target)
                                ||p.shooting_me||Board::local(front,p.victim.contact))
                    }).min_by_key(|p|{
                        (!p.shooting_me,!p.engaged_by_target,p.victim.contact.building,
                            dist(u.xy,p.victim.contact.xy),p.victim.contact.target)
                    })
                    &&let Order::CombatMove{post,..}=lease.command
                {
                    let resume=MarchResume{ty:lease.ty,order:lease.command,post,
                        defend:pair.victim.contact.target,
                        until:now.saturating_add(MARCH_WINDOW),
                        deadline:now.saturating_add(MARCH_WINDOW).saturating_add(MOVE_DEADLINE)};
                    march_start.insert(u.id,resume);
                    proposals.push(((1,1000u16.saturating_sub(u.hp),
                        dist(u.xy,pair.victim.contact.xy),u.id),
                        u,Order::Engage{ty:u.ty,at:u.cell,victim:pair.victim},None,Some(lease.task)));
                }
                continue;
            }
            let assignment=state.board.assignments.get(&u.id).copied();
            // Preserve existing native fire. Direct positive local attacks
            // precede movement, with defence/overcommitment/goal ranking.
            let denied_current_fire = native.target != 0 && native.can_fire == Some(false)
                && slice.pairs.iter().any(|p| p.victim.contact.target == native.target && p.ready(u.xy, native));
            // F31: do not use legacy rearm-only weapon_ready as permission to
            // override a current native target; pair.ready/current can_fire
            // already encode the exact/known conditions.
            if native.target != 0 && (!denied_current_fire || managed.is_none()) { continue; }
            if let Some(pair)=slice.pairs.iter().copied().filter(|p| {
                    let same = p.victim.contact.target == native.target;
                    (if denied_current_fire { same && p.ready(u.xy, native) } else { !same && p.ready(u.xy, native) })
                        && !liberation_victims.contains(&p.victim.contact.target)
                        && !tower_battery_veto(p, protected_press || state.board.synchronized_advance(u.id, p.victim.contact.target))
                }
                && (!protected.contains(&p.victim.contact.target)||p.shooting_me||Board::local(front,p.victim.contact))
                && front.contacts.contains(&p.victim.contact)
            ).min_by_key(|p|{
                    let key=Target{handle:p.victim.contact.target,ty:p.victim.ty};
                    let over=volley.get(&key).copied().unwrap_or(0)>=(p.hp.max(1) as u64).saturating_mul(1000);
                    let vetoed=!state.vetoes.permits(u64::try_from(u.id.native).unwrap_or(0),u64::try_from(p.victim.contact.target).unwrap_or(0),now);
                    let shots=(p.hp.max(1) as u64).saturating_mul(1000).div_ceil(p.answer.map_or(1,|r|r.volley.max(1)));
                    (!Board::local(front,p.victim.contact),!p.shooting_me,over,vetoed,
                        state.resume.get(&u.id).is_none_or(|r|r.target!=key),
                        assignment.is_none_or(|a|a.target!=key),p.victim.contact.building,shots,
                        engaged.get(&key).copied().unwrap_or(0),dist(u.xy,p.victim.contact.xy),p.victim.contact.target)
                }){
                proposals.push(((if Board::local(front,pair.victim.contact){3}else{4},1000u16.saturating_sub(u.hp),dist(u.xy,pair.victim.contact.xy),u.id),
                    u,Order::Engage{ty:u.ty,at:u.cell,victim:pair.victim},None,managed.map(|l|l.task)));
                continue;
            }
            if native.target != 0 || front.bases.is_empty() || (managed.is_some() && !recovering) {continue;}
            // A confirmed walking lease may be redirected for a new home
            // defence assignment, never for routine repeated formation steps.
            let redirect=managed.is_some_and(|l|l.post.is_some()&&l.post.is_some_and(|p|p.cell!=u.cell)&&assignment.is_some_and(|a|
                a.duty==Duty::Defense&&l.victim().is_none_or(|v|v.contact.target!=a.target.handle)));
            if !idle&&!recovering&&!redirect{continue;}
            if let Some(a)=assignment&&let Some(pair)=slice.pairs.iter().copied().find(|p|
                p.victim.contact.target==a.target.handle&&p.victim.ty==a.target.ty)
                && front.contacts.contains(&pair.victim.contact){
                if let Duty::Muster(anchor)=a.duty{
                    if dist(u.xy,anchor)>crate::ra2::l0::ordinary_policy::ASSEMBLY_RADIUS
                        &&let Some(post)=slice.muster_where(u,pair,anchor,&post_allowed){
                        proposals.push(((7,1000u16.saturating_sub(u.hp),dist(u.xy,anchor),u.id),u,
                            Order::CombatMove{ty:u.ty,at:u.cell,victim:pair.victim,post,style:Maneuver::Muster{anchor}},Some(post),managed.map(|l|l.task)));
                    }
                    continue;
                }
                // Prefer a legal rear firing post behind a distinct current
                // screen actor on exactly the same objective.
                let support=front.units.iter().filter(|other|owned(other)&&other.id!=u.id
                    &&state.active.get(&other.id).is_some_and(|l|l.confirmed
                        &&matches!(l.command,Order::Engage{victim,..} if victim.ty==pair.victim.ty&&victim.contact.target==pair.victim.contact.target)
                        &&self.l2.holder(&Resource::Actor(other.id))==Some(l.task)))
                    .filter_map(|other|slice.support_where(u,pair,other,now,&post_allowed).map(|post|(other,post)))
                    .min_by_key(|(other,post)|(dist(other.xy,post.xy),other.id,post.cell));
                if let Some((screen,post))=support{
                    if tower_battery_veto(&pair,protected_press||state.board.synchronized_advance(u.id,pair.victim.contact.target)){continue;}
                    if managed.is_none() && !state.resting.contains(&u.id) {
                        proposals.push(((if a.duty==Duty::Defense{5}else{6},1000u16.saturating_sub(u.hp),dist(u.xy,pair.victim.contact.xy),u.id),u,
                            Order::CombatMove{ty:u.ty,at:u.cell,victim:pair.victim,post,style:Maneuver::Support{screen:screen.id,at:screen.cell}},Some(post),None));
                    }
                    continue;
                }
                let approach=if protected_press{slice.protected_approach_where(u,pair,&post_allowed)}
                    else{slice.approach_where(u,pair,&post_allowed)};
                if !tower_battery_veto(&pair,protected_press||state.board.synchronized_advance(u.id,pair.victim.contact.target))
                    &&let Some(post)=approach{
                    if managed.is_none() && matches!(a.duty,Duty::Defense|Duty::Advance)
                        && !protected.contains(&a.target.handle) && !state.resting.contains(&u.id) {
                        proposals.push(((if a.duty==Duty::Defense{5}else{6},1000u16.saturating_sub(u.hp),dist(u.xy,pair.victim.contact.xy),u.id),
                            u,Order::CombatMove{ty:u.ty,at:u.cell,victim:pair.victim,post,style:Maneuver::Close},Some(post),None));
                    }
                    continue;
                }
            }
            if (idle||recovering)&&!state.board.raided&&!self.strategy.protecting_base()
                &&let Some(goal)=state.board.scout_goal(u.id)
                &&!front.scout_seen.contains(&goal.cell)
                &&let Some(post)=slice.safe_step_where(u,goal.xy,&post_allowed){
                proposals.push(((9,1000u16.saturating_sub(u.hp),dist(u.xy,goal.xy),u.id),u,
                    Order::ReconMove{ty:u.ty,at:u.cell,goal,post},Some(post),None));
            }
        }
        // W10-2(2): restore a preserved walking/engagement objective after
        // the evacuation task has settled. The actor must be idle at the
        // evacuation post with no active lease or ballistic hold; the original
        // target/post are revalidated against this frame's contacts and slice
        // before the single submit_order path sees a fresh L2 lease.
        let evac_due:Vec<(ActorId,EvacResume)>=state.evac_resume.iter().map(|(&id,&r)|(id,r)).collect();
        for (id,r) in evac_due{
            let Some(u)=front.units.iter().find(|u|u.id==id&&u.ty==r.ty&&owned(u))else{continue;};
            if !u.interruptible||u.hp<=ranked_floor(ground,u.id,u.ty)||!u.idle||hazards_hold||ballistic_hold.contains(&id)
                ||invuln_held.contains(&id)||u.cell!=r.at.cell||state.active.contains_key(&id)||state.cooldown.contains_key(&id)
                ||self.l2.holder(&Resource::Actor(id)).is_some(){continue;}
            let Some(native)=u.native else{continue;};
            if native.mission!=Mission::Idle||native.target!=0||native.destination!=0{continue;}
            let Some(slice)=u.tactical.as_ref().filter(|s|s.current(now,u.cell))else{continue;};
            let post_allowed=|p:Post|!state.blocked_posts.contains_key(&(id,p.cell))
                &&special_path_safe(u,p)
                &&!front.units.iter().any(|other|other.id!=id&&other.cell==p.cell)
                &&self.l2.holder(&Resource::Shared(format!("combat.post:{}",p.cell.0)))
                    .is_none_or(|old|state.active.get(&id).is_some_and(|l|l.task==old));
            let (action,post)=match r.order{
                Order::Engage{victim,..}|Order::CombatMove{style:Maneuver::Kite,victim,..}=>{
                    let Some(pair)=slice.pairs.iter().copied().find(|p|
                        p.victim.contact.target==victim.contact.target&&p.victim.ty==victim.ty)else{continue;};
                    if !front.contacts.contains(&pair.victim.contact)
                        ||protected.contains(&pair.victim.contact.target)&&!pair.shooting_me
                            &&!Board::local(front,pair.victim.contact){continue;}
                    if pair.ready(u.xy,native)
                        &&!tower_battery_veto(&pair,state.board.synchronized_advance(id,pair.victim.contact.target)){
                        (Order::Engage{ty:u.ty,at:u.cell,victim:pair.victim},None)
                    }else if let Some(post)=slice.approach_where(u,pair,&post_allowed){
                        (Order::CombatMove{ty:u.ty,at:u.cell,victim:pair.victim,post,style:Maneuver::Close},Some(post))
                    }else{continue;}
                }
                Order::CombatMove{victim,post,style,..}=>{
                    let Some(pair)=slice.pairs.iter().copied().find(|p|
                        p.victim.contact.target==victim.contact.target&&p.victim.ty==victim.ty)else{continue;};
                    if !front.contacts.contains(&victim.contact)
                        ||protected.contains(&victim.contact.target)
                            &&!Board::local(front,victim.contact){continue;}
                    if !post_allowed(post)||!slice.posts.contains(&post){continue;}
                    if !pair_answer_permits_maneuver(style,&pair){continue;}
                    let ok=match style{
                        Maneuver::Kite=>false,
                        Maneuver::Retreat=>slice.retreat_where(u,&front.bases,&post_allowed)
                            .is_some_and(|(t,p)|t.victim==pair.victim&&p==post),
                        Maneuver::Close|Maneuver::Muster{..}=>slice.complete(),
                        Maneuver::Support{screen,at}=>slice.complete()&&front.units.iter().any(|o|
                            o.id==screen&&o.cell==at&&o.hp>ranked_floor(ground,o.id,o.ty)),
                    };
                    if !ok{continue;}
                    (Order::CombatMove{ty:u.ty,at:u.cell,victim:pair.victim,post,style},Some(post))
                }
                _=>continue,
            };
            let towards=match &action{
                Order::Engage{victim,..}|Order::CombatMove{victim,..}=>dist(u.xy,victim.contact.xy),
                _=>0,
            };
            proposals.push(((1,1000u16.saturating_sub(u.hp),towards,id),u,action,post,None));
        }

        // W09-1: restore the preserved non-Retreat CombatMove after a bounded
        // March self-defence window, or after a refused/timed-out temporary
        // Engage. The exact original victim/post/style is revalidated; the
        // only lease this may replace is our own temporary Engage, and the
        // restored order still goes through the single submit_order path.
        let march_due:Vec<(ActorId,MarchResume)>=state.march_resume.iter().map(|(&id,&r)|(id,r)).collect();
        for (id,resume) in march_due{
            let Some(u)=front.units.iter().find(|u|u.id==id&&u.ty==resume.ty&&owned(u))else{continue;};
            if !u.interruptible||u.hp<=ranked_floor(ground,u.id,u.ty)||invuln_held.contains(&id)
                ||hazards_hold||ballistic_hold.contains(&id)||specialist_blocked.contains(&id.native)
                ||worker_type(u)||state.cooldown.contains_key(&id)
                ||state.unverified.contains(&id)
            {continue;}
            let active=state.active.get(&id).copied();
            let replace=match active{
                None=>None,
                Some(l) if l.confirmed&&matches!(l.command,Order::Engage{..})
                    &&self.l2.holder(&Resource::Actor(id))==Some(l.task)=>{
                    if now<resume.until{continue;}
                    Some(l.task)
                }
                Some(_)=>continue,
            };
            if replace.is_none()&&self.l2.holder(&Resource::Actor(id)).is_some(){continue;}
            let Some(native)=u.native else{continue;};
            let temp_attack=native.mission==Mission::Attack&&native.target==resume.defend;
            if replace.is_none()&&!(u.idle&&native.mission==Mission::Idle&&native.target==0&&native.destination==0)
                &&!Lease::observes_command_native(resume.order,native)&&!temp_attack{continue;}
            let Some(slice)=u.tactical.as_ref().filter(|s|s.current(now,u.cell))else{continue;};
            let post_allowed=|p:Post|!state.blocked_posts.contains_key(&(id,p.cell))
                &&special_path_safe(u,p)
                &&!front.units.iter().any(|other|other.id!=id&&other.cell==p.cell)
                &&self.l2.holder(&Resource::Shared(format!("combat.post:{}",p.cell.0)))
                    .is_none_or(|old|Some(old)==replace
                        &&state.active.get(&id).is_some_and(|l|l.task==old));
            let (action,post)=match resume.order{
                Order::CombatMove{victim,post,style,..}=>{
                    let Some(pair)=slice.pairs.iter().copied().find(|p|
                        p.victim.contact.target==victim.contact.target&&p.victim.ty==victim.ty)else{continue;};
                    if !front.contacts.contains(&victim.contact)
                        ||protected.contains(&victim.contact.target)
                            &&!pair.shooting_me&&!Board::local(front,victim.contact){continue;}
                    if !post_allowed(post)||!slice.posts.contains(&post){continue;}
                    if !pair_answer_permits_maneuver(style,&pair){continue;}
                    let style_ok=match style{
                        Maneuver::Retreat=>false,
                        Maneuver::Kite=>true,
                        Maneuver::Close|Maneuver::Muster{..}=>slice.complete(),
                        Maneuver::Support{screen,at}=>slice.complete()&&front.units.iter().any(|o|
                            o.id==screen&&o.cell==at&&o.hp>ranked_floor(ground,o.id,o.ty)),
                    };
                    if !style_ok{continue;}
                    (Order::CombatMove{ty:u.ty,at:u.cell,victim:pair.victim,post,style},Some(post))
                }
                _=>continue,
            };
            let towards=match &action{
                Order::Engage{victim,..}|Order::CombatMove{victim,..}=>dist(u.xy,victim.contact.xy),
                _=>0,
            };
            proposals.push(((1,1000u16.saturating_sub(u.hp),towards,id),u,action,post,replace));
        }

        proposals.sort_by_key(|p| p.0);
        for (_, u, action, post, replace) in proposals {
            let claims = post.map(|p|Resource::Shared(format!("combat.post:{}", p.cell.0))).into_iter().collect();
            let spec = TaskSpec { actor:u.id, domain:Domain::Forces, goal:action, claims,
                deadline:now.saturating_add(if matches!(action,Order::Engage{..}){ENGAGE_DEADLINE}
                    else if matches!(action,Order::Scout{..}){1800}else{MOVE_DEADLINE}),
                no_progress_limit:if matches!(action,Order::Engage{..}|Order::Scout{..}){300}else{120} };
            let resume_until=match action {
                Order::CombatMove{style:Maneuver::Kite,victim,..}=>state.active.get(&u.id)
                    .filter(|l|Some(l.task)==replace&&l.confirmed
                        &&matches!(l.command,Order::Engage{victim:old,..}
                            if old.ty==victim.ty&&old.contact.target==victim.contact.target))
                    .and_then(|l|self.l2.task(l.task))
                    .map(|t|t.spec.deadline.min(now.saturating_add(KITE_RESUME_TERM))),
                _=>None,
            };
            let replace:BTreeSet<TaskId> = replace.into_iter().collect();
            let ty=u.ty;
            let special_escape=if matches!(action,Order::EvadeGround{..}){
                special_evade_commit.get(&u.id).copied()
            }else{None};
            let shared_escape=if matches!(action,Order::EvadeGround{..})&&special_escape.is_none(){
                danger_escape_commit.get(&u.id).copied()
            }else{None};
            let kind=if let Some(resume)=special_evac_resume.remove(&u.id){
                SubmitKind::Evac{resume}
            }else{
                march_start.remove(&u.id)
                    .map_or(SubmitKind::Normal,|resume|SubmitKind::March{resume})
            };
            // W15 P1-4: no pre-assign/pause; old task is replaced atomically by
            // the unified backend and owner active/resume updates happen only
            // in the Submitted intent callback (failure restores old task).
            return BotRound::Submit(PendingSubmit{actor:u.id,ty,action,post,resume_until,kind,
                spec,replace,special_escape,shared_escape});
        }
        BotRound::Return(if observed { Report::Observed } else { Report::Waiting })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ra2::l0::plan_policy::BuildPlanItem as Item;
    use crate::ra2::runtime::{Asset, AuxiliaryLines, Line, Role, front::{Contact, Front, Unit, tactical::{Incoming, Pair, Ring, Slice, Victim}}};
    use crate::ra2::CellKey;

    fn cell(x: u16, y: u16) -> CellKey { CellKey(1 + i64::from(x) + 512 * i64::from(y)) }
    fn actor(n: i64) -> ActorId { ActorId { session: 1, native: n, incarnation: n as u64 } }
    fn review_unit(id: ActorId, ty: i64, xy: (u16, u16)) -> Unit {
        Unit { id, ty, xy, cell: cell(xy.0, xy.1), idle: true, firing: false, target: None,
            hp: 1000, interruptible: true, posts: vec![], native: Some(idle()), tactical: None }
    }
    fn with_self_defence_victim(mut f: HostSnapshot) -> HostSnapshot {
        let mut vic_unit = review_unit(actor(30), 103, (12, 10));
        vic_unit.native = Some(NativeIntent { mission: Mission::Attack, target: 20, destination: 0,
            weapon_ready: Some(true), target_in_range: Some(true), can_fire: Some(true) });
        vic_unit.target = Some(20);
        let actor_contact = Contact { target: 20, ty: 70, hp: 1000, cell: cell(7, 10), xy: (7, 10), building: false };
        vic_unit.tactical = Some(Slice { observed_at: 15, origin: cell(12, 10), single_weapon: true,
            hazards_complete: true, extra_threats: vec![], posts: vec![], pairs: vec![Pair {
                engaged_by_target: false, victim: Victim { contact: actor_contact, ty: 70 }, hp: 1000,
                answer: Some(ring(6)), incoming: Incoming::None, shooting_me: true }] });
        {
            let front = f.front.as_mut().unwrap();
            front.contacts.push(actor_contact);
            front.units.push(vic_unit);
        }
        f
    }
    fn ring(cells: i32) -> Ring { Ring { minimum: 0, maximum: cells * 256, volley: 50_000, rate90: 50_000 } }
    fn contact(n: i64, x: u16, y: u16) -> Contact {
        Contact { target: n, ty: 900 + n, hp: 200, cell: cell(x, y), xy: (x, y), building: false }
    }
    fn victim(c: Contact) -> Victim { Victim { contact: c, ty: c.ty } }
    fn idle() -> NativeIntent {
        NativeIntent { mission: Mission::Idle, target: 0, destination: 0,
            weapon_ready: Some(true), target_in_range: None, can_fire: None }
    }
    fn complete_ground(now:u64)->crate::ra2::runtime::ground_ops::Frame{
        use crate::ra2::runtime::ground_ops::{Actor as GroundActor,IncomingCoverage,
            IncomingTargetCoverage,Intent as GroundIntent};
        let mut f=crate::ra2::runtime::ground_ops::Frame{at:now,scene:true,
            strikes_checked:true,strikes_complete:true,projectile_catalog_complete:Some(true),
            incoming_coverage:Some(BTreeMap::from([(actor(20),
                IncomingTargetCoverage{ty:70,state:IncomingCoverage::Empty})])),
            ..Default::default()};
        f.actors=vec![GroundActor{id:actor(20),ty:70,
            at:Post{cell:cell(7,10),xy:(7,10)},hp:1000,mission:GroundIntent::Guard,
            target:0,destination:0,moving:false,deployed:false,controllable:true,
            pose_capable:false,deploy_target:None,quiet:true,elite:false,irreplaceable:false}];
        f
    }
    fn census() -> HostSnapshot {
        let a = contact(90, 10, 10);
        let b = contact(91, 8, 10);
        let assets: Vec<_> = [Role::Yard, Role::Building(Item::Power), Role::Building(Item::Refinery)]
            .into_iter().enumerate().map(|(i, role)| Asset { id: actor(i as i64 + 1),
                ty: i as i64 + 1, role, cell: cell(1, 10), ready: true, radar: false }).collect();
        let pairs = [a, b].into_iter().map(|c| Pair { engaged_by_target: false, victim: victim(c),
            hp: c.hp, answer: Some(ring(6)), incoming: Incoming::None, shooting_me: false }).collect();
        let u = Unit { id: actor(20), ty: 70, xy: (7, 10), cell: cell(7, 10), idle: true, firing: false,
            target: None, hp: 1000, interruptible: true, posts: vec![], native: Some(idle()),
            tactical: Some(Slice { observed_at: 1, origin: cell(7, 10), single_weapon: true,
                hazards_complete: true, extra_threats: vec![], pairs, posts: vec![] }) };
        let own_handles = assets.iter().map(|a| a.id.native).chain([u.id.native]).collect();
        let own_types: Vec<_> = assets.iter().map(|a| (a.id, a.ty)).chain([(u.id, u.ty)]).collect();
        let auth = Authority { epoch: 1, allowed: assets.iter().map(|a| (a.id, Domain::Production))
            .chain([(u.id, Domain::Forces)]).collect() };
        let mut f = HostSnapshot { native_production: None,
            stamp: snapshot::SnapshotStamp { tick: 1, revision: 1, host_generation: Fact::Unknown },
            own_handles, own_pages: 1, own_types, auxiliary: AuxiliaryLines::default(),
            native_land: None, defense: Default::default(), aux_production: Default::default(),
            autonomous: true, power: Some(100), now: 1, auth, assets, offers: vec![], cash: 0,
            line: Line::Empty, site: None, district: None,
            front: Some(Front { points: vec![], units: vec![u], bases: vec![(1, 10)],
                contacts: vec![a, b], complete: true, scout_seen: vec![] }) };
        f.aux_production.ground_ops = Some(complete_ground(1));
        f
    }
    fn next(f: &mut HostSnapshot, delta: u64) {
        f.now += delta; f.stamp.tick = f.now; f.stamp.revision = f.now;
        let now = f.now; f.front.as_mut().unwrap().units[0].tactical.as_mut().unwrap().observed_at = now;
        if let Some(g) = f.aux_production.ground_ops.as_mut() {
            g.at = now; if let Some(sp) = g.special.as_mut() { sp.at = now; }
        }
    }
    #[derive(Default)]
    struct Sink { orders: Vec<Order>, reject: bool }
    impl CommandSink<Order> for Sink {
        fn submit(&mut self, _: ActorId, order: &Order) -> bool { self.orders.push(*order); !self.reject }
    }
    struct TicketSink(NativeTicket);
    impl CommandSink<Order> for TicketSink {
        fn submit(&mut self, _: ActorId, _: &Order) -> bool { true }
        fn submit_with_ticket(&mut self, _: ActorId, _: &Order) -> (bool, Option<NativeTicket>) {
            (true, Some(self.0))
        }
    }

    #[test]
    fn w15_respond_bot_collect_is_sink_and_lease_free_until_single_commit_callback() {
        let f = census();
        let mut r = Runtime::new(1, 1, 1);
        let front = f.front.as_ref().unwrap();
        let mut s = Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.respond_bot(&f, front, true, &mut s), Report::Waiting);
        assert!(s.orders.is_empty(), "collect must not call the Host sink");
        assert!(r.director.engagement.active.is_empty(), "collect must not write an owner lease");
        assert!(r.l2.holder(&Resource::Actor(actor(20))).is_none(), "collect must not assign an L2 task");
        assert_eq!(r.w15_commit_main(&f, &mut s), Report::Submitted);
        assert_eq!(s.orders.len(), 1, "unified commit reaches Host exactly once");
        assert_eq!(r.director.engagement.active.len(), 1, "commit callback writes one lease exactly once");
        assert!(r.director.engagement.active.contains_key(&actor(20)));
        assert!(r.director.engagement.unverified.contains(&actor(20)));
    }
    #[test]
    fn rejected_engage_prefers_a_ready_alternative_then_keeps_fallback_after_expiry() {
        let mut f = census();
        let mut r = Runtime::new(1, 1, 1);
        let mut s = Sink { orders: vec![], reject: true };
        r.advance(&f, &mut s);
        assert!(matches!(s.orders.as_slice(), [Order::Engage { victim, .. }] if victim.contact.target == 91));
        // W15 commit failure fail-holds the actor for 90 ticks (plus the owner
        // RETRY_TERM cooldown); after it expires the rejected target 91 yields
        // to the still-ready visible target 90.
        s.reject = false;
        next(&mut f, 100);
        r.advance(&f, &mut s);
        assert_eq!(s.orders.len(), 2);
        assert!(matches!(s.orders[1], Order::Engage { victim, .. } if victim.contact.target == 90));
    }

    #[test]
    fn accepted_engage_is_not_vetoed_or_reissued_before_observation() {
        let mut f = census();
        let mut r = Runtime::new(1, 1, 1);
        let mut s = Sink::default();
        assert_eq!(r.advance(&f, &mut s), Report::Submitted);
        assert!(matches!(s.orders.as_slice(), [Order::Engage { victim, .. }] if victim.contact.target == 91));
        next(&mut f, 30);
        r.advance(&f, &mut s);
        assert_eq!(s.orders.len(), 1);
    }

    fn single_pair_snapshot(target: Contact, own_range: i32, incoming: Incoming) -> HostSnapshot {
        let assets: Vec<_> = [Role::Yard, Role::Building(Item::Power), Role::Building(Item::Refinery)]
            .into_iter().enumerate().map(|(i, role)| Asset { id: actor(i as i64 + 1),
                ty: i as i64 + 1, role, cell: cell(1, 10), ready: true, radar: false }).collect();
        let pair = Pair { engaged_by_target: false, victim: victim(target), hp: target.hp,
            answer: Some(ring(own_range)), incoming, shooting_me: false };
        let u = Unit { id: actor(20), ty: 70, xy: (7, 10), cell: cell(7, 10), idle: true, firing: false,
            target: None, hp: 1000, interruptible: true, posts: vec![], native: Some(idle()),
            tactical: Some(Slice { observed_at: 1, origin: cell(7, 10), single_weapon: true,
                hazards_complete: true, extra_threats: vec![], pairs: vec![pair], posts: vec![] }) };
        let own_handles = assets.iter().map(|a| a.id.native).chain([u.id.native]).collect();
        let own_types: Vec<_> = assets.iter().map(|a| (a.id, a.ty)).chain([(u.id, u.ty)]).collect();
        let auth = Authority { epoch: 1, allowed: assets.iter().map(|a| (a.id, Domain::Production))
            .chain([(u.id, Domain::Forces)]).collect() };
        let mut f = HostSnapshot { native_production: None,
            stamp: snapshot::SnapshotStamp { tick: 1, revision: 1, host_generation: Fact::Unknown },
            own_handles, own_pages: 1, own_types, auxiliary: AuxiliaryLines::default(),
            native_land: None, defense: Default::default(), aux_production: Default::default(),
            autonomous: true, power: Some(100), now: 1, auth, assets, offers: vec![], cash: 0,
            line: Line::Empty, site: None, district: None,
            front: Some(Front { points: vec![], units: vec![u], bases: vec![(1, 10)],
                contacts: vec![target], complete: true, scout_seen: vec![] }) };
        f.aux_production.ground_ops = Some(complete_ground(1));
        f
    }

    #[test]
    fn solo_short_range_unit_does_not_attack_or_approach_a_dangerous_battery() {
        let tower = Contact { building: true, ..contact(90, 10, 10) };
        // Own Ring(6).threat_reach = 7 vs battery Ring(15).threat_reach = 16:
        // native avoid_solo_tower_attack vetoes the solo attack.
        let mut f = single_pair_snapshot(tower, 6, Incoming::Direct(ring(15)));
        let mut r = Runtime::new(1, 1, 1); let mut s = Sink::default();
        r.advance(&f, &mut s);
        assert!(s.orders.is_empty());
        // Standoff reach 18 (threat_reach 19 > 16+1) may attack the tower.
        let mut f = single_pair_snapshot(tower, 18, Incoming::Direct(ring(15)));
        let mut r = Runtime::new(1, 1, 1); let mut s = Sink::default();
        r.advance(&f, &mut s);
        assert!(matches!(s.orders.as_slice(), [Order::Engage { victim, .. }] if victim.contact.target == 90));
        // A reach-4 gun is below the >=7 dangerous-battery floor.
        let mut f = single_pair_snapshot(tower, 6, Incoming::Direct(ring(4)));
        let mut r = Runtime::new(1, 1, 1); let mut s = Sink::default();
        r.advance(&f, &mut s);
        assert!(matches!(s.orders.as_slice(), [Order::Engage { victim, .. }] if victim.contact.target == 90));
        // The rule only guards building towers, never mobile unit targets.
        let mut f = single_pair_snapshot(contact(90, 10, 10), 6, Incoming::Direct(ring(15)));
        let mut r = Runtime::new(1, 1, 1); let mut s = Sink::default();
        r.advance(&f, &mut s);
        assert!(matches!(s.orders.as_slice(), [Order::Engage { victim, .. }] if victim.contact.target == 90));
    }

    #[test]
    fn occupied_garrison_reach_vetoes_solo_short_range_attack_but_not_standoff() {
        let tower = Contact { building: true, ..contact(90, 10, 10) };
        // OccupiedReach 12 is a dangerous battery reach: own Ring(6).threat_reach
        // = 7 <= 13 is vetoed, while standoff Ring(18).threat_reach = 19 passes.
        let mut f = single_pair_snapshot(tower, 6, Incoming::Occupied { reach: 12 });
        let mut r = Runtime::new(1, 1, 1); let mut s = Sink::default();
        r.advance(&f, &mut s);
        assert!(s.orders.is_empty());
        let mut f = single_pair_snapshot(tower, 18, Incoming::Occupied { reach: 12 });
        let mut r = Runtime::new(1, 1, 1); let mut s = Sink::default();
        r.advance(&f, &mut s);
        assert!(matches!(s.orders.as_slice(), [Order::Engage { victim, .. }] if victim.contact.target == 90));
        // Non-building occupied-like contacts are never tower vetoed.
        let mut f = single_pair_snapshot(contact(90, 10, 10), 6, Incoming::Occupied { reach: 12 });
        let mut r = Runtime::new(1, 1, 1); let mut s = Sink::default();
        r.advance(&f, &mut s);
        assert!(matches!(s.orders.as_slice(), [Order::Engage { victim, .. }] if victim.contact.target == 90));
    }
    #[test]
    fn protection_window_phases_mark_active_press_and_pre_expiry_withdrawal() {
        let post = Post { cell: cell(1, 10), xy: (1, 10) };
        let window = |launched: u64, until: u64, actors: Vec<i64>| ProtectionWindow {
            center: post, radius: 3, actors, launched, until };
        let active = [window(100, 400, vec![20])];
        assert_eq!(protection_phase(&active, 20, 99), Protection::None);
        assert_eq!(protection_phase(&active, 20, 100), Protection::Active);
        assert_eq!(protection_phase(&active, 20, 339), Protection::Active);
        assert_eq!(protection_phase(&active, 20, 340), Protection::Expiring);
        assert_eq!(protection_phase(&active, 20, 399), Protection::Expiring);
        assert_eq!(protection_phase(&active, 20, 400), Protection::None);
        assert_eq!(protection_phase(&active, 99, 200), Protection::None);
        // A longer overlapping window stays Active rather than downgrading.
        let overlap = [window(100, 400, vec![20]), window(100, 600, vec![20])];
        assert_eq!(protection_phase(&overlap, 20, 350), Protection::Active);
    }
    #[test]
    fn ballistic_plans_hold_covered_unknown_partial_and_deployed_actors(){
        let base=crate::ra2::runtime::ground_ops::BallisticPlan{actor:actor(20),ty:70,
            at:Post{cell:cell(7,10),xy:(7,10)},covered:false,unknown:false,partial:false,
            guided:false,timing_unknown:false,timely:None,deadline:None,deployed:false,move_to:None};
        assert!(!ballistic_blocks(&base));
        assert!(ballistic_blocks(&crate::ra2::runtime::ground_ops::BallisticPlan{covered:true,..base}));
        assert!(ballistic_blocks(&crate::ra2::runtime::ground_ops::BallisticPlan{unknown:true,..base}));
        assert!(ballistic_blocks(&crate::ra2::runtime::ground_ops::BallisticPlan{partial:true,..base}));
        assert!(ballistic_blocks(&crate::ra2::runtime::ground_ops::BallisticPlan{deployed:true,..base}));
        // Flags outside the hold predicate do not themselves add a hold.
        assert!(!ballistic_blocks(&crate::ra2::runtime::ground_ops::BallisticPlan{guided:true,timing_unknown:true,..base}));
    }
    fn plan(at:Post,to:Option<Post>)->crate::ra2::runtime::ground_ops::BallisticPlan{
        crate::ra2::runtime::ground_ops::BallisticPlan{actor:actor(20),ty:70,at,covered:true,
            unknown:false,partial:false,guided:false,timing_unknown:false,timely:Some(true),
            deadline:Some(30),deployed:false,move_to:to}
    }
    fn ground(at:u64,plan:crate::ra2::runtime::ground_ops::BallisticPlan)->crate::ra2::runtime::ground_ops::Frame{
        let mut f=complete_ground(at);f.ballistics_complete=true;f.ballistic=vec![plan];f
    }
    #[test]
    fn confirmed_engage_lease_evacuates_ballistic_and_restores_original_target(){
        use crate::ra2::runtime::ground_ops::projectile_source;
        let at=Post{cell:cell(7,10),xy:(7,10)};
        let evac=Post{cell:cell(5,10),xy:(5,10)};
        let mut f=census();let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert!(matches!(s.orders.as_slice(),[Order::Engage{victim,..}] if victim.contact.target==91));
        // Confirm the native Attack intent: this is a confirmed Engage lease.
        next(&mut f,30);
        {let u=&mut f.front.as_mut().unwrap().units[0];u.idle=false;
         u.native=Some(NativeIntent{mission:Mission::Attack,target:91,destination:0,
             weapon_ready:Some(true),target_in_range:Some(true),can_fire:Some(true)});}
        r.advance(&f,&mut s);assert_eq!(s.orders.len(),1);
        // A known covering shot with a host post replaces the confirmed lease
        // with EvadeGround (rank DODGE through submit_order).
        next(&mut f,30);
        f.aux_production.ground_ops=Some(ground(f.now,plan(at,Some(evac))));
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),2);
        assert!(matches!(s.orders[1],Order::EvadeGround{ty:70,at:at_cell,source,post}
            if at_cell==at.cell&&source==projectile_source()&&post==evac));
        // Walking to the evacuation post keeps the replacement lease managed;
        // no second ordinary order is proposed.
        next(&mut f,30);
        f.aux_production.ground_ops=Some(crate::ra2::runtime::ground_ops::Frame{
            at:f.now,scene:true,ballistics_complete:true,..complete_ground(f.now)});
        {let u=&mut f.front.as_mut().unwrap().units[0];u.idle=false;
         u.native=Some(NativeIntent{mission:Mission::Move,target:0,destination:evac.cell.0,
             weapon_ready:Some(true),target_in_range:None,can_fire:None});}
        r.advance(&f,&mut s);assert_eq!(s.orders.len(),2);
        // Observed arrival settles the evade task; the preserved original
        // target is revalidated and reissued as a fresh Engage lease.
        next(&mut f,30);
        f.aux_production.ground_ops=Some(crate::ra2::runtime::ground_ops::Frame{
            at:f.now,scene:true,ballistics_complete:true,..complete_ground(f.now)});
        {let u=&mut f.front.as_mut().unwrap().units[0];u.cell=evac.cell;u.xy=evac.xy;
         u.idle=true;u.native=Some(idle());let sl=u.tactical.as_mut().unwrap();
         sl.observed_at=f.now;sl.origin=evac.cell;}
        if let Some(g)=f.aux_production.ground_ops.as_mut(){
            for a in &mut g.actors{a.at=evac;}
        }
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),3);
        assert!(matches!(s.orders[2],Order::Engage{victim,..} if victim.contact.target==91));
    }
    #[test]
    fn ballistic_hold_blocks_ordinary_orders_and_unknown_plan_cannot_replace_a_lease(){
        let at=Post{cell:cell(7,10),xy:(7,10)};
        let evac=Post{cell:cell(5,10),xy:(5,10)};
        // Unknown or partial plans hold the actor out of ordinary proposals.
        for partial in [false,true]{
            let mut f=census();let mut p=plan(at,Some(evac));p.unknown=!partial;p.partial=partial;
            f.aux_production.ground_ops=Some(ground(f.now,p));
            let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
            r.advance(&f,&mut s);
            assert!(s.orders.is_empty(),"partial={partial} must not issue ordinary orders");
        }
        // Ordinary visible contacts alone never take the projectile branch.
        let mut f=census();let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert!(matches!(s.orders.as_slice(),[Order::Engage{..}]));
        // Even a confirmed lease is not replaced when the plan is unknown;
        // the actor stays held and the old lease is retained.
        next(&mut f,30);
        {let u=&mut f.front.as_mut().unwrap().units[0];u.idle=false;
         u.native=Some(NativeIntent{mission:Mission::Attack,target:91,destination:0,
             weapon_ready:Some(true),target_in_range:Some(true),can_fire:Some(true)});}
        r.advance(&f,&mut s);assert_eq!(s.orders.len(),1);
        next(&mut f,30);
        let mut p=plan(at,Some(evac));p.unknown=true;
        f.aux_production.ground_ops=Some(ground(f.now,p));
        r.advance(&f,&mut s);
        assert_eq!(s.orders.len(),1,"unknown plan must not issue EvadeGround or ordinary orders");
    }
    #[test]
    fn unknown_visible_hazard_envelope_holds_engagement_proposals(){
        let mut f=census();
        f.aux_production.ground_ops=Some(crate::ra2::runtime::ground_ops::Frame{
            at:f.now,scene:true,ballistics_complete:true,hazards_unknown:true,..complete_ground(f.now)});
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_ne!(r.advance(&f,&mut s),Report::Submitted);
        assert!(s.orders.is_empty(),"hazards_unknown must hold ordinary engagement");
        // Same fresh frame with proven hazard review proceeds normally.
        f.aux_production.ground_ops=Some(crate::ra2::runtime::ground_ops::Frame{
            at:f.now,scene:true,ballistics_complete:true,hazards_unknown:false,..complete_ground(f.now)});
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert!(matches!(s.orders.as_slice(),[Order::Engage{..}]));
    }
    #[test]
    fn ranked_recovery_floor_uses_ground_actor_flags(){
        use crate::ra2::runtime::ground_ops::{Actor,Frame as GroundFrame,Intent};
        let mk=|elite:bool,irreplaceable:bool|GroundFrame{at:1,scene:true,actors:vec![Actor{
            id:actor(20),ty:70,at:Post{cell:cell(7,10),xy:(7,10)},hp:1000,mission:Intent::Guard,
            target:0,destination:0,moving:false,deployed:false,controllable:true,pose_capable:false,
            deploy_target:None,quiet:false,elite,irreplaceable}],..Default::default()};
        let normal=mk(false,false);let elite=mk(true,false);let hero=mk(false,true);
        assert_eq!(ranked_floor(Some(&normal),actor(20),70),600);
        assert_eq!(ranked_floor(Some(&elite),actor(20),70),700);
        assert_eq!(ranked_floor(Some(&hero),actor(20),70),850);
        assert_eq!(ranked_floor(None,actor(20),70),600);
    }
    fn march_post()->Post{Post{cell:cell(9,10),xy:(9,10)}}
    fn march_victim(f:&HostSnapshot)->Victim{
        let c=f.front.as_ref().unwrap().contacts.iter().find(|c|c.target==90).copied().unwrap();
        victim(c)
    }
    fn march_fixture(style:Maneuver,confirmed:bool,threatened:bool)->(HostSnapshot,Runtime){
        let mut f=census();
        let post=march_post();
        let v=march_victim(&f);
        let now=1u64;
        {
            let u=&mut f.front.as_mut().unwrap().units[0];
            u.idle=false;
            u.native=Some(NativeIntent{mission:Mission::Move,target:0,destination:post.cell.0,
                weapon_ready:Some(true),target_in_range:None,can_fire:None});
            let sl=u.tactical.as_mut().unwrap();
            sl.observed_at=now;sl.posts=vec![post];
            for p in &mut sl.pairs{
                if p.victim.contact.target==90{
                    p.shooting_me=threatened;p.engaged_by_target=threatened;
                }
            }
        }
        let order=Order::CombatMove{ty:70,at:cell(7,10),victim:v,post,style};
        let mut r=Runtime::new(1,1,1);
        let spec=TaskSpec{actor:actor(20),domain:Domain::Forces,goal:order,
            claims:vec![Resource::Shared(format!("combat.post:{}",post.cell.0))],
            deadline:now+360,no_progress_limit:120};
        let Ok(ids)=r.l2.assign_replacing(vec![spec],&BTreeSet::new(),&f.auth,now)else{panic!("seed march task");};
        let task=ids[0];
        let revision=r.l2.task(task).unwrap().revision;
        r.director.engagement.active.insert(actor(20),Lease{actor:actor(20),task,revision,
            command:order,ty:70,sent:if confirmed{0}else{now},post:Some(post),confirmed,
            resume_until:None,reload_sample:None});
        (f,r)
    }
    fn march_tick(f:&mut HostSnapshot,at:u64){
        f.now=at;f.stamp.tick=at;f.stamp.revision=at;
        let u=&mut f.front.as_mut().unwrap().units[0];
        if let Some(sl)=u.tactical.as_mut(){sl.observed_at=at;}
        if let Some(g)=f.aux_production.ground_ops.as_mut(){g.at=at;if let Some(sp)=g.special.as_mut(){sp.at=at;}}
    }
    fn march_native(f:&mut HostSnapshot,mission:Mission,target:i64,destination:i64){
        let u=&mut f.front.as_mut().unwrap().units[0];
        u.idle=mission==Mission::Idle&&target==0&&destination==0;
        u.native=Some(NativeIntent{mission,target,destination,
            weapon_ready:Some(true),target_in_range:Some(true),can_fire:Some(true)});
    }
    #[test]
    fn witnessed_protection_window_presses_then_withdraws_before_exposure(){
        // Active own protection window: a hurt exposed actor presses its ready
        // attack instead of entering resting/withdrawal.
        let mut f=single_pair_snapshot(contact(90,10,10),6,Incoming::Direct(ring(15)));
        f.front.as_mut().unwrap().units[0].hp=400;
        next(&mut f,199);
        let mut r=Runtime::new(1,1,1);
        r.test_push_protection_window(ProtectionWindow{center:Post{cell:cell(7,10),xy:(7,10)},
            radius:3,actors:vec![20],launched:100,until:400});
        let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert!(matches!(s.orders.as_slice(),[Order::Engage{..}]));
        // Near expiry (within the 60-tick margin) the same hurt actor must
        // not press: it withdraws if a safe post exists, otherwise holds.
        let mut f=single_pair_snapshot(contact(90,10,10),6,Incoming::Direct(ring(15)));
        f.front.as_mut().unwrap().units[0].hp=400;
        next(&mut f,349);
        let mut r=Runtime::new(1,1,1);
        r.test_push_protection_window(ProtectionWindow{center:Post{cell:cell(7,10),xy:(7,10)},
            radius:3,actors:vec![20],launched:100,until:400});
        let mut s=Sink::default();
        assert_ne!(r.advance(&f,&mut s),Report::Submitted);
        assert!(s.orders.is_empty(),"expiring protection must not keep pressing");
        // An unrelated actor in the same window is not protected.
        let mut f=single_pair_snapshot(contact(90,10,10),6,Incoming::Direct(ring(15)));
        f.front.as_mut().unwrap().units[0].hp=400;
        next(&mut f,199);
        let mut r=Runtime::new(1,1,1);
        r.test_push_protection_window(ProtectionWindow{center:Post{cell:cell(7,10),xy:(7,10)},
            radius:3,actors:vec![99],launched:100,until:400});
        let mut s=Sink::default();
        assert_ne!(r.advance(&f,&mut s),Report::Submitted);
        assert!(s.orders.is_empty());
    }
    #[test]
    fn march_self_defence_window_preserves_and_restores_non_retreat_combat_move(){
        let (mut f,mut r)=march_fixture(Maneuver::Close,true,true);
        let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),1);
        assert!(matches!(s.orders[0],Order::Engage{victim,..} if victim.contact.target==90));
        assert!(r.director.engagement.march_resume.contains_key(&actor(20)));
        // Confirm the temporary self-defence Engage: no duplicate order or kite.
        march_tick(&mut f,31);
        march_native(&mut f,Mission::Attack,90,0);
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        assert_eq!(s.orders.len(),1);
        march_tick(&mut f,61);
        assert_ne!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),1);
        // Window expiry restores the exact original CombatMove post/victim/style.
        march_tick(&mut f,131);
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),2);
        assert!(matches!(s.orders[1],Order::CombatMove{style:Maneuver::Close,victim,post,..}
            if victim.contact.target==90&&post==march_post()));
        assert!(!r.director.engagement.march_resume.contains_key(&actor(20)));
        // Confirmed restored move and cooldown prevent immediate re-entry.
        march_tick(&mut f,141);
        march_native(&mut f,Mission::Move,0,march_post().cell.0);
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        assert_eq!(s.orders.len(),2);
        march_tick(&mut f,151);
        assert_ne!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),2,"March cooldown must block immediate re-entry");
        // Cooldown ends at 191; a still-threatening pair can start a new bounded window.
        march_tick(&mut f,191);
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),3);
        assert!(matches!(s.orders[2],Order::Engage{victim,..} if victim.contact.target==90));
    }
    #[test]
    fn march_does_not_interrupt_retreat_unconfirmed_unthreatened_or_foreign_tasks(){
        for (style,confirmed,threatened) in [
            (Maneuver::Retreat,true,true),
            (Maneuver::Close,false,true),
            (Maneuver::Close,true,false),
        ]{
            let (f,mut r)=march_fixture(style,confirmed,threatened);
            let mut s=Sink::default();
            assert_ne!(r.advance(&f,&mut s),Report::Submitted,
                "style={style:?} confirmed={confirmed} threatened={threatened}");
            assert!(s.orders.is_empty(),
                "non-March case must not issue an order style={style:?} confirmed={confirmed} threatened={threatened}");
            assert!(r.director.engagement.march_resume.is_empty());
        }
        // A foreign/unmanaged L2 holder is never redirected into March.
        let (f,mut r)=march_fixture(Maneuver::Close,true,true);
        r.director.engagement.active.clear();
        let mut s=Sink::default();
        assert_ne!(r.advance(&f,&mut s),Report::Submitted);
        assert!(s.orders.is_empty());
        assert!(r.director.engagement.march_resume.is_empty());
    }
    #[test]
    fn march_refused_start_keeps_original_combat_move_and_restores_after_cooldown(){
        let (mut f,mut r)=march_fixture(Maneuver::Close,true,true);
        let original=r.l2.holder(&Resource::Actor(actor(20))).expect("old CombatMove lease");
        let mut s=Sink{orders:vec![],reject:true};
        assert_eq!(r.advance(&f,&mut s),Report::Waiting);
        assert_eq!(s.orders.len(),1);
        assert!(matches!(s.orders[0],Order::Engage{victim,..} if victim.contact.target==90));
        // W15 atomic rollback: the failed temporary Engage replacement restores
        // the exact old CombatMove task/lease and owner active lease; the March
        // failure intent retains the preserved original intent for later bounded
        // restoration but never publishes a duplicate order while old is active.
        assert_eq!(r.l2.holder(&Resource::Actor(actor(20))),Some(original));
        assert!(r.l2.task(original).is_some_and(|t|t.state.active()));
        assert!(r.director.engagement.active.contains_key(&actor(20)));
        assert_eq!(r.director.engagement.active.get(&actor(20)).map(|l|l.task),Some(original));
        assert!(r.director.engagement.march_resume.contains_key(&actor(20)));
        s.reject=false;
        march_tick(&mut f,101); // W15 fail-hold expires at +90; old task stays authoritative
        let _=r.advance(&f,&mut s);
        assert_eq!(s.orders.len(),1,"no duplicate replacement while restored old lease is active");
        assert_eq!(r.l2.holder(&Resource::Actor(actor(20))),Some(original));
        assert!(r.l2.task(original).is_some_and(|t|t.state.active()));
    }

    #[test]
    fn march_refused_restoration_retains_original_intent_and_retries_after_cooldown(){
        let (mut f,mut r)=march_fixture(Maneuver::Close,true,true);
        let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        march_tick(&mut f,31);
        march_native(&mut f,Mission::Attack,90,0);
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        s.reject=true;
        march_tick(&mut f,131);
        assert_eq!(r.advance(&f,&mut s),Report::Waiting);
        assert_eq!(s.orders.len(),2);
        assert!(matches!(s.orders[1],Order::CombatMove{..}));
        assert!(r.director.engagement.march_resume.contains_key(&actor(20)));
        s.reject=false;
        march_tick(&mut f,225); // W15 failed-commit fail-hold (131+90=221) has expired
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),3);
        assert!(matches!(s.orders[2],Order::CombatMove{style:Maneuver::Close,victim,post,..}
            if victim.contact.target==90&&post==march_post()));
        assert!(!r.director.engagement.march_resume.contains_key(&actor(20)));
    }
    #[test]
    fn march_restore_hint_expires_when_original_post_is_no_longer_available(){
        let (mut f,mut r)=march_fixture(Maneuver::Close,true,true);
        let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        march_tick(&mut f,31);
        march_native(&mut f,Mission::Attack,90,0);
        assert_eq!(r.advance(&f,&mut s),Report::Observed);
        march_tick(&mut f,131);
        f.front.as_mut().unwrap().units[0].tactical.as_mut().unwrap().posts.clear();
        assert_ne!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),1);
        assert!(r.director.engagement.march_resume.contains_key(&actor(20)));
        // Started at 1: deadline = 1 + 120 + MOVE_DEADLINE(360) = 481.
        march_tick(&mut f,500);
        let _=r.advance(&f,&mut s);
        assert!(r.director.engagement.march_resume.is_empty());
    }
    #[test]
    fn worker_engagement_timeout_retires_scope_and_clears_local_continuations(){
        let who=actor(20);
        let order=Order::Engage{ty:70,at:cell(7,10),victim:victim(contact(90,10,10))};
        let auth=Authority{epoch:1,allowed:[(who,Domain::Forces)].into()};
        let mut r=Runtime::new(1,1,1);
        let task=r.l2.assign(TaskSpec{actor:who,domain:Domain::Forces,goal:order,claims:vec![],
            deadline:1000,no_progress_limit:1000},&auth,10).unwrap();
        let revision=r.l2.task(task).unwrap().revision;
        let ticket=NativeTicket{owner:5,key:10u64<<32};
        assert_eq!(r.gateway.submit_guarded(CommandScope::Infantry,&r.l2,&auth,10,
            Proposal{task,revision,actor:who,domain:Domain::Forces,action:order},
            &mut TicketSink(ticket)),Submit::Submitted);
        let mut lease=Lease::test(order);
        lease.attach(who,70,task,revision,9);
        let post=Post{cell:cell(9,10),xy:(9,10)};
        {
            let st=&mut r.director.engagement;
            st.active.insert(who,lease);
            st.unverified.insert(who);
            st.recovery.insert(who,Recovery{lease,until:500});
            st.evac_resume.insert(who,EvacResume{ty:70,order,until:500,at:post});
            st.march_resume.insert(who,MarchResume{ty:70,order,post,defend:90,until:500,deadline:900});
            st.march_cooldown.insert(who,500);
            st.strike.insert(who,StrikeProgress::new(10,(7,10),Some(0),None));
            st.weapon_cycle.insert(who,(Some(true),0));
            st.resting.insert(who);
        }
        retire_engagement_worker(&mut r.gateway,&mut r.l2,&mut r.director.engagement,who,lease,100);
        assert!(!r.gateway.pending(CommandScope::Infantry),"retire releases shared Infantry scope");
        assert!(r.gateway.last(who).is_none(),"late receipts cannot revive the retired attempt");
        assert!(r.l2.task(task).is_none_or(|t|!t.state.active()));
        let st=&r.director.engagement;
        assert!(st.active.is_empty());
        assert!(st.unverified.is_empty());
        assert!(st.recovery.is_empty());
        assert!(st.evac_resume.is_empty());
        assert!(st.march_resume.is_empty());
        assert!(!st.march_cooldown.contains_key(&who));
        assert!(st.strike.is_empty());
        assert!(st.weapon_cycle.is_empty());
        assert!(!st.resting.contains(&who));
        assert_eq!(st.cooldown.get(&who),Some(&160));
    }
    #[test]
    fn projected_invulnerable_pair_without_answer_blocks_attack_resume_but_allows_retreat(){
        let c=contact(90,10,10);
        let mut pair=Pair{engaged_by_target:false,victim:victim(c),hp:200,
            answer:None,incoming:Incoming::None,shooting_me:false};
        for style in [Maneuver::Close,Maneuver::Kite,
            Maneuver::Muster{anchor:(4,10)},
            Maneuver::Support{screen:actor(21),at:cell(9,10)}]{
            assert!(!pair_answer_permits_maneuver(style,&pair),"{style:?}");
        }
        assert!(pair_answer_permits_maneuver(Maneuver::Retreat,&pair));
        pair.answer=Some(ring(6));
        for style in [Maneuver::Close,Maneuver::Kite,
            Maneuver::Muster{anchor:(4,10)},
            Maneuver::Support{screen:actor(21),at:cell(9,10)},
            Maneuver::Retreat]{
            assert!(pair_answer_permits_maneuver(style,&pair),"{style:?}");
        }
    }
    fn lib_marker(immune:Option<bool>)->Pair{
        let code=match immune{Some(true)=>1,Some(false)=>0,None=>-1};
        Pair{engaged_by_target:false,victim:Victim{contact:Contact{target:0,ty:LIBERATION_PAIR_TAG,
            hp:code,cell:CellKey(0),xy:(0,0),building:false},ty:LIBERATION_PAIR_TAG},
            hp:0,answer:None,incoming:Incoming::None,shooting_me:false}
    }
    fn lib_pair(victim:i64,controller:i64,reach:Option<i32>)->Pair{
        Pair{engaged_by_target:false,victim:Victim{contact:Contact{target:victim,
            ty:LIBERATION_PAIR_TAG,hp:reach.map_or(-1,i64::from),
            cell:CellKey(controller),xy:(0,0),building:false},ty:LIBERATION_PAIR_TAG},
            hp:0,answer:None,incoming:Incoming::None,shooting_me:false}
    }
    fn liberation_snapshot(now:u64,victim_answer:Option<Ring>,controller_answer:Option<Ring>,
        marker:bool,include_pair:bool,immune:Option<bool>,reach:Option<i32>)->HostSnapshot{
        let vic=contact(30,10,10);
        let ctrl=contact(40,15,10);
        let assets:Vec<_>=[Role::Yard,Role::Building(Item::Power),Role::Building(Item::Refinery)]
            .into_iter().enumerate().map(|(i,role)|Asset{id:actor(i as i64+1),ty:i as i64+1,
                role,cell:cell(1,10),ready:true,radar:false}).collect();
        let mut pairs=vec![
            Pair{engaged_by_target:false,victim:victim(vic),hp:vic.hp,answer:victim_answer,
                incoming:Incoming::None,shooting_me:false},
            Pair{engaged_by_target:false,victim:victim(ctrl),hp:ctrl.hp,answer:controller_answer,
                incoming:Incoming::None,shooting_me:false},
        ];
        if marker{pairs.push(lib_marker(immune));}
        if include_pair{pairs.push(lib_pair(30,40,reach));}
        let u=Unit{id:actor(20),ty:70,xy:(7,10),cell:cell(7,10),idle:true,firing:false,
            target:None,hp:500,interruptible:true,posts:vec![],native:Some(idle()),
            tactical:Some(Slice{observed_at:now,origin:cell(7,10),single_weapon:true,
                hazards_complete:true,extra_threats:vec![],pairs,posts:vec![]})};
        let own_handles=assets.iter().map(|a|a.id.native).chain([u.id.native]).collect();
        let own_types:Vec<_>=assets.iter().map(|a|(a.id,a.ty)).chain([(u.id,u.ty)]).collect();
        let auth=Authority{epoch:1,allowed:assets.iter().map(|a|(a.id,Domain::Production))
            .chain([(u.id,Domain::Forces)]).collect()};
        let mut aux=crate::ra2::runtime::aux_production::Frame::default();
        aux.ground_ops=Some(complete_ground(now));
        HostSnapshot{native_production:None,
            stamp:snapshot::SnapshotStamp{tick:now,revision:now,host_generation:Fact::Unknown},
            own_handles,own_pages:1,own_types,auxiliary:AuxiliaryLines::default(),
            native_land:None,defense:Default::default(),aux_production:aux,
            autonomous:true,power:Some(100),now,auth,assets,offers:vec![],cash:0,
            line:Line::Empty,site:None,district:None,
            front:Some(Front{points:vec![],units:vec![u],bases:vec![(1,10)],
                contacts:vec![vic,ctrl],complete:true,scout_seen:vec![]})}
    }
    #[test]
    fn liberation_window_is_stable_once_and_retries_after_expiry(){
        let mut w=BTreeMap::new();let mut r=BTreeMap::new();
        let p=[LiberationPair{victim:30,controller:40,control_reach:Some(5)}];
        open_liberation_window(&mut w,30,40,100);
        open_liberation_window(&mut w,30,40,200);
        assert_eq!(w.get(&30),Some(&(40,310)));
        advance_liberation_windows(&mut w,&mut r,&p,200);
        assert_eq!(w.get(&30),Some(&(40,310)));
        advance_liberation_windows(&mut w,&mut r,&p,310);
        assert!(w.is_empty());
        assert_eq!(r.get(&30),Some(&760));
        advance_liberation_windows(&mut w,&mut r,&p,400);
        assert!(w.is_empty());
        advance_liberation_windows(&mut w,&mut r,&p,760);
        assert_eq!(w.get(&30),Some(&(40,970)));
        assert!(!r.contains_key(&30));
    }
    #[test]
    fn liberation_window_retries_after_disappearance_and_controller_change(){
        let mut w=BTreeMap::new();let mut r=BTreeMap::new();
        let a=[LiberationPair{victim:30,controller:40,control_reach:Some(5)}];
        open_liberation_window(&mut w,30,40,15);
        advance_liberation_windows(&mut w,&mut r,&[],30);
        assert!(w.is_empty());
        assert_eq!(r.get(&30),Some(&480));
        advance_liberation_windows(&mut w,&mut r,&a,100);
        assert!(w.is_empty());
        let b=[LiberationPair{victim:30,controller:41,control_reach:Some(5)}];
        advance_liberation_windows(&mut w,&mut r,&b,200);
        assert!(w.is_empty());
        advance_liberation_windows(&mut w,&mut r,&b,480);
        assert_eq!(w.get(&30),Some(&(41,690)));
        let c=[LiberationPair{victim:30,controller:42,control_reach:Some(5)}];
        advance_liberation_windows(&mut w,&mut r,&c,500);
        assert!(w.is_empty());
        assert_eq!(r.get(&30),Some(&950));
    }
    #[test]
    fn liberation_preference_matches_native_truth_table(){
        assert!(prefer_liberation(true,false,false));
        assert!(!prefer_liberation(true,false,true));
        assert!(prefer_liberation(false,true,false));
        assert!(prefer_liberation(false,true,true));
        assert!(!prefer_liberation(false,false,false));
    }
    #[test]
    fn controller_review_batch_rotates_both_priority_classes(){
        let mut contacts:Vec<_>=(0..20).map(|id|(id>=10,0,id)).collect();
        let first=controller_review_batch(&mut contacts,0);
        contacts.sort_unstable();
        let second=controller_review_batch(&mut contacts,1);
        assert_eq!(first.len(),12);
        assert_eq!(second.len(),12);
        assert!(second.iter().any(|v|v.2==9));
        assert!(second.iter().any(|v|v.2>=14));
        assert!(first.iter().chain(second.iter()).any(|v|!v.0));
        assert!(first.iter().chain(second.iter()).any(|v|v.0));
    }
    #[test]
    fn liberation_attack_gates_are_conservative_and_invulnerable_excluded(){
        assert!(!liberation_health_ok(449,true));
        assert!(!liberation_health_ok(450,false));
        assert!(liberation_health_ok(450,true));
        assert!(liberation_health_ok(700,false));
        assert!(liberation_distance_ok(24,false));
        assert!(!liberation_distance_ok(25,false));
        assert!(liberation_distance_ok(25,true));
        assert!(liberation_distance_ok(100,true));
        assert!(liberation_psychic_safe(Some(true),None,1));
        assert!(liberation_psychic_safe(Some(true),Some(10),1));
        assert!(!liberation_psychic_safe(Some(false),Some(5),6));
        assert!(liberation_psychic_safe(Some(false),Some(5),7));
        assert!(liberation_psychic_safe(Some(false),Some(0),1));
        assert!(!liberation_psychic_safe(Some(false),None,100));
        assert!(!liberation_psychic_safe(None,Some(5),100));
        let c=contact(40,15,10);
        let mut p=Pair{engaged_by_target:false,victim:victim(c),hp:c.hp,answer:Some(ring(9)),
            incoming:Incoming::None,shooting_me:false};
        assert!(liberation_pair_attackable(&p));
        p.answer=None;
        assert!(!liberation_pair_attackable(&p));
    }
    #[test]
    fn liberation_channel_requires_current_complete_marker_and_valid_pairs(){
        let c1=contact(30,10,10);let c2=contact(40,15,10);
        let mk=|observed:u64,pairs:Vec<Pair>|Front{points:vec![],bases:vec![],contacts:vec![c1,c2],
            complete:true,scout_seen:vec![],units:vec![Unit{id:actor(20),ty:70,xy:(7,10),
                cell:cell(7,10),idle:true,firing:false,target:None,hp:500,interruptible:true,
                posts:vec![],native:Some(idle()),tactical:Some(Slice{observed_at:observed,
                    origin:cell(7,10),single_weapon:true,hazards_complete:true,
                    extra_threats:vec![],pairs,posts:vec![]})}]};
        let front=mk(15,vec![lib_marker(Some(false)),lib_pair(30,40,Some(5))]);
        let (present,pairs,immune)=collect_liberation_channel(&front,15);
        assert!(present);
        assert_eq!(pairs,vec![LiberationPair{victim:30,controller:40,control_reach:Some(5)}]);
        assert_eq!(immune.get(&actor(20)),Some(&Some(false)));
        assert!(!collect_liberation_channel(&front,16).0);
        assert!(!collect_liberation_channel(&mk(15,vec![lib_pair(30,40,Some(5))]),15).0);
        let mut bad=lib_pair(30,40,Some(5));bad.answer=Some(ring(9));
        assert!(parse_liberation_pair(&bad).is_none());
        assert!(parse_liberation_pair(&lib_pair(30,30,Some(5))).is_none());
        assert_eq!(parse_liberation_marker(&lib_marker(None)),Some(None));
        let (present,pairs,_)=collect_liberation_channel(&mk(15,vec![lib_marker(Some(true)),bad]),15);
        assert!(present&&pairs.is_empty());
    }
    #[test]
    fn liberation_attacks_visible_controller_once_and_windows_stay_stable(){
        let mut f=liberation_snapshot(15,None,Some(ring(9)),true,true,Some(false),Some(5));
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert!(matches!(s.orders.as_slice(),[Order::Engage{victim,..}] if victim.contact.target==40));
        assert_eq!(r.director.engagement.liberation_window.get(&30),Some(&(40,225)));
        next(&mut f,15);
        r.advance(&f,&mut s);
        assert_eq!(s.orders.len(),1);
        assert_eq!(r.director.engagement.liberation_window.get(&30),Some(&(40,225)));
        // Expire/disappear: marker-only full channel removes window and installs retry.
        let exp=liberation_snapshot(225,None,None,true,false,Some(false),Some(5));
        r.advance(&exp,&mut s);
        assert!(r.director.engagement.liberation_window.is_empty());
        assert_eq!(r.director.engagement.liberation_retry.get(&30),Some(&675));
    }
    #[test]
    fn invulnerable_or_unknown_controller_pair_is_not_attacked(){
        let f=liberation_snapshot(15,None,None,true,true,Some(false),Some(5));
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        r.advance(&f,&mut s);
        assert!(s.orders.is_empty());
        assert_eq!(r.director.engagement.liberation_window.get(&30),Some(&(40,225)));
    }
    #[test]
    fn liberation_does_not_resubmit_while_controller_already_native_attacked(){
        let mut f=liberation_snapshot(15,None,Some(ring(9)),true,true,Some(false),Some(5));
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        f.front.as_mut().unwrap().units[0].native=Some(NativeIntent{mission:Mission::Attack,target:40,
            destination:0,weapon_ready:Some(true),target_in_range:Some(true),can_fire:Some(true)});
        r.advance(&f,&mut s);
        assert!(s.orders.is_empty());
    }
    #[test]
    fn liberation_review_api_exposes_exact_window_retry_recent_and_controller_priority(){
        let mut f=liberation_snapshot(15,None,Some(ring(9)),true,true,Some(false),Some(5));
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        // Read-only target API before the collect frame: actor 20 has a ready
        // controller pair; controller 40 is rescue priority, victim 30 is not.
        let front=f.front.as_ref().unwrap();
        assert_eq!(r.director.liberation_controller_target(front,15,actor(20)),Some(40));
        assert!(r.director.controller_is_rescue_priority(front,15,40));
        assert!(!r.director.controller_is_rescue_priority(front,15,30));
        assert!(!r.director.controller_is_rescue_priority(front,16,40));
        assert_eq!(r.director.liberation_controller_target(front,16,actor(20)),None);
        // Exact window is absent before prepare: pair presence alone is not.
        let no_window=r.director.liberation_review_facts(front,15);
        assert!(no_window.present&&no_window.active);
        assert_eq!(no_window.pairs,vec![(30,40,Some(5))]);
        assert!(no_window.window.is_empty());
        assert!(!no_window.in_window(30,40,15));
        assert!(r.director.liberation_protect_controlled_friend(front,15,actor(20),30));
        assert!(r.director.liberation_review_allows(front,15,actor(20),40));
        assert!(r.director.liberation_review_allows(front,15,actor(20),50));
        // Controller-ready alone protects even without a window (actor 20);
        // without ready controller or window, a raw pair does not block
        // (actor 99 has no projected unit/ready pair).
        assert!(r.director.liberation_protect_controlled_friend(front,15,actor(20),30));
        assert!(!r.director.liberation_protect_controlled_friend(front,15,actor(99),30));
        let unready=liberation_snapshot(15,None,None,true,true,Some(false),Some(5));
        let uf=unready.front.as_ref().unwrap();
        assert!(!r.director.liberation_protect_controlled_friend(uf,15,actor(20),30));
        assert!(r.director.liberation_review_allows(uf,15,actor(20),30));
        // Real collect opens exact window/retry/recent and emits controller.
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert!(matches!(s.orders.as_slice(),[Order::Engage{victim,..}] if victim.contact.target==40));
        let facts=r.director.liberation_review_facts(f.front.as_ref().unwrap(),15);
        assert_eq!(facts.window.get(&30),Some(&(40,225)));
        assert!(facts.retry.is_empty());
        assert_eq!(facts.recent.get(&40),Some(&(Some(5),915)));
        assert!(facts.in_window(30,40,15));
        assert!(!facts.in_window(30,40,225));
        let live=r.director.liberation_state_at(15);
        assert!(live.in_window(30,40,15)&&live.retry.is_empty());
        assert!(r.director.liberation_state_at(225).window.is_empty());
        assert_eq!(r.director.liberation_state_at(225).recent.get(&40),Some(&(Some(5),915)));
        // Controller already under active Engage is not re-targeted.
        assert_eq!(r.director.liberation_controller_target(f.front.as_ref().unwrap(),15,actor(20)),None);
        // Disappearance installs retry and clears the exact window.
        let exp=liberation_snapshot(225,None,None,true,false,Some(false),Some(5));
        r.advance(&exp,&mut s);
        let ef=exp.front.as_ref().unwrap();
        let facts=r.director.liberation_review_facts(ef,225);
        assert!(facts.window.is_empty());
        assert_eq!(facts.retry.get(&30),Some(&675));
        assert!(facts.retry_active(30,225)&&!facts.retry_active(30,675));
        assert!(facts.pairs.is_empty());
        assert!(!r.director.liberation_protect_controlled_friend(ef,225,actor(20),30));
    }
    #[test]
    fn liberation_protect_controlled_friend_truth_table_self_defence_and_window_controller(){
        let mut r=Runtime::new(1,1,1);
        // A current pair alone is not a rescue window.
        let open=liberation_snapshot(15,None,None,true,true,Some(false),Some(5));
        let of=open.front.as_ref().unwrap();
        assert!(!r.director.liberation_protect_controlled_friend(of,15,actor(20),30));
        assert!(r.director.liberation_review_allows(of,15,actor(20),30));
        // Victim 30 is a public Front unit for self-defence witness only; it
        // is not in own_handles/auth so the planner ignores it as own actor.
        let selfdef=with_self_defence_victim(liberation_snapshot(15,None,None,true,true,Some(false),Some(5)));
        let sf=selfdef.front.as_ref().unwrap();
        assert!(!r.director.liberation_protect_controlled_friend(sf,15,actor(20),30));
        assert!(r.director.liberation_review_allows(sf,15,actor(20),30));
        // Real collect opens exact window.
        let mut s=Sink::default();
        r.advance(&open,&mut s);
        assert_eq!(r.director.engagement.liberation_window.get(&30),Some(&(40,225)));
        // In-window self-defence with unready controller: native truth table
        // prefer_liberation(true,false,true)=false -> self-defence allowed.
        assert!(!r.director.liberation_protect_controlled_friend(sf,15,actor(20),30));
        assert!(r.director.liberation_review_allows(sf,15,actor(20),30));
        // Controller ready makes prefer_liberation true even under
        // self-defence -> block victim attack to prefer the controller.
        let ready=with_self_defence_victim(liberation_snapshot(15,None,Some(ring(9)),true,true,Some(false),Some(5)));
        let rf=ready.front.as_ref().unwrap();
        assert!(r.director.liberation_protect_controlled_friend(rf,15,actor(20),30));
        assert!(!r.director.liberation_review_allows(rf,15,actor(20),30));
        // Stale window controller mismatch is not an active rescue window.
        r.director.engagement.liberation_window.insert(30,(41,225));
        assert!(!r.director.liberation_protect_controlled_friend(sf,15,actor(20),30));
        // Window expiry at now=end is inactive without treating pair alone.
        r.director.engagement.liberation_window.insert(30,(40,225));
        assert!(!r.director.liberation_protect_controlled_friend(sf,225,actor(20),30));
        // Without self-defence or ready controller, a pair outside a window permits.
        r.director.engagement.liberation_window.clear();
        assert!(!r.director.liberation_protect_controlled_friend(of,15,actor(20),30));
        // Active window still protects a non-self-defending victim.
        r.director.engagement.liberation_window.insert(30,(40,225));
        assert!(r.director.liberation_protect_controlled_friend(of,15,actor(20),30));
    }
    #[test]
    fn liberation_controller_priority_is_guaranteed_before_ordinary_collect_target(){
        let mut f=liberation_snapshot(15,None,Some(ring(9)),true,true,Some(false),Some(5));
        let ordinary_contact=contact(50,9,10);
        let ordinary_pair=Pair{engaged_by_target:false,victim:victim(ordinary_contact),
            hp:ordinary_contact.hp,answer:Some(ring(6)),incoming:Incoming::None,shooting_me:false};
        let mut ordinary_unit=review_unit(actor(21),71,(8,10));
        ordinary_unit.native=Some(idle());
        ordinary_unit.tactical=Some(Slice{observed_at:15,origin:cell(8,10),single_weapon:true,
            hazards_complete:true,extra_threats:vec![],pairs:vec![ordinary_pair],posts:vec![]});
        f.own_handles.push(21);f.own_types.push((actor(21),71));
        f.auth.allowed.insert((actor(21),Domain::Forces));
        {
            let front=f.front.as_mut().unwrap();
            front.contacts.push(ordinary_contact);
            front.units.push(ordinary_unit);
        }
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        {
            let front=f.front.as_ref().unwrap();
            assert_eq!(r.director.liberation_controller_target(front,15,actor(20)),Some(40));
            assert_eq!(r.director.liberation_controller_target(front,15,actor(21)),None);
            assert!(r.director.controller_is_rescue_priority(front,15,40));
            assert!(!r.director.controller_is_rescue_priority(front,15,50));
        }
        assert_eq!(r.advance(&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),1,"only the first collected proposal commits");
        assert!(matches!(s.orders.as_slice(),[Order::Engage{victim,..}] if victim.contact.target==40),
            "controller rescue proposal (priority 2) must beat ordinary local engagement (priority 3)");
        assert!(!s.orders.iter().any(|o|matches!(o,Order::Engage{victim,..} if victim.contact.target==50)));
    }

}

#[cfg(test)]
mod special_engine_tests{
    use super::*;
    use crate::ra2::CellKey;
    use crate::ra2::runtime::ground_ops::{
        Frame as GroundFrame,SpecialAction,SpecialController,SpecialCounter,SpecialCrush,
        SpecialFrame,SpecialPost,SpecialResponseState,SpecialUnit};
    use crate::ra2::runtime::{AuxiliaryLines,Line,front::{Contact,Front,Unit,rotation::Post,tactical::{Incoming,Maneuver,Mission,NativeIntent,Pair,Ring,Slice,Victim}}};
    fn aid(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:1}}
    fn cell(x:u16,y:u16)->CellKey{CellKey(1+i64::from(x)+512*i64::from(y))}
    fn post(x:u16,y:u16)->Post{Post{cell:cell(x,y),xy:(x,y)}}
    fn target(n:i64,x:u16,y:u16)->Contact{Contact{target:n,ty:900+n,hp:200,cell:cell(x,y),xy:(x,y),building:false}}
    fn victim(c:Contact)->Victim{Victim{contact:c,ty:c.ty}}
    fn ring(cells:i32)->Ring{Ring{minimum:0,maximum:cells*256,volley:50_000,rate90:50_000}}
    fn idle()->NativeIntent{NativeIntent{mission:Mission::Idle,target:0,destination:0,
        weapon_ready:Some(true),target_in_range:None,can_fire:None}}
    fn attack(t:i64)->NativeIntent{NativeIntent{mission:Mission::Attack,target:t,destination:0,
        weapon_ready:Some(true),target_in_range:Some(true),can_fire:Some(true)}}
    fn unit_at(x:u16,y:u16,native:NativeIntent,pairs:Vec<Pair>)->Unit{
        Unit{id:aid(20),ty:70,xy:(x,y),cell:cell(x,y),idle:native.mission==Mission::Idle,
            firing:false,target:None,hp:1000,interruptible:true,posts:vec![],native:Some(native),
            tactical:Some(Slice{observed_at:1,origin:cell(x,y),single_weapon:true,
                hazards_complete:true,extra_threats:vec![],pairs,posts:vec![]})}
    }
    fn pair(c:Contact,answer:i32)->Pair{Pair{engaged_by_target:false,victim:victim(c),hp:c.hp,
        answer:Some(ring(answer)),incoming:Incoming::None,shooting_me:false}}
    fn special_post(x:u16,y:u16)->SpecialPost{SpecialPost{post:post(x,y),
        reachable:Fact::Known(true),safe_destination:Fact::Known(true)}}
    fn controller(x:u16,y:u16,reach:u16)->SpecialController{SpecialController{raw:90,ty:990,
        at:post(x,y),reach:Fact::Known(reach),operational:Fact::Known(true),mobile_target:true,
        invulnerable:Fact::Known(false),controlled_friend:Fact::Known(false)}}
    fn special_unit(x:u16,y:u16)->SpecialUnit{SpecialUnit{actor:aid(20),ty:70,at:post(x,y),
        controllable:Fact::Known(true),immune:Fact::Known(false),deployed:Fact::Known(false),
        mission:Fact::Known(0),target:Fact::Known(0),destination:Fact::Known(0),
        emergency_interrupt:Fact::Known(true),can_crush:Fact::Known(false),
        posts:vec![],stationary_counter:vec![],crush:vec![]}}
    fn special_frame(now:Tick,controllers:Vec<SpecialController>,unit:SpecialUnit)->SpecialFrame{
        SpecialFrame{at:now,complete:true,controllers,units:vec![unit]}}
    fn host(now:u64,mut unit:Unit,contacts:Vec<Contact>,special:Option<SpecialFrame>)->HostSnapshot{
        if let Some(s)=unit.tactical.as_mut(){s.observed_at=now;}
        let own_types=vec![(aid(20),70)];
        let auth=Authority{epoch:1,allowed:std::collections::BTreeSet::from([(aid(20),Domain::Forces)])};
        let mut aux=crate::ra2::runtime::aux_production::Frame::default();
        aux.ground_ops=Some(GroundFrame{at:now,scene:true,special,
            strikes_checked:true,strikes_complete:true,projectile_catalog_complete:Some(true),
            incoming_coverage:Some(BTreeMap::from([(aid(20),
                crate::ra2::runtime::ground_ops::IncomingTargetCoverage{ty:70,
                    state:crate::ra2::runtime::ground_ops::IncomingCoverage::Empty})])),
            ..Default::default()});
        HostSnapshot{native_production:None,
            stamp:snapshot::SnapshotStamp{tick:now,revision:1,host_generation:Fact::Unknown},
            own_handles:vec![20],own_pages:1,own_types,auxiliary:AuxiliaryLines::default(),
            native_land:None,defense:Default::default(),aux_production:aux,autonomous:true,
            power:Some(100),now,auth,assets:vec![],offers:vec![],cash:0,line:Line::Empty,
            site:None,district:None,front:Some(Front{points:vec![],bases:vec![(1,10)],
                units:vec![unit],contacts,complete:true,scout_seen:vec![]})}
    }
    #[derive(Default)]struct Sink{orders:Vec<Order>,reject:bool}
    impl CommandSink<Order> for Sink{fn submit(&mut self,_:ActorId,o:&Order)->bool{
        self.orders.push(*o);!self.reject}}
    fn round(r:&mut Runtime,f:&HostSnapshot,s:&mut Sink)->Report{
        assert!(r.w15_begin_frame(f).is_ok());
        let front=f.front.as_ref().unwrap();
        let _=r.respond_bot(f,front,true,s);
        let c=r.w15_commit_main(f,s);
        if c==Report::Submitted{c}else{Report::Waiting}
    }
    fn with_now(mut f:HostSnapshot,now:u64)->HostSnapshot{
        f.now=now;f.stamp.tick=now;f.stamp.revision=now;
        if let Some(u)=f.front.as_mut().unwrap().units.first_mut(){
            if let Some(s)=u.tactical.as_mut(){s.observed_at=now;}}
        if let Some(g)=f.aux_production.ground_ops.as_mut(){
            g.at=now;if let Some(sp)=g.special.as_mut(){sp.at=now;}}
        f
    }
    fn counter_fixture(now:u64,can_hurt:Fact<bool>,complete:bool)->HostSnapshot{
        let c=target(90,10,10);
        let u=unit_at(16,10,idle(),vec![pair(c,7)]);
        let mut su=special_unit(16,10);
        su.stationary_counter.push(SpecialCounter{controller:90,ready:Fact::Known(true),
            can_hurt,can_fire:Fact::Known(true),direct_reach:Fact::Known(7),
            output_positive:Fact::Known(true)});
        let mut sp=special_frame(now,vec![controller(10,10,5)],su);sp.complete=complete;
        host(now,u,vec![c],Some(sp))
    }
    fn escape_fixture(now:u64)->HostSnapshot{
        let c=target(90,10,10);let extra=target(91,12,10);
        let u=unit_at(15,10,idle(),vec![pair(extra,7)]);
        let mut su=special_unit(15,10);
        su.posts=vec![special_post(21,10),special_post(23,10),special_post(25,10)];
        let sp=special_frame(now,vec![controller(10,10,5)],su);
        host(now,u,vec![c,extra],Some(sp))
    }
    #[test]
    fn special_counter_is_high_priority_collect_only_and_never_duplicates(){
        let f=counter_fixture(1,Fact::Known(true),true);
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.respond_bot(&f,f.front.as_ref().unwrap(),true,&mut s),Report::Waiting);
        assert!(s.orders.is_empty(),"collect must not call Host sink");
        assert!(r.l2.holder(&Resource::Actor(aid(20))).is_none(),"collect must not assign L2");
        assert!(r.director.engagement.active.is_empty());
        assert_eq!(r.w15_commit_main(&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),1);
        assert!(matches!(s.orders[0],Order::Engage{victim,..} if victim.contact.target==90));
        assert!(r.director.engagement.special.attempts(aid(20))==0,"counter consumes no escape budget");
        // A subsequent frame with the exact Attack target active never duplicates.
        let c=target(90,10,10);let extra=target(91,12,10);
        let u=unit_at(16,10,attack(90),vec![pair(c,7),pair(extra,7)]);
        let mut su=special_unit(16,10);
        su.stationary_counter.push(SpecialCounter{controller:90,ready:Fact::Known(true),
            can_hurt:Fact::Known(true),can_fire:Fact::Known(true),direct_reach:Fact::Known(7),
            output_positive:Fact::Known(true)});
        let f2=with_now(host(2,u,vec![c,extra],Some(special_frame(2,vec![controller(10,10,5)],su))),2);
        let mut s2=Sink::default();
        assert_eq!(round(&mut r,&f2,&mut s2),Report::Waiting);
        assert!(s2.orders.is_empty(),"active controller Attack is not resubmitted");
    }
    fn danger_fixture(now:u64)->HostSnapshot{
        use crate::ra2::runtime::ground_ops::{Actor as GroundActor,DangerReview,Hazard,Intent as GroundIntent};
        let source=target(90,12,10);
        let extra=target(91,10,10);
        let u=unit_at(15,10,idle(),vec![pair(extra,7)]);
        let mut f=host(now,u,vec![source,extra],None);
        let actor=GroundActor{id:aid(20),ty:70,at:post(15,10),hp:1000,mission:GroundIntent::Guard,
            target:0,destination:0,moving:false,deployed:false,controllable:true,pose_capable:false,
            deploy_target:None,quiet:false,elite:false,irreplaceable:false};
        let danger=DangerReview{actor:aid(20),ty:70,origin:post(15,10),
            hazards:vec![Hazard{contact:source,radius:3,special:true}],
            posts:vec![post(18,10),post(18,9)]};
        f.aux_production.ground_ops=Some(GroundFrame{at:now,scene:true,actors:vec![actor],
            danger:vec![danger],strikes_checked:true,strikes_complete:true,
            projectile_catalog_complete:Some(true),
            incoming_coverage:Some(BTreeMap::from([(aid(20),
                crate::ra2::runtime::ground_ops::IncomingTargetCoverage{ty:70,
                    state:crate::ra2::runtime::ground_ops::IncomingCoverage::Empty})])),
            ..Default::default()});
        f
    }
    #[test]
    fn danger_review_escape_uses_shared_budget_and_holds_without_ordinary_feed(){
        let mut r=Runtime::new(1,1,1);
        let mut reject=Sink{orders:vec![],reject:true};
        assert_eq!(round(&mut r,&danger_fixture(1),&mut reject),Report::Waiting);
        assert_eq!(reject.orders.len(),1);
        assert!(matches!(reject.orders[0],Order::EvadeGround{source,post:escaped,..}
            if source.target==90&&escaped==post(18,10)));
        assert_eq!(r.director.engagement.special.attempts(aid(20)),1);
        assert_eq!(r.director.engagement.special.retry_at(aid(20)),Some(151));
        assert_eq!(r.director.engagement.special.escape_window_until(aid(20)),Some(91));
        assert!(r.director.engagement.special.active_until(aid(20)).is_none(),
            "DangerReview attempt is not a psychic continuation post");
        // Cooldown: danger still requires escape, budget blocks, and the actor
        // must not fall through to ordinary Engage on the visible extra target.
        let mut s2=Sink::default();
        assert_eq!(round(&mut r,&danger_fixture(100),&mut s2),Report::Waiting);
        assert!(s2.orders.is_empty(),"cooldown holds DangerReview actor");
        assert_eq!(r.director.engagement.special.attempts(aid(20)),1);
        // After cooldown the second attempt submits and consumes shared MAX2.
        let mut s3=Sink::default();
        assert_eq!(round(&mut r,&danger_fixture(151),&mut s3),Report::Submitted);
        assert_eq!(s3.orders.len(),1);
        let task=r.l2.holder(&Resource::Actor(aid(20))).expect("second escape task");
        assert_eq!(r.director.engagement.special.attempts(aid(20)),2);
        // MAX2 exhausted: no third escape and no ordinary feed even with a
        // ready visible target; the actor is held.
        r.l2.cancel(task);
        r.director.engagement.active.remove(&aid(20));
        r.director.engagement.cooldown.remove(&aid(20));
        let mut s4=Sink::default();
        assert_eq!(round(&mut r,&danger_fixture(1000),&mut s4),Report::Waiting);
        assert!(s4.orders.is_empty(),"shared MAX2 budget holds without feeding");
        assert_eq!(r.director.engagement.special.attempts(aid(20)),2);
        // Type rebound resets the old actor budget.
        r.director.engagement.special.sync_actor(aid(20),71);
        assert!(r.director.engagement.special.escape_budget_ready(aid(20),1000));
    }
    #[test]
    fn special_escape_budget_retries_different_post_then_holds_without_feeding(){
        let mut r=Runtime::new(1,1,1);let mut reject=Sink{orders:vec![],reject:true};
        assert_eq!(round(&mut r,&escape_fixture(1),&mut reject),Report::Waiting);
        assert_eq!(reject.orders.len(),1);
        assert!(matches!(reject.orders[0],Order::EvadeGround{source,post:escaped_post,..}
            if source.target==90&&escaped_post==post(21,10)));
        assert_eq!(r.l2.holder(&Resource::Actor(aid(20))),None);
        assert_eq!(r.director.engagement.special.attempts(aid(20)),1);
        assert!(r.director.engagement.special.active_until(aid(20)).is_none(),"failed attempt clears active");
        // Before retry cooldown no candidate; covered actor does not fall through to ordinary Engage.
        let mut s2=Sink::default();
        assert_eq!(round(&mut r,&escape_fixture(100),&mut s2),Report::Waiting);
        assert!(s2.orders.is_empty());
        // After cooldown the second attempt uses an untried escape post.
        let mut s3=Sink::default();
        assert_eq!(round(&mut r,&escape_fixture(151),&mut s3),Report::Submitted);
        assert_eq!(s3.orders.len(),1);
        assert!(matches!(s3.orders[0],Order::EvadeGround{post:escaped_post,..} if escaped_post==post(23,10)));
        assert_eq!(r.director.engagement.special.attempts(aid(20)),2);
        // Budget exhausted: even after all cooldowns, no third escape and no ordinary feed.
        let mut s4=Sink::default();
        assert_eq!(round(&mut r,&escape_fixture(500),&mut s4),Report::Waiting);
        assert!(s4.orders.is_empty(),"MAX_ESCAPES=2 bounds further escapes");
        assert_eq!(r.director.engagement.special.attempts(aid(20)),2);
    }
    #[test]
    fn special_escape_submitted_tracks_active_without_duplicate_and_recovers_on_revocation(){
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(round(&mut r,&escape_fixture(1),&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),1);
        assert!(matches!(s.orders[0],Order::EvadeGround{source,post:escaped_post,..}
            if source.target==90&&escaped_post==post(21,10)));
        let task=r.l2.holder(&Resource::Actor(aid(20))).expect("escape task");
        assert_eq!(r.director.engagement.special.attempts(aid(20)),1);
        assert_eq!(r.director.engagement.special.active_until(aid(20)),
            Some((post(21,10),91)));
        // In-flight escape blocks duplicates and ordinary targets.
        let mut s2=Sink::default();
        assert_eq!(round(&mut r,&escape_fixture(2),&mut s2),Report::Waiting);
        assert!(s2.orders.is_empty());
        assert_eq!(r.director.engagement.special.attempts(aid(20)),1);
        // Revocation releases L2 and prunes bounded per-actor response memory.
        let mut f3=escape_fixture(3);
        f3.auth.allowed.clear();
        let mut s3=Sink::default();
        assert_eq!(round(&mut r,&f3,&mut s3),Report::Waiting);
        assert!(s3.orders.is_empty());
        assert!(r.l2.task(task).is_none_or(|t|!t.state.active()));
        assert_eq!(r.l2.holder(&Resource::Actor(aid(20))),None);
        assert_eq!(r.director.engagement.special.attempts(aid(20)),1,
            "authority revocation preserves shared MAX2 budget in own census");
        assert_eq!(r.director.engagement.special.active_until(aid(20)),None,
            "revocation clears continuation only");
        // Re-authorized before retry cooldown: the retained shared budget still
        // blocks a new escape (auth revocation did not reset MAX2/150 history).
        let mut s4=Sink::default();
        assert_eq!(round(&mut r,&escape_fixture(100),&mut s4),Report::Waiting);
        assert!(s4.orders.is_empty(),"revocation must not reset shared escape budget");
        assert_eq!(r.director.engagement.special.attempts(aid(20)),1);
    }
    #[test]
    fn escape_budget_presence_uses_own_census_not_auth_or_front_subsets(){
        let mut r=Runtime::new(1,1,1);
        r.director.engagement.special.note_attempt(aid(20),post(21,10),1,true);
        assert_eq!(r.director.engagement.special.attempts(aid(20)),1);
        // Authority revocation alone: own census still contains actor -> budget kept.
        let mut f=escape_fixture(2);f.auth.allowed.clear();
        r.sync_escape_presence(&f);
        assert_eq!(r.director.engagement.special.attempts(aid(20)),1);
        assert!(r.director.engagement.special.active_until(aid(20)).is_some(),
            "presence sync does not itself clear continuation");
        // Temporary absence from front rows: own census still contains actor -> kept.
        f.front.as_mut().unwrap().units.clear();
        r.sync_escape_presence(&f);
        assert_eq!(r.director.engagement.special.attempts(aid(20)),1);
        // True own-census loss clears the budget.
        f.own_types.clear();
        r.sync_escape_presence(&f);
        assert_eq!(r.director.engagement.special.attempts(aid(20)),0);
    }
    #[test]
    fn special_crush_submits_combat_move_once_and_failed_commit_retries(){
        let c=target(90,21,20);
        let u=unit_at(20,20,idle(),vec![pair(c,4)]);
        let mut su=special_unit(20,20);su.can_crush=Fact::Known(true);
        su.crush.push(SpecialCrush{target:90,target_ty:c.ty,cell:post(21,20),
            crushable:Fact::Known(true),visible_cell:Fact::Known(true),walkable:Fact::Known(true),
            reachable:Fact::Known(true),safe_leg:Fact::Known(true),invulnerable:Fact::Known(false),
            controlled_friend:Fact::Known(false),no_ally_in_cell:Fact::Known(true)});
        let f=host(1,u.clone(),vec![c],Some(special_frame(1,vec![],su.clone())));
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.respond_bot(&f,f.front.as_ref().unwrap(),true,&mut s),Report::Waiting);
        assert!(s.orders.is_empty());
        assert_eq!(r.w15_commit_main(&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),1);
        assert!(matches!(s.orders[0],Order::CombatMove{post:q,style:Maneuver::Close,..}
            if q==post(21,20)));
        let task=r.l2.holder(&Resource::Actor(aid(20))).expect("crush move task");
        assert!(r.l2.task(task).is_some_and(|t|t.state.active()));
        // Failed commit rolls back and the bounded owner cooldown allows a later retry.
        let mut r2=Runtime::new(1,1,1);let mut reject=Sink{orders:vec![],reject:true};
        assert_eq!(round(&mut r2,&f,&mut reject),Report::Waiting);
        assert_eq!(reject.orders.len(),1);
        assert_eq!(r2.l2.holder(&Resource::Actor(aid(20))),None);
        let f2=host(100,u,vec![c],Some(special_frame(100,vec![],su)));
        let mut accept=Sink::default();
        assert_eq!(round(&mut r2,&f2,&mut accept),Report::Submitted);
        assert_eq!(accept.orders.len(),1);
    }
    #[test]
    fn special_unknown_or_old_host_never_fabricates_and_absent_contact_is_ignored(){
        // Old Host / incomplete special frame preserves ordinary engagement.
        let c=target(91,12,10);
        let u=unit_at(15,10,idle(),vec![pair(c,7)]);
        let mut f=host(1,u.clone(),vec![c],None);
        f.front.as_mut().unwrap().bases.push((10,10));
        let mut r=Runtime::new(1,1,1);let mut s=Sink::default();
        assert_eq!(round(&mut r,&f,&mut s),Report::Submitted);
        assert_eq!(s.orders.len(),1);
        assert!(matches!(s.orders[0],Order::Engage{victim,..} if victim.contact.target==91));
        let mut f_inc=host(1,u.clone(),vec![c],Some(special_frame(1,vec![controller(10,10,5)],special_unit(15,10))));
        f_inc.aux_production.ground_ops.as_mut().unwrap().special.as_mut().unwrap().complete=false;
        let mut r2=Runtime::new(1,1,1);let mut s2=Sink::default();
        assert_eq!(round(&mut r2,&f_inc,&mut s2),Report::Submitted);
        assert!(matches!(s2.orders.as_slice(),[Order::Engage{victim,..}] if victim.contact.target==91));
        // Unknown counter facts hold the covered actor instead of feeding it.
        let mut r3=Runtime::new(1,1,1);let mut s3=Sink::default();
        assert_eq!(round(&mut r3,&counter_fixture(1,Fact::Unknown,true),&mut s3),Report::Waiting);
        assert!(s3.orders.is_empty());
        // A controller mentioned only by synthetic facts but absent from visible contacts
        // cannot produce any order (no hidden target fabrication).
        let mut su=special_unit(15,10);su.posts=vec![special_post(21,10)];
        let f_hidden=host(1,u,vec![],Some(special_frame(1,vec![controller(10,10,5)],su)));
        let mut r4=Runtime::new(1,1,1);let mut s4=Sink::default();
        assert_eq!(round(&mut r4,&f_hidden,&mut s4),Report::Waiting);
        assert!(s4.orders.is_empty());
    }
}
