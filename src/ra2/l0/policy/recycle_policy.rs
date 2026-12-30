//! Controlled-prize recycling policy migrated from Legacy `assist/recycle.rs`.
//! Native ownership, cursor legality, route checks, and command submission are
//! host facts. This module only admits and ranks already verified options.

use std::cmp::Reverse;

pub type Cell = (u16, u16);

pub const MIN_REFUND: i32 = 80;
pub const MAX_ROUTE_CELLS: i32 = 44;
pub const GRIND_RETRY_FRAMES: u64 = 150;
pub const CONTROL_RETRY_FRAMES: u64 = 240;

pub const fn worker_ready(under_attack: bool, now: u64, retry_after: u64) -> bool {
    !under_attack && now >= retry_after
}

/// A controlled prize is an economic option, not automatically disposable.
/// Healthy fighters and strategically valuable support platforms are kept.
pub const fn worth_recycling(
    controlled: bool,
    refund: i32,
    fighter: bool,
    health_permille: u16,
    valuable_role: bool,
) -> bool {
    controlled && refund >= MIN_REFUND && !valuable_role
        && (!fighter || health_permille <= 300)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecycleCategory {
    Infantry,
    Vehicle,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecycleUnitFacts {
    pub actor: u64,
    pub cell: Cell,
    pub controllable: bool,
    pub in_service: bool,
    pub ordered_this_frame: bool,
    pub tracked_task: bool,
    pub tracked_hold: bool,
    pub inside_transport: bool,
    pub controlled_by_own_controller: bool,
    pub category: RecycleCategory,
    pub yard_maker: bool,
    pub harvester: bool,
    pub engineer: bool,
    pub spy: bool,
    pub resource_gatherer: bool,
    pub spawned: bool,
    pub refund: i32,
    pub fighter: bool,
    pub health_permille: u16,
    /// Seats or mind-control capability make the prize operationally useful.
    pub valuable_role: bool,
}

impl RecycleUnitFacts {
    pub const fn eligible(self) -> bool {
        self.controllable && !self.in_service && !self.ordered_this_frame
            && !self.tracked_task && !self.tracked_hold && !self.inside_transport
            && matches!(self.category, RecycleCategory::Infantry | RecycleCategory::Vehicle)
            && !self.yard_maker && !self.harvester && !self.engineer && !self.spy
            && !self.resource_gatherer && !self.spawned
            && worth_recycling(self.controlled_by_own_controller, self.refund,
                self.fighter, self.health_permille, self.valuable_role)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrinderFacts {
    pub entity: u64,
    pub cell: Cell,
    pub orderable: bool,
    pub grinding: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecyclePairFacts {
    pub unit: RecycleUnitFacts,
    pub grinder: GrinderFacts,
    pub distance_squared: u64,
    pub reachable: bool,
    pub native_grind_cursor: bool,
    pub safe_post: bool,
    pub enemy_near_unit: bool,
    pub enemy_near_grinder: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecycleChoice {
    pub actor: u64,
    pub grinder: u64,
    pub from: Cell,
    pub destination: Cell,
    pub refund: i32,
}

/// Choose one confirmed opportunity: shortest route, then larger refund,
/// then stable actor and grinder identity.
pub fn choose_recycle(pairs: &[RecyclePairFacts]) -> Option<RecycleChoice> {
    pairs.iter().copied()
        .filter(|pair| pair.unit.eligible() && pair.grinder.orderable
            && pair.grinder.grinding
            && pair.distance_squared <= (MAX_ROUTE_CELLS * MAX_ROUTE_CELLS) as u64
            && pair.reachable && pair.native_grind_cursor && pair.safe_post
            && !pair.enemy_near_unit && !pair.enemy_near_grinder)
        .min_by_key(|pair| (pair.distance_squared, Reverse(pair.unit.refund),
            pair.unit.actor, pair.grinder.entity))
        .map(|pair| RecycleChoice {
            actor: pair.unit.actor,
            grinder: pair.grinder.entity,
            from: pair.unit.cell,
            destination: pair.grinder.cell,
            refund: pair.unit.refund,
        })
}

/// One currently visible neutral-control opportunity. `controller_order`
/// preserves census precedence before distance and target identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NeutralControlPair {
    pub controller_order: usize,
    pub controller: u64,
    pub target: u64,
    pub target_cell: Cell,
    pub distance_squared: u64,
    pub controllable: bool,
    pub in_service: bool,
    pub ordered_this_frame: bool,
    pub tracked_hold: bool,
    pub current_attack: bool,
    pub tracked_task: bool,
    pub mind_control_reach_cells: Option<i32>,
    pub visible_neutral_vehicle: bool,
    pub safe_post: bool,
    pub enemy_near_target: bool,
    pub native_can_control: bool,
}

impl NeutralControlPair {
    fn eligible(self) -> bool {
        let Some(reach) = self.mind_control_reach_cells else { return false; };
        let bounded = u64::try_from(reach.max(0)).unwrap_or(0).saturating_pow(2).min(100);
        self.controllable && !self.in_service && !self.ordered_this_frame
            && !self.tracked_hold && !self.current_attack && !self.tracked_task
            && self.visible_neutral_vehicle && self.distance_squared <= bounded
            && self.safe_post && !self.enemy_near_target && self.native_can_control
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NeutralControlChoice {
    pub controller: u64,
    pub target: u64,
    pub target_cell: Cell,
}

pub fn choose_neutral_control(pairs: &[NeutralControlPair]) -> Option<NeutralControlChoice> {
    pairs.iter().copied().filter(|pair| pair.eligible())
        .min_by_key(|pair| (pair.controller_order, pair.distance_squared, pair.target))
        .map(|pair| NeutralControlChoice {
            controller: pair.controller,
            target: pair.target,
            target_cell: pair.target_cell,
        })
}

// ---- Runtime grinder recycling / neutral mind-control predicates (AP022
// recycle.rs run L34-127). These stay pure facts so the Host must supply the
// exact rule-derived controller/refund/entry facts; no synthetic refund or
// unverified "mind-controlled" assumption is permitted.
pub fn grinder_building_allowed(building: bool, grinding: bool, orderable: bool, owned: bool) -> bool {
    building && grinding && orderable && owned
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrinderPrizeFacts {
    pub unit: RecycleUnitFacts,
    pub grinder_grinding: bool,
    pub grinder_orderable: bool,
    /// Host must prove a live native controller owned by this house AND the
    /// exact native can_enter_grinder(actor, grinder) admission. An ordinary
    /// owner match is not enough: an enemy mind-controlled unit still has our
    /// Owner but is controlled by the enemy controller.
    pub controlled_by_own_controller: bool,
    pub can_enter_grinder: bool,
    pub reachable: bool,
    pub distance_squared: u64,
    pub safe_post: bool,
    pub enemy_near_unit: bool,
    pub enemy_near_grinder: bool,
}

/// Native recycle.rs unit/route eligibility including the exact native refund
/// (>=80, Soylent/modifiers already applied by Host), controlled-by-own-
/// controller proof, entry cursor, range and both safe posts. One confirmed
/// opportunity is chosen at a time; a healthy fighter is preserved.
pub fn grinder_prize_admitted(f: GrinderPrizeFacts) -> bool {
    f.unit.eligible()
        && f.controlled_by_own_controller
        && f.grinder_grinding && f.grinder_orderable
        && f.can_enter_grinder && f.reachable && f.safe_post
        && f.distance_squared <= (MAX_ROUTE_CELLS * MAX_ROUTE_CELLS) as u64
        && !f.enemy_near_unit && !f.enemy_near_grinder
}

/// A neutral mind-control candidate requires the observed native weapon's
/// warhead to be MindControl, a visible neutral unarmed vehicle inside the
/// rule-derived reach, and the exact native control command admission.
pub fn neutral_control_admitted(pair: NeutralControlPair, rule_mind_control: bool,
    target_unarmed_vehicle: bool) -> bool {
    rule_mind_control && target_unarmed_vehicle && pair.eligible()
}

#[cfg(test)]
mod grinder_policy_tests {
    use super::*;
    fn unit() -> RecycleUnitFacts {
        RecycleUnitFacts{actor:9,cell:(20,20),controllable:true,in_service:false,
            ordered_this_frame:false,tracked_task:false,tracked_hold:false,
            inside_transport:false,controlled_by_own_controller:true,
            category:RecycleCategory::Vehicle,yard_maker:false,harvester:false,
            engineer:false,spy:false,resource_gatherer:false,spawned:false,
            refund:120,fighter:false,health_permille:1000,valuable_role:false}
    }
    fn facts() -> GrinderPrizeFacts {
        GrinderPrizeFacts{unit:unit(),grinder_grinding:true,grinder_orderable:true,
            controlled_by_own_controller:true,can_enter_grinder:true,reachable:true,
            distance_squared:100,safe_post:true,enemy_near_unit:false,enemy_near_grinder:false}
    }
    #[test]
    fn grinder_requires_capability_cursor_controller_refund_and_safety() {
        assert!(grinder_building_allowed(true,true,true,true));
        assert!(!grinder_building_allowed(false,true,true,true));
        assert!(!grinder_building_allowed(true,false,true,true));
        assert!(grinder_prize_admitted(facts()));
        assert!(!grinder_prize_admitted(GrinderPrizeFacts{controlled_by_own_controller:false,..facts()}));
        assert!(!grinder_prize_admitted(GrinderPrizeFacts{can_enter_grinder:false,..facts()}));
        assert!(!grinder_prize_admitted(GrinderPrizeFacts{grinder_grinding:false,..facts()}));
        assert!(!grinder_prize_admitted(GrinderPrizeFacts{enemy_near_unit:true,..facts()}));
        assert!(!grinder_prize_admitted(GrinderPrizeFacts{distance_squared:(MAX_ROUTE_CELLS as u64+1).pow(2),..facts()}));
        let mut free=unit();free.refund=0;
        assert!(!grinder_prize_admitted(GrinderPrizeFacts{unit:free,..facts()}));
        let mut fighting=unit();fighting.fighter=true;fighting.health_permille=800;
        assert!(!grinder_prize_admitted(GrinderPrizeFacts{unit:fighting,..facts()}));
        let mut hurt=unit();hurt.fighter=true;hurt.health_permille=300;
        assert!(grinder_prize_admitted(GrinderPrizeFacts{unit:hurt,..facts()}));
        let mut valuable=unit();valuable.valuable_role=true;
        assert!(!grinder_prize_admitted(GrinderPrizeFacts{unit:valuable,..facts()}));
    }
    #[test]
    fn neutral_mind_control_requires_real_weapon_and_unarmed_target() {
        let pair=NeutralControlPair{controller_order:0,controller:5,target:6,target_cell:(22,22),
            distance_squared:4,controllable:true,in_service:false,ordered_this_frame:false,
            tracked_hold:false,current_attack:false,tracked_task:false,
            mind_control_reach_cells:Some(6),visible_neutral_vehicle:true,
            safe_post:true,enemy_near_target:false,native_can_control:true};
        assert!(neutral_control_admitted(pair,true,true));
        assert!(!neutral_control_admitted(pair,false,true));
        assert!(!neutral_control_admitted(pair,true,false));
        assert!(!neutral_control_admitted(NeutralControlPair{native_can_control:false,..pair},true,true));
        assert!(!neutral_control_admitted(NeutralControlPair{current_attack:true,..pair},true,true));
        assert!(!neutral_control_admitted(NeutralControlPair{visible_neutral_vehicle:false,..pair},true,true));
    }
}
