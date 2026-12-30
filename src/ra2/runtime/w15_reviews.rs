//! W15 real review-stage adapters and replayable HardReviewPolicy.
//!
//! Review stages are pure decisions over a snapshot; NativeTransit no longer
//! cancels L2 tasks during review (cancellation happens only after a
//! successful commit). The same policy is passed into commit_with_replay so
//! revived alternatives must pass every stage again.
use super::{HostSnapshot, Order, Runtime, ability, front, ground_ops, specialist};
use super::arbiter::{Decision, DecisionOrigin};
use super::w15::{self, ReviewReplay, ReviewStage};
use crate::core::{ActorId, Domain, Tick};
use crate::ra2::CellKey;
use crate::ra2::l0::site_risk;
use std::collections::{BTreeMap, BTreeSet};

fn preserve_safety(d: &Decision<Order>) -> bool {
    d.origin == DecisionOrigin::Review
        || matches!(d.order, Order::EvadeGround { .. } | Order::FallBack { .. })
}

fn preserve_native_transit_urgent(d: &Decision<Order>) -> bool {
    d.origin == DecisionOrigin::Review
        || d.pass == w15::passes::SAFETY_EVADE.id
        || d.pass == w15::passes::SAFETY_FALLBACK.id
}

fn attack_target(order: &Order) -> Option<i64> {
    match order {
        Order::Attack { goal, .. } => Some(goal.target),
        Order::Engage { victim, .. } | Order::CombatMove { victim, .. } => {
            Some(victim.contact.target)
        }
        Order::NeutralControl { target, .. }
        | Order::ProtectedStrike { target, .. }
        | Order::PlantC4 { target, .. } => Some(*target),
        _ => None,
    }
}
fn attack_target_identity(order:&Order)->(Option<i64>,Option<i64>){
    let some_ty=|ty:i64|(ty>0).then_some(ty);
    match order {
        Order::Attack{goal,..}=>(Some(goal.target),some_ty(goal.ty)),
        Order::Engage{victim,..}|Order::CombatMove{victim,..}=>
            (Some(victim.contact.target),some_ty(victim.contact.ty)),
        Order::NeutralControl{target,..}|Order::ProtectedStrike{target,..}
            |Order::PlantC4{target,..}=>(Some(*target),None),
        _=>(None,None),
    }
}

/// Decode a CellKey produced either by the Host/native SDK Cell::at
/// (KIND_CELL | x<<16 | y, KIND_CELL = 2<<48) or by the runtime Post helpers
/// (1 + x + 512*y). Opaque/unknown encodings return None (callers fail closed).
fn cell_xy(cell: CellKey) -> Option<(u16, u16)> {
    let raw = cell.0;
    if raw <= 0 { return None; }
    if (raw >> 48) == 2 {
        // Native Cell carries only the two low u16 coordinates.
        if raw & (0xffffi64 << 32) != 0 { return None; }
        return Some(((raw >> 16) as u16, raw as u16));
    }
    let t = raw - 1;
    let x = t % 512;
    let y = t / 512;
    if y <= i64::from(u16::MAX) {
        Some((x as u16, y as u16))
    } else {
        None
    }
}

fn post(xy: (u16, u16)) -> front::rotation::Post {
    front::rotation::Post { cell: CellKey(0), xy }
}

/// Native action footprint, not a claim that a native route is exactly a
/// straight line. None inside Transit/Placement is unresolved geometry,
/// deliberately distinct from an order that does not name a destination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OrderRoute {
    Transit(Option<(u16,u16)>),
    Placement(Option<(u16,u16)>),
    /// Explicit Attack/Engage target: a target cell, not a movement corridor.
    /// The snapshot's current stationary/approach facts and public hazard
    /// checks decide its risk; the target's own gun envelope is not a veto.
    AttackTarget(Option<(u16,u16)>),
    Local,
    Independent,
}

/// Explicit Attack/Engage posture from current shipped tactical facts. Attack
/// is not globally local: Stationary uses current readiness, Approach is a
/// known out-of-range/non-ready target, and Unknown lacks a current fact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AttackPosture {
    Stationary,
    Approach,
    Unknown,
}

/// Record only compatible current observations; once there is a conflicting
/// positive position, never let a later source silently replace it.
fn merge_position<K:Ord>(out:&mut BTreeMap<K,Option<(u16,u16)>>,key:K,xy:(u16,u16)){
    out.entry(key).and_modify(|prior|{if *prior!=Some(xy){*prior=None;}})
        .or_insert(Some(xy));
}

#[derive(Clone, Debug)]
struct ActorRoute {
    pos: (u16, u16),
    /// Front gun envelopes retain the exact observed victim identity so an
    /// attack can exclude its own victim's envelope without dropping another
    /// armed object sharing the same cell. `None` means identity was not
    /// representable and is never silently attributed to the victim.
    guns: Vec<RouteGun>,
    /// True only with current complete visible hazard evidence (including a
    /// certified empty public front). Legacy no-front fixtures retain their
    /// old behaviour. Incomplete/stale/unsampled is never safe.
    hazards_known: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RouteGun {
    target: Option<i64>,
    victim_ty: Option<i64>,
    env: site_risk::Envelope,
}

/// Attack posture is a *positional* fact: whether the actor is already in
/// effective range and can hold position, or must approach. It deliberately
/// does not reuse `Pair::ready`: rearm/ammo/disable/HP/fire-error can make
/// readiness false while the actor is still in range, and must never turn an
/// in-range target into a fabricated full-leg approach. Missing positional
/// evidence stays Unknown.
fn classify_attack_posture(
    native: front::tactical::NativeIntent,
    pair: &front::tactical::Pair,
    from: (u16, u16),
) -> AttackPosture {
    let target = pair.victim.contact.target;
    let positional_in_range = if native.target == target {
        native.target_in_range
    } else {
        // Current native TarCom names a different target: its in-range fact
        // is stale for this proposed target. Fall back only to authored range
        // geometry, never to the stale native range bit.
        None
    };
    let ring_in_range = pair.answer.map(|ring| ring.contains(from, pair.victim.contact.xy));
    match positional_in_range.or(ring_in_range) {
        Some(true) => AttackPosture::Stationary,
        Some(false) => AttackPosture::Approach,
        None => AttackPosture::Unknown,
    }
}

#[derive(Clone, Debug)]
pub(super) struct HardReviewPolicy {
    now: Tick,
    safety_veto: BTreeSet<ActorId>,
    safety_replaced: BTreeSet<ActorId>,
    routes: BTreeMap<ActorId, ActorRoute>,
    expected_routes: BTreeSet<ActorId>,
    /// Fresh own positions from domain frames/census, separate from complete
    /// ground gun envelopes. None value = conflicting position observations.
    route_origins: BTreeMap<ActorId,Option<(u16,u16)>>,
    /// New Host with an explicit current coverage marker (legacy fixtures
    /// without one retain their historical domain-specific admission).
    route_context: bool,
    /// Per actor/target explicit-attack posture from shipped tactical facts.
    /// Missing entries are Unknown, never an implicit stationary/local claim.
    attack_postures: BTreeMap<(ActorId, i64, Option<i64>), AttackPosture>,
    /// Current ground frame reported a visible contact hazard envelope that
    /// could not be proven. Public-hazard movement checks fail closed.
    ground_hazards_unknown: bool,
    projectile_catalog_complete: Option<bool>,
    incoming_resolved: Option<BTreeSet<ActorId>>,
    projectile_zones: Vec<site_risk::Envelope>,
    projectile_uncertain_zones: Vec<site_risk::Envelope>,
    strike_zones: Vec<ground_ops::StrikeZone>,
    strike_guns: Vec<site_risk::Envelope>,
    /// True when the Host reviewed the bounded visible warning window and
    /// could not complete it. Unknown warning coverage fails closed for
    /// ordinary decisions; public warning zones alone never imply safety.
    strike_warning_incomplete: bool,
    installed_bunkers: BTreeSet<u64>,
    scheduled_release: BTreeSet<u64>,
    transit_actors: BTreeSet<i64>,
    super_protected: BTreeSet<ActorId>,
    super_windows: Vec<ability::ProtectionWindow>,
    super_strike_orders: Vec<ability::StrikeOrder>,
    super_withdrawals: BTreeSet<i64>,
    /// F16 shield_ops review state snapshot (public Runtime review APIs).
    shield_ops_present: bool,
    shield_ops_striking: bool,
    shield_ops_confirmed: BTreeSet<i64>,
    shield_ops_commitments: BTreeSet<(ActorId, i64)>,
    super_muster: Option<(i64, i64, ability::Kind, Option<i64>)>,
    super_muster_valid: bool,
    /// Current muster seat map (raw -> post) for MusterMove/WithdrawalStop
    /// (muster stop) reviewer checks; empty when no active muster.
    super_muster_slots: BTreeMap<i64, (u16, u16)>,
    super_allowed_forces: BTreeSet<ActorId>,
    capture_targets: BTreeSet<i64>,
    /// Specialist errand/PlantC4 targets are validated direct native tasks,
    /// not capture prizes; legacy/no-front Attack orders may use them without
    /// a fabricated front tactical pair or route.
    errand_targets: BTreeSet<i64>,
    factory_handoff: BTreeSet<i64>,
    controller_waves: Vec<front::CohortStatus>,
    /// Visible/own target raw -> current xy for new target-cell/attack orders
    /// (ProtectedStrike/PlantC4 etc.) in StrikeEscape. Missing stays None.
    target_xy: BTreeMap<i64, (u16, u16)>,
    /// Exact Liberation review blocks computed from the public Front evidence
    /// API (director.liberation_review_facts/review_allows) for every actor
    /// that can appear in this frame's decisions. Pair presence is never
    /// treated as a window by itself.
    liberation_blocked: BTreeSet<(ActorId, i64)>,
    /// Non-autonomous client legacy front: the Host projects a same-frame
    /// visible front for manual/Copilot force orders but (unlike AUTONOMOUS)
    /// does not project ground_ops/tactical hazard coverage. Only exact
    /// Attack/Advance decisions for a currently listed front unit against a
    /// contact listed in that same frame keep the historical domain admission;
    /// every other order still fails closed when hazard coverage is unknown.
    legacy_client_front: bool,
    legacy_front_contacts: BTreeMap<i64, (CellKey, (u16, u16))>,
    legacy_front_units: BTreeMap<ActorId, i64>,
    /// True only for the minimal legacy-client snapshot; all hard stages are
    /// proven to accept every candidate/decision in this frame.
    legacy_client_fast_path: bool,
}

impl HardReviewPolicy {
    /// Minimal review policy for non-autonomous legacy client orders when
    /// every optional Host projection and Runtime tactical/super/specialist
    /// fact that can influence a hard stage is absent. Exactly equivalent to
    /// the full snapshot for whitelisted legacy orders (see
    /// `Runtime::legacy_client_review_mode`), without building per-unit
    /// routes/targets/liberation/wave maps only needed by autonomous orders.
    fn legacy_snapshot(
        f: &HostSnapshot,
        safety_veto: &BTreeSet<ActorId>,
        safety_replaced: &BTreeSet<ActorId>,
    ) -> Self {
        let mut expected_routes = BTreeSet::new();
        let mut legacy_front_contacts = BTreeMap::new();
        let mut legacy_front_units = BTreeMap::new();
        let legacy_client_front = !f.autonomous && f.front.is_some()
            && f.aux_production.front_coverage.is_none()
            && f.aux_production.ground_ops.as_ref().is_none_or(|g| g.at != f.now);
        if let Some(coverage) = f.aux_production.front_coverage.as_ref() {
            for id in coverage.expected.keys() {
                expected_routes.insert(*id);
            }
        }
        if let Some(front) = f.front.as_ref() {
            for unit in &front.units {
                expected_routes.insert(unit.id);
            }
            if legacy_client_front {
                for contact in &front.contacts {
                    legacy_front_contacts.insert(contact.target, (contact.cell, contact.xy));
                }
                for unit in &front.units {
                    legacy_front_units.insert(unit.id, unit.ty);
                }
            }
        }
        Self {
            now: f.now,
            safety_veto: safety_veto.clone(),
            safety_replaced: safety_replaced.clone(),
            routes: BTreeMap::new(),
            expected_routes,
            route_origins: BTreeMap::new(),
            route_context: false,
            attack_postures: BTreeMap::new(),
            ground_hazards_unknown: false,
            projectile_catalog_complete: None,
            incoming_resolved: None,
            projectile_zones: Vec::new(),
            projectile_uncertain_zones: Vec::new(),
            strike_zones: Vec::new(),
            strike_guns: Vec::new(),
            strike_warning_incomplete: f.front.is_some()
                || f.aux_production.front_coverage.is_some(),
            installed_bunkers: BTreeSet::new(),
            scheduled_release: BTreeSet::new(),
            transit_actors: BTreeSet::new(),
            super_protected: BTreeSet::new(),
            super_windows: Vec::new(),
            super_strike_orders: Vec::new(),
            super_withdrawals: BTreeSet::new(),
            shield_ops_present: false,
            shield_ops_striking: false,
            shield_ops_confirmed: BTreeSet::new(),
            shield_ops_commitments: BTreeSet::new(),
            super_muster: None,
            super_muster_valid: true,
            super_muster_slots: BTreeMap::new(),
            super_allowed_forces: BTreeSet::new(),
            capture_targets: BTreeSet::new(),
            factory_handoff: BTreeSet::new(),
            controller_waves: Vec::new(),
            target_xy: BTreeMap::new(),
            liberation_blocked: BTreeSet::new(),
            errand_targets: BTreeSet::new(),
            legacy_client_front,
            legacy_front_contacts,
            legacy_front_units,
            legacy_client_fast_path: true,
        }
    }

    fn snapshot(
        rt: &Runtime,
        f: &HostSnapshot,
        safety_veto: &BTreeSet<ActorId>,
        safety_replaced: &BTreeSet<ActorId>,
    ) -> Self {
        if rt.legacy_client_review_mode(f) {
            return Self::legacy_snapshot(f, safety_veto, safety_replaced);
        }
        let now = f.now;
        let mut routes: BTreeMap<ActorId, ActorRoute> = BTreeMap::new();
        let mut attack_postures: BTreeMap<(ActorId, i64, Option<i64>), AttackPosture> = BTreeMap::new();
        let mut ground_hazards_unknown = false;
        let manifest = f.aux_production.front_coverage.as_ref();
        let mut expected_routes: BTreeSet<ActorId> = manifest
            .map(|coverage|coverage.expected.keys().copied().collect()).unwrap_or_default();
        if let Some(front) = f.front.as_ref() {
            for u in &front.units {
                expected_routes.insert(u.id);
                let mut guns = Vec::new();
                let mut sampled_complete = false;
                if let Some(slice) = u.tactical.as_ref().filter(|s|s.current(now,u.cell)) {
                    sampled_complete = slice.hazards_complete
                        && !slice.pairs.iter().any(|p|matches!(p.incoming, front::tactical::Incoming::Unknown | front::tactical::Incoming::Engaged));
                    if sampled_complete && let Some(native) = u.native {
                        for pair in &slice.pairs {
                            let target = pair.victim.contact.target;
                            let posture = classify_attack_posture(native, pair, u.xy);
                            let target_ty=(pair.victim.contact.ty>0).then_some(pair.victim.contact.ty);
                            let key=(u.id,target,target_ty);
                            match attack_postures.get(&key).copied() {
                                None => { attack_postures.insert(key,posture); }
                                Some(prior) if prior == posture => {}
                                Some(_) => { attack_postures.insert(key,AttackPosture::Unknown); }
                            }
                        }
                    }
                    for p in &slice.pairs {
                        match p.incoming {
                            front::tactical::Incoming::Direct(ring) => guns.push(RouteGun {
                                target: Some(p.victim.contact.target),
                                victim_ty: (p.victim.contact.ty>0).then_some(p.victim.contact.ty),
                                env: site_risk::Envelope {
                                    at: p.victim.contact.xy, reach: ring.threat_reach(),
                                },
                            }),
                            front::tactical::Incoming::Occupied { reach } if reach > 0 => {
                                guns.push(RouteGun {
                                    target: Some(p.victim.contact.target),
                                    victim_ty: (p.victim.contact.ty>0).then_some(p.victim.contact.ty),
                                    env: site_risk::Envelope { at: p.victim.contact.xy, reach },
                                });
                            }
                            _ => {}
                        }
                    }
                    // Attack-pair cap is not the hazard-envelope cap. Include
                    // distant visible threats on the full route, too.
                    guns.extend(slice.extra_threats.iter().map(|h|RouteGun{
                        target: i64::try_from(h.entity_id).ok(),
                        victim_ty: None,
                        env: site_risk::Envelope{at:h.cell,reach:h.reach},
                    }));
                }
                let hazards_known=match manifest{
                    None=>sampled_complete, // existing legacy projection
                    Some(coverage)=>match coverage.for_unit(now,u){
                        Some(front::SliceCoverage::CompleteEmpty)=>
                            front.complete&&front.contacts.is_empty()&&guns.is_empty()
                                &&u.tactical.as_ref().is_none_or(|slice|
                                    slice.current(now,u.cell)&&sampled_complete),
                        Some(front::SliceCoverage::SampledComplete)=>front.complete&&sampled_complete,
                        _=>false,
                    },
                };
                routes.insert(u.id, ActorRoute { pos: u.xy, guns, hazards_known });
            }
        }
        let _ = rt.fuel("snap_routes");
        let ground_frame = f.aux_production.ground_ops.as_ref().filter(|g| g.at == now);
        if let Some(g) = ground_frame {
            ground_hazards_unknown = g.hazards_unknown;
            if g.hazards_unknown {
                attack_postures.clear();
                for route in routes.values_mut() {
                    route.hazards_known = false;
                }
            }
            for a in &g.actors {
                routes.entry(a.id).or_insert(ActorRoute {
                    pos: a.at.xy, guns: Vec::new(),
                    // Non-front actors have no front gun envelope; their
                    // public projectile/incoming evidence is checked by
                    // ballistic_leg_keep. Manifest-expected actors with no
                    // route stay fail-closed. Only global ground hazard
                    // unknownness marks these position rows unknown.
                    hazards_known: !g.hazards_unknown && !expected_routes.contains(&a.id),
                });
            }
        }
        let _ = rt.fuel("snap_ground");
        let route_context=manifest.is_some()
            ||ground_frame.is_some_and(|g|g.projectile_catalog_complete.is_some());
        // snap probe after origins is placed below
        let own_identity:BTreeMap<ActorId,i64>=f.own_types.iter().copied().collect();
        let own_raws:BTreeSet<i64>=f.own_handles.iter().copied().collect();
        let mut route_origins:BTreeMap<ActorId,Option<(u16,u16)>>=BTreeMap::new();
        if f.stamp.tick==now&&f.own_pages>0{
            let mut observe=|id:ActorId,ty:i64,xy:(u16,u16)|{
                if own_identity.get(&id)==Some(&ty)&&own_raws.contains(&id.native){
                    merge_position(&mut route_origins,id,xy);
                }
            };
            for a in &f.assets{
                if let Some(xy)=cell_xy(a.cell){observe(a.id,a.ty,xy);}
            }
            if let Some(fr)=f.front.as_ref(){
                for u in &fr.units{observe(u.id,u.ty,u.xy);}
            }
            if let Some(g)=ground_frame{
                for a in &g.actors{observe(a.id,a.ty,a.at.xy);}
                for a in &g.bunkers{observe(a.id,a.ty,a.at.xy);}
            }
            if let Some(t)=f.aux_production.theater.as_ref().filter(|fr|fr.at==now){
                for u in &t.fighters{observe(u.id,u.ty,u.at.xy);}
            }
            if let Some(sf)=f.aux_production.specialists.as_ref().filter(|fr|fr.at==now){
                for a in &sf.actors{observe(a.who.id,a.who.ty,a.at.xy);}
                for a in &sf.carriers{observe(a.who.id,a.who.ty,a.at.xy);}
            }
            if let Some(m)=f.aux_production.operations.as_ref().filter(|fr|fr.observed_at==now){
                for u in &m.units{observe(u.id,u.ty,u.at.xy);}
            }
            if let Some(e)=f.aux_production.economy.as_ref().filter(|fr|fr.at==now)
                .and_then(|fr|fr.grinder_recycle.as_ref()).filter(|r|r.at==now){
                for u in &e.units{observe(u.id,u.ty,u.xy);}
                for a in &e.sites{observe(a.id,a.ty,a.xy);}
            }
        }
        let projectile_catalog_complete=ground_frame.and_then(|g|g.projectile_catalog_complete);
        let incoming_resolved=ground_frame.and_then(|g|g.incoming_coverage.as_ref()).map(|rows|{
            rows.iter().filter_map(|(id,row)|{
                (own_identity.get(id)==Some(&row.ty)&&own_raws.contains(&id.native)&&
                    matches!(row.state,ground_ops::IncomingCoverage::Empty
                        |ground_ops::IncomingCoverage::PrimaryComplete)).then_some(*id)
            }).collect::<BTreeSet<_>>()
        });
        let mut projectile_zones=Vec::new();
        let mut projectile_uncertain_zones=Vec::new();
        if let Some(g)=ground_frame.filter(|g|g.projectile_catalog_complete.is_some()){
            use crate::ra2::l0::tactical::PROJECTILE_WATCH_CELLS;
            for shot in &g.projectiles{
                // A visible shot of positively known zero damage is harmless
                // in this narrow damage geometry review; unknown damage isn't.
                if shot.damage==Some(0){continue;}
                if let (Some(false),Some(at),Some(spread))=(shot.homing,shot.impact,shot.spread){
                    projectile_zones.push(site_risk::Envelope{at,reach:i32::from(spread)});
                }else{
                    // Watch zones denote locally unresolved aim/geometry,
                    // not real blast radii or global proof of safe airspace.
                    let reach=i32::from(PROJECTILE_WATCH_CELLS);
                    projectile_uncertain_zones.push(site_risk::Envelope{at:shot.current,reach});
                    if let Some(at)=shot.impact{
                        projectile_uncertain_zones.push(site_risk::Envelope{
                            at,reach:reach.max(i32::from(shot.spread.unwrap_or(0)))});
                    }
                }
            }
        }
        let strike_zones: Vec<ground_ops::StrikeZone> = ground_frame
            .map(|g| g.strikes.clone())
            .unwrap_or_default();
        let strike_guns: Vec<site_risk::Envelope> = strike_zones.iter().map(|z| {
            site_risk::Envelope { at: z.center.xy, reach: i32::from(z.radius).saturating_add(1) }
        }).collect();
        let _ = rt.fuel("snap_projectiles");
        // Host may skip project_strike_scan entirely (front None / no Forces
        // grant / low budget) leaving strikes_checked=false with scene=true.
        // For a current StandardPlayer scene/front frame that skipped scan is
        // Unknown, never a clean scan. Legacy/pose-only frames (scene=false,
        // no front, unchecked) keep their historical behaviour.
        let strike_warning_incomplete = match ground_frame {
            Some(g) => {
                (g.strikes_checked && !g.strikes_complete)
                    || (!g.strikes_checked && (g.scene || f.front.is_some() || manifest.is_some()))
            }
            // A live front without any current ground_ops frame was either
            // not projected or the scan was skipped: Unknown, never safe.
            // Legacy frames (no front, no ground frame) stay compatible.
            None => f.front.is_some() || manifest.is_some(),
        };
        let installed_bunkers: BTreeSet<u64> = ground_frame.map(|g| {
            g.bunkers.iter().filter(|b| b.installed.is_some())
                .map(|b| b.id.native as u64).collect()
        }).unwrap_or_default();
        let _ = rt.fuel("snap_zones");
        let scheduled_release: BTreeSet<u64> = BTreeSet::new();
        let transit_actors = rt.native_transit_actors(f);
        let protected_orders = rt.super_ops_protected_orders();
        // Bind protected review admission to the exact ActorId generation,
        // never a bare native handle. Keep the order key even when its
        // invulnerability/task commitment has become unmet: an invalidated
        // protection must not silently turn the actor into an ordinary
        // attacker; protected_strike_keep then fails closed on the exact
        // target/window/task proof.
        let super_protected: BTreeSet<ActorId> = protected_orders.keys().copied().collect();
        let super_windows = rt.ability_protection_windows(now);
        let super_strike_orders = rt.super_ops_strike_orders(f);
        let super_withdrawals: BTreeSet<i64> =
            rt.super_ops_withdrawals().keys().copied().collect();
        let shield_op = rt.shield_ops();
        let shield_ops_present = shield_op.is_some();
        let shield_ops_striking = shield_op
            .is_some_and(|op| op.stage == ability::ShieldOpsStage::Striking);
        let shield_ops_confirmed = rt.shield_ops_confirmed_actors(now);
        let shield_ops_commitments: BTreeSet<(ActorId, i64)> = protected_orders.iter()
            .filter_map(|(actor,c)|
                rt.shield_ops_commitment(f, actor.native, c.target).then_some((*actor, c.target)))
            .collect();
        let _ = rt.fuel("snap_supera");
        let (super_muster, super_muster_valid, super_muster_slots) = match rt.super_ops_muster() {
            Some(m) => {
                // Curtain muster/ability quotes remain compatible with a known
                // feasible shield_ops group; old/unknown facts (None) keep the
                // previous muster gate instead of inventing infeasibility.
                let shield_ok = if m.kind == ability::Kind::Curtain {
                    if let (Some(target), Some(frame)) = (
                        m.target,
                        f.aux_production.ability.as_ref().filter(|fr| fr.at == now),
                    ) {
                        match rt.shield_ops_feasible_current(
                            f, frame, m.source_raw, m.source_ty, target, &m.slots, true,
                        ) {
                            Some(group) => group.len() == m.slots.len(),
                            None => true,
                        }
                    } else { true }
                } else { true };
                (
                    Some((m.source_raw, m.source_ty, m.kind, m.target)),
                    w15_super_ops_muster_valid(f, m) && shield_ok,
                    m.slots.clone(),
                )
            }
            None => (None, true, BTreeMap::new()),
        };
        let _ = rt.fuel("snap_superb");
        let super_allowed_forces: BTreeSet<ActorId> = f.auth.allowed.iter()
            .filter(|(_, d)| *d == Domain::Forces)
            .map(|(a, _)| *a)
            .collect();
        let mut capture_targets: BTreeSet<i64> = rt.ability_protected();
        let non_prize_specialist: BTreeSet<i64> = rt.specialist_targets().into_iter()
            .filter(|t| matches!(t.kind, specialist::TargetKind::Errand | specialist::TargetKind::PlantC4))
            .map(|t| t.raw).collect();
        let mut errand_targets: BTreeSet<i64> = non_prize_specialist.clone();
        capture_targets.retain(|raw| !non_prize_specialist.contains(raw));
        capture_targets.extend(rt.specialist_targets().into_iter()
            .filter(|t| !matches!(t.kind, specialist::TargetKind::Errand | specialist::TargetKind::PlantC4))
            .map(|t| t.raw));
        capture_targets.extend(rt.group_sites().into_iter().map(|s| s.raw));
        capture_targets.extend(rt.captured_sites(now).into_iter().map(|s| s.id.native));
        if let Some(frame) = f.aux_production.specialists.as_ref().filter(|fr| fr.at == now) {
            for t in &frame.targets {
                if matches!(t.kind, specialist::TargetKind::Errand | specialist::TargetKind::PlantC4) {
                    capture_targets.remove(&t.raw);
                    errand_targets.insert(t.raw);
                } else {
                    capture_targets.insert(t.raw);
                }
            }
        }
        let _ = rt.fuel("snap_capture");
        let mut target_positions:BTreeMap<i64,Option<(u16,u16)>>=BTreeMap::new();
        for (&id,&xy) in &route_origins{
            if let Some(xy)=xy{merge_position(&mut target_positions,id.native,xy);}
            else{target_positions.insert(id.native,None);}
        }
        if let Some(front) = f.front.as_ref() {
            for c in &front.contacts { merge_position(&mut target_positions,c.target,c.xy); }
        }
        if let Some(g) = ground_frame {
            for a in &g.actors { merge_position(&mut target_positions,a.id.native,a.at.xy); }
            for a in &g.bunkers{
                for site in [a.installed,a.enter_site].into_iter().flatten(){
                    merge_position(&mut target_positions,site.id.native,site.at.xy);
                }
            }
        }
        if let Some(so) = f.aux_production.ability.as_ref().filter(|fr| fr.at == now)
            .and_then(|fr| fr.super_ops.as_ref()).filter(|s| s.at == now)
        {
            for e in &so.enemies { merge_position(&mut target_positions,e.raw,e.cell); }
        }
        if let Some(sf) = f.aux_production.specialists.as_ref().filter(|fr| fr.at == now) {
            for t in &sf.targets { merge_position(&mut target_positions,t.raw,t.at.xy); }
        }
        if let Some(n)=f.aux_production.economy.as_ref().filter(|fr|fr.at==now)
            .and_then(|fr|fr.neutral_control.as_ref()).filter(|r|r.at==now)
        {
            for t in &n.pairs{
                if t.visible_neutral_vehicle{merge_position(&mut target_positions,t.target,t.target_xy);}
            }
        }
        let target_xy=target_positions.into_iter().filter_map(|(id,xy)|
            xy.map(|xy|(id,xy))).collect();
        let _ = rt.fuel("snap_targets");
        let mut factory_handoff = BTreeSet::new();
        if let Some(e) = f.aux_production.economy.as_ref().filter(|e| e.at == now) {
            for (raw, _) in &e.handoffs {
                factory_handoff.insert(*raw);
            }
        }
        if let Some(so) = f.aux_production.ability.as_ref().filter(|fr| fr.at == now)
            .and_then(|fr| fr.super_ops.as_ref()).filter(|s| s.at == now)
        {
            for u in &so.units {
                if u.factory_handoff {
                    factory_handoff.insert(u.raw);
                }
            }
        }
        let _ = rt.fuel("snap_factory");
        let controller_waves: Vec<front::CohortStatus> = rt.combat_cohorts().into_iter()
            .filter(|c| now < c.deadline && !c.members.is_empty() && !c.assembling)
            .collect();
        let _ = rt.fuel("snap_waves");
        let mut liberation_blocked = BTreeSet::new();
        if let Some(front) = f.front.as_ref() {
            let mut actors: BTreeSet<ActorId> = front.units.iter().map(|u| u.id).collect();
            if let Some(g) = ground_frame {
                actors.extend(g.actors.iter().map(|a| a.id));
            }
            actors.extend(f.own_types.iter().map(|(id, _)| *id));
            actors.extend(f.auth.allowed.iter().map(|(id, _)| *id));
            actors.extend(rt.w15.candidates().iter().map(|c| c.actor));
            actors.extend(rt.w15.decisions().iter().map(|d| d.actor));
            actors.extend(rt.w15_compat.candidates().iter().map(|c| c.actor));
            actors.extend(rt.w15_compat.decisions().iter().map(|d| d.actor));
            let facts = rt.director.liberation_review_facts(front, now);
            for &(victim, _, _) in &facts.pairs {
                for actor in &actors {
                    if !rt.director.liberation_review_allows(front, now, *actor, victim) {
                        liberation_blocked.insert((*actor, victim));
                    }
                }
            }
        }
        let _ = rt.fuel("snap_liberation");
        let legacy_client_front = !f.autonomous && f.front.is_some()
            && manifest.is_none() && ground_frame.is_none();
        let mut legacy_front_contacts = BTreeMap::new();
        let mut legacy_front_units = BTreeMap::new();
        if legacy_client_front && let Some(front) = f.front.as_ref() {
            for contact in &front.contacts {
                legacy_front_contacts.insert(contact.target, (contact.cell, contact.xy));
            }
            for unit in &front.units {
                legacy_front_units.insert(unit.id, unit.ty);
            }
        }
        let _ = rt.fuel("snap_legacy");
        Self {
            now,
            safety_veto: safety_veto.clone(),
            safety_replaced: safety_replaced.clone(),
            routes, expected_routes, route_origins, route_context,
            attack_postures,
            ground_hazards_unknown,
            projectile_catalog_complete,incoming_resolved,projectile_zones,projectile_uncertain_zones,
            strike_zones, strike_guns, strike_warning_incomplete,
            installed_bunkers, scheduled_release, transit_actors,
            super_protected, super_windows, super_strike_orders, super_withdrawals,
            shield_ops_present, shield_ops_striking, shield_ops_confirmed, shield_ops_commitments,
            super_muster, super_muster_valid, super_muster_slots, super_allowed_forces,
        capture_targets, factory_handoff, controller_waves, target_xy, liberation_blocked,
        errand_targets,
        legacy_client_front, legacy_front_contacts, legacy_front_units,
        legacy_client_fast_path: false,
        }
    }

    fn safety_keep(&self, d: &Decision<Order>) -> bool {
        if self.safety_veto.contains(&d.actor) {
            return false;
        }
        !(self.safety_replaced.contains(&d.actor)
            && d.origin != DecisionOrigin::Review)
    }

    fn order_route(&self, order:&Order)->OrderRoute{
        use super::{maintenance::AssetOrder, mobility::Action as MobilityAction,
            specialist::Action as SpecialistAction};
        use OrderRoute::*;
        match order {
            Order::Regroup{q}=>Transit(Some(q.post.xy)),
            Order::RegionalSupport{s}=>Transit(Some(s.post.xy)),
            Order::Hospital{q}=>Transit(Some(q.location.xy)),
            Order::HospitalApproach{a}=>Transit(Some(a.q.from.xy)),
            Order::RepairVehicle{q}=>Transit(Some(q.location.xy)),
            Order::Asset{a}=>match a {
                AssetOrder::AvoidMiner(q)=>Transit(Some(q.post.xy)),
                AssetOrder::SlaveMove(q)=>Transit(Some(q.post.xy)),
                AssetOrder::SlaveDeploy(q)=>Placement(Some(q.at.xy)),
                AssetOrder::SlaveUndeploy(q)=>Placement(Some(q.cell.xy)),
                AssetOrder::SellBuilding(_)=>Independent, // separately checked sale safety
                AssetOrder::RepairBuilding(_)|AssetOrder::SlaveBuy(_)=>Local,
            },
            Order::Expansion{a}=>match a.post{
                Some(post)=>Transit(Some(post.xy)),
                None=>Placement(Some(a.from.xy)),
            },
            Order::Mobility{action,..}=>match action{
                MobilityAction::Sail{post,..}|MobilityAction::Ferry{post,..}
                |MobilityAction::Patrol{post,..}|MobilityAction::Escort{post,..}=>Transit(Some(post.xy)),
                MobilityAction::Fire{target}|MobilityAction::Launch{target,..}=>Transit(Some(target.at.xy)),
                MobilityAction::Recover{pad}=>Transit(Some(pad.at.xy)),
            },
            Order::Specialist{action,..}=>match action{
                SpecialistAction::Stage{post,..}=>Transit(Some(post.xy)),
                SpecialistAction::Capture{target}|SpecialistAction::Repair{target}
                |SpecialistAction::Infiltrate{target}|SpecialistAction::Attack{target}
                |SpecialistAction::PlantC4{target}=>Transit(Some(target.at.xy)),
                SpecialistAction::Board{carrier,..}=>Transit(self.target_xy.get(&carrier.id.native).copied()),
                SpecialistAction::GroupBoard{q}=>Transit(Some(q.site.at.xy)),
                SpecialistAction::Unload{..}|SpecialistAction::GroupUnload{..}=>Local,
            },
            Order::ReconMove{post,..}|Order::FallBack{post,..}
            |Order::CombatMove{post,..}|Order::EvadeGround{post,..}=>Transit(Some(post.xy)),
            Order::Advance{goal,..}=>Transit(Some(goal.xy)),
            Order::Attack{goal,..}=>AttackTarget(Some(goal.xy)),
            Order::Engage{victim,..}=>AttackTarget(Some(victim.contact.xy)),
            Order::ForceAttackCell{cell,..}|Order::FortificationMove{cell,..}
            |Order::MusterMove{cell,..}|Order::WithdrawalMove{cell,..}
            |Order::Scout{cell,..}|Order::CrateMove{cell,..}|Order::ManualMove{cell,..}
            |Order::Harvest{cell,..}|Order::RecoverHarvest{cell,..}=>Transit(cell_xy(*cell)),
            Order::ProtectedStrike{target,..}|Order::PlantC4{target,..}
            |Order::Grind{target,..}|Order::NeutralControl{target,..}=>Transit(self.target_xy.get(target).copied()),
            Order::Bunker{site,exit:false,..}=>Transit(self.target_xy.get(site).copied()),
            Order::Place(_,cell)|Order::PlaceDefense(_,cell)=>Placement(cell_xy(*cell)),
            Order::Deploy{at,..}|Order::PackYard{at,..}=>Placement(cell_xy(*at)),
            Order::InfantryPose{..}|Order::GuardGround{..}|Order::CrateStop{..}
            |Order::WithdrawalStop{..}|Order::Bunker{exit:true,..}
            |Order::Collect(..)|Order::TogglePrimaryFactory{..}|Order::Ability{..}=>Local,
            Order::Queue(_)|Order::QueueDefense(_)|Order::Train(..)=>Independent,
        }
    }

    #[cfg(test)]
    fn order_destination_xy(&self, order:&Order)->Option<(u16,u16)>{
        match self.order_route(order){
            OrderRoute::Transit(xy)|OrderRoute::Placement(xy)=>xy,
            OrderRoute::AttackTarget(_)|OrderRoute::Local|OrderRoute::Independent=>None,
        }
    }

    fn origin_xy(&self,actor:ActorId)->Option<(u16,u16)>{
        match self.route_origins.get(&actor){
            // Conflicting observations fail closed; never fall back to one
            // of the inconsistent sources.
            Some(xy)=>*xy,
            None=>self.routes.get(&actor).map(|r|r.pos),
        }
    }

    fn attack_posture(&self, actor:ActorId, target:Option<i64>, target_ty:Option<i64>)->AttackPosture{
        target.and_then(|raw|self.attack_postures.get(&(actor,raw,target_ty)).copied())
            .unwrap_or(AttackPosture::Unknown)
    }

    fn ballistic_leg_keep(&self,actor:ActorId,from:(u16,u16),to:(u16,u16))->bool{
        // Legacy compatibility contract: only an actor with neither an
        // explicit coverage marker nor a current/expected route retains the
        // old domain-specific admission. Such a frame is NOT CompleteEmpty
        // and grants no coverage claim. Once a route row or coverage exists,
        // missing catalog/incoming evidence is Unknown and fails closed even
        // when route_context=false. New Hosts apply public projectile risk
        // to every actually moving actor; front gun envelopes are separate.
        if self.ground_hazards_unknown { return false; }
        if !self.route_context
            &&!self.expected_routes.contains(&actor)
            &&!self.routes.contains_key(&actor)
        {return true;}
        if self.projectile_catalog_complete!=Some(true){return false;}
        if self.incoming_resolved.as_ref().is_none_or(|rows|!rows.contains(&actor)){return false;}
        // Unresolved nearby visible projectiles trigger a hold, not a
        // fabricated impact. Distant unresolved projectiles aren't certified
        // harmless: the ground reviewer covers only this local observed leg.
        [&self.projectile_zones,&self.projectile_uncertain_zones].into_iter().all(|zones|
            zones.iter().all(|z|!site_risk::path_enters_control_box(from,to,z.at,z.reach)))
    }

    /// Exact non-autonomous legacy front order: only Attack/Advance for a
    /// current front unit to a contact in the same-frame visible projection.
    /// Ground/tactical hazard coverage is not projected for this mode; the
    /// final Host admission still rechecks current visibility/target/range.
    fn legacy_client_front_keep(&self, d: &Decision<Order>) -> bool {
        if !self.legacy_client_front { return false; }
        let (ty, goal) = match &d.order {
            Order::Attack { ty, goal } | Order::Advance { ty, goal } => (*ty, *goal),
            _ => return false,
        };
        let Some(&(cell, xy)) = self.legacy_front_contacts.get(&goal.target) else {
            return false;
        };
        goal.cell == cell && goal.xy == xy
            && self.legacy_front_units.get(&d.actor) == Some(&ty)
    }

    /// Non-autonomous legacy client contract orders in a front frame: the
    /// Host projects a visible front without ground_ops/front_coverage, so
    /// route/strike coverage is Unknown only because that scan is omitted.
    /// Keep the legacy manual/economic/placement contract orders admissible;
    /// Attack/Advance still require the exact visible contact mapping via
    /// legacy_client_front_keep and the Host Port revalidates every order.
    fn legacy_client_contract_keep(&self, d: &Decision<Order>) -> bool {
        self.legacy_client_front
            && matches!(d.order,
                Order::Queue(_) | Order::QueueDefense(_) | Order::Train(..) | Order::Collect(..)
                | Order::Deploy { .. } | Order::Place(..) | Order::PlaceDefense(..)
                | Order::ManualMove { .. } | Order::Harvest { .. }
                | Order::RecoverHarvest { .. })
    }

    fn site_risk_keep(&self, d: &Decision<Order>) -> bool {
        if preserve_safety(d) { return true; }
        if self.legacy_client_front_keep(d) || self.legacy_client_contract_keep(d) { return true; }
        // Explicit withdrawal/bunker release and Host-sanctioned protected
        // strikes are safety/commitment orders, not ordinary replannable
        // routes. They must reach the later Superweapon/StrikeEscape review
        // even when current hazard coverage is Unknown; ordinary decisions
        // still fail closed below.
        if matches!(d.order,
            Order::WithdrawalMove { .. } | Order::WithdrawalStop { .. }
            | Order::Bunker { exit: true, .. })
        {
            return true;
        }
        if matches!(d.order, Order::ProtectedStrike { .. })
            && self.super_protected.contains(&d.actor)
        {
            return true;
        }
        let to=match self.order_route(&d.order){
            OrderRoute::Local|OrderRoute::Independent=>return true,
            OrderRoute::AttackTarget(Some(to))=>{
                let (target,target_ty)=attack_target_identity(&d.order);
                let Some(from)=self.origin_xy(d.actor) else {
                    return !self.ground_hazards_unknown && !self.route_context
                        &&!self.expected_routes.contains(&d.actor)
                        &&!self.routes.contains_key(&d.actor);
                };
                let route=self.routes.get(&d.actor);
                if self.expected_routes.contains(&d.actor) && route.is_none() { return false; }
                if let Some(route)=route {
                    if !route.hazards_known { return false; }
                    if route.pos != from { return false; }
                }
                if matches!(d.order, Order::Attack { goal, .. }
                        if self.errand_targets.contains(&goal.target))
                    && route.is_none() && !self.expected_routes.contains(&d.actor)
                    && !self.route_context && !self.ground_hazards_unknown
                {
                    // Validated specialist Errand/Suicide direct attack has no
                    // front tactical pair; do not fabricate an approach path.
                    return true;
                }
                let posture=self.attack_posture(d.actor,target,target_ty);
                // Front gun envelopes are checked separately from public
                // projectile evidence. Exclude only the exact victim identity's
                // front envelope (the victim's own gun is not a transit veto);
                // other armed objects on the same cell still veto in-place or
                // approach movement, and an identity-less envelope is retained.
                let non_target_guns:Vec<site_risk::Envelope>=route.map(|route|
                    route.guns.iter()
                        .filter(|gun| !(gun.target.is_some() && gun.target==target
                            && gun.victim_ty.is_some() && gun.victim_ty==target_ty))
                        .map(|gun|gun.env).collect()
                ).unwrap_or_default();
                if posture==AttackPosture::Stationary {
                    return self.ballistic_leg_keep(d.actor,from,from)
                        && site_risk::safe_leg(&non_target_guns,from,from,false);
                }
                if posture==AttackPosture::Unknown {
                    // No positional evidence: do not fabricate an approach
                    // path or silently treat the actor as stationary. Fail
                    // closed; the owner re-observes with a bounded retry and
                    // may offer a safe alternative, never a fake route.
                    return false;
                }
                // Approach: only known out-of-range posture reaches here.
                // Check the conservative direct origin->target segment; the
                // exact victim envelope stays excluded by identity, not cell.
                return self.ballistic_leg_keep(d.actor,from,to)
                    && site_risk::safe_leg(&non_target_guns,from,to,false);
            }
            OrderRoute::AttackTarget(None)=>return !self.route_context
                && !self.ground_hazards_unknown
                &&!self.expected_routes.contains(&d.actor)
                &&!self.routes.contains_key(&d.actor),
            OrderRoute::Transit(Some(to))=>to,
            OrderRoute::Placement(Some(to))=>{
                // A construction-site order doesn't move its producer. For
                // expected front actors, require their current complete gun
                // picture; for other actors, review public projectiles at the
                // site. Public strike warnings stay in StrikeEscape.
                if !self.expected_routes.contains(&d.actor) {
                    if let Some(route)=self.routes.get(&d.actor) {
                        if !route.hazards_known { return false; }
                    }
                    if !self.route_context { return !self.ground_hazards_unknown; }
                    return self.ballistic_leg_keep(d.actor,to,to);
                }
                let Some(route)=self.routes.get(&d.actor) else { return false; };
                if !route.hazards_known { return false; }
                return route.guns.iter().all(|z|
                        site_risk::cell_distance(z.env.at,to)>z.env.reach)
                    && self.ballistic_leg_keep(d.actor,to,to);
            }
            OrderRoute::Transit(None)|OrderRoute::Placement(None)=>
                return !self.ground_hazards_unknown&&!self.route_context&&!self.expected_routes.contains(&d.actor)
                    &&!self.routes.contains_key(&d.actor),
        };
        let route=self.routes.get(&d.actor);
        if route.is_none() {
            if self.expected_routes.contains(&d.actor) { return false; }
            if !self.route_context { return !self.ground_hazards_unknown; }
            let Some(from)=self.origin_xy(d.actor) else { return false; };
            return self.ballistic_leg_keep(d.actor,from,to);
        }
        let route=route.expect("route presence checked");
        if !route.hazards_known{return false;}
        let Some(from)=self.origin_xy(d.actor)else{return false;};
        if from!=route.pos{return false;}
        if !self.ballistic_leg_keep(d.actor,from,to){return false;}
        if !self.expected_routes.contains(&d.actor) && route.guns.is_empty(){
            // Non-front ground route row: origin/public evidence already checked.
            return true;
        }
        if from==to{return true;}
        let escape=matches!(d.order,Order::CombatMove{
            style:front::tactical::Maneuver::Retreat|front::tactical::Maneuver::Kite,..}
            |Order::Asset{a:super::maintenance::AssetOrder::AvoidMiner(_)});

        let route_guns: Vec<site_risk::Envelope> = route.guns.iter().map(|gun| gun.env).collect();
        site_risk::safe_leg(&route_guns,from,to,escape)
    }

    fn capture_prize_keep(&self, d: &Decision<Order>, decisions: &[Decision<Order>]) -> bool {
        if preserve_safety(d) { return true; }
        let Some(target) = attack_target(&d.order) else { return true; };
        if self.capture_targets.contains(&target) { return false; }
        for other in decisions {
            if let Order::Specialist { action, .. } = other.order {
                let raw = match action {
                    specialist::Action::Capture { target }
                    | specialist::Action::Repair { target }
                    | specialist::Action::Infiltrate { target }
                    | specialist::Action::Stage { target, .. } => Some(target.raw),
                    _ => None,
                };
                if raw == Some(target) {
                    return false;
                }
            }
        }
        true
    }

    fn protected_strike_keep(&self, d: &Decision<Order>, ty: i64, target: i64) -> bool {
        let raw = d.actor.native;
        if self.super_withdrawals.contains(&raw) {
            return false;
        }
        if !self.super_protected.contains(&d.actor) {
            return true;
        }
        if self.shield_ops_present
            && (!self.shield_ops_striking
                || !self.shield_ops_confirmed.contains(&raw)
                || !self.shield_ops_commitments.contains(&(d.actor, target)))
        {
            return false;
        }
        let window_ok = self.super_windows.iter().any(|w| {
            w.actors.contains(&raw) && self.now >= w.launched && self.now < w.until
        });
        let strike_ok = self.super_strike_orders.iter().any(|s| {
            s.actor == d.actor && s.ty == ty && s.target == target
        });
        window_ok && strike_ok && self.super_allowed_forces.contains(&d.actor)
    }

    fn superweapon_keep(&self, d: &Decision<Order>) -> bool {
        if preserve_safety(d) { return true; }
        let raw = d.actor.native;
        // Withdrawing actors: only withdrawal orders/stop or explicit Bunker
        // exit survive; safety/Review origin already handled above. Other plans
        // cannot bypass an active withdrawal.
        if self.super_withdrawals.contains(&raw) {
            return matches!(d.order,
                Order::WithdrawalMove { .. } | Order::WithdrawalStop { .. }
                | Order::Bunker { exit: true, .. });
        }
        // Non-withdrawal WithdrawalStop is the Muster stop order: allow only
        // for an exact current muster seat and exact cell/xy.
        if let Order::WithdrawalStop { at, .. } = d.order {
            return self.super_muster_slots.get(&raw)
                .is_some_and(|slot| cell_xy(at) == Some(*slot));
        }
        // WithdrawalMove outside an active withdrawal is never valid.
        if matches!(d.order, Order::WithdrawalMove { .. }) {
            return false;
        }
        // MusterMove: only a current muster seat to its exact slot cell, never
        // while the actor is under a protected commitment.
        if let Order::MusterMove { cell, .. } = d.order {
            if self.super_protected.contains(&d.actor) { return false; }
            return self.super_muster_slots.get(&raw)
                .is_some_and(|slot| cell_xy(cell) == Some(*slot));
        }
        if self.super_protected.contains(&d.actor) {
            // Protected actor: only exact sanctioned strike actions and explicit
            // Bunker exit pass; ForceAttackCell/MusterMove/Fortification and all
            // other plans fail closed (cell/target identity cannot be proven).
            return match d.order {
                Order::Attack { ty, goal } => self.protected_strike_keep(d, ty, goal.target),
                Order::Engage { ty, victim, .. } | Order::CombatMove { ty, victim, .. } => {
                    self.protected_strike_keep(d, ty, victim.contact.target)
                }
                Order::NeutralControl { ty, target, .. }
                | Order::ProtectedStrike { ty, target, .. }
                | Order::PlantC4 { ty, target, .. } => self.protected_strike_keep(d, ty, target),
                Order::Bunker { exit: true, .. } => true,
                _ => false,
            };
        }
        // ProtectedStrike is a super-ops commitment order, not a generic
        // attack; unprotected actors cannot issue it (ordinary Attack/Engage/
        // NeutralControl/PlantC4 remain allowed below).
        if matches!(d.order, Order::ProtectedStrike { .. }) {
            return false;
        }
        match d.order {
            Order::Ability { q } if matches!(q.kind, ability::Kind::Curtain | ability::Kind::Shield) => {
                match self.super_muster {
                    Some((raw, ty, kind, target)) => self.super_muster_valid
                        && q.raw == raw && q.ty == ty && q.kind == kind
                        && target.is_some_and(|t| t == q.threat.id),
                    None => true,
                }
            }
            // ForceAttackCell/MusterMove/FortificationMove/Grind/... for
            // unprotected actors remain ordinary plans (other stages review
            // them); protected/withdrawing actors already failed closed above.
            _ => true,
        }
    }

    fn fortification_keep(&self, d: &Decision<Order>) -> bool {
        if preserve_safety(d) { return true; }
        // Explicit Bunker exit is the release order for an installed actor;
        // FortificationMove (ring-clear move) also remains available.
        if matches!(d.order, Order::Bunker { exit: true, .. }) { return true; }
        let raw = d.actor.native as u64;
        !(self.installed_bunkers.contains(&raw) && !self.scheduled_release.contains(&raw))
    }

    fn native_transit_keep(&self, d: &Decision<Order>) -> bool {
        preserve_native_transit_urgent(d)
            || !self.transit_actors.contains(&d.actor.native)
    }

    fn factory_handoff_keep(&self, d: &Decision<Order>) -> bool {
        !self.factory_handoff.contains(&d.actor.native)
    }

    fn controller_reconcile_keep(&self, d: &Decision<Order>) -> bool {
        if preserve_safety(d) { return true; }
        let Some(target) = attack_target(&d.order) else { return true; };
        let waves: Vec<&front::CohortStatus> = self.controller_waves.iter()
            .filter(|w| w.members.contains(&d.actor)).collect();
        waves.is_empty() || waves.iter().any(|w| w.target.0 == target)
    }

    fn liberation_keep(&self, d: &Decision<Order>) -> bool {
        if preserve_safety(d) { return true; }
        let Some(target) = attack_target(&d.order) else { return true; };
        !self.liberation_blocked.contains(&(d.actor, target))
    }

    fn strike_escape_keep(&self, d: &Decision<Order>) -> bool {
        if preserve_safety(d) { return true; }
        if self.legacy_client_front_keep(d) || self.legacy_client_contract_keep(d) { return true; }
        // Explicit superweapon withdrawal and protected commitments are not
        // ordinary plans to replace under late strike escape.
        if matches!(d.order,
            Order::WithdrawalMove { .. } | Order::WithdrawalStop { .. }
            | Order::Bunker { exit: true, .. })
        {
            return true;
        }
        if matches!(d.order, Order::ProtectedStrike { .. })
            && self.super_protected.contains(&d.actor)
        {
            return true;
        }
        let footprint=self.order_route(&d.order);
        // Independent queue/train and separately source-vetted sale do not
        // route an actor through a public warning. Never exempt a front actor
        // under that label, and never exempt delivery or placement.
        let expected=self.routes.contains_key(&d.actor)||self.expected_routes.contains(&d.actor);
        if footprint==OrderRoute::Independent&&!expected{return true;}
        if self.strike_warning_incomplete{return false;}
        if self.strike_zones.is_empty(){return true;}
        let covered=|xy|self.strike_zones.iter().any(|z|z.covers(post(xy)));
        match footprint{
            OrderRoute::Placement(Some(to))=>!covered(to),
            OrderRoute::AttackTarget(Some(to))=>{
                let Some(from)=self.origin_xy(d.actor)else{
                    return !self.route_context&&!expected;
                };
                // In-place actor warning and target-cell warning are checked
                // separately; only an approach/unknown posture checks the
                // public strike corridor to the target.
                if covered(from)||covered(to){return false;}
                let (target,target_ty)=attack_target_identity(&d.order);
                let posture=self.attack_posture(d.actor,target,target_ty);
                if posture==AttackPosture::Stationary { return true; }
                site_risk::safe_leg(&self.strike_guns,from,to,false)
            }
            OrderRoute::AttackTarget(None)=>false,
            OrderRoute::Transit(Some(to))=>{
                let Some(from)=self.origin_xy(d.actor)else{return !self.route_context&&!expected;};
                if covered(to){return false;}
                site_risk::safe_leg(&self.strike_guns,from,to,covered(from))
            }
            OrderRoute::Transit(None)|OrderRoute::Placement(None)=>false,
            OrderRoute::Local|OrderRoute::Independent=>
                self.origin_xy(d.actor).map_or(!expected,|from|!covered(from)),
        }
    }

    fn keep_stage(&self, stage: ReviewStage, d: &Decision<Order>, decisions: &[Decision<Order>]) -> bool {
        match stage {
            ReviewStage::Continuity => true,
            ReviewStage::Safety => self.safety_keep(d),
            ReviewStage::SiteRisk => self.site_risk_keep(d),
            ReviewStage::CapturePrize => self.capture_prize_keep(d, decisions),
            ReviewStage::Liberation => self.liberation_keep(d),
            ReviewStage::Superweapon => self.superweapon_keep(d),
            ReviewStage::FactoryHandoff => self.factory_handoff_keep(d),
            ReviewStage::Fortification => self.fortification_keep(d),
            ReviewStage::NativeTransit => self.native_transit_keep(d),
            ReviewStage::ControllerReconcile => self.controller_reconcile_keep(d),
            ReviewStage::StrikeEscape => self.strike_escape_keep(d),
        }
    }

    fn keep_restored(&self, d: &Decision<Order>) -> bool {
        w15::NATIVE_REVIEW_ORDER.iter().copied()
            .filter(|s| *s != ReviewStage::StrikeEscape)
            .all(|stage| self.keep_stage(stage, d, &[]))
    }
}

impl ReviewReplay<Order> for HardReviewPolicy {
    fn keep(&self, stage: ReviewStage, decision: &Decision<Order>,
        decisions: &[Decision<Order>]) -> bool {
        self.keep_stage(stage, decision, decisions)
    }
}

impl Runtime {
    fn legacy_order_whitelist(order: &Order) -> bool {
        matches!(order,
            Order::Queue(_) | Order::QueueDefense(_) | Order::Train(..) | Order::Collect(..)
            | Order::Deploy { .. } | Order::Place(..) | Order::PlaceDefense(..)
            | Order::ManualMove { .. } | Order::FallBack { .. }
            | Order::Attack { .. } | Order::Advance { .. }
            | Order::Harvest { .. } | Order::RecoverHarvest { .. })
    }
    /// True only when the non-autonomous legacy review fast path is provably
    /// equivalent to the full snapshot for every current candidate/decision.
    pub(super) fn legacy_client_review_mode(&self, f: &HostSnapshot) -> bool {
        // Safety fallbacks always take the full Safety review path; the legacy
        // fast snapshot is only for ordinary simple/compat orders.
        if self.w15.candidates().iter().chain(self.w15_compat.candidates().iter())
            .any(|c| matches!(c.order, Order::FallBack { .. }))
            || self.w15.decisions().iter().chain(self.w15_compat.decisions().iter())
                .any(|d| matches!(d.order, Order::FallBack { .. }))
        {
            return false;
        }
        // Early independent-simple fast path: pure production Queue/Train/
        // Collect asks are Independent at SiteRisk/StrikeEscape and carry no
        // attack target. They do not need route/tactical/ground snapshots; only
        // exact actor blockers (protected/withdrawn/native-transit, front or
        // coverage expected routes, ground installed bunkers, factory handoff)
        // can remove them. This lets an autonomous opening/refinery Queue
        // commit within the fast ~90-120k envelope even when pose/front/ground
        // frames are present.
        {
            let mut actor_ids = BTreeSet::new();
            let mut actor_natives = BTreeSet::new();
            let mut any = false;
            let mut all_simple = true;
            for c in self.w15.candidates().iter().chain(self.w15_compat.candidates().iter()) {
                any = true;
                if !matches!(c.order, Order::Queue(_) | Order::QueueDefense(_) | Order::Train(..) | Order::Collect(..)) {
                    all_simple = false;
                }
                actor_ids.insert(c.actor);
                actor_natives.insert(c.actor.native);
            }
            for d in self.w15.decisions().iter().chain(self.w15_compat.decisions().iter()) {
                any = true;
                if !matches!(d.order, Order::Queue(_) | Order::QueueDefense(_) | Order::Train(..) | Order::Collect(..)) {
                    all_simple = false;
                }
                actor_ids.insert(d.actor);
                actor_natives.insert(d.actor.native);
            }
            if any && all_simple {
                let blocked = self.super_ops_protected_orders().keys().any(|a| actor_ids.contains(a))
                    || self.super_ops_withdrawals().keys().any(|raw| actor_natives.contains(raw))
                    || self.native_transit_actors(f).iter().any(|raw| actor_natives.contains(raw));
                let expected_overlap = f.front.as_ref().is_some_and(|fr|
                        fr.units.iter().any(|u| actor_ids.contains(&u.id)))
                    || f.aux_production.front_coverage.as_ref().is_some_and(|c|
                        c.expected.keys().any(|id| actor_ids.contains(id)));
                let bunker_overlap = f.aux_production.ground_ops.as_ref()
                    .filter(|g| g.at == f.now)
                    .is_some_and(|g| g.bunkers.iter().any(|b|
                        b.installed.is_some() && actor_natives.contains(&b.id.native)));
                let handoff = f.aux_production.economy.as_ref().filter(|e| e.at == f.now)
                        .is_some_and(|e| e.handoffs.iter().any(|(raw, _)| actor_natives.contains(raw)))
                    || f.aux_production.ability.as_ref().filter(|fr| fr.at == f.now)
                        .and_then(|fr| fr.super_ops.as_ref())
                        .is_some_and(|so| so.units.iter().any(|u|
                            u.factory_handoff && actor_natives.contains(&u.raw)));
                if !blocked && !expected_overlap && !bunker_overlap && !handoff {
                    return true;
                }
            }
        }
        // Non-autonomous front legacy seat: Host projects a visible front but
        // no ground_ops/coverage. Every whitelisted legacy order is reviewed
        // exactly by the minimal legacy snapshot (Attack/Advance only through
        // exact same-frame contact/unit maps; contract orders via legacy
        // client keep; FallBack via safety preserve). Skip the expensive
        // full-tactical snapshot/review chain entirely in this mode.
        if !f.autonomous && f.front.is_some()
            && f.aux_production.front_coverage.is_none()
            && f.aux_production.ground_ops.as_ref().is_none_or(|g| g.at != f.now)
        {
            let all_whitelisted = self.w15.candidates().iter()
                .chain(self.w15_compat.candidates().iter())
                .all(|c| Self::legacy_order_whitelist(&c.order) && !matches!(c.order, Order::FallBack { .. }))
                && self.w15.decisions().iter()
                    .chain(self.w15_compat.decisions().iter())
                    .all(|d| Self::legacy_order_whitelist(&d.order) && !matches!(d.order, Order::FallBack { .. }));
            if all_whitelisted {
                return true;
            }
        }
        if f.aux_production.front_coverage.is_some() {
            return false;
        }
        let now = f.now;
        // ground_ops can change route/strike/site-risk review. Theater /
        // operations / economy / ability frames only affect route-origins,
        // target positions, capture targets and factory-handoff facts; those
        // are checked below for the exact whitelisted simple orders.
        if f.aux_production.ground_ops.as_ref().is_some_and(|g| g.at == now) {
            return false;
        }
        if f.front.as_ref().is_some_and(|fr| fr.units.iter().any(|u| u.tactical.is_some())) {
            return false;
        }
        let mut actors = BTreeSet::new();
        let mut actor_ids = BTreeSet::new();
        let mut has_attack = false;
        let mut all_independent_simple = true;
        for c in self.w15.candidates().iter().chain(self.w15_compat.candidates().iter()) {
            if !Self::legacy_order_whitelist(&c.order) { return false; }
            actors.insert(c.actor.native);
            actor_ids.insert(c.actor);
            has_attack |= matches!(c.order, Order::Attack { .. } | Order::Advance { .. });
            all_independent_simple &= matches!(c.order,
                Order::Queue(_) | Order::QueueDefense(_) | Order::Train(..) | Order::Collect(..));
        }
        for d in self.w15.decisions().iter().chain(self.w15_compat.decisions().iter()) {
            if !Self::legacy_order_whitelist(&d.order) { return false; }
            actors.insert(d.actor.native);
            actor_ids.insert(d.actor);
            has_attack |= matches!(d.order, Order::Attack { .. } | Order::Advance { .. });
            all_independent_simple &= matches!(d.order,
                Order::Queue(_) | Order::QueueDefense(_) | Order::Train(..) | Order::Collect(..));
        }
        if all_independent_simple {
            // Pure production queue/train/collect asks are Independent at
            // SiteRisk/StrikeEscape and carry no attack target. They only need
            // their own actor absent from any front expected route, plus the
            // actor-specific withdrawal/protected/native-transit blockers;
            // unrelated tactical/specialist runtime state cannot remove them.
            if let Some(front) = f.front.as_ref()
                && front.units.iter().any(|u| actor_ids.contains(&u.id))
            {
                return false;
            }
            let transit = self.native_transit_actors(f);
            let protected = self.super_ops_protected_orders();
            let withdrawals = self.super_ops_withdrawals();
            if actor_ids.iter().any(|a| protected.contains_key(a))
                || actors.iter().any(|raw| withdrawals.contains_key(raw))
                || actor_ids.iter().any(|a| transit.contains(&a.native))
            {
                return false;
            }
        } else if !self.native_transit_actors(f).is_empty()
            || !self.super_ops_protected_orders().is_empty()
            || !self.super_ops_withdrawals().is_empty()
            || self.super_ops_muster().is_some()
            || self.shield_ops().is_some()
            || !self.ability_protection_windows(now).is_empty()
            || !self.super_ops_strike_orders(f).is_empty()
            || !self.shield_ops_confirmed_actors(now).is_empty()
            || !self.ability_protected().is_empty()
            || !self.specialist_targets().is_empty()
            || !self.group_sites().is_empty()
            || !self.captured_sites(now).is_empty()
            || !self.combat_cohorts().is_empty()
        {
            return false;
        }
        // Capture-prize/errand targets for an Attack/Advance can come from the
        // specialist frame; fall back to the full snapshot when present.
        if has_attack && f.aux_production.specialists.as_ref().is_some_and(|fr| fr.at == now) {
            return false;
        }
        // Factory-handoff facts block an exact actor; keep the full snapshot if
        // the current economy/ability frames hand off any involved actor.
        if f.aux_production.economy.as_ref().filter(|e| e.at == now).is_some_and(|e|
            e.handoffs.iter().any(|(raw, _)| actors.contains(raw)))
        {
            return false;
        }
        if f.aux_production.ability.as_ref().filter(|fr| fr.at == now)
            .and_then(|fr| fr.super_ops.as_ref())
            .is_some_and(|so| so.units.iter().any(|u|
                u.factory_handoff && actors.contains(&u.raw)))
        {
            return false;
        }
        true
    }
    /// True when every candidate/decision in this engine is proven to pass
    /// every hard review stage under the minimal legacy policy. No production
    /// pass registers evaluated backups, and the policy/state precondition
    /// guarantees revived alternatives satisfy the same predicate.
    pub(super) fn legacy_client_hard_reviews_all_pass(
        &self,
        f: &HostSnapshot,
        compat: bool,
        policy: &HardReviewPolicy,
    ) -> bool {
        if !policy.legacy_client_fast_path {
            return false;
        }
        let engine = if compat { &self.w15_compat } else { &self.w15 };
        let front = f.front.as_ref();
        let allowed = |actor: ActorId, order: &Order, pass: &str| -> bool {
            if !Self::legacy_order_whitelist(order) {
                return false;
            }
            if front.is_none() {
                return true;
            }
            match order {
                Order::Attack { ty, goal } | Order::Advance { ty, goal } => {
                    if !policy.legacy_client_front {
                        return false;
                    }
                    let Some(&(cell, xy)) = policy.legacy_front_contacts.get(&goal.target) else {
                        return false;
                    };
                    goal.cell == cell && goal.xy == xy
                        && policy.legacy_front_units.get(&actor) == Some(ty)
                }
                Order::FallBack { .. } => {
                    pass == w15::passes::SAFETY_FALLBACK.id
                        || pass == w15::passes::SAFETY_EVADE.id
                }
                Order::Queue(_) | Order::QueueDefense(_) | Order::Train(..) | Order::Collect(..) => {
                    policy.legacy_client_front || !policy.expected_routes.contains(&actor)
                }
                Order::Deploy { .. } | Order::Place(..) | Order::PlaceDefense(..)
                | Order::ManualMove { .. } | Order::Harvest { .. }
                | Order::RecoverHarvest { .. } => policy.legacy_client_front,
                _ => false,
            }
        };
        if !engine.candidates().iter().all(|c| allowed(c.actor, &c.order, c.pass)) {
            return false;
        }
        engine.decisions().iter().all(|d| {
            allowed(d.actor, &d.order, d.pass)
                || (matches!(d.order, Order::FallBack { .. })
                    && d.origin == DecisionOrigin::Review)
        })
    }

    /// Compact one-line review diagnostic for the host callback (no large
    /// Debug allocations): order tags + key gating flags.
    pub fn debug_review_diag(&self, f: &HostSnapshot) -> String {
        fn tag(o: &Order) -> &'static str {
            match o {
                Order::Queue(_) => "Q", Order::QueueDefense(_) => "QD",
                Order::Train(..) => "T", Order::Collect(..) => "C",
                Order::Deploy { .. } => "D", Order::Place(..) => "P",
                Order::FallBack { .. } => "F", Order::Attack { .. } => "A",
                Order::Advance { .. } => "V", Order::ManualMove { .. } => "M",
                Order::Harvest { .. } | Order::RecoverHarvest { .. } => "H",
                _ => "X",
            }
        }
        let mut c = String::new();
        for x in self.w15.candidates().iter().chain(self.w15_compat.candidates().iter()) {
            c.push_str(tag(&x.order)); c.push(',');
        }
        let mut d = String::new();
        for x in self.w15.decisions().iter().chain(self.w15_compat.decisions().iter()) {
            d.push_str(tag(&x.order)); d.push(',');
        }
        format!("fast={} cand=[{}] dec=[{}] fc={} gnd={} front={} econ={} abil={}",
            self.legacy_client_review_mode(f) as u8, c, d,
            f.aux_production.front_coverage.is_some() as u8,
            f.aux_production.ground_ops.as_ref().is_some_and(|g| g.at == f.now) as u8,
            f.front.is_some() as u8,
            f.aux_production.economy.as_ref().is_some_and(|e| e.at == f.now) as u8,
            f.aux_production.ability.as_ref().is_some_and(|fr| fr.at == f.now) as u8)
    }
    /// Minimal review policy guaranteed equivalent when the caller has
    /// already established `legacy_client_review_mode` for this frame.
    pub(super) fn w15_fast_review_policy(
        &self,
        f: &HostSnapshot,
        safety_veto: &BTreeSet<ActorId>,
        safety_replaced: &BTreeSet<ActorId>,
    ) -> HardReviewPolicy {
        HardReviewPolicy::legacy_snapshot(f, safety_veto, safety_replaced)
    }
    pub(super) fn w15_hard_review_policy(
        &self,
        f: &HostSnapshot,
        _compat: bool,
        safety_veto: &BTreeSet<ActorId>,
        safety_replaced: &BTreeSet<ActorId>,
    ) -> HardReviewPolicy {
        HardReviewPolicy::snapshot(self, f, safety_veto, safety_replaced)
    }

    /// Apply every hard stage in native order from the pure policy snapshot,
    /// restore evaluated backups (revalidated through the same policy), and
    /// run the late StrikeEscape stage after restore. No L2 task is cancelled
    /// here; NativeTransit cancellation happens only after a successful commit.
    pub(super) fn w15_apply_hard_reviews(
        &mut self,
        f: &HostSnapshot,
        facts: &w15::PermissionFacts,
        compat: bool,
        policy: &HardReviewPolicy,
    ) -> Result<(), w15::W15Error> {
        let _ = f;
        for stage in [
            ReviewStage::SiteRisk,
            ReviewStage::CapturePrize,
            ReviewStage::Liberation,
            ReviewStage::Superweapon,
            ReviewStage::FactoryHandoff,
            ReviewStage::Fortification,
            ReviewStage::NativeTransit,
            ReviewStage::ControllerReconcile,
        ] {
            let _ = self.fuel(match stage {
                ReviewStage::SiteRisk => "review_site_risk",
                ReviewStage::CapturePrize => "review_capture_prize",
                ReviewStage::Liberation => "review_liberation",
                ReviewStage::Superweapon => "review_superweapon",
                ReviewStage::FactoryHandoff => "review_factory_handoff",
                ReviewStage::Fortification => "review_fortification",
                ReviewStage::NativeTransit => "review_native_transit",
                ReviewStage::ControllerReconcile => "review_controller_reconcile",
                _ => "review_other",
            });
            let engine = if compat { &mut self.w15_compat } else { &mut self.w15 };
            let decisions = engine.decisions().to_vec();
            engine.review_retain(stage, |d| {
                ReviewReplay::keep(policy, stage, d, &decisions)
            })?;
        }
        let _ = self.fuel("review_before_restore");
        let engine = if compat { &mut self.w15_compat } else { &mut self.w15 };
        let restored = engine.restore_backups(facts, |backup| {
            let decision = Decision {
                id: 0,
                actor: backup.actor,
                rank: backup.rank,
                pass: backup.pass,
                order: backup.order.clone(),
                claims: backup.claims.clone(),
                protected: false,
                origin: DecisionOrigin::Fallback { source: backup.source },
            };
            policy.keep_restored(&decision)
        })?;
        let _ = restored;
        let _ = self.fuel("review_after_restore");
        let engine = if compat { &mut self.w15_compat } else { &mut self.w15 };
        let decisions = engine.decisions().to_vec();
        engine.review_retain(ReviewStage::StrikeEscape, |d| {
            ReviewReplay::keep(policy, ReviewStage::StrikeEscape, d, &decisions)
        })?;
        let _ = self.fuel("review_after_strike_escape");
        Ok(())
    }

    /// After a successful commit, cancel old active L2 tasks of transit actors
    /// except an actor whose committed decision is safety-urgent. If nothing
    /// committed (all filtered/failed), no task is cancelled.
    pub(super) fn w15_cancel_transit_tasks_after_commit(
        &mut self,
        compat: bool,
        policy: &HardReviewPolicy,
        committed_ids: &BTreeSet<u64>,
    ) {
        if policy.transit_actors.is_empty() || committed_ids.is_empty() {
            return;
        }
        let decisions = if compat {
            self.w15_compat.decisions().to_vec()
        } else {
            self.w15.decisions().to_vec()
        };
        for raw in &policy.transit_actors {
            let safety_committed = decisions.iter().any(|d| {
                committed_ids.contains(&d.id) && d.actor.native == *raw
                    && preserve_native_transit_urgent(d)
            });
            if safety_committed { continue; }
            let stale: Vec<_> = self.l2.task_ids().into_iter().filter(|id| {
                self.l2.task(*id).is_some_and(|t| t.state.active() && t.spec.actor.native == *raw)
            }).collect();
            for id in stale {
                self.l2.cancel(id);
                if self.job.is_some_and(|j| j.id == id) { self.job = None; }
                if self.defense_job.is_some_and(|j| j.id == id) { self.defense_job = None; }
            }
        }
    }
}

fn w15_super_ops_actor(f: &HostSnapshot, raw: i64, ty: i64) -> bool {
    f.own_types.iter()
        .find(|(id, t)| id.native == raw && *t == ty)
        .is_some_and(|(id, _)| {
            f.own_handles.contains(&raw) && f.auth.permits(*id, Domain::Forces)
        })
}

fn w15_super_ops_offsets(center: (u16, u16), offsets: &[(i32, i32)]) -> Option<BTreeSet<(u16, u16)>> {
    let mut out = BTreeSet::new();
    for &(dx, dy) in offsets {
        let x = i32::from(center.0).checked_add(dx)?;
        let y = i32::from(center.1).checked_add(dy)?;
        out.insert((u16::try_from(x).ok()?, u16::try_from(y).ok()?));
    }
    Some(out)
}

/// Pure source/seat geometry validation for a current muster quote. Mirrors
/// prepare_muster's source filter (Curtain/Shield, eta<=450, money_ok, stock
/// 2..=25 offsets, duration>90) without inventing missing Host facts.
fn w15_super_ops_muster_source_valid(so: &ability::SuperOpsFrame, m: &ability::Muster) -> bool {
    if !matches!(m.kind, ability::Kind::Curtain | ability::Kind::Shield) {
        return false;
    }
    let Some(src) = so.sources.iter().find(|s| s.raw == m.source_raw
        && s.ty == m.source_ty && s.type_id == m.source_type_id) else {
        return false;
    };
    if src.kind != m.kind || src.eta > 450 || !src.money_ok
        || src.iron_curtain_duration <= 90
        || !(2..=25).contains(&src.offsets.len())
        || m.slots.len() < 2 || m.slots.len() > src.offsets.len()
    {
        return false;
    }
    let Some(posts) = w15_super_ops_offsets(m.center, &src.offsets) else {
        return false;
    };
    let mut seen_posts = BTreeSet::new();
    for post in m.slots.values() {
        if !posts.contains(post) || !seen_posts.insert(*post) {
            return false;
        }
    }
    true
}

/// Pure target validation: a current visible, non-invulnerable, living
/// strategic enemy (same predicate as prepare_muster / curtain_objective).
fn w15_super_ops_muster_target_valid(so: &ability::SuperOpsFrame, target: i64) -> bool {
    so.enemies.iter().any(|e| e.raw == target && e.visible && e.building
        && !e.invulnerable && e.hp > 0
        && (e.base_defense || e.factory || e.build_const_eligible
            || e.resource_destination || e.power > 0))
}

fn w15_super_ops_muster_valid(f: &HostSnapshot, m: &ability::Muster) -> bool {
    if m.slots.len() < 2 || !matches!(m.kind, ability::Kind::Curtain | ability::Kind::Shield) {
        return false;
    }
    let Some(target) = m.target else { return false; };
    let Some(so) = f.aux_production.ability.as_ref().filter(|fr| fr.at == f.now)
        .and_then(|fr| fr.super_ops.as_ref())
        .filter(|s| s.at == f.now && s.complete) else {
        return false;
    };
    if !w15_super_ops_muster_source_valid(so, m)
        || !w15_super_ops_muster_target_valid(so, target)
    {
        return false;
    }
    let Some(src) = so.sources.iter().find(|s| s.raw == m.source_raw
        && s.ty == m.source_ty && s.type_id == m.source_type_id
        && s.kind == m.kind) else {
        return false;
    };
    let Some(posts) = w15_super_ops_offsets(m.center, &src.offsets) else {
        return false;
    };
    for (&raw, &post_cell) in &m.slots {
        if !posts.contains(&post_cell) {
            return false;
        }
        let Some(u) = so.units.iter().find(|u| u.raw == raw) else {
            return false;
        };
        if !u.controllable || u.in_service || u.cell != post_cell
            || u.destination.is_some() || u.attack_target.is_some()
            || u.warping || u.health_permille < 500 || u.safety_reserved
        {
            return false;
        }
        if !w15_super_ops_actor(f, raw, u.ty) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    impl HardReviewPolicy {
        fn test_controller_only(now: Tick, waves: Vec<front::CohortStatus>) -> Self {
            Self {
                now,
                safety_veto: BTreeSet::new(),
                safety_replaced: BTreeSet::new(),
                routes: BTreeMap::new(),
                expected_routes: BTreeSet::new(),
                route_origins: BTreeMap::new(),
                route_context:false,
                attack_postures: BTreeMap::new(),
                ground_hazards_unknown:false,
                projectile_catalog_complete:None,
                incoming_resolved:None,
                projectile_zones:Vec::new(),
                projectile_uncertain_zones:Vec::new(),
                strike_zones: Vec::new(),
                strike_guns: Vec::new(),
                strike_warning_incomplete: false,
                installed_bunkers: BTreeSet::new(),
                scheduled_release: BTreeSet::new(),
                transit_actors: BTreeSet::new(),
                super_protected: BTreeSet::new(),
                super_windows: Vec::new(),
                super_strike_orders: Vec::new(),
                super_withdrawals: BTreeSet::new(),
                shield_ops_present: false,
                shield_ops_striking: false,
                shield_ops_confirmed: BTreeSet::new(),
                shield_ops_commitments: BTreeSet::new(),
                super_muster: None,
                super_muster_valid: true,
                super_muster_slots: BTreeMap::new(),
                super_allowed_forces: BTreeSet::new(),
        capture_targets: BTreeSet::new(),
        errand_targets: BTreeSet::new(),
                factory_handoff: BTreeSet::new(),
                controller_waves: waves,
                target_xy: BTreeMap::new(),
                liberation_blocked: BTreeSet::new(),
                legacy_client_front: false,
                legacy_front_contacts: BTreeMap::new(),
                legacy_front_units: BTreeMap::new(),
                legacy_client_fast_path: false,
            }
        }
    }

    #[test]
    fn route_footprint_unknown_is_not_local_and_nonfront_warning_crossing_is_reviewed(){
        use super::super::{hospital,maintenance,specialist};
        let actor=ActorId{session:1,native:2,incarnation:1};
        let site=ActorId{session:1,native:3,incarnation:1};
        let at=CellKey((2i64<<48)|(10i64<<16)|20);
        let destination=CellKey((2i64<<48)|(30i64<<16)|20);
        let warning=CellKey((2i64<<48)|(20i64<<16)|20);
        let mut policy=HardReviewPolicy::test_controller_only(1,vec![]);
        policy.route_context=true;
        policy.route_origins.insert(actor,Some((10,20)));
        policy.strike_zones.push(ground_ops::StrikeZone{center:post((20,20)),kinds:1,radius:2});
        policy.strike_guns.push(site_risk::Envelope{at:(20,20),reach:3});
        let dec=|order|Decision{id:1,actor,rank:3,pass:"runtime",order,
            claims:vec![],protected:false,origin:DecisionOrigin::Ranked};
        let q=hospital::Quote{at:1,patient:specialist::Identity{id:actor,ty:70},
            from:post((30,20)),hp:200,strength:1000,
            facility:specialist::Identity{id:site,ty:90},location:post((31,20))};
        let approach=Order::HospitalApproach{a:hospital::Approach{q,start:post((10,20))}};
        assert_eq!(policy.order_route(&approach),OrderRoute::Transit(Some((30,20))));
        assert!(!policy.keep(ReviewStage::StrikeEscape,&dec(approach),&[]));
        let enter=Order::Hospital{q};
        assert_eq!(policy.order_route(&enter),OrderRoute::Transit(Some((31,20))));
        assert!(!policy.keep(ReviewStage::StrikeEscape,&dec(enter),&[]));
        let avoid=Order::Asset{a:maintenance::AssetOrder::AvoidMiner(maintenance::MinerAvoid{
            tick:1,miner:specialist::Identity{id:actor,ty:70},from:post((10,20)),post:post((30,20))})};
        assert_eq!(policy.order_route(&avoid),OrderRoute::Transit(Some((30,20))));
        assert!(!policy.keep(ReviewStage::StrikeEscape,&dec(avoid),&[]));
        let unknown=Order::Grind{ty:70,at,target:99};
        assert_eq!(policy.order_route(&unknown),OrderRoute::Transit(None));
        assert!(!policy.keep(ReviewStage::SiteRisk,&dec(unknown),&[]));
        assert!(!policy.keep(ReviewStage::StrikeEscape,&dec(unknown),&[]));
        // A producer doesn't traverse a placement route. The destination
        // itself, not the producer-to-site line, must avoid public strikes.
        assert!(!policy.keep(ReviewStage::StrikeEscape,&dec(Order::Place(88,warning)),&[]));
        assert!(policy.keep(ReviewStage::StrikeEscape,&dec(Order::Place(88,destination)),&[]));
        assert!(policy.keep(ReviewStage::StrikeEscape,&dec(Order::Queue(88)),&[]));
        let stop=Order::CrateStop{ty:70,at,cell:destination};
        assert_eq!(policy.order_route(&stop),OrderRoute::Local);
        assert!(policy.keep(ReviewStage::SiteRisk,&dec(stop),&[]));
        let move_to=Order::MusterMove{ty:70,at,cell:destination};
        assert!(!policy.keep(ReviewStage::StrikeEscape,&dec(move_to),&[]));
        // A different currently observed position contradicts the first;
        // later identical observations may not silently revive it.
        merge_position(&mut policy.route_origins,actor,(11,20));
        merge_position(&mut policy.route_origins,actor,(10,20));
        assert_eq!(policy.origin_xy(actor),None);
        assert!(!policy.keep(ReviewStage::StrikeEscape,&dec(move_to),&[]));
        assert!(cell_xy(CellKey((2i64<<48)|(1i64<<32)|20)).is_none());
    }

    #[test]
    fn route_ballistic_coverage_is_actor_local_and_positive_geometry_still_vetoes(){
        let a=ActorId{session:1,native:2,incarnation:1};
        let b=ActorId{session:1,native:3,incarnation:1};
        let at=CellKey((2i64<<48)|(10i64<<16)|20);
        let cell=CellKey((2i64<<48)|(30i64<<16)|20);
        let mut p=HardReviewPolicy::test_controller_only(1,vec![]);
        p.route_context=true;
        for actor in [a,b]{
            p.expected_routes.insert(actor);
            p.routes.insert(actor,ActorRoute{pos:(10,20),guns:vec![],hazards_known:true});
        }
        p.projectile_catalog_complete=Some(true);
        p.incoming_resolved=Some(BTreeSet::from([a]));
        let decide=|actor,order|Decision{id:1,actor,rank:3,pass:"runtime",order,
            claims:vec![],protected:false,origin:DecisionOrigin::Ranked};
        let travel=Order::MusterMove{ty:70,at,cell};
        assert!(p.keep(ReviewStage::SiteRisk,&decide(a,travel),&[]));
        assert!(!p.keep(ReviewStage::SiteRisk,&decide(b,travel),&[]));
        // No route movement needed for Stop even if actor's incoming
        // correlation or gun review is incomplete (other permission gates remain).
        assert!(p.keep(ReviewStage::SiteRisk,&decide(b,Order::CrateStop{ty:70,at,cell}),&[]));
        p.projectile_zones.push(site_risk::Envelope{at:(20,20),reach:1});
        assert!(!p.keep(ReviewStage::SiteRisk,&decide(a,travel),&[]));
        p.projectile_zones.clear();
        p.projectile_uncertain_zones.push(site_risk::Envelope{at:(20,20),reach:10});
        assert!(!p.keep(ReviewStage::SiteRisk,&decide(a,travel),&[]));
        p.projectile_uncertain_zones.clear();
        p.projectile_catalog_complete=Some(false);
        assert!(!p.keep(ReviewStage::SiteRisk,&decide(a,travel),&[]));
        assert!(p.keep(ReviewStage::SiteRisk,&decide(a,Order::FallBack{ty:70,post:post((30,20))}),&[]));
    }

    #[test]
    fn controller_reconcile_retains_only_active_wave_target_attacks() {
        let actor = ActorId { session: 1, native: 2, incarnation: 1 };
        let wave = front::CohortStatus {
            target: (90, 191),
            started: 0,
            desired: 2,
            anchor: (10, 10),
            deadline: 100,
            members: vec![actor],
            confirmed_losses: 0,
            replacements: 0,
            assembling: false,
        };
        let policy = HardReviewPolicy::test_controller_only(1, vec![wave]);
        let decision = |order: Order| Decision {
            id: 1,
            actor,
            rank: 3,
            pass: "runtime",
            order,
            claims: Vec::new(),
            protected: false,
            origin: DecisionOrigin::Ranked,
        };
        let contact = |target: i64| front::Contact {
            target,
            ty: 191,
            hp: 500,
            cell: CellKey(0),
            xy: (10, 10),
            building: true,
        };
        let correct = Order::Attack { ty: 70, goal: contact(90) };
        let other = Order::Attack { ty: 70, goal: contact(91) };
        assert!(policy.keep(ReviewStage::ControllerReconcile, &decision(correct), &[]));
        assert!(!policy.keep(ReviewStage::ControllerReconcile, &decision(other), &[]));
        let safety = Order::FallBack {
            ty: 70,
            post: front::rotation::Post { cell: CellKey(0), xy: (5, 5) },
        };
        assert!(policy.keep(ReviewStage::ControllerReconcile, &decision(safety), &[]),
            "safety urgent survives controller reconciliation");
    }

    #[test]
    fn round18_attack_targets_reconcile_and_bunker_exit_survives_fortification() {
        let actor = ActorId { session: 1, native: 2, incarnation: 1 };
        let wave = front::CohortStatus {
            target: (90, 191),
            started: 0,
            desired: 2,
            anchor: (10, 10),
            deadline: 100,
            members: vec![actor],
            confirmed_losses: 0,
            replacements: 0,
            assembling: false,
        };
        let mut policy = HardReviewPolicy::test_controller_only(1, vec![wave]);
        let decision = |order: Order| Decision {
            id: 1,
            actor,
            rank: 3,
            pass: "runtime",
            order,
            claims: Vec::new(),
            protected: false,
            origin: DecisionOrigin::Ranked,
        };
        let at = CellKey(1);
        for order in [
            Order::NeutralControl { ty: 70, at, target: 90 },
            Order::ProtectedStrike { ty: 70, at, target: 90 },
            Order::PlantC4 { ty: 70, at, target: 90 },
        ] {
            assert!(policy.keep(ReviewStage::ControllerReconcile, &decision(order), &[]),
                "matching target kept: {order:?}");
            let wrong = match order {
                Order::NeutralControl { ty, at, .. } =>
                    Order::NeutralControl { ty, at, target: 91 },
                Order::ProtectedStrike { ty, at, .. } =>
                    Order::ProtectedStrike { ty, at, target: 91 },
                Order::PlantC4 { ty, at, .. } => Order::PlantC4 { ty, at, target: 91 },
                _ => unreachable!(),
            };
            assert!(!policy.keep(ReviewStage::ControllerReconcile, &decision(wrong), &[]),
                "wrong wave target dropped: {wrong:?}");
        }
        policy.installed_bunkers.insert(actor.native as u64);
        let stop = Order::CrateStop { ty: 70, at, cell: CellKey(2) };
        assert!(!policy.keep(ReviewStage::Fortification, &decision(stop), &[]));
        let exit = Order::Bunker { ty: 70, at, site: 92, exit: true };
        assert!(policy.keep(ReviewStage::Fortification, &decision(exit), &[]),
            "explicit Bunker exit is the installed actor's release order");
        assert!(!policy.keep(ReviewStage::Fortification,
            &decision(Order::Bunker { ty: 70, at, site: 92, exit: false }), &[]));
    }

    #[test]
    fn round18_strike_escape_maps_new_orders_and_keeps_withdrawal_and_protected() {
        let actor = ActorId { session: 1, native: 2, incarnation: 1 };
        let mut policy = HardReviewPolicy::test_controller_only(1, vec![]);
        policy.routes.insert(actor, ActorRoute { pos: (22, 20), guns: Vec::new(), hazards_known: true });
        policy.strike_zones.push(ground_ops::StrikeZone {
            center: post((20, 20)), kinds: 1, radius: 4,
        });
        policy.target_xy.insert(91, (30, 20));
        policy.target_xy.insert(92, (20, 21));
        let decision = |order: Order| Decision {
            id: 1,
            actor,
            rank: 3,
            pass: "runtime",
            order,
            claims: Vec::new(),
            protected: false,
            origin: DecisionOrigin::Ranked,
        };
        let native_cell = |x: u16, y: u16| CellKey((2i64 << 48) | (i64::from(x) << 16) | i64::from(y));
        let runtime_cell = |x: u16, y: u16| CellKey(1 + i64::from(x) + 512 * i64::from(y));
        let outside = native_cell(30, 20);
        let inside = native_cell(20, 21);
        let at = native_cell(22, 20);
        assert_eq!(policy.order_destination_xy(&Order::MusterMove { ty: 70, at, cell: outside }),
            Some((30, 20)));
        assert_eq!(policy.order_destination_xy(&Order::MusterMove { ty: 70, at, cell: runtime_cell(30, 20) }),
            Some((30, 20)));
        assert_eq!(policy.order_destination_xy(&Order::FortificationMove { ty: 70, at, cell: outside }),
            Some((30, 20)));
        assert_eq!(policy.order_destination_xy(&Order::ForceAttackCell { ty: 70, at, cell: inside }),
            Some((20, 21)));
        assert_eq!(policy.order_destination_xy(&Order::ProtectedStrike { ty: 70, at, target: 91 }),
            Some((30, 20)));
        assert_eq!(policy.order_destination_xy(&Order::ProtectedStrike { ty: 70, at, target: 92 }),
            Some((20, 21)));
        let muster_out = Order::MusterMove { ty: 70, at, cell: outside };
        let muster_in = Order::MusterMove { ty: 70, at, cell: inside };
        let fort_in = Order::FortificationMove { ty: 70, at, cell: inside };
        assert!(policy.keep(ReviewStage::StrikeEscape, &decision(muster_out), &[]));
        assert!(!policy.keep(ReviewStage::StrikeEscape, &decision(muster_in), &[]));
        assert!(!policy.keep(ReviewStage::StrikeEscape, &decision(fort_in), &[]));
        let withdrawal_in = Order::WithdrawalMove { ty: 70, at, cell: inside };
        assert!(policy.keep(ReviewStage::StrikeEscape, &decision(withdrawal_in), &[]),
            "superweapon withdrawal is not replaced by strike escape");
        assert!(policy.keep(ReviewStage::StrikeEscape,
            &decision(Order::WithdrawalStop { ty: 70, at }), &[]));
        assert!(policy.keep(ReviewStage::StrikeEscape,
            &decision(Order::Bunker { ty: 70, at, site: 92, exit: true }), &[]));
        let strike_out = Order::ProtectedStrike { ty: 70, at, target: 91 };
        let strike_in = Order::ProtectedStrike { ty: 70, at, target: 92 };
        let strike_unknown = Order::ProtectedStrike { ty: 70, at, target: 99 };
        assert!(policy.keep(ReviewStage::StrikeEscape, &decision(strike_out), &[]));
        assert!(!policy.keep(ReviewStage::StrikeEscape, &decision(strike_in), &[]));
        assert!(!policy.keep(ReviewStage::StrikeEscape, &decision(strike_unknown), &[]),
            "unknown target xy fails closed for ordinary protected strike");
        policy.super_protected.insert(actor);
        assert!(policy.keep(ReviewStage::StrikeEscape, &decision(strike_in), &[]),
            "protected commitment is not removed by late strike escape");
        let safety = Order::FallBack {
            ty: 70,
            post: front::rotation::Post { cell: outside, xy: (30, 20) },
        };
        assert!(policy.keep(ReviewStage::StrikeEscape, &decision(safety), &[]));
    }

    #[test]
    fn shield_ops_confirmed_protected_strike_requires_live_commitment_and_withdrawal_safety_survive() {
        let actor = ActorId { session: 1, native: 2, incarnation: 1 };
        let at = CellKey(1);
        let mut policy = HardReviewPolicy::test_controller_only(50, vec![]);
        policy.super_protected.insert(actor);
        policy.super_windows.push(ability::ProtectionWindow {
            center: post((40, 40)), radius: 5, actors: vec![actor.native],
            launched: 10, until: 100,
        });
        policy.super_strike_orders.push(ability::StrikeOrder {
            actor, ty: 102, target: 90, target_cell: post((50, 50)), from: post((40, 40)),
        });
        policy.super_allowed_forces.insert(actor);
        policy.shield_ops_present = true;
        policy.shield_ops_striking = true;
        policy.shield_ops_confirmed.insert(actor.native);
        policy.shield_ops_commitments.insert((actor, 90));
        let decision = |order: Order| Decision {
            id: 1,
            actor,
            rank: 3,
            pass: "runtime",
            order,
            claims: Vec::new(),
            protected: false,
            origin: DecisionOrigin::Ranked,
        };
        let strike = Order::ProtectedStrike { ty: 102, at, target: 90 };
        assert!(policy.keep(ReviewStage::Superweapon, &decision(strike), &[]),
            "confirmed shield actor with live window/commitment/strike order kept");
        policy.shield_ops_confirmed.clear();
        assert!(!policy.keep(ReviewStage::Superweapon, &decision(strike), &[]),
            "unconfirmed shield actor rejected");
        policy.shield_ops_confirmed.insert(actor.native);
        policy.shield_ops_commitments.clear();
        assert!(!policy.keep(ReviewStage::Superweapon, &decision(strike), &[]),
            "missing shield_ops commitment rejected");
        policy.shield_ops_commitments.insert((actor, 90));
        policy.now = 120;
        assert!(!policy.keep(ReviewStage::Superweapon, &decision(strike), &[]),
            "expired protection window rejected");
        policy.now = 50;
        policy.shield_ops_striking = false;
        assert!(!policy.keep(ReviewStage::Superweapon, &decision(strike), &[]),
            "withdrawing/unknown shield_ops stage rejected");
        policy.shield_ops_striking = true;
        policy.shield_ops_present = false;
        assert!(policy.keep(ReviewStage::Superweapon, &decision(strike), &[]),
            "old Host without shield_ops keeps prior window/strike rules");
        policy.shield_ops_present = true;
        policy.super_withdrawals.insert(actor.native);
        assert!(!policy.keep(ReviewStage::Superweapon, &decision(strike), &[]),
            "withdrawal actor cannot issue protected strike");
        let withdrawal_move = Order::WithdrawalMove { ty: 102, at, cell: CellKey(30) };
        let withdrawal_stop = Order::WithdrawalStop { ty: 102, at };
        assert!(policy.keep(ReviewStage::Superweapon, &decision(withdrawal_move), &[]));
        assert!(policy.keep(ReviewStage::Superweapon, &decision(withdrawal_stop), &[]));
        let safety = Order::FallBack {
            ty: 102, post: front::rotation::Post { cell: at, xy: (30, 30) },
        };
        assert!(policy.keep(ReviewStage::Superweapon, &decision(safety), &[]),
            "safety FallBack survives shield_ops superweapon review");
        let urgent = Decision {
            origin: DecisionOrigin::Review,
            ..decision(Order::ProtectedStrike { ty: 102, at, target: 90 })
        };
        assert!(policy.keep(ReviewStage::Superweapon, &urgent, &[]),
            "review-origin safety decision survives");
    }

    #[test]
    fn superweapon_reviewer_covers_protected_new_orders_muster_withdrawal_and_restore() {
        let actor = ActorId { session: 1, native: 2, incarnation: 1 };
        let other = ActorId { session: 1, native: 9, incarnation: 1 };
        let at = CellKey(1);
        let native_cell = |x: u16, y: u16| CellKey((2i64 << 48) | (i64::from(x) << 16) | i64::from(y));
        let runtime_cell = |x: u16, y: u16| CellKey(1 + i64::from(x) + 512 * i64::from(y));
        let decision = |who: ActorId, order: Order| Decision {
            id: 1, actor: who, rank: 3, pass: "runtime", order, claims: Vec::new(),
            protected: false, origin: DecisionOrigin::Ranked,
        };
        let restore_decision = |who: ActorId, order: Order| Decision {
            origin: DecisionOrigin::Fallback { source: "backup" },
            ..decision(who, order)
        };
        let mut policy = HardReviewPolicy::test_controller_only(50, vec![]);
        policy.super_protected.insert(actor);
        policy.super_windows.push(ability::ProtectionWindow {
            center: post((40, 40)), radius: 5, actors: vec![actor.native],
            launched: 10, until: 100,
        });
        policy.super_strike_orders.push(ability::StrikeOrder {
            actor, ty: 102, target: 90, target_cell: post((50, 50)), from: post((40, 40)),
        });
        policy.super_allowed_forces.insert(actor);
        let exact = Order::ProtectedStrike { ty: 102, at, target: 90 };
        assert!(policy.keep(ReviewStage::Superweapon, &decision(actor, exact), &[]));
        assert!(policy.keep(ReviewStage::Superweapon,
            &decision(actor, Order::Attack { ty: 102, goal: front::Contact {
                target: 90, ty: 191, hp: 500, cell: at, xy: (50, 50), building: true } }), &[]));
        assert!(policy.keep(ReviewStage::Superweapon,
            &decision(actor, Order::PlantC4 { ty: 102, at, target: 90 }), &[]));
        assert!(!policy.keep(ReviewStage::Superweapon,
            &decision(actor, Order::PlantC4 { ty: 102, at, target: 91 }), &[]));
        // Restored backups pass the same full reviewer stack (all stages except
        // late StrikeEscape, which runs after restore).
        assert!(policy.keep_restored(&restore_decision(actor, exact)),
            "restored protected exact strike survives failure restore review");
        assert!(policy.keep_restored(&restore_decision(other,
            Order::Attack { ty: 70, goal: front::Contact {
                target: 91, ty: 191, hp: 500, cell: at, xy: (50, 50), building: true } })),
            "restored ordinary attack remains allowed");
        // New Order coverage: protected actors cannot bypass exact commitment
        // through cell-only ForceAttackCell, muster, ring-clear or economic orders.
        for denied in [
            Order::ForceAttackCell { ty: 102, at, cell: native_cell(50, 50) },
            Order::FortificationMove { ty: 102, at, cell: native_cell(50, 50) },
            Order::MusterMove { ty: 102, at, cell: native_cell(50, 50) },
            Order::Grind { ty: 102, at, target: 90 },
            Order::Bunker { ty: 102, at, site: 91, exit: false },
            Order::WithdrawalMove { ty: 102, at, cell: native_cell(50, 50) },
        ] {
            assert!(!policy.keep(ReviewStage::Superweapon, &decision(actor, denied), &[]),
                "protected actor denied: {denied:?}");
        }
        assert!(policy.keep(ReviewStage::Superweapon,
            &decision(actor, Order::Bunker { ty: 102, at, site: 91, exit: true }), &[]));
        // Unprotected actors cannot issue ProtectedStrike, while ordinary new
        // orders remain governed by their own stages/Host admission.
        assert!(!policy.keep(ReviewStage::Superweapon, &decision(other, exact), &[]));
        assert!(policy.keep(ReviewStage::Superweapon,
            &decision(other, Order::ForceAttackCell { ty: 70, at, cell: native_cell(50, 50) }), &[]));
        assert!(policy.keep(ReviewStage::Superweapon,
            &decision(other, Order::PlantC4 { ty: 70, at, target: 91 }), &[]));
        // Withdrawal actor may only withdraw (or explicit Bunker exit/safety);
        // all other plans fail closed, including new Orders.
        policy.super_withdrawals.insert(actor.native);
        assert!(policy.keep(ReviewStage::Superweapon,
            &decision(actor, Order::WithdrawalMove { ty: 102, at, cell: native_cell(50, 50) }), &[]));
        assert!(policy.keep(ReviewStage::Superweapon,
            &decision(actor, Order::WithdrawalStop { ty: 102, at: native_cell(50, 50) }), &[]));
        for denied in [
            Order::Attack { ty: 102, goal: front::Contact {
                target: 90, ty: 191, hp: 500, cell: at, xy: (50, 50), building: true } },
            Order::PlantC4 { ty: 102, at, target: 90 },
            Order::ForceAttackCell { ty: 102, at, cell: native_cell(50, 50) },
            Order::MusterMove { ty: 102, at, cell: native_cell(50, 50) },
            Order::Grind { ty: 102, at, target: 90 },
        ] {
            assert!(!policy.keep(ReviewStage::Superweapon, &decision(actor, denied), &[]),
                "withdrawing actor denied: {denied:?}");
        }
        assert!(policy.keep(ReviewStage::Superweapon,
            &decision(actor, Order::Bunker { ty: 102, at, site: 91, exit: true }), &[]));
        let safety = Order::FallBack { ty: 102, post: front::rotation::Post { cell: at, xy: (30, 30) } };
        assert!(policy.keep(ReviewStage::Superweapon, &decision(actor, safety), &[]));
        // Muster seats: MusterMove and Muster stop (WithdrawalStop encoding)
        // require exact current seat/cell; unknown actors/positions fail closed.
        let mut muster = HardReviewPolicy::test_controller_only(50, vec![]);
        muster.super_muster = Some((100, 200, ability::Kind::Curtain, Some(90)));
        muster.super_muster_valid = true;
        muster.super_muster_slots.insert(actor.native, (50, 50));
        let move_ok = Order::MusterMove { ty: 102, at, cell: native_cell(50, 50) };
        let move_ok_runtime = Order::MusterMove { ty: 102, at, cell: runtime_cell(50, 50) };
        let move_bad = Order::MusterMove { ty: 102, at, cell: native_cell(51, 50) };
        assert!(muster.keep(ReviewStage::Superweapon, &decision(actor, move_ok), &[]));
        assert!(muster.keep(ReviewStage::Superweapon, &decision(actor, move_ok_runtime), &[]));
        assert!(!muster.keep(ReviewStage::Superweapon, &decision(actor, move_bad), &[]));
        assert!(!muster.keep(ReviewStage::Superweapon,
            &decision(other, Order::MusterMove { ty: 70, at, cell: native_cell(50, 50) }), &[]));
        assert!(muster.keep(ReviewStage::Superweapon,
            &decision(actor, Order::WithdrawalStop { ty: 102, at: runtime_cell(50, 50) }), &[]));
        assert!(!muster.keep(ReviewStage::Superweapon,
            &decision(actor, Order::WithdrawalStop { ty: 102, at: native_cell(51, 50) }), &[]));
        assert!(!muster.keep(ReviewStage::Superweapon,
            &decision(actor, Order::WithdrawalMove { ty: 102, at, cell: native_cell(50, 50) }), &[]));
        // Success/fallback restore uses the same reviewer checks and fails closed.
        assert!(!muster.keep_restored(&restore_decision(other,
            Order::ProtectedStrike { ty: 70, at, target: 91 })));
        assert!(muster.keep_restored(&restore_decision(actor, move_ok)));
        assert!(!muster.keep_restored(&restore_decision(actor,
            Order::MusterMove { ty: 102, at, cell: native_cell(51, 50) })));
        assert!(policy.keep_restored(&restore_decision(actor, Order::WithdrawalMove {
            ty: 102, at, cell: native_cell(50, 50) })));
        assert!(!policy.keep_restored(&restore_decision(actor,
            Order::ForceAttackCell { ty: 102, at, cell: native_cell(50, 50) })));
    }

    #[test]
    fn superweapon_muster_source_and_target_helpers_fail_closed() {
        let enemy = |raw: i64| ability::SuperOpsEnemy {
            raw, ty: 191, cell: (45, 40), building: true, base_defense: false,
            factory: false, build_const_eligible: false, resource_destination: false,
            hp: 500, invulnerable: false, visible: true, cost: 500, power: 100,
            target: None, operational: true, infantry: false, vehicle: false,
        };
        let source = ability::SuperOpsSource {
            raw: 100, ty: 200, type_id: 3, kind: ability::Kind::Curtain,
            ready: false, eta: 100, percent: 50,
            offsets: vec![(0, 0), (1, 0)], iron_curtain_duration: 300,
            money_ok: true, source_cell: None,
        };
        let slots: BTreeMap<i64, (u16, u16)> =
            [(2, (40, 40)), (3, (41, 40))].into_iter().collect();
        let muster = ability::Muster {
            source_raw: 100, source_ty: 200, source_type_id: 3, kind: ability::Kind::Curtain,
            center: (40, 40), slots, best: 0, progress: 0, charge_eta: 100, target: Some(90),
        };
        let mut frame = ability::SuperOpsFrame {
            complete: true, sources: vec![source], enemies: vec![enemy(90)],
            ..Default::default()
        };
        assert!(w15_super_ops_muster_source_valid(&frame, &muster));
        assert!(w15_super_ops_muster_target_valid(&frame, 90));
        assert!(!w15_super_ops_muster_target_valid(&frame, 91));
        let mut bad = frame.clone();
        bad.enemies[0].visible = false;
        assert!(!w15_super_ops_muster_target_valid(&bad, 90));
        let mut bad = frame.clone();
        bad.enemies[0].invulnerable = true;
        assert!(!w15_super_ops_muster_target_valid(&bad, 90));
        let mut bad = frame.clone();
        bad.enemies[0].hp = 0;
        assert!(!w15_super_ops_muster_target_valid(&bad, 90));
        let mut bad = frame.clone();
        bad.enemies[0].power = 0;
        assert!(!w15_super_ops_muster_target_valid(&bad, 90));
        let mut bad = frame.clone();
        bad.sources[0].eta = 451;
        assert!(!w15_super_ops_muster_source_valid(&bad, &muster));
        let mut bad = frame.clone();
        bad.sources[0].money_ok = false;
        assert!(!w15_super_ops_muster_source_valid(&bad, &muster));
        let mut bad = frame.clone();
        bad.sources[0].iron_curtain_duration = 90;
        assert!(!w15_super_ops_muster_source_valid(&bad, &muster));
        let mut bad = frame.clone();
        bad.sources[0].offsets = vec![(0, 0)];
        assert!(!w15_super_ops_muster_source_valid(&bad, &muster));
        let mut bad = muster.clone();
        bad.kind = ability::Kind::Shield;
        assert!(!w15_super_ops_muster_source_valid(&frame, &bad));
        let mut bad = muster.clone();
        bad.slots.insert(3, (42, 40));
        assert!(!w15_super_ops_muster_source_valid(&frame, &bad),
            "slot outside source offsets rejected");
        let mut bad = muster.clone();
        bad.slots.insert(3, (40, 40));
        assert!(!w15_super_ops_muster_source_valid(&frame, &bad),
            "duplicate slot post rejected");
        frame.enemies.clear();
        assert!(!w15_super_ops_muster_target_valid(&frame, 90));
    }

    #[test]
    fn strike_escape_fails_closed_on_incomplete_warning_scan_and_unknown_tactical_hazards() {
        let actor = ActorId { session: 1, native: 2, incarnation: 1 };
        let native_cell = |x: u16, y: u16| {
            CellKey((2i64 << 48) | (i64::from(x) << 16) | i64::from(y))
        };
        let decision = |order: Order| Decision {
            id: 1, actor, rank: 3, pass: "runtime", order, claims: Vec::new(),
            protected: false, origin: DecisionOrigin::Ranked,
        };
        let mut policy = HardReviewPolicy::test_controller_only(1, vec![]);
        policy.routes.insert(actor, ActorRoute {
            pos: (22, 20), guns: Vec::new(), hazards_known: true,
        });
        let ordinary = Order::MusterMove {
            ty: 70, at: native_cell(22, 20), cell: native_cell(30, 20),
        };
        let safety = Order::FallBack { ty: 70, post: post((30, 20)) };
        // An incomplete visible-warning scan is Unknown, not safe. Safety
        // urgent FallBack still survives.
        policy.strike_warning_incomplete = true;
        assert!(!policy.keep(ReviewStage::StrikeEscape, &decision(ordinary.clone()), &[]));
        assert!(policy.keep(ReviewStage::StrikeEscape, &decision(safety.clone()), &[]));
        // A complete empty scan permits ordinary plans when no public warning
        // covers the route; forecast/damage data are not consumed here.
        policy.strike_warning_incomplete = false;
        assert!(policy.keep(ReviewStage::StrikeEscape, &decision(ordinary.clone()), &[]));
        // Only a public warning zone covering the actor changes this decision.
        policy.strike_zones.push(ground_ops::StrikeZone {
            center: post((20, 20)), kinds: 1, radius: 4,
        });
        let inside = Order::MusterMove {
            ty: 70, at: native_cell(22, 20), cell: native_cell(22, 20),
        };
        assert!(!policy.keep(ReviewStage::StrikeEscape, &decision(inside), &[]));
        assert!(policy.keep(ReviewStage::StrikeEscape, &decision(ordinary), &[]),
            "an outward move from a covered origin remains a permitted escape under native safe_leg");
        // Incomplete current tactical hazards must fail closed in SiteRisk
        // rather than treating an unknown gun list as clear.
        policy.routes.insert(actor, ActorRoute {
            pos: (22, 20), guns: Vec::new(), hazards_known: false,
        });
        let ordinary = Order::MusterMove {
            ty: 70, at: native_cell(22, 20), cell: native_cell(30, 20),
        };
        assert!(!policy.keep(ReviewStage::SiteRisk, &decision(ordinary), &[]));
        assert!(policy.keep(ReviewStage::SiteRisk, &decision(safety), &[]));
    }

    #[test]
    fn review_snapshot_uses_public_warning_scan_and_ignores_forecast_only_risk_facts() {
        let a = ActorId { session: 1, native: 2, incarnation: 1 };
        let cell = CellKey(1 + 22 + 512 * 20);
        let mk_host = |strikes_checked: bool, strikes_complete: bool, with_zone: bool| -> HostSnapshot {
            let mut f = HostSnapshot {
                native_production: None,
                stamp: crate::core::snapshot::SnapshotStamp {
                    tick: 1, revision: 1,
                    host_generation: crate::core::Fact::Unknown,
                },
                own_handles: vec![a.native], own_types: vec![(a, 70)],
                auxiliary: Default::default(), native_land: None,
                defense: Default::default(), aux_production: Default::default(),
                own_pages: 1, autonomous: true, power: Some(100), now: 1,
                auth: crate::core::Authority::default(),
                assets: vec![], offers: vec![], cash: 1000,
                line: crate::ra2::runtime::Line::Empty,
                site: None, front: None, district: None,
            };
            f.front = Some(front::Front {
                points: vec![],
                units: vec![front::Unit {
                    id: a, ty: 70, xy: (22, 20), idle: true, firing: false, target: None,
                    hp: 800, interruptible: true, posts: vec![], cell, native: None,
                    tactical: None,
                }],
                bases: vec![], contacts: vec![], complete: true, scout_seen: vec![],
            });
            let zone = ground_ops::StrikeZone {
                center: post((20, 20)), kinds: 1, radius: 4,
            };
            let risk = ground_ops::StrikeBuildingRisk {
                id: a, ty: 70, at: post((22, 20)),
                nuclear_damage: Some(500), lightning_damage: Some(100),
                dominator_damage: Some(100),
                covered: true, partial: false, unknown: false,
            };
            f.aux_production.ground_ops = Some(ground_ops::Frame {
                at: 1, scene: true,
                strikes: if with_zone { vec![zone] } else { vec![] },
                strikes_checked, strikes_complete,
                strike_buildings: vec![risk],
                ..Default::default()
            });
            if f.front.is_some() {
                if let Some(g)=f.aux_production.ground_ops.as_mut() {
                    g.projectile_catalog_complete=Some(true);
                    g.incoming_coverage=Some(BTreeMap::from([(a, ground_ops::IncomingTargetCoverage {
                        ty:70, state:ground_ops::IncomingCoverage::PrimaryComplete })]));
                }
            }
            f
        };
        let rt = Runtime::new(1, 1, 1);
        let empty = BTreeSet::new();
        let native_cell = |x: u16, y: u16| {
            CellKey((2i64 << 48) | (i64::from(x) << 16) | i64::from(y))
        };
        let decision = |order: Order| Decision {
            id: 1, actor: a, rank: 3, pass: "runtime", order, claims: Vec::new(),
            protected: false, origin: DecisionOrigin::Ranked,
        };
        let ordinary = Order::MusterMove {
            ty: 70, at: native_cell(22, 20), cell: native_cell(30, 20),
        };
        let safety = Order::FallBack { ty: 70, post: post((30, 20)) };
        let assert_safety_exempt = |policy: &mut HardReviewPolicy| {
            let at = native_cell(22, 20);
            let dest = native_cell(30, 20);
        policy.super_protected.insert(a);
            assert!(!policy.keep(ReviewStage::SiteRisk, &decision(ordinary.clone()), &[]),
                "ordinary Ranked decision must still fail closed");
            for order in [
                Order::WithdrawalMove { ty: 70, at, cell: dest },
                Order::WithdrawalStop { ty: 70, at },
                Order::Bunker { ty: 70, at, site: 92, exit: true },
            ] {
                assert!(policy.keep(ReviewStage::SiteRisk, &decision(order), &[]),
                    "explicit withdrawal/bunker release survives SiteRisk");
            }
            let protected = Order::ProtectedStrike { ty: 70, at, target: 91 };
            assert!(policy.keep(ReviewStage::SiteRisk, &decision(protected.clone()), &[]),
                "super_protected ProtectedStrike survives SiteRisk");
            policy.super_protected.clear();
            assert!(!policy.keep(ReviewStage::SiteRisk, &decision(protected), &[]),
                "unprotected ProtectedStrike stays fail-closed");
        };
        // Damage/sale forecast rows without a public warning zone are not
        // strike warnings and do not mark the visible scan incomplete.
        let complete = HardReviewPolicy::snapshot(&rt, &mk_host(true, true, false), &empty, &empty);
        assert!(!complete.strike_warning_incomplete);
        assert!(complete.strike_zones.is_empty());
        assert!(complete.keep(ReviewStage::StrikeEscape, &decision(ordinary.clone()), &[]));
        // Checked-but-incomplete visible warning scan is Unknown -> fail closed.
        let incomplete = HardReviewPolicy::snapshot(&rt, &mk_host(true, false, false), &empty, &empty);
        assert!(incomplete.strike_warning_incomplete);
        assert!(!incomplete.keep(ReviewStage::StrikeEscape, &decision(ordinary.clone()), &[]));
        // Skipped scan (strikes_checked=false, no warning info) on a live
        // scene is Unknown, not a clean scan; ordinary StrikeEscape fails closed.
        let skipped = HardReviewPolicy::snapshot(&rt, &mk_host(false, false, false), &empty, &empty);
        assert!(skipped.strike_warning_incomplete);
        assert!(!skipped.keep(ReviewStage::StrikeEscape, &decision(ordinary.clone()), &[]));
        assert!(skipped.keep(ReviewStage::StrikeEscape, &decision(safety.clone()), &[]));
        // A live front with no current ground_ops frame means projection/scan
        // was skipped or absent: Unknown, never safe for ordinary orders.
        let mut no_frame = mk_host(true, true, false);
        no_frame.aux_production.ground_ops = None;
        let no_frame = HardReviewPolicy::snapshot(&rt, &no_frame, &empty, &empty);
        assert!(no_frame.strike_warning_incomplete);
        assert!(!no_frame.keep(ReviewStage::StrikeEscape, &decision(ordinary.clone()), &[]));
        assert!(no_frame.keep(ReviewStage::StrikeEscape, &decision(safety.clone()), &[]));
        assert!(!no_frame.keep(ReviewStage::SiteRisk, &decision(ordinary.clone()), &[]));
        // Legacy pose-only/unchecked frame with no front keeps old behaviour.
        let mut legacy_host = mk_host(false, false, false);
        legacy_host.front = None;
        legacy_host.aux_production.ground_ops.as_mut().unwrap().scene = false;
        let legacy = HardReviewPolicy::snapshot(&rt, &legacy_host, &empty, &empty);
        assert!(!legacy.strike_warning_incomplete);
        assert!(legacy.keep(ReviewStage::StrikeEscape, &decision(ordinary.clone()), &[]));
        // Legacy front None with no ground frame also stays compatible.
        let mut legacy_bare = mk_host(true, true, false);
        legacy_bare.front = None;
        legacy_bare.aux_production.ground_ops = None;
        let legacy_bare = HardReviewPolicy::snapshot(&rt, &legacy_bare, &empty, &empty);
        assert!(!legacy_bare.strike_warning_incomplete);
        assert!(legacy_bare.keep(ReviewStage::StrikeEscape, &decision(ordinary.clone()), &[]));
        // Front present plus unchecked ground frame is non-legacy even if
        // scene was not set; it must not look like a clean scan.
        let mut front_unchecked = mk_host(false, false, false);
        front_unchecked.aux_production.ground_ops.as_mut().unwrap().scene = false;
        let front_unchecked = HardReviewPolicy::snapshot(&rt, &front_unchecked, &empty, &empty);
        assert!(front_unchecked.strike_warning_incomplete);
        assert!(!front_unchecked.keep(ReviewStage::StrikeEscape, &decision(ordinary.clone()), &[]));
        // A complete scan with a public warning zone is the only source of
        // strike_zones and blocks ordinary plans on the covered route.
        let warned = HardReviewPolicy::snapshot(&rt, &mk_host(true, true, true), &empty, &empty);
        assert!(!warned.strike_warning_incomplete);
        assert_eq!(warned.strike_zones.len(), 1);
        assert!(warned.keep(ReviewStage::StrikeEscape, &decision(ordinary.clone()), &[]),
            "outward move away from the warning is a legal escape; in-place plans remain blocked elsewhere");
        // Current tactical slice with incomplete hazards marks the route unknown
        // for SiteRisk (never assumes no guns).
        let mut f = mk_host(true, true, false);
        {
            let unit = &mut f.front.as_mut().unwrap().units[0];
            unit.tactical = Some(front::tactical::Slice {
                observed_at: 1, origin: cell, single_weapon: true,
                hazards_complete: false, pairs: vec![], extra_threats: vec![], posts: vec![],
            });
        }
        let mut unknown = HardReviewPolicy::snapshot(&rt, &f, &empty, &empty);
        assert!(!unknown.keep(ReviewStage::SiteRisk, &decision(ordinary.clone()), &[]));
        assert_safety_exempt(&mut unknown);
        // Explicitly supplied stale tactical slice is Unknown, never clear.
        let mut stale = mk_host(true, true, false);
        stale.front.as_mut().unwrap().units[0].tactical = Some(front::tactical::Slice {
            observed_at: 0, origin: cell, single_weapon: false,
            hazards_complete: true, pairs: vec![], extra_threats: vec![], posts: vec![],
        });
        let mut stale = HardReviewPolicy::snapshot(&rt, &stale, &empty, &empty);
        assert!(!stale.keep(ReviewStage::SiteRisk, &decision(ordinary.clone()), &[]));
        assert_safety_exempt(&mut stale);
        // Host hazards_unknown marks all routes unknown even with no slice.
        let mut hazy = mk_host(true, true, false);
        hazy.aux_production.ground_ops.as_mut().unwrap().hazards_unknown = true;
        let hazy = HardReviewPolicy::snapshot(&rt, &hazy, &empty, &empty);
        assert!(!hazy.keep(ReviewStage::SiteRisk, &decision(ordinary.clone()), &[]));
        // Missing tactical slice on a live front is Unknown -> SiteRisk rejects.
        let mut missing = HardReviewPolicy::snapshot(&rt, &mk_host(true, true, false), &empty, &empty);
        assert!(!missing.keep(ReviewStage::SiteRisk, &decision(ordinary.clone()), &[]));
        assert_safety_exempt(&mut missing);
        // A current complete empty tactical slice is known clear and allows.
        let mut known = mk_host(true, true, false);
        known.front.as_mut().unwrap().units[0].tactical = Some(front::tactical::Slice {
            observed_at: 1, origin: cell, single_weapon: false,
            hazards_complete: true, pairs: vec![], extra_threats: vec![], posts: vec![],
        });
        let known = HardReviewPolicy::snapshot(&rt, &known, &empty, &empty);
        assert!(known.keep(ReviewStage::SiteRisk, &decision(ordinary.clone()), &[]));
        // Explicit per-front manifest: even an unsampled actor can have
        // complete-empty visible hazard evidence, but never a fabricated slice.
        let mark = |state, observed_at, origin| Some(front::FrontCoverage {
            observed_at, expected: BTreeMap::from([(a, front::ActorSliceCoverage {
                ty: 70, origin, state,
            })]),
        });
        let mut quiet = mk_host(true, true, false);
        quiet.aux_production.front_coverage = mark(front::SliceCoverage::CompleteEmpty, 1, Some(cell));
        let policy = HardReviewPolicy::snapshot(&rt, &quiet, &empty, &empty);
        assert!(policy.keep(ReviewStage::SiteRisk, &decision(ordinary), &[]));
        assert!(policy.keep(ReviewStage::StrikeEscape, &decision(ordinary), &[]));
        for state in [front::SliceCoverage::Unsampled, front::SliceCoverage::SampledPartial,
            front::SliceCoverage::BudgetDeferred, front::SliceCoverage::PhaseDeferred,
            front::SliceCoverage::Unavailable, front::SliceCoverage::SampledComplete] {
            quiet.aux_production.front_coverage=mark(state,1,Some(cell));
            let policy=HardReviewPolicy::snapshot(&rt,&quiet,&empty,&empty);
            assert!(!policy.keep(ReviewStage::SiteRisk,&decision(ordinary),&[]));
        }
        quiet.aux_production.front_coverage=mark(front::SliceCoverage::CompleteEmpty,0,Some(cell));
        let policy=HardReviewPolicy::snapshot(&rt,&quiet,&empty,&empty);
        assert!(!policy.keep(ReviewStage::SiteRisk,&decision(ordinary),&[]));
        quiet.aux_production.front_coverage=mark(front::SliceCoverage::CompleteEmpty,1,None);
        let policy=HardReviewPolicy::snapshot(&rt,&quiet,&empty,&empty);
        assert!(!policy.keep(ReviewStage::SiteRisk,&decision(ordinary),&[]));
        quiet.front=None;
        quiet.aux_production.ground_ops=None;
        quiet.aux_production.front_coverage=mark(front::SliceCoverage::BudgetDeferred,1,None);
        let policy=HardReviewPolicy::snapshot(&rt,&quiet,&empty,&empty);
        assert!(!policy.keep(ReviewStage::SiteRisk,&decision(ordinary),&[]));
        assert!(!policy.keep(ReviewStage::StrikeEscape,&decision(ordinary),&[]));
        // Pure production start is not a route and stays independently gated.
        let mut production=decision(Order::Queue(88));
        production.actor=ActorId{session:1,native:999,incarnation:1};
        assert!(policy.keep(ReviewStage::StrikeEscape,&production,&[]));
        // An off-window but visible extra envelope blocks a long route.
        let mut distant=mk_host(true,true,false);
        distant.aux_production.front_coverage=mark(front::SliceCoverage::SampledComplete,1,Some(cell));
        distant.front.as_mut().unwrap().units[0].tactical=Some(front::tactical::Slice{
            observed_at:1,origin:cell,single_weapon:true,hazards_complete:true,
            pairs:vec![],extra_threats:vec![crate::ra2::l0::tactical::Threat{
                entity_id:99,cell:(27,20),reach:1,points:0}],posts:vec![],
        });
        let policy=HardReviewPolicy::snapshot(&rt,&distant,&empty,&empty);
        assert!(!policy.keep(ReviewStage::SiteRisk,&decision(ordinary),&[]));
        // An actor outside the warning still must not enter/cross it.
        distant.aux_production.ground_ops.as_mut().unwrap().strikes=vec![ground_ops::StrikeZone{
            center:post((27,20)),kinds:1,radius:1,
        }];
        let policy=HardReviewPolicy::snapshot(&rt,&distant,&empty,&empty);
        assert!(!policy.keep(ReviewStage::StrikeEscape,&decision(ordinary),&[]));
        // Legacy front None with no tactical slice keeps old SiteRisk allow.
        let mut legacy_risk = mk_host(true, true, false);
        legacy_risk.front = None;
        // A legacy frame carries no current public projectile projection;
        // clear the newer catalog markers rather than pretending route
        // context exists without any tactical/front origin.
        legacy_risk.aux_production.ground_ops = None;
        let legacy_risk = HardReviewPolicy::snapshot(&rt, &legacy_risk, &empty, &empty);
        assert!(legacy_risk.keep(ReviewStage::SiteRisk, &decision(ordinary.clone()), &[]));
        // Current catalog/actor marker is consumed by the actual snapshot
        // path, not just a manually assembled HardReviewPolicy.
        let mut ballistic=mk_host(true,true,false);
        ballistic.own_types.push((a,70));
        ballistic.own_handles.push(a.native);
        ballistic.aux_production.front_coverage=mark(front::SliceCoverage::CompleteEmpty,1,Some(cell));
        {
            let g=ballistic.aux_production.ground_ops.as_mut().unwrap();
            g.projectile_catalog_complete=Some(true);
            g.incoming_coverage=Some(BTreeMap::from([(a,ground_ops::IncomingTargetCoverage{
                ty:70,state:ground_ops::IncomingCoverage::Empty})]));
        }
        let p=HardReviewPolicy::snapshot(&rt,&ballistic,&empty,&empty);
        assert!(p.keep(ReviewStage::SiteRisk,&decision(ordinary),&[]));
        for state in [ground_ops::IncomingCoverage::Deferred,ground_ops::IncomingCoverage::Unavailable,
            ground_ops::IncomingCoverage::Partial,ground_ops::IncomingCoverage::NotLive]{
            ballistic.aux_production.ground_ops.as_mut().unwrap().incoming_coverage.as_mut().unwrap()
                .get_mut(&a).unwrap().state=state;
            let p=HardReviewPolicy::snapshot(&rt,&ballistic,&empty,&empty);
            assert!(!p.keep(ReviewStage::SiteRisk,&decision(ordinary),&[]));
        }
        {
            let g=ballistic.aux_production.ground_ops.as_mut().unwrap();
            let row=g.incoming_coverage.as_mut().unwrap().get_mut(&a).unwrap();
            row.state=ground_ops::IncomingCoverage::PrimaryComplete;
            row.ty=71; // wrong type cannot re-certify this actor
        }
        let p=HardReviewPolicy::snapshot(&rt,&ballistic,&empty,&empty);
        assert!(!p.keep(ReviewStage::SiteRisk,&decision(ordinary),&[]));
        {
            let g=ballistic.aux_production.ground_ops.as_mut().unwrap();
            g.incoming_coverage.as_mut().unwrap().get_mut(&a).unwrap().ty=70;
            g.projectiles.push(ground_ops::ProjectileThreat{id:91,current:(26,19),
                impact:Some((27,20)),homing:Some(false),spread:Some(1),
                frames:Some(10),damage:Some(90)});
        }
        let p=HardReviewPolicy::snapshot(&rt,&ballistic,&empty,&empty);
        assert!(!p.keep(ReviewStage::SiteRisk,&decision(ordinary),&[]));
        ballistic.aux_production.ground_ops.as_mut().unwrap().projectiles.clear();
        ballistic.aux_production.ground_ops.as_mut().unwrap().projectile_catalog_complete=Some(false);
        let p=HardReviewPolicy::snapshot(&rt,&ballistic,&empty,&empty);
        assert!(!p.keep(ReviewStage::SiteRisk,&decision(ordinary),&[]));
    }

    #[test]
    fn attack_target_is_not_a_transit_corridor_and_checks_public_hazards_separately() {
        let actor=ActorId{session:1,native:2,incarnation:1};
        let at_cell=CellKey((2i64<<48)|(10i64<<16)|20);
        let target_cell=CellKey((2i64<<48)|(30i64<<16)|20);
        let contact=front::Contact{target:90,ty:191,hp:500,cell:target_cell,xy:(30,20),building:false};
        let mut policy=HardReviewPolicy::test_controller_only(1,vec![]);
        policy.route_context=true;
        policy.expected_routes.insert(actor);
        policy.route_origins.insert(actor,Some((10,20)));
        // The armed target's own envelope is centred on its cell. Treating the
        // attack as a transit leg to that cell must not veto it.
        policy.routes.insert(actor,ActorRoute{pos:(10,20),guns:vec![RouteGun{target:Some(90),victim_ty:Some(191),env:site_risk::Envelope{at:(30,20),reach:5}}],hazards_known:true});
        policy.projectile_catalog_complete=Some(true);
        policy.incoming_resolved=Some(BTreeSet::from([actor]));
        policy.attack_postures.insert((actor,90,Some(191)),AttackPosture::Stationary);
        let attack=Order::Attack{ty:70,goal:contact};
        let engage=Order::Engage{ty:70,at:at_cell,victim:front::tactical::Victim{contact,ty:90}};
        let decision=|order|Decision{id:1,actor,rank:3,pass:"runtime",order,claims:vec![],protected:false,origin:DecisionOrigin::Ranked};
        assert_eq!(policy.order_route(&attack),OrderRoute::AttackTarget(Some((30,20))));
        assert!(policy.order_destination_xy(&attack).is_none());
        assert!(policy.keep(ReviewStage::SiteRisk,&decision(attack),&[]));
        assert!(policy.keep(ReviewStage::SiteRisk,&decision(engage),&[]));
        // A projectile on the approach corridor blocks only the non-stationary
        // posture; the stationary target's gun envelope is not a path veto.
        policy.projectile_zones.push(site_risk::Envelope{at:(20,20),reach:2});
        assert!(policy.keep(ReviewStage::SiteRisk,&decision(attack),&[]));
        policy.attack_postures.clear();
        assert!(!policy.keep(ReviewStage::SiteRisk,&decision(attack),&[]));
        policy.attack_postures.insert((actor,90,Some(191)),AttackPosture::Stationary);
        policy.projectile_zones.clear();
        // Public strike warnings check actor and target cells separately and
        // approach paths separately; unknown warning coverage stays fail-closed.
        policy.strike_zones.push(ground_ops::StrikeZone{center:post((30,20)),kinds:1,radius:1});
        assert!(!policy.keep(ReviewStage::StrikeEscape,&decision(attack),&[]));
        policy.strike_zones.clear();
        policy.strike_zones.push(ground_ops::StrikeZone{center:post((10,20)),kinds:1,radius:1});
        assert!(!policy.keep(ReviewStage::StrikeEscape,&decision(attack),&[]));
        policy.strike_zones.clear();
        policy.strike_warning_incomplete=true;
        assert!(!policy.keep(ReviewStage::StrikeEscape,&decision(attack),&[]));
    }

    #[test]
    fn nonfront_moving_actor_is_checked_against_public_projectiles_without_blanket_veto() {
        let actor=ActorId{session:1,native:8,incarnation:1};
        let target=CellKey((2i64<<48)|(30i64<<16)|20);
        let order=Order::MusterMove{ty:70,at:CellKey((2i64<<48)|(10i64<<16)|20),cell:target};
        let decision=Decision{id:1,actor,rank:3,pass:"runtime",order,claims:vec![],protected:false,origin:DecisionOrigin::Ranked};
        let mut policy=HardReviewPolicy::test_controller_only(1,vec![]);
        policy.route_context=true;
        policy.route_origins.insert(actor,Some((10,20)));
        policy.projectile_catalog_complete=Some(true);
        policy.incoming_resolved=Some(BTreeSet::from([actor]));
        // Complete public projectile review with no zone lets the non-front
        // mover proceed; this is not an early-return exemption.
        assert!(policy.keep(ReviewStage::SiteRisk,&decision,&[]));
        policy.projectile_zones.push(site_risk::Envelope{at:(20,20),reach:2});
        assert!(!policy.keep(ReviewStage::SiteRisk,&decision,&[]));
        policy.projectile_zones.clear();
        policy.incoming_resolved=Some(BTreeSet::new());
        assert!(!policy.keep(ReviewStage::SiteRisk,&decision,&[]));
        policy.incoming_resolved=Some(BTreeSet::from([actor]));
        policy.projectile_catalog_complete=Some(false);
        assert!(!policy.keep(ReviewStage::SiteRisk,&decision,&[]));
        // Legacy producers without the current coverage marker keep the old
        // domain-specific behavior; safety orders always survive.
        policy.projectile_catalog_complete=None;
        policy.incoming_resolved=None;
        policy.route_context=false;
        assert!(policy.keep(ReviewStage::SiteRisk,&decision,&[]));
    }

    #[test]
    fn attack_and_nonfront_fail_closed_on_unknown_route_and_public_hazard_evidence() {
        let actor=ActorId{session:1,native:2,incarnation:1};
        let contact=front::Contact{target:90,ty:191,hp:500,cell:CellKey((2i64<<48)|(30i64<<16)|20),xy:(30,20),building:false};
        let attack=Order::Attack{ty:70,goal:contact};
        let attack_decision=Decision{id:1,actor,rank:3,pass:"runtime",order:attack,claims:vec![],protected:false,origin:DecisionOrigin::Ranked};
        let mut policy=HardReviewPolicy::test_controller_only(1,vec![]);
        policy.route_context=true;
        policy.expected_routes.insert(actor);
        policy.route_origins.insert(actor,Some((10,20)));
        policy.routes.insert(actor,ActorRoute{pos:(10,20),guns:vec![],hazards_known:true});
        policy.projectile_catalog_complete=Some(true);
        policy.incoming_resolved=Some(BTreeSet::from([actor]));
        policy.attack_postures.insert((actor,90,Some(191)),AttackPosture::Stationary);
        assert!(policy.keep(ReviewStage::SiteRisk,&attack_decision,&[]));
        policy.routes.get_mut(&actor).unwrap().hazards_known=false;
        assert!(!policy.keep(ReviewStage::SiteRisk,&attack_decision,&[]));
        policy.routes.get_mut(&actor).unwrap().hazards_known=true;
        policy.projectile_catalog_complete=None;
        assert!(!policy.keep(ReviewStage::SiteRisk,&attack_decision,&[]));
        policy.projectile_catalog_complete=Some(true);
        policy.ground_hazards_unknown=true;
        assert!(!policy.keep(ReviewStage::SiteRisk,&attack_decision,&[]));
        policy.ground_hazards_unknown=false;
        // A non-target front gun covering the actor's in-place position still vetoes.
        policy.routes.get_mut(&actor).unwrap().guns.push(RouteGun{target:Some(91),victim_ty:Some(191),env:site_risk::Envelope{at:(10,20),reach:1}});
        assert!(!policy.keep(ReviewStage::SiteRisk,&attack_decision,&[]));
        // Non-front actor with an existing ground route row and unknown hazard
        // evidence cannot bypass because route_context is false.
        let other=ActorId{session:1,native:8,incarnation:1};
        let move_decision=Decision{id:2,actor:other,rank:3,pass:"runtime",
            order:Order::MusterMove{ty:70,at:CellKey((2i64<<48)|(10i64<<16)|20),cell:CellKey((2i64<<48)|(30i64<<16)|20)},
            claims:vec![],protected:false,origin:DecisionOrigin::Ranked};
        policy.route_origins.insert(other,Some((10,20)));
        policy.incoming_resolved=Some(BTreeSet::from([actor,other]));
        policy.routes.insert(other,ActorRoute{pos:(10,20),guns:vec![],hazards_known:false});
        policy.route_context=false;
        assert!(!policy.keep(ReviewStage::SiteRisk,&move_decision,&[]));
        policy.routes.get_mut(&other).unwrap().hazards_known=true;
        policy.route_context=true;
        assert!(policy.keep(ReviewStage::SiteRisk,&move_decision,&[]));
        policy.projectile_catalog_complete=None;
        assert!(!policy.keep(ReviewStage::SiteRisk,&move_decision,&[]));
        // Even without route_context, an explicit ground hazards-unknown
        // frame blocks non-front Transit/Placement and origin-less Attack.
        let lone=ActorId{session:1,native:9,incarnation:1};
        let lone_move=Decision{id:3,actor:lone,rank:3,pass:"runtime",
            order:Order::MusterMove{ty:70,at:CellKey((2i64<<48)|(10i64<<16)|20),cell:CellKey((2i64<<48)|(30i64<<16)|20)},
            claims:vec![],protected:false,origin:DecisionOrigin::Ranked};
        let lone_place=Decision{id:4,actor:lone,rank:3,pass:"runtime",
            order:Order::Place(88,CellKey((2i64<<48)|(30i64<<16)|20)),claims:vec![],protected:false,origin:DecisionOrigin::Ranked};
        let lone_attack=Decision{id:5,actor:lone,rank:3,pass:"runtime",
            order:Order::Attack{ty:70,goal:contact},claims:vec![],protected:false,origin:DecisionOrigin::Ranked};
        let mut lone_policy=HardReviewPolicy::test_controller_only(1,vec![]);
        lone_policy.route_context=false;
        lone_policy.ground_hazards_unknown=true;
        assert!(!lone_policy.keep(ReviewStage::SiteRisk,&lone_move,&[]));
        assert!(!lone_policy.keep(ReviewStage::SiteRisk,&lone_place,&[]));
        assert!(!lone_policy.keep(ReviewStage::SiteRisk,&lone_attack,&[]));
    }

    #[test]
    fn attack_posture_separates_positional_range_from_fire_readiness_and_target_swap() {
        let contact=front::Contact{target:90,ty:191,hp:500,cell:CellKey((2i64<<48)|(30i64<<16)|20),xy:(30,20),building:false};
        let mut pair=front::tactical::Pair{
            engaged_by_target:false,
            victim:front::tactical::Victim{contact,ty:191},
            hp:500,
            answer:Some(front::tactical::Ring{minimum:0,maximum:30*256,volley:1,rate90:1}),
            incoming:front::tactical::Incoming::None,
            shooting_me:false,
        };
        let native=front::tactical::NativeIntent{
            mission:front::tactical::Mission::Attack,target:90,destination:0,
            weapon_ready:Some(false),target_in_range:Some(true),can_fire:Some(false),
        };
        // Rearm/non-fire is not a movement requirement: exact native
        // in-range keeps the in-place Stationary posture.
        assert_eq!(classify_attack_posture(native,&pair,(10,20)),AttackPosture::Stationary);
        assert_eq!(classify_attack_posture(front::tactical::NativeIntent{target_in_range:Some(false),..native},&pair,(10,20)),AttackPosture::Approach);
        // A native range bit for another target must not leak into this target.
        assert_eq!(classify_attack_posture(front::tactical::NativeIntent{target:91,target_in_range:Some(false),..native},&pair,(10,20)),AttackPosture::Stationary);
        // Missing native positional fact falls back only to authored range geometry.
        assert_eq!(classify_attack_posture(front::tactical::NativeIntent{target:91,target_in_range:Some(false),..native},&pair,(30,20)),AttackPosture::Stationary);
        assert_eq!(classify_attack_posture(front::tactical::NativeIntent{target:91,target_in_range:Some(true),..native},&pair,(61,20)),AttackPosture::Approach);
        // No native range evidence and no authored answer is Unknown, never
        // silently Stationary or a fabricated approach leg.
        pair.answer=None;
        assert_eq!(classify_attack_posture(front::tactical::NativeIntent{target:90,target_in_range:None,weapon_ready:None,can_fire:None,..native},&pair,(10,20)),AttackPosture::Unknown);
    }

    #[test]
    fn attack_excludes_exact_victim_identity_not_other_same_cell_threat() {
        let actor=ActorId{session:1,native:2,incarnation:1};
        let target_cell=CellKey((2i64<<48)|(30i64<<16)|20);
        let contact=front::Contact{target:90,ty:191,hp:500,cell:target_cell,xy:(30,20),building:false};
        let attack=Order::Attack{ty:70,goal:contact};
        let decision=Decision{id:1,actor,rank:3,pass:"runtime",order:attack,claims:vec![],protected:false,origin:DecisionOrigin::Ranked};
        let mut policy=HardReviewPolicy::test_controller_only(1,vec![]);
        policy.route_context=true;
        policy.expected_routes.insert(actor);
        policy.route_origins.insert(actor,Some((10,20)));
        policy.projectile_catalog_complete=Some(true);
        policy.incoming_resolved=Some(BTreeSet::from([actor]));
        policy.attack_postures.insert((actor,90,Some(191)),AttackPosture::Stationary);
        // Victim 90's own envelope is excluded by exact identity.
        policy.routes.insert(actor,ActorRoute{pos:(10,20),guns:vec![
            RouteGun{target:Some(90),victim_ty:Some(191),env:site_risk::Envelope{at:(30,20),reach:5}},
        ],hazards_known:true});
        assert!(policy.keep(ReviewStage::SiteRisk,&decision,&[]));
        // A same-cell other gun whose reach does not cover the actor's
        // in-place position is a far hazard the stationary actor never enters.
        policy.routes.get_mut(&actor).unwrap().guns.push(
            RouteGun{target:Some(91),victim_ty:Some(191),env:site_risk::Envelope{at:(30,20),reach:5}},
        );
        assert!(policy.keep(ReviewStage::SiteRisk,&decision,&[]));
        policy.routes.get_mut(&actor).unwrap().guns.pop();
        // Another armed object on the SAME target cell with reach covering
        // the actor's in-place position must still veto; coordinate-only
        // filtering would have dropped both same-cell envelopes.
        policy.routes.get_mut(&actor).unwrap().guns.push(
            RouteGun{target:Some(91),victim_ty:Some(191),env:site_risk::Envelope{at:(30,20),reach:25}},
        );
        assert!(!policy.keep(ReviewStage::SiteRisk,&decision,&[]));
        // An equal-position threat with unknown identity is retained rather
        // than attributed to the victim.
        policy.routes.get_mut(&actor).unwrap().guns.pop();
        policy.routes.get_mut(&actor).unwrap().guns.push(
            RouteGun{target:None,victim_ty:None,env:site_risk::Envelope{at:(30,20),reach:25}},
        );
        assert!(!policy.keep(ReviewStage::SiteRisk,&decision,&[]));
    }

    #[test]
    fn unknown_attack_posture_fails_closed_without_fabricating_route() {
        let actor=ActorId{session:1,native:2,incarnation:1};
        let contact=front::Contact{target:90,ty:191,hp:500,cell:CellKey((2i64<<48)|(30i64<<16)|20),xy:(30,20),building:false};
        let attack=Order::Attack{ty:70,goal:contact};
        let decision=Decision{id:1,actor,rank:3,pass:"runtime",order:attack,claims:vec![],protected:false,origin:DecisionOrigin::Ranked};
        let mut policy=HardReviewPolicy::test_controller_only(1,vec![]);
        policy.route_context=true;
        policy.expected_routes.insert(actor);
        policy.route_origins.insert(actor,Some((10,20)));
        policy.routes.insert(actor,ActorRoute{pos:(10,20),guns:vec![],hazards_known:true});
        policy.projectile_catalog_complete=Some(true);
        policy.incoming_resolved=Some(BTreeSet::from([actor]));
        // No attack_postures entry means Unknown: no fabricated straight leg.
        assert!(!policy.keep(ReviewStage::SiteRisk,&decision,&[]));
        // Explicit Approach can pass a clear conservative direct segment with
        // a far hazard that the segment does not enter.
        policy.attack_postures.insert((actor,90,Some(191)),AttackPosture::Approach);
        policy.routes.get_mut(&actor).unwrap().guns.push(
            RouteGun{target:Some(91),victim_ty:Some(191),env:site_risk::Envelope{at:(30,40),reach:5}},
        );
        assert!(policy.keep(ReviewStage::SiteRisk,&decision,&[]));
    }

    #[test]
    fn non_autonomous_legacy_front_allows_only_exact_visible_attack_or_advance() {
        use crate::core::{Authority, Fact};
        use crate::ra2::runtime::Line;
        let actor = ActorId { session: 1, native: 20, incarnation: 1 };
        let other = ActorId { session: 1, native: 21, incarnation: 1 };
        let cell = CellKey((2i64 << 48) | (12i64 << 16) | 10);
        let contact = front::Contact { target: 90, ty: 80, hp: 500, cell, xy: (12,10), building: false };
        let unit = front::Unit { id: actor, ty: 70, xy: (10,10), cell: CellKey((2i64<<48)|(10i64<<16)|10),
            hp: 800, idle: true, firing: false, interruptible: true, target: None,
            posts: Vec::new(), native: None, tactical: None };
        let mut f = HostSnapshot {
            native_production: None,
            stamp: crate::core::snapshot::SnapshotStamp { tick: 1, revision: 1, host_generation: Fact::Unknown },
            own_handles: vec![20], own_types: vec![(actor, 70)],
            auxiliary: Default::default(), native_land: None, defense: Default::default(),
            aux_production: Default::default(), own_pages: 1, autonomous: false,
            power: Some(100), now: 1,
            auth: Authority { epoch: 1, allowed: [(actor, Domain::Forces)].into() },
            assets: Vec::new(), offers: Vec::new(), cash: 0, line: Line::Empty,
            site: None, front: Some(front::Front { points: Vec::new(), units: vec![unit],
                bases: vec![(5,10)], contacts: vec![contact], complete: true, scout_seen: Vec::new() }),
            district: None,
        };
        let rt = Runtime::new(1, 1, 1);
        let policy = HardReviewPolicy::snapshot(&rt, &f, &BTreeSet::new(), &BTreeSet::new());
        assert!(policy.legacy_client_front);
        let dec = |actor, order| Decision { id: 1, actor, rank: 3, pass: "runtime", order,
            claims: vec![], protected: false, origin: DecisionOrigin::Ranked };
        for order in [Order::Advance { ty: 70, goal: contact }, Order::Attack { ty: 70, goal: contact }] {
            let d = dec(actor, order);
            assert!(policy.keep(ReviewStage::SiteRisk, &d, &[]), "legacy front exact order {order:?}");
            assert!(policy.keep(ReviewStage::StrikeEscape, &d, &[]), "legacy front strike escape {order:?}");
        }
        // Wrong type, actor, target or destination never uses the legacy exception.
        assert!(!policy.keep(ReviewStage::SiteRisk, &dec(actor, Order::Advance { ty: 71, goal: contact }), &[]));
        // An actor absent from the front has no route row (legacy domain
        // admission at SiteRisk) but still fails closed at StrikeEscape because
        // the live front's warning coverage is incomplete.
        assert!(!policy.keep(ReviewStage::StrikeEscape, &dec(other, Order::Advance { ty: 70, goal: contact }), &[]));
        let mut wrong = contact; wrong.cell = CellKey((2i64<<48)|(13i64<<16)|10);
        assert!(!policy.keep(ReviewStage::SiteRisk, &dec(actor, Order::Advance { ty: 70, goal: wrong }), &[]));
        let mut wrong = contact; wrong.target = 91;
        assert!(!policy.keep(ReviewStage::SiteRisk, &dec(actor, Order::Advance { ty: 70, goal: wrong }), &[]));
        assert!(!policy.keep(ReviewStage::SiteRisk, &dec(actor, Order::Scout { ty: 70, cell }), &[]));
        assert!(!policy.keep(ReviewStage::StrikeEscape, &dec(actor, Order::Scout { ty: 70, cell }), &[]));
        // An autonomous frame with the same bare front remains fail-closed.
        f.autonomous = true;
        let auto = HardReviewPolicy::snapshot(&rt, &f, &BTreeSet::new(), &BTreeSet::new());
        assert!(!auto.legacy_client_front);
        let advance = dec(actor, Order::Advance { ty: 70, goal: contact });
        assert!(!auto.keep(ReviewStage::SiteRisk, &advance, &[]));
        assert!(!auto.keep(ReviewStage::StrikeEscape, &advance, &[]));
        // A non-autonomous front with an explicit coverage marker is not legacy.
        f.autonomous = false;
        f.aux_production.front_coverage = Some(front::FrontCoverage {
            observed_at: 1, expected: BTreeMap::new(),
        });
        let marked = HardReviewPolicy::snapshot(&rt, &f, &BTreeSet::new(), &BTreeSet::new());
        assert!(!marked.legacy_client_front);
        assert!(!marked.keep(ReviewStage::SiteRisk, &advance, &[]));
        assert!(!marked.keep(ReviewStage::StrikeEscape, &advance, &[]));
    }
}
