//! F16-b capture access and joint wall-attack/screen state, migrated from
//! native capture_access.rs/joint_ops.rs without using legacy World/Controller.
//! All wall/site/actor facts are supplied by the Host as legal visible facts.
use crate::core::Tick;
use std::collections::{BTreeMap, BTreeSet};
pub type Cell = (u16, u16);
pub const PLAN_INTERVAL: u64 = 90;
pub const MIN_FRONT: usize = 1;
pub const ASSEMBLE_LIMIT: u64 = 840;
pub const CLEAR_LIMIT: u64 = 1_200;
pub const BREACH_LIMIT: u64 = 1_350;
pub const BREACH_REISSUE: u64 = 105;
pub const SCREEN_LIMIT: u64 = 1_050;
pub const SCREEN_HARD_LIMIT: u64 = 2_700;
pub const RETRY_DELAY: u64 = 1_350;
pub const ORDERS_PER_FRAME: usize = 4;
pub const MAX_SCREENS: usize = 8;

pub fn footprint_distance(origin: Cell, size: Cell, point: Cell) -> i32 {
    let x = i32::from(point.0); let y = i32::from(point.1);
    let ox = i32::from(origin.0); let oy = i32::from(origin.1);
    let w = i32::from(size.0.max(1)); let h = i32::from(size.1.max(1));
    (ox - x).max(x - (ox + w - 1)).max(0).max((oy - y).max(y - (oy + h - 1)).max(0))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access { Open, Blocked, Unresolved }

/// Exact legacy joint_ops::access truth table over Host-projected facts.
/// Unknown/missing facts and any disagreement stay Unresolved; a nearby wall
/// is never proof of blockage, nor is an absent wall proof of open access.
pub fn access(visible_prize: bool, engineer_eligible: bool, ready: Option<bool>,
    entrances: &[Option<bool>], breach_open: Option<bool>, walled: Option<bool>) -> Access {
    if !visible_prize || !engineer_eligible { return Access::Unresolved; }
    let positive = ready == Some(true) || entrances.iter().any(|e| *e == Some(true));
    let negative = ready == Some(false) && !entrances.is_empty()
        && entrances.iter().all(|e| *e == Some(false));
    match (breach_open, walled, positive, negative) {
        (Some(true), Some(false), true, _) => Access::Open,
        (Some(false), Some(true), false, true) => Access::Blocked,
        _ => Access::Unresolved,
    }
}

/// Host-projected access facts for one engineer/spy vs one visible building.
/// IDs are native handles; no hidden occupant/terrain is represented.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureAccessFact {
    pub engineer: u64, pub target: u64,
    pub visible_prize: bool, pub engineer_eligible: bool,
    pub ready: Option<bool>, pub entrances: Vec<Option<bool>>,
    pub breach_open: Option<bool>, pub walled: Option<bool>,
}
impl CaptureAccessFact {
    pub fn access(&self) -> Access {
        access(self.visible_prize, self.engineer_eligible, self.ready,
            &self.entrances, self.breach_open, self.walled)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WallBreachInput { pub target: u64, pub actor: u64, pub wall: Cell, pub post: Cell }

pub fn assembly_target_for_breach(breach_post: Option<Cell>, fallback: Option<Cell>) -> Option<Cell> {
    breach_post.or(fallback)
}
pub fn settled_wall_fire(target: Option<Cell>, mission_attack: bool, wall: Cell) -> bool {
    target == Some(wall) && mission_attack
}
pub fn settled_native_guard(kind_guard: bool, mission_guard: bool) -> bool {
    kind_guard && mission_guard
}
pub fn screen_timed_out(idle: u64, stage_age: u64, active_capture: bool) -> bool {
    stage_age >= SCREEN_HARD_LIMIT || (idle >= SCREEN_LIMIT && !active_capture)
}
pub fn breach_needs_new_actor(visible: bool, intact: bool, actor_available: bool) -> bool {
    visible && intact && !actor_available
}
/// A visible wall overlay's upper damage nibble is progress only on the same
/// wall and strictly higher than the previous baseline; losing sight clears.
pub fn wall_damage_advanced(old: Option<(Cell, u8)>, wall: Cell, level: u8) -> bool {
    old.is_some_and(|(previous_wall, previous)| previous_wall == wall && level > previous)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage { Assemble, Breach, Clear, Screen, Withdraw }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JointOperation {
    pub prize: u64, pub cell: Option<Cell>, pub rally: Cell, pub stage: Stage,
    pub changed: Tick, pub progress: Tick,
    pub wall: Option<Cell>, pub wall_post: Option<Cell>, pub breaker: Option<u64>,
    pub screens: BTreeSet<u64>, pub last_breach_ask: Tick,
    pub wall_damage_stage: Option<(Cell, u8)>, pub exit_reason: &'static str,
}
impl JointOperation {
    pub fn new(prize: u64, cell: Cell, rally: Cell, now: Tick) -> Self {
        Self::with_known_cell(prize, Some(cell), rally, now)
    }
    /// Create an operation whose target building cell is not present in the
    /// current Host fact projection. Unknown stays None rather than inventing
    /// a coordinate that could be mistaken for an observed target position.
    pub fn new_target_cell_unknown(prize: u64, rally: Cell, now: Tick) -> Self {
        Self::with_known_cell(prize, None, rally, now)
    }
    fn with_known_cell(prize: u64, cell: Option<Cell>, rally: Cell, now: Tick) -> Self {
        Self { prize, cell, rally, stage: Stage::Assemble, changed: now, progress: now,
            wall: None, wall_post: None, breaker: None, screens: BTreeSet::new(),
            last_breach_ask: 0, wall_damage_stage: None, exit_reason: "" }
    }
    pub fn move_to(&mut self, stage: Stage, now: Tick) {
        if self.stage != stage {
            self.stage = stage; self.changed = now; self.progress = now;
            if stage != Stage::Screen { self.screens.clear(); }
        }
    }
    pub fn observe_wall_damage(&mut self, now: Tick, wall: Cell, level: Option<u8>) -> bool {
        let Some(level) = level.filter(|level| *level <= 15) else { self.wall_damage_stage = None; return false; };
        // F23b: monotonic/no-regression same-wall progress only. Lost wall or
        // a decreasing nibble is Unknown: reset baseline to None and never
        // advance; the next value is only a fresh baseline.
        if let Some((old_wall, old_level)) = self.wall_damage_stage {
            if old_wall != wall || level < old_level {
                self.wall_damage_stage = None;
                return false;
            }
        }
        let advanced = wall_damage_advanced(self.wall_damage_stage, wall, level);
        self.wall_damage_stage = Some((wall, level));
        if advanced { self.progress = now; }
        advanced
    }
    pub fn observe_screen_progress(&mut self, now: Tick, engineer_last_progress: Option<Tick>) -> bool {
        if self.stage != Stage::Screen { return false; }
        let Some(p) = engineer_last_progress else { return false; };
        let before = self.progress;
        self.progress = self.progress.max(p.min(now));
        self.progress > before
    }
    pub fn screen_expired(&self, now: Tick, active_capture: bool) -> bool {
        self.stage == Stage::Screen
            && screen_timed_out(now.saturating_sub(self.progress), now.saturating_sub(self.changed), active_capture)
    }
    pub fn breach_reissue_due(&self, now: Tick) -> bool {
        self.stage == Stage::Breach && self.breaker.is_some()
            && now >= self.last_breach_ask.saturating_add(BREACH_REISSUE)
    }
    pub fn on_wall_gone(&mut self, now: Tick) {
        self.wall = None; self.wall_post = None; self.breaker = None;
        self.wall_damage_stage = None;
        if self.stage == Stage::Breach { self.move_to(Stage::Clear, now); }
    }
    pub fn withdraw(&mut self, reason: &'static str, now: Tick) {
        self.exit_reason = reason; self.move_to(Stage::Withdraw, now);
    }
}

/// One joint operation per house; actor membership is durable and only current
/// visible wall-plan/authorized actors are kept. Orders are not submitted here.
#[derive(Clone, Debug, Default)]
pub struct JointDirector { active: Option<JointOperation>, retry_after: BTreeMap<u64, Tick> }
impl JointDirector {
    pub fn active(&self) -> Option<&JointOperation> { self.active.as_ref() }
    pub fn retry_after(&self, prize: u64) -> Option<Tick> { self.retry_after.get(&prize).copied() }
    /// F23b active-operation wall damage gate: only the exact active wall
    /// receives a nibble; a wrong/lost wall clears the old baseline without
    /// progress, and None clears to Unknown via observe_wall_damage.
    pub fn observe_wall_damage(&mut self, now: Tick, wall: Cell, level: Option<u8>) -> bool {
        let Some(op) = self.active.as_mut() else { return false; };
        if op.wall != Some(wall) {
            if let Some(old) = op.wall { let _ = op.observe_wall_damage(now, old, None); }
            else { op.wall_damage_stage = None; }
            return false;
        }
        op.observe_wall_damage(now, wall, level)
    }
    /// Refresh from current legal facts. Releases on target loss/revocation,
    /// selects a visible wall plan for one specialist capture prize, keeps at
    /// most MAX_SCREENS authorized screens and never duplicates a breach ask
    /// before BREACH_REISSUE.
    pub fn refresh(&mut self, now: Tick, plans: &[WallBreachInput], facts: &[CaptureAccessFact],
        visible_targets: &BTreeSet<u64>, authorized: &BTreeSet<u64>,
        screen_candidates: &[u64]) -> Option<JointOperation> {
        self.retry_after.retain(|_, until| now < *until);
        if let Some(op) = self.active.as_mut() {
            let target_visible = visible_targets.contains(&op.prize);
            let has_blocked = facts.iter().any(|f| f.target == op.prize && f.access() == Access::Blocked);
            if !target_visible || !has_blocked {
                op.withdraw(if target_visible { "access_open_or_unknown" } else { "target_lost" }, now);
                self.retry_after.insert(op.prize, now.saturating_add(RETRY_DELAY));
                self.active = None;
                return None;
            }
            // Revoked/lost screens and breaker are released; authorized ones persist.
            let current_screens: Vec<u64> = op.screens.iter().copied().collect();
            for a in current_screens { if !authorized.contains(&a) { op.screens.remove(&a); } }
            if op.breaker.is_some_and(|a| !authorized.contains(&a)) { op.breaker = None; }
            let plan = plans.iter()
                .filter(|p| p.target == op.prize && authorized.contains(&p.actor))
                .min_by_key(|p| (p.target, p.wall, p.post, p.actor));
            if let Some(p) = plan {
                if op.wall != Some(p.wall) {
                    op.wall = Some(p.wall); op.wall_post = Some(p.post);
                    op.wall_damage_stage = None; op.move_to(Stage::Breach, now);
                    op.breaker = Some(p.actor); op.last_breach_ask = now;
                } else if op.breaker != Some(p.actor) {
                    let old_available = op.breaker.is_some_and(|a| authorized.contains(&a));
                    if breach_needs_new_actor(true, true, old_available) || op.breaker.is_none() {
                        op.breaker = Some(p.actor); op.wall_post = Some(p.post);
                        op.last_breach_ask = now;
                    }
                }
            } else if op.wall.is_some() {
                // The visible wall is gone/opened; never keep firing the old overlay.
                op.on_wall_gone(now);
            }
            if op.stage == Stage::Screen {
                for &a in screen_candidates.iter().filter(|a| authorized.contains(a)) {
                    if op.screens.len() >= MAX_SCREENS { break; }
                    if a != op.breaker.unwrap_or(0) { op.screens.insert(a); }
                }
                if op.screens.len() < MIN_FRONT || op.screen_expired(now, false) {
                    op.withdraw("screen_timeout", now);
                    self.retry_after.insert(op.prize, now.saturating_add(RETRY_DELAY));
                    self.active = None; return None;
                }
            }
            return self.active.clone();
        }
        // Create one operation for a visible specialist capture prize with a
        // legal visible wall plan and at least one authorized mobile screen.
        let screens: Vec<u64> = screen_candidates.iter().copied()
            .filter(|a| authorized.contains(a)).take(MAX_SCREENS).collect();
        if screens.len() < MIN_FRONT { return None; }
        let mut candidates: Vec<&WallBreachInput> = plans.iter()
            .filter(|p| visible_targets.contains(&p.target) && authorized.contains(&p.actor)
                && !self.retry_after.get(&p.target).is_some_and(|until| now < *until)
                && facts.iter().any(|f| f.target == p.target && f.access() == Access::Blocked))
            .collect();
        candidates.sort_by_key(|p|(p.target,p.wall,p.post,p.actor));
        let plan = *candidates.first()?;
        // CaptureAccessFact carries no target cell; keep it Unknown until the
        // Host project threads the visible target coordinate through.
        let rally = plan.post;
        let mut op = JointOperation::new_target_cell_unknown(plan.target, rally, now);
        op.wall = Some(plan.wall); op.wall_post = Some(plan.post);
        op.breaker = Some(plan.actor); op.last_breach_ask = now;
        op.move_to(Stage::Breach, now);
        op.move_to(Stage::Screen, now);
        for a in screens { op.screens.insert(a); }
        self.active = Some(op.clone()); Some(op)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fact(ready: Option<bool>, entrances: Vec<Option<bool>>, breach: Option<bool>, walled: Option<bool>) -> CaptureAccessFact {
        CaptureAccessFact { engineer: 7, target: 90, visible_prize: true, engineer_eligible: true,
            ready, entrances, breach_open: breach, walled }
    }
    fn plan(target: u64, actor: u64, wall: Cell, post: Cell) -> WallBreachInput {
        WallBreachInput { target, actor, wall, post }
    }
    #[test]
    fn access_truth_table_is_fog_safe_and_requires_agreement(){
        assert_eq!(fact(Some(true), vec![Some(false)], Some(true), Some(false)).access(), Access::Open);
        assert_eq!(fact(Some(false), vec![Some(false), Some(false)], Some(false), Some(true)).access(), Access::Blocked);
        // Nearby wall alone/unknown breach or unknown entrance is Unresolved.
        assert_eq!(fact(Some(false), vec![None], Some(false), Some(true)).access(), Access::Unresolved);
        assert_eq!(fact(Some(false), vec![Some(false)], None, Some(true)).access(), Access::Unresolved);
        assert_eq!(fact(Some(false), vec![Some(false)], Some(false), None).access(), Access::Unresolved);
        let mut hidden = fact(Some(false), vec![Some(false)], Some(false), Some(true));
        hidden.visible_prize = false; assert_eq!(hidden.access(), Access::Unresolved);
        let mut ineligible = fact(Some(true), vec![], Some(true), Some(false));
        ineligible.engineer_eligible = false; assert_eq!(ineligible.access(), Access::Unresolved);
    }
    #[test]
    fn joint_helpers_preserve_native_thresholds_and_unknown_progress(){
        assert_eq!(assembly_target_for_breach(Some((3,4)),Some((9,9))),Some((3,4)));
        assert_eq!(assembly_target_for_breach(None,Some((9,9))),Some((9,9)));
        assert!(settled_wall_fire(Some((5,5)),true,(5,5)));
        assert!(!settled_wall_fire(Some((5,5)),false,(5,5)));
        assert!(!settled_wall_fire(Some((6,5)),true,(5,5)));
        assert!(settled_native_guard(true,true)); assert!(!settled_native_guard(false,true));
        assert!(screen_timed_out(1050, 100, false));
        assert!(!screen_timed_out(1049, 100, false));
        assert!(!screen_timed_out(1050, 100, true));
        assert!(screen_timed_out(0, SCREEN_HARD_LIMIT, true));
        assert!(breach_needs_new_actor(true,true,false));
        assert!(!breach_needs_new_actor(true,false,false));
        assert!(!breach_needs_new_actor(false,true,false));
        assert!(!breach_needs_new_actor(true,true,true));
        assert!(wall_damage_advanced(Some(((5,5),2)),(5,5),3));
        assert!(!wall_damage_advanced(Some(((5,5),3)),(5,5),3));
        assert!(!wall_damage_advanced(Some(((5,5),3)),(6,5),4));
        assert!(!wall_damage_advanced(None,(5,5),1));
    }
    #[test]
    fn joint_director_creates_once_observes_wall_damage_and_releases(){
        let mut d=JointDirector::default();
        let targets=BTreeSet::from([90u64]); let auth=BTreeSet::from([7u64,20u64,21u64]);
        let blocked=[fact(Some(false), vec![Some(false)], Some(false), Some(true))];
        let plans=[plan(90,7,(20,21),(22,20))];
        let op=d.refresh(100,&plans,&blocked,&targets,&auth,&[20,21]).unwrap();
        assert_eq!(op.stage,Stage::Screen);
        assert_eq!(op.breaker,Some(7)); assert_eq!(op.wall,Some((20,21)));
        assert_eq!(op.screens.len(),2);
        // Same-frame refresh must not duplicate operation/breach actor.
        let again=d.refresh(101,&plans,&blocked,&targets,&auth,&[20,21]).unwrap();
        assert_eq!(again.breaker,Some(7)); assert_eq!(again.wall,Some((20,21)));
        // Wall damage nibble progress renews only when level advances on same wall.
        let mut op2=op.clone();
        assert_eq!(op2.stage,Stage::Screen);
        assert!(!op2.observe_wall_damage(110,(20,21),Some(1)));
        assert!(op2.observe_wall_damage(120,(20,21),Some(2)));
        assert_eq!(op2.progress,120);
        assert!(!op2.observe_wall_damage(130,(20,21),None));
        assert!(op2.wall_damage_stage.is_none());
        // F23b: decreasing nibble is Unknown/reset (never backwards progress),
        // wall switch resets; next value is only a baseline.
        let mut op_low=op.clone();
        assert!(!op_low.observe_wall_damage(110,(20,21),Some(3)));
        assert!(op_low.observe_wall_damage(120,(20,21),Some(4)));
        assert_eq!(op_low.progress,120);
        assert!(!op_low.observe_wall_damage(130,(20,21),Some(2)),"lower nibble never advances");
        assert!(op_low.wall_damage_stage.is_none(),"regression resets to Unknown");
        assert!(!op_low.observe_wall_damage(140,(20,21),Some(3)),"post-reset is baseline only");
        assert!(op_low.observe_wall_damage(150,(20,21),Some(4)));
        let mut op_bad=op.clone();
        assert!(!op_bad.observe_wall_damage(110,(20,21),Some(16)),"nibble >15 is Unknown");
        assert!(op_bad.wall_damage_stage.is_none());
        assert!(!op_bad.observe_wall_damage(120,(20,21),Some(15)));
        assert!(!op_bad.observe_wall_damage(130,(20,21),Some(1)),"after valid 15, lower resets not advances");
        assert!(op_bad.wall_damage_stage.is_none());
        let mut op_switch=op.clone();
        assert!(!op_switch.observe_wall_damage(110,(20,21),Some(1)));
        assert!(!op_switch.observe_wall_damage(120,(21,21),Some(2)),"different wall resets");
        assert!(op_switch.wall_damage_stage.is_none());
        let mut director=JointDirector::default();
        assert!(director.refresh(100,&plans,&blocked,&targets,&auth,&[20,21]).is_some());
        assert!(!director.observe_wall_damage(110,(20,21),Some(1)));
        assert!(director.observe_wall_damage(120,(20,21),Some(2)));
        assert_eq!(director.active().map(|o|o.progress),Some(120));
        assert!(!director.observe_wall_damage(130,(20,21),None));
        assert!(director.active().is_some_and(|o|o.wall_damage_stage.is_none()));
        assert!(!director.observe_wall_damage(140,(99,99),Some(5)));
        assert!(director.active().is_some_and(|o|o.wall_damage_stage.is_none()));
        assert!(!director.observe_wall_damage(150,(20,21),Some(0)));
        assert!(director.observe_wall_damage(160,(20,21),Some(1)));
        assert_eq!(director.active().map(|o|o.progress),Some(160));
        // Engineer progress renews Screen, hard limit cannot be renewed forever.
        let mut op3=JointOperation::new(90,(20,20),(22,20),100);
        op3.move_to(Stage::Screen,100);
        assert!(op3.observe_screen_progress(200,Some(190)));
        assert_eq!(op3.progress,190);
        assert!(!op3.observe_screen_progress(500,Some(190)));
        // Wall gone clears breaker and moves Clear; target lost withdraws/releases.
        let mut op4=op; op4.move_to(Stage::Breach,300); op4.on_wall_gone(300);
        assert_eq!(op4.stage,Stage::Clear); assert!(op4.wall.is_none()&&op4.breaker.is_none());
        // Breach actor revoked -> refresh drops breaker; next visible plan reissues.
        let auth_no_breaker=BTreeSet::from([20u64,21u64]);
        let after=d.refresh(400,&plans,&blocked,&targets,&auth_no_breaker,&[20,21]);
        assert_eq!(after.map(|o|o.stage),Some(Stage::Screen));
        let newp=[plan(90,22,(20,21),(22,20))];
        let auth2=BTreeSet::from([22u64,20u64,21u64]);
        let after2=d.refresh(500,&newp,&blocked,&targets,&auth2,&[20,21]).unwrap();
        assert_eq!(after2.breaker,Some(22));
        // Target lost/access open clears active and sets retry delay.
        let gone=d.refresh(600,&newp,&blocked,&BTreeSet::new(),&auth2,&[20,21]);
        assert!(gone.is_none()&&d.active().is_none());
        assert!(d.retry_after(90).is_some());
        assert!(d.refresh(601,&newp,&blocked,&targets,&auth2,&[20,21]).is_none());
        // Empty screen candidates never create an operation.
        let mut idle=JointDirector::default();
        assert!(idle.refresh(100,&plans,&blocked,&targets,&auth,&[]).is_none());
    }
    #[test]
    fn direct_open_access_and_blocked_walled_access_need_breach_truthfully(){
        // No wall: positive engineer/entrance + open breach + walled=false is Open;
        // JointDirector does not create a breach/screen operation for direct access.
        let open=fact(Some(true),vec![Some(true),Some(false)],Some(true),Some(false));
        assert_eq!(open.access(),Access::Open);
        let mut d=JointDirector::default();
        let auth=BTreeSet::from([7u64,20u64,21u64]);
        let targets=BTreeSet::from([90u64]);
        let plans=[plan(90,7,(20,21),(22,20))];
        assert!(d.refresh(100,&plans,&[open.clone()],&targets,&auth,&[20,21]).is_none());
        // Closed hostile wall + all perimeter entrances closed is Blocked; only
        // this positive Blocked fact plus plan+screen creates the joint operation.
        let blocked=fact(Some(false),vec![Some(false),Some(false)],Some(false),Some(true));
        assert_eq!(blocked.access(),Access::Blocked);
        let op=d.refresh(101,&plans,&[blocked],&targets,&auth,&[20,21]).expect("walled blocked prize needs breach");
        assert_eq!(op.wall,Some((20,21))); assert_eq!(op.breaker,Some(7));
    }
    #[test]
    fn unknown_access_and_unknown_wall_never_create_or_attack(){
        let unknown=[fact(Some(false),vec![None],Some(false),Some(true)),
            fact(Some(false),vec![Some(false)],None,Some(true)),
            fact(Some(false),vec![Some(false)],Some(false),None)];
        for f in unknown{
            assert_eq!(f.access(),Access::Unresolved);
            let mut d=JointDirector::default();
            let targets=BTreeSet::from([90u64]); let auth=BTreeSet::from([7u64,20u64,21u64]);
            let plans=[plan(90,7,(20,21),(22,20))];
            assert!(d.refresh(100,&plans,&[f],&targets,&auth,&[20,21]).is_none());
        }
    }
    #[test]
    fn screen_authorization_loss_releases_screens_and_retries(){
        let mut d=JointDirector::default();
        let targets=BTreeSet::from([90u64]);
        let blocked=[fact(Some(false),vec![Some(false)],Some(false),Some(true))];
        let plans=[plan(90,7,(20,21),(22,20))];
        let auth=BTreeSet::from([7u64,20u64,21u64]);
        assert_eq!(d.refresh(100,&plans,&blocked,&targets,&auth,&[20,21]).unwrap().screens.len(),2);
        // Revoked screen 21 is dropped from the operation; 20 persists.
        let one=BTreeSet::from([7u64,20u64]);
        let op=d.refresh(200,&plans,&blocked,&targets,&one,&[20,21]).unwrap();
        assert_eq!(op.screens,BTreeSet::from([20]));
        // Revoking the last authorized screen withdraws/releases and starts retry.
        let none=BTreeSet::from([7u64]);
        assert!(d.refresh(201,&plans,&blocked,&targets,&none,&[20,21]).is_none());
        assert!(d.active().is_none() && d.retry_after(90).is_some());
        assert!(d.refresh(202,&plans,&blocked,&targets,&auth,&[20,21]).is_none(),"retry cooldown after screen loss");
    }
    #[test]
    fn wall_plan_choice_is_deterministic_across_input_order_and_refresh(){
        let blocked=[fact(Some(false),vec![Some(false)],Some(false),Some(true))];
        let targets=BTreeSet::from([90u64]);
        let auth=BTreeSet::from([7u64,8u64,20u64,21u64]);
        let a=plan(90,7,(20,21),(22,20));
        let b=plan(90,8,(19,21),(23,20));
        let mut d1=JointDirector::default();
        let op1=d1.refresh(100,&[a,b],&blocked,&targets,&auth,&[20,21]).unwrap();
        let mut d2=JointDirector::default();
        let op2=d2.refresh(100,&[b,a],&blocked,&targets,&auth,&[20,21]).unwrap();
        assert_eq!((op1.wall,op1.breaker),(op2.wall,op2.breaker));
        assert_eq!((op1.wall,op1.breaker),(Some((19,21)),Some(8)));
        // Active refresh with reversed order keeps the same visible wall and
        // breaker instead of resetting the breach baseline every frame.
        let mut d3=JointDirector::default();
        assert!(d3.refresh(100,&[a,b],&blocked,&targets,&auth,&[20,21]).is_some());
        let again=d3.refresh(110,&[b,a],&blocked,&targets,&auth,&[20,21]).unwrap();
        assert_eq!((again.wall,again.breaker,again.changed),(Some((19,21)),Some(8),100));
    }
}
