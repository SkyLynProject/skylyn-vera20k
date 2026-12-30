//! Read-only eligibility/ranking helpers from legacy assist/orders.rs.
//! Allocation and asset lifecycle decisions remain L2, micro remains L3,
//! and no helper writes a native order.
use crate::core::{ActorId, Fact, Tick};

pub fn defence_mobile_reserve(mobile: usize, contacts: usize,
    committed: usize, under_attack: bool) -> usize {
    let response = if under_attack { contacts.div_ceil(2).max(2) } else { 2 };
    mobile.min(committed.div_ceil(2).max(response).max(mobile.div_ceil(4)))
}
pub fn garrison_mobile_budget(mobile: usize, reserve: usize, contacts: usize) -> usize {
    mobile.saturating_sub(reserve).max(mobile.min(contacts.saturating_mul(2)))
}
pub fn local_cover_trade(mobile: usize, reserve: usize, contacts: usize,
    nearby: bool, occupied_reach: i32, mobile_reach: i32) -> bool {
    mobile > reserve || (mobile > 0 && nearby && contacts > 0
        && occupied_reach > 0 && occupied_reach >= mobile_reach)
}
pub fn regional_seat_demand(contacts: usize, ore_cells: usize, asset: bool,
    approach: bool, mobile: usize, capacity: usize) -> usize {
    let screen = usize::from(asset) + usize::from(ore_cells >= 4) + usize::from(approach);
    let ore = if ore_cells >= 4 { ore_cells.div_ceil(8) } else { 0 };
    contacts.saturating_mul(2).saturating_add(screen).saturating_add(ore).min(capacity).min(mobile)
}

/// Hysteresis for actual currently supported deploy/undeploy behavior. The
/// host proves the relevant pose capability and that no other job or native
/// service owns the actor; the result is an L3 suggestion only.
pub fn pose_to_take(deployed: &Fact<bool>, squared_distance: u64,
    available: &Fact<bool>) -> Option<bool> {
    if available.known() != Some(&true) { return None; }
    match *deployed.known()? {
        false if squared_distance <= 36 => Some(true),
        true if squared_distance > 100 => Some(false),
        _ => None,
    }
}
pub fn core_repair_priority(yard: bool, last_yard: bool, producer: bool,
    income: bool, power: bool) -> Option<u8> {
    if yard { Some(if last_yard { 0 } else { 1 }) }
    else if producer { Some(2) }
    else if income { Some(3) }
    else if power { Some(4) }
    else { None }
}

/// Only current admitted native or tracked job claims protect a spy's
/// specific target. Raw proposal history cannot reserve a capture prize.
/// Native spy_liquidity_bonus (orders.rs:2625): our own liquidity pressure
/// (credits<1500 or recovering income) adds +4 only to cash infiltration
/// (purpose 23) when no same-purpose attempt occurred in the last 1800 frames.
pub fn spy_liquidity_bonus(purpose:u8,credits:i32,recovering:bool,
    recent:Option<u64>,now:u64)->i32 {
    if purpose==23&&(credits<1500||recovering)
        &&recent.is_none_or(|at|now.saturating_sub(at)>=1800){4}else{0}
}
pub fn spy_claim_matches(job: Option<ActorId>, native: Option<ActorId>,
    primary: Option<ActorId>, target: ActorId, can_take: &Fact<bool>) -> bool {
    (job == Some(target) && can_take.known() == Some(&true))
        || (native == Some(target) && primary == Some(target))
}
pub fn specialist_detour_live(now: Tick, progress: Tick, deadline: Tick) -> bool {
    now >= progress && now < deadline && now - progress < 300
}
pub fn joint_prize_matches(prize: Option<ActorId>, target: ActorId,
    visible: &Fact<bool>, capturable: &Fact<bool>, owned: &Fact<bool>) -> bool {
    prize == Some(target) && visible.known() == Some(&true)
        && capturable.known() == Some(&true) && owned.known() == Some(&false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defence_mobile_reserve_is_a_bounded_floor_not_a_second_population_quota() {
        // Live formation uses this to cap how many free mobile units respond.
        assert_eq!(defence_mobile_reserve(4, 2, 0, true), 2);
        assert_eq!(defence_mobile_reserve(10, 1, 0, false), 3);
        assert_eq!(defence_mobile_reserve(10, 1, 8, false), 4);
        assert_eq!(defence_mobile_reserve(5, 2, 10, true), 5);
        assert_eq!(defence_mobile_reserve(0, 2, 0, true), 0);
    }

    #[test]
    fn garrison_and_local_trade_keep_their_native_boundaries() {
        assert_eq!(garrison_mobile_budget(8, 8, 0), 0);
        assert_eq!(garrison_mobile_budget(8, 8, 2), 4);
        assert!(!local_cover_trade(8, 8, 0, true, 6, 4));
        assert!(!local_cover_trade(8, 8, 2, false, 6, 4));
        assert!(!local_cover_trade(8, 8, 2, true, 3, 4));
        assert!(local_cover_trade(8, 8, 2, true, 6, 4));
        assert_eq!(regional_seat_demand(3, 0, false, false, 30, 10), 6);
        assert_eq!(regional_seat_demand(8, 12, true, true, 4, 20), 4);
    }
    #[test]
    fn ap005_cash_infiltration_bonus_requires_our_own_liquidity_pressure() {
        assert_eq!(spy_liquidity_bonus(23,1499,false,None,100),4);
        assert_eq!(spy_liquidity_bonus(23,4000,true,None,100),4);
        assert_eq!(spy_liquidity_bonus(23,1500,false,None,100),0);
        assert_eq!(spy_liquidity_bonus(23,1000,true,Some(90),100),0);
        assert_eq!(spy_liquidity_bonus(21,1000,true,None,100),0);
        assert_eq!(spy_liquidity_bonus(2,1000,true,None,100),0);
        assert_eq!(spy_liquidity_bonus(23,1000,true,Some(0),1800),4);
        assert_eq!(spy_liquidity_bonus(23,1000,true,Some(1),1800),0);
    }

}
