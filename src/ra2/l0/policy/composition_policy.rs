//! Pure composition emergency/assault policy helpers migrated from Legacy
//! `assist/composition.rs` (lines 3373-3375 and 3782-3785). They rank/limit
//! proposals only; callers own Host visibility, build legality, authority,
//! budget and native submission.

/// Native `composition.rs::core_contact_rank`: an enabled non-direct core
/// contact precedes ordinary class ranking by one tier; disabled cores or
/// direct contacts keep rank 0. Class rank remains the tie breaker within a
/// tier, never reversed by this helper.
pub fn core_contact_rank(enabled: bool, direct: bool) -> u8 {
    u8::from(enabled && !direct)
}

/// Native `composition.rs::assault_mass_goal`: a funded, already fielded
/// ground hull screen may convert surplus into a bounded mass-assault goal.
/// No goal below 4 hulls, nonpositive price, or fewer than two affordable
/// hulls; 12+ hulls with six hulls of free funds target 20, otherwise 10.
pub fn assault_mass_goal(hulls: usize, free: i32, price: i32) -> usize {
    if hulls < 4 || price <= 0 || free < price.saturating_mul(2) { return 0; }
    if hulls >= 12 && free >= price.saturating_mul(6) { 20 } else { 10 }
}

/// Caller-projected facts for native `mass_assault`'s goal gate (assist
/// composition L3808–3843). All booleans/counts are positive current Host
/// projections; a missing/unknown fact must keep the candidate disallowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MassAssaultFacts {
    /// Native quality_safe: no emergency/recovery/blackout/mobilization and
    /// yards/refineries/harvesters/healthy hulls/available fighters all hold.
    pub quality_safe: bool,
    pub healthy_ground_hulls: usize,
    pub available_fighters: usize,
    /// Native `free` cash and chosen legal ground-candidate purchase price.
    pub free: i32,
    pub price: i32,
    pub held: usize,
    pub legal_buildable: bool,
    /// Candidate rejected by a local control obstruction/psionic constraint.
    pub obstruction_blocked: bool,
    pub siege_candidate: bool,
    pub siege_screen: usize,
    pub siege_guns: usize,
}

/// Native mass_assault goal gate: quality-safe, funded, legal candidate, not
/// obstructed, held below goal, and a siege candidate requires a screen
/// `>= 2 + guns/5`. Returns the bounded mass goal (10/20) only when all
/// caller-projected facts hold; never selects or submits a purchase itself.
pub fn mass_assault_goal_decision(f: MassAssaultFacts) -> Option<usize> {
    if !f.quality_safe || f.available_fighters < 6 || !f.legal_buildable
        || f.obstruction_blocked { return None; }
    let goal = assault_mass_goal(f.healthy_ground_hulls, f.free, f.price);
    if goal == 0 || f.held >= goal { return None; }
    if f.siege_candidate && f.siege_screen < 2 + f.siege_guns / 5 { return None; }
    Some(goal)
}

#[cfg(test)]
mod tests {
    use super::{assault_mass_goal, core_contact_rank};

    #[test]
    fn core_contact_rank_precedes_class_without_changing_off_order(){
        assert_eq!(core_contact_rank(false, true), core_contact_rank(false, false));
        assert!(core_contact_rank(true, true) < core_contact_rank(true, false));
        assert!((core_contact_rank(true, true), 7) < (core_contact_rank(true, false), 0));
        assert_eq!(core_contact_rank(true, true), 0);
        assert_eq!(core_contact_rank(true, false), 1);
    }

    #[test]
    fn assault_mass_goal_requires_funds_and_fielded_screen(){
        // Native ap012 assertions.
        assert_eq!(assault_mass_goal(3, 100000, 1000), 0);
        assert_eq!(assault_mass_goal(12, 1999, 1000), 0);
        assert_eq!(assault_mass_goal(4, 2000, 1000), 10);
        assert_eq!(assault_mass_goal(12, 6000, 1000), 20);
        assert_eq!(assault_mass_goal(50, 10000, 0), 0);
        // Exact boundaries and negative/invalid funds fail closed.
        assert_eq!(assault_mass_goal(4, 1999, 1000), 0);
        assert_eq!(assault_mass_goal(11, 6000, 1000), 10);
        assert_eq!(assault_mass_goal(12, 5999, 1000), 10);
        assert_eq!(assault_mass_goal(12, -6000, 1000), 0);
    }

    fn ready_facts()->super::MassAssaultFacts{
        super::MassAssaultFacts{quality_safe:true,healthy_ground_hulls:4,
            available_fighters:6,free:2000,price:1000,held:0,legal_buildable:true,
            obstruction_blocked:false,siege_candidate:false,siege_screen:0,siege_guns:0}
    }
    #[test]
    fn mass_assault_goal_decision_requires_safe_legal_funded_and_unsatisfied_screen(){
        assert_eq!(super::mass_assault_goal_decision(ready_facts()),Some(10));
        let mut f=ready_facts();f.healthy_ground_hulls=12;f.free=6000;
        assert_eq!(super::mass_assault_goal_decision(f),Some(20));
        // held at/above goal: no additional purchase goal.
        let mut f=ready_facts();f.held=10;
        assert_eq!(super::mass_assault_goal_decision(f),None);
        // quality_safe / available fighters / legal buildable / obstruction.
        let mut f=ready_facts();f.quality_safe=false;
        assert_eq!(super::mass_assault_goal_decision(f),None);
        let mut f=ready_facts();f.available_fighters=5;
        assert_eq!(super::mass_assault_goal_decision(f),None);
        let mut f=ready_facts();f.legal_buildable=false;
        assert_eq!(super::mass_assault_goal_decision(f),None);
        let mut f=ready_facts();f.obstruction_blocked=true;
        assert_eq!(super::mass_assault_goal_decision(f),None);
        // A siege candidate still needs a mobile screen of 2 + guns/5.
        let mut f=ready_facts();f.siege_candidate=true;f.siege_guns=10;f.siege_screen=3;
        assert_eq!(super::mass_assault_goal_decision(f),None);
        f.siege_screen=4;assert_eq!(super::mass_assault_goal_decision(f),Some(10));
        // Non-siege candidates do not require the siege screen gate.
        let mut f=ready_facts();f.siege_screen=0;
        assert_eq!(super::mass_assault_goal_decision(f),Some(10));
    }
}
