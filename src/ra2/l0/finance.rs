//! Shared economic evidence and old AutoPlay wallet/income calculations.
//! Derived from assist/plan.rs (IncomeMeter, Budget) and assist/economy.rs.
//! The host wallet is authoritative; forecasts never create spendable credits.
use crate::core::{Fact,Tick};
use crate::ra2::production::{ProductType,Ticket};
use std::collections::{BTreeMap,BTreeSet,VecDeque};

#[derive(Clone,Debug)]
pub struct FinanceFrame {
    pub observed_at: Tick,
    pub wallet: Fact<i32>,
    /// Outstanding native queue costs, across ALL lines including player work.
    pub native_committed: Fact<i32>,
    /// Current actual per-house cost quotes from the effective rules.
    pub prices: BTreeMap<ProductType,i32>,
    /// Positive evidence that this attempt's entire remaining financial
    /// obligation is already reflected in wallet/native_committed.
    /// Absence requires conservatively retaining its original full quote.
    pub accounted: BTreeSet<Ticket>,
}
impl FinanceFrame {
    pub fn budget(&self,now:Tick,unaccounted:i32)->Option<Budget> {
        if self.observed_at!=now {return None;}
        let wallet=*self.wallet.known()?;
        let native=*self.native_committed.known()?;
        if wallet<0 || native<0 || unaccounted<0 {return None;}
        let committed=native.saturating_add(unaccounted);
        Some(Budget{committed,free:wallet.saturating_sub(committed)})
    }
    pub fn cost(&self,product:ProductType)->Option<i32> {
        self.prices.get(&product).copied().filter(|&v|v>=0)
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Budget { pub committed:i32,pub free:i32 }
impl Budget {
    pub fn reserving(self,amount:i32)->Self {
        Self{free:self.free.saturating_sub(amount.max(0)),..self}
    }
    pub fn try_commit(&mut self,cost:i32)->bool {
        if cost<0 || self.free<cost {return false;}
        self.free=self.free.saturating_sub(cost);
        self.committed=self.committed.saturating_add(cost);
        true
    }
    pub fn after_commitment(mut self,cost:i32)->Self {
        self.free=self.free.saturating_sub(cost.max(0));
        self.committed=self.committed.saturating_add(cost.max(0));
        self
    }
}
const FRAMES_PER_MINUTE:u64=900;
const SAMPLE_FRAMES:u64=45;
const MIN_WINDOW_FRAMES:u64=150;
const WINDOW_FRAMES:u64=900;
#[derive(Clone,Debug,Default)]
pub struct IncomeMeter { samples:VecDeque<(Tick,i32)> }
impl IncomeMeter {
    pub fn sample(&mut self,frame:Tick,earned:i32) {
        if earned<0 { self.samples.clear(); return; }
        if let Some(&(at,old))=self.samples.back() {
            // Session/counter discontinuity must not imply immense income.
            if frame<at || earned<old || frame.saturating_sub(at)>WINDOW_FRAMES {
                self.samples.clear();
            } else if frame-at<SAMPLE_FRAMES {return;}
        }
        self.samples.push_back((frame,earned));
        while self.samples.len()>1 && self.samples.front().is_some_and(|(at,_)|frame-at>WINDOW_FRAMES) {
            self.samples.pop_front();
        }
    }
    pub fn per_minute(&self,now:Tick)->Option<i32> {
        let &(first,a)=self.samples.front()?;
        let &(last,b)=self.samples.back()?;
        if now<last || now-last>SAMPLE_FRAMES*2 {return None;}
        let frames=last.checked_sub(first)?;
        if frames<MIN_WINDOW_FRAMES {return None;}
        i32::try_from(i64::from(b-a)*FRAMES_PER_MINUTE as i64/frames as i64).ok()
    }
}
pub fn cash_reserve(floor:i32,income:Option<i32>)->i32 {
    let Some(rate)=income.filter(|&v|v>0) else {return 0;};
    rate.max(floor.max(0))
}
pub fn investment_hold(free:i32,price:i32)->i32 {
    if free<price {price.max(0)} else {0}
}
pub fn can_save_for(free:i32,price:i32,income:Option<i32>)->bool {
    free>=price || income.is_some_and(|rate|rate>0 &&
        i64::from(price).saturating_sub(i64::from(free))<=i64::from(rate)*3)
}
pub fn discretionary_floor(free:i32,income:Option<i32>,line:i32)->i32 {
    if free<line && income.is_some() && !can_save_for(free,line,income) {return 0;}
    if free>=line.saturating_mul(6) && income.is_some_and(|v|v>=1200) {0}
    else {line.max(0)}
}
pub fn desired_power_reserve(drain:i32)->i32 {120.max(drain.max(0)/4)}
pub fn projected_power_shortfall(output:i32,drain:i32)->bool {
    output.saturating_sub(drain)<desired_power_reserve(drain)
}

/// One native production line's unpaid commitment facts, projected from
/// `FactoryRegistry::view(house, category)`: `object_present` is
/// `line.object.is_some()`, `balance` is the unpaid holder balance, and each
/// queue entry is `Some(cost.max(0))` for a known type or `None` for an
/// unknown type (conservatively `i32::MAX`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProductionLineCommit {
    pub object_present: bool,
    pub balance: i32,
    pub queued: Vec<Option<i32>>,
}

/// Native `observation.rs::production_commitment`: own native unpaid
/// production balance plus actual queued type prices, saturating at i32::MAX.
/// A cleared held-object pointer may leave stale native balance bytes; those
/// bytes are NOT committed when `object_present` is false (the native stepper
/// does not charge a holder without an object). A finished paid product has
/// balance 0 and owes nothing, while its queued copy still reserves price.
/// Unknown queued type conservatively consumes i32::MAX.
pub fn production_commitment(lines: &[ProductionLineCommit]) -> i32 {
    let mut total = 0i32;
    for line in lines {
        if line.object_present {
            total = total.saturating_add(line.balance.max(0));
        }
        for entry in &line.queued {
            let cost = entry.map_or(i32::MAX, |cost| cost.max(0));
            total = total.saturating_add(cost);
        }
    }
    total
}

#[cfg(test)]
mod production_commitment_tests {
    use super::*;
    fn line(object_present: bool, balance: i32, queued: Vec<Option<i32>>) -> ProductionLineCommit {
        ProductionLineCommit { object_present, balance, queued }
    }
    #[test]
    fn cleared_product_does_not_reserve_stale_balance() {
        // Pending object with no constructed entity still owns its balance.
        let pending = [line(true, 321, vec![Some(1200)])];
        assert_eq!(production_commitment(&pending), 1521);
        // Cleared held-object pointer leaves 321 stale bytes but queues 1200.
        let cleared = [line(false, 321, vec![Some(1200)])];
        assert_eq!(production_commitment(&cleared), 1200);
        // Paid completed product owes zero; its queued copy still costs 1200.
        let paid = [line(true, 0, vec![Some(1200)])];
        assert_eq!(production_commitment(&paid), 1200);
        assert_eq!(production_commitment(&[]), 0);
    }
    #[test]
    fn unknown_queued_type_keeps_conservative_commitment() {
        assert_eq!(production_commitment(&[line(false, 0, vec![None])]), i32::MAX);
        assert_eq!(production_commitment(&[line(true, 321, vec![Some(1200), None])]), i32::MAX);
        // Multiple known lines and negative balances/costs are bounded.
        let all = [line(true, -50, vec![Some(800)]), line(false, 999, vec![Some(-3), Some(500)])];
        assert_eq!(production_commitment(&all), 1300);
        // Saturating arithmetic never wraps.
        let nearly = [line(true, i32::MAX - 10, vec![Some(100)])];
        assert_eq!(production_commitment(&nearly), i32::MAX);
    }
}
