//! Ported workload and investment formulas from legacy assist/investment.rs.
//! Estimates only; L1 decides whether to invest, L2 does not invent that goal.
use std::collections::VecDeque;
const SAMPLE:u64=30;
const WINDOW:u64=600;
const MIN_EVIDENCE:u64=300;

#[derive(Debug,Clone,Copy)]
pub struct Sample {
    pub at:u64,
    pub active:bool,
    pub product:Option<i64>,
    pub entity:Option<u64>,
    pub progress:u16,
}

#[derive(Debug,Default)]
pub struct LineWork { samples:VecDeque<Sample> }

impl LineWork {
    pub fn observe(&mut self,s:Sample) {
        if self.samples.back().is_some_and(|last|s.at == last.at) { return; }
        if self.samples.back().is_some_and(|last|s.at < last.at || s.at.saturating_sub(last.at)>SAMPLE*2) {
            self.samples.clear();
        }
        self.samples.push_back(s);
        while self.samples.front().is_some_and(|old|s.at.saturating_sub(old.at)>WINDOW) {
            self.samples.pop_front();
        }
    }
    pub fn workload(&self)->(u64,u64,u32) {
        let Some(first)=self.samples.front() else{return (0,0,0);};
        let mut prev=*first;
        let mut busy=0u64;
        let mut progress=0u32;
        for s in self.samples.iter().skip(1) {
            if prev.active && s.active {
                busy=busy.saturating_add(s.at.saturating_sub(prev.at));
                if s.product==prev.product && s.entity==prev.entity {
                    progress=progress.saturating_add(u32::from(s.progress.saturating_sub(prev.progress)));
                }
            }
            prev=*s;
        }
        (prev.at.saturating_sub(first.at),busy,progress)
    }
    pub fn saturated(&self)->bool {
        let (elapsed,busy,progress)=self.workload();
        elapsed>=MIN_EVIDENCE && busy.saturating_mul(4)>=elapsed.saturating_mul(3)
            && progress>=2
    }
    pub fn representative(&self)->Option<i64> {
        self.samples.iter().rev().find(|s|s.active).and_then(|s|s.product)
    }
}

pub fn running_cost(before:i32,after:i32,unit_price:i32)->Option<i64> {
    if before<=0||after<=0||unit_price<=0||after>=before{return None;}
    // No benefit once native step rate is at its minimum; a negligible
    // improvement should not consume a construction slot or crowd the base.
    if i64::from(before-after)*10<i64::from(before){return None;}
    Some(i64::from(unit_price)*900/i64::from(after)
        -i64::from(unit_price)*900/i64::from(before))
}

pub fn funded_capacity(free:i32,price:i32,unit:i32,extra:i64,burn:i32,income:Option<i32>)->bool {
    if price<=0||unit<=0{return false;}
    // Preserve one actual next product and two minutes of projected
    // unfunded extra operations. Forecasts are never spendable money.
    let deficit=i64::from(burn.max(0)).saturating_add(extra).saturating_sub(i64::from(income.unwrap_or(0).max(0))).max(0);
    i64::from(free)>=i64::from(price).saturating_add(i64::from(unit)).saturating_add(deficit.saturating_mul(2))
}


/// Legacy sustained service demand, with duplicate/clock-reset handling.
#[derive(Debug,Default)]
pub struct ServiceLoad { samples:VecDeque<(u64,usize)> }
impl ServiceLoad {
    pub fn observe(&mut self,now:u64,count:usize){
        if self.samples.back().is_some_and(|(at,_)|now==*at){return;}
        if self.samples.back().is_some_and(|(at,_)|now<*at||now.saturating_sub(*at)>SAMPLE*2){
            self.samples.clear();
        }
        self.samples.push_back((now,count));
        while self.samples.front().is_some_and(|(at,_)|now.saturating_sub(*at)>WINDOW){
            self.samples.pop_front();
        }
    }
    pub fn sustained(&self,now:u64,threshold:usize)->bool{
        let Some(&(first,_))=self.samples.front() else{return false;};
        let Some(&(last,count))=self.samples.back() else{return false;};
        now>=last&&now-last<=SAMPLE*2&&last.saturating_sub(first)>=MIN_EVIDENCE
            &&count>=threshold
            &&self.samples.iter().filter(|(_,n)|*n>=threshold).count().saturating_mul(3)
                >=self.samples.len().saturating_mul(2)
    }
}
impl LineWork {
    pub fn saturated_at(&self,now:u64)->bool{
        self.samples.back().is_some_and(|s|now>=s.at&&now-s.at<=SAMPLE*2)
            &&self.saturated()
    }
}

/// One actual shared ground production holder, not an imagined queue.
#[derive(Clone, Copy, Debug)]
pub struct LineObservation {
    pub sample: Sample,
    /// Current native duration, duration with one extra contributor, quote.
    pub benefit: Option<(i32,i32,i32)>,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Observation {
    pub at: u64,
    pub blackout: Option<bool>,
    /// Native cumulative signed Spend_Money counter; not earned income.
    pub spent: Option<i64>,
    /// [infantry, vehicle]; None means unknown, not idle.
    pub ground: [Option<LineObservation>;2],
}

#[derive(Default)]
pub struct CapacitySurvey {
    last: Option<u64>,
    lines: [LineWork;2],
    spent: VecDeque<(u64,i64)>,
}
impl CapacitySurvey {
    pub fn observe(&mut self, o: &Observation) {
        if self.last.is_some_and(|t| o.at < t || o.at-t>SAMPLE*2) {
            *self=Self::default();
        }
        // A missing holder/counter invalidates continuity even between samples.
        for (work, row) in self.lines.iter_mut().zip(o.ground) {
            if row.is_none_or(|r|r.sample.at!=o.at) {*work=LineWork::default();}
        }
        if o.spent.is_none_or(|v|v<0)
            || self.spent.back().is_some_and(|(_,old)|o.spent.is_some_and(|v|v<*old)) {
            self.spent.clear();
        }
        if self.last.is_some_and(|t|o.at>=t&&o.at-t<SAMPLE) {return;}
        self.last=Some(o.at);
        for (work,row) in self.lines.iter_mut().zip(o.ground) {
            if let Some(row)=row.filter(|r|r.sample.at==o.at) {work.observe(row.sample);}
        }
        if let Some(v)=o.spent.filter(|v|*v>=0) {
            self.spent.push_back((o.at,v));
            while self.spent.front().is_some_and(|(at,_)|o.at.saturating_sub(*at)>WINDOW) {
                self.spent.pop_front();
            }
        }
    }

    pub fn burn(&self, now:u64) -> Option<i32> {
        let &(start,first)=self.spent.front()?;
        let &(last,end)=self.spent.back()?;
        let span=last.checked_sub(start)?;
        if span<MIN_EVIDENCE||now<last||now-last>SAMPLE*2||end<first{return None;}
        Some(end.saturating_sub(first).saturating_mul(900)
            .checked_div(span as i64)?.min(i64::from(i32::MAX)) as i32)
    }

    /// AP022 productive_factory: actual load + meaningful native benefit +
    /// present wallet can cover the plant, one unit and unfunded operations.
    /// No estimated income is credited; unknown spend/benefit fails closed.
    pub fn funded(&self, o:&Observation, lane:usize, now:u64, free:i32, price:i32) -> bool {
        if o.at!=now||o.blackout!=Some(false){return false;}
        let Some(row)=o.ground.get(lane).copied().flatten()else{return false;};
        let Some(work)=self.lines.get(lane)else{return false;};
        if !row.sample.active||row.sample.at!=now||row.sample.entity.is_none()
            || !work.saturated_at(now)||work.representative()!=row.sample.product{return false;}
        let Some((before,after,unit))=row.benefit else{return false;};
        let Some(burn)=self.burn(now)else{return false;};
        running_cost(before,after,unit).is_some_and(|extra|
            funded_capacity(free,price,unit,extra,burn,None))
    }
}

#[cfg(test)]
mod round07_capacity_tests {
    use super::*;
    fn sample(at:u64,active:bool,entity:u64,progress:u16,spent:i64)->Observation{
        Observation{at,blackout:Some(false),spent:Some(spent),ground:[
            Some(LineObservation{sample:Sample{at,active,product:Some(70),entity:Some(entity),progress},
                benefit:Some((900,600,600))}),None]}
    }
    #[test]
    fn workload_and_actual_spend_are_required_for_extra_capacity(){
        let mut survey=CapacitySurvey::default();
        for i in 0..=10 {survey.observe(&sample(i*30,true,1,i as u16,i as i64*10));}
        let o=sample(300,true,1,10,100);
        assert_eq!(survey.burn(300),Some(300));
        assert!(survey.funded(&o,0,300,8000,1000));
        assert!(!survey.funded(&o,0,300,2000,1000));
        let mut no_benefit=o;no_benefit.ground[0].as_mut().unwrap().benefit=Some((900,900,600));
        assert!(!survey.funded(&no_benefit,0,300,8000,1000));
        let mut missing=sample(315,true,1,10,100);missing.ground[0]=None;
        survey.observe(&missing);
        assert!(!survey.funded(&o,0,300,8000,1000));
    }
    #[test]
    fn replacement_and_counter_reset_are_not_work_or_income(){
        let mut survey=CapacitySurvey::default();
        for i in 0..=10 {survey.observe(&sample(i*30,true,i+1,i as u16,i as i64*10));}
        assert!(!survey.funded(&sample(300,true,11,10,100),0,300,10000,1000));
        survey.observe(&sample(330,true,11,11,0));
        assert_eq!(survey.burn(330),None);
    }
}
