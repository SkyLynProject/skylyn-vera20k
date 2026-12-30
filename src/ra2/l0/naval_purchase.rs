//! Source-projected subset of Legacy assist/naval.rs::purchase.
//! The adapter must prove contact, compatibility and water reachability;
//! this module does not look up hidden units or authorize attacks.
use std::collections::BTreeSet;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Target {
    pub ty:i64,
    pub district:(u16,u16),
    pub hp:u64,
    pub count:usize,
    pub underwater:bool,
    pub sensed:Option<bool>,
    pub recent:bool,
}
#[derive(Clone,Copy,Debug,Default,PartialEq,Eq)]
pub struct Capacity {
    pub connected:bool,
    pub output90_milli:u64,
    pub detector:bool,
}
#[derive(Clone,Debug)]
pub struct Hull {
    pub health_permille:u16,
    pub committed:Option<(i64,(u16,u16))>,
    /// Aligned with the current target list; no inferred reachability.
    pub answers:Vec<Capacity>,
    pub distance:Vec<i32>,
}
#[derive(Clone,Debug)]
pub struct Candidate {
    pub ty:i64,
    pub cost:i64,
    pub owned:usize,
    pub producer:i64,
    pub answers:Vec<Capacity>,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Choice {
    pub ty:i64,
    pub cost:i64,
    pub producer:i64,
}
pub fn required(hp:u64)->u64 {hp.max(1).saturating_mul(1000).div_ceil(10)}

/// Mirrors the positive direct-sea marginal-capacity branch: allocate each
/// existing hull to at most one district, then score each purchase by its
/// best single-district contribution, not the sum of unrelated fronts.
/// Shore support, unknown damage, regional producer alternatives and
/// previously tasked sensors are intentionally not invented by this path.
pub fn choose(targets:&[Target],hulls:&[Hull],candidates:&[Candidate],free:i64)->Option<Choice>{
    if free<=0 || targets.is_empty() || targets.iter().any(|t|t.hp==0 || t.count==0) {return None;}
    let keys:BTreeSet<_>=targets.iter().map(|t|(t.ty,t.district)).collect();
    if keys.len()!=targets.len() {return None;}
    let mut output=vec![0u64;targets.len()];
    let mut detected:Vec<_>=targets.iter().map(|t|t.sensed!=Some(false)).collect();
    for h in hulls {
        if h.answers.len()!=targets.len() || h.distance.len()!=targets.len() {return None;}
        if let Some((_,_,_,i))=targets.iter().enumerate().filter_map(|(i,t)|{
            let a=h.answers[i];
            let sensor=t.underwater && a.detector && !detected[i];
            if !a.connected || (a.output90_milli==0 && !sensor) {return None;}
            Some((output[i]>=required(t.hp) && !sensor,
                h.committed!=Some((t.ty,t.district)),h.distance[i],i))
        }).min(){
            let a=h.answers[i];
            output[i]=output[i].saturating_add(a.output90_milli.saturating_mul(u64::from(h.health_permille.min(1000)))/1000);
            detected[i]|=a.detector && targets[i].underwater;
        }
    }
    let urgent=targets.iter().enumerate().any(|(i,t)|t.recent
        && (output[i]<required(t.hp)||t.underwater&&!detected[i]));
    candidates.iter().filter(|c|c.cost>0 && c.cost<=free && c.answers.len()==targets.len())
        .filter_map(|c|{
            let gain=targets.iter().enumerate().filter_map(|(i,t)|{
                let a=c.answers[i];
                if !a.connected {return None;}
                let shot=a.output90_milli.min(required(t.hp).saturating_sub(output[i]));
                let sensor=if t.underwater&&!detected[i]&&a.detector{
                    25_000u64.saturating_mul(t.count as u64)
                }else{0};
                Some(shot.saturating_add(sensor))
            }).max().unwrap_or(0);
            if gain==0{return None;}
            Some(((urgent,gain.saturating_mul(1000)/c.cost as u64,
                std::cmp::Reverse(c.owned),std::cmp::Reverse(c.ty),std::cmp::Reverse(c.producer)),
                Choice{ty:c.ty,cost:c.cost,producer:c.producer}))
        }).max_by_key(|(score,_)|*score).map(|(_,c)|c)
}

/// Native selected naval weapon slot from Legacy combat_capability.rs.
/// Unknown specialized rules do not grant a generic weapon.
pub fn naval_slot(targeting:i32,underwater:bool,organic:bool,unnatural:bool,hover:bool)->Option<usize>{
    match targeting {
        0=>if underwater{None}else{Some(0)},
        1=>Some(usize::from(underwater)),
        2=>underwater.then_some(0),
        3=>Some(usize::from(organic||unnatural)),
        4=>Some(usize::from(!hover&&!organic)),
        6=>None,
        _=>Some(0),
    }
}

/// Shore-support demand and candidate answers ported from native
/// `naval.rs::purchase` (L477–561). `gap90_milli` is the remaining ten-volley
/// window demand; `long_covered` means an existing ready long-range hull
/// already covers a connected safe shore post. `connected` on an answer
/// means the candidate has a real producer entry on a connected known-water
/// component and a conservative safe shore post within its reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShoreTarget { pub gap90_milli: u64, pub long_covered: bool }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShoreAnswer { pub connected: bool, pub output90_milli: u64, pub reach_cells: i32 }

#[derive(Clone, Debug)]
pub struct ShoreCandidate { pub base: Candidate, pub shore: Vec<ShoreAnswer> }

/// Native purchase scoring extended with shore support. Direct sea gain uses
/// the same positive marginal-capacity rule as `choose`; shore gain scores
/// half the output capped by the uncovered gap, while a first long-range
/// shore answer (reach >= 12, not urgent sea, not already covered) scores
/// half its output without the gap cap. Ranking tuple: urgent sea with real
/// sea gain, first long shore answer, gain per credit, fewer owned, lower
/// stable type id, lower producer id. Sensor-only candidates never qualify
/// through shore answers.
pub fn choose_with_shore(targets: &[Target], hulls: &[Hull], candidates: &[ShoreCandidate],
    shore: &[ShoreTarget], urgent_sea: bool, free: i64) -> Option<Choice> {
    if free <= 0 || targets.iter().any(|t| t.hp == 0 || t.count == 0) { return None; }
    let keys: BTreeSet<_> = targets.iter().map(|t| (t.ty, t.district)).collect();
    if keys.len() != targets.len() { return None; }
    let mut output = vec![0u64; targets.len()];
    let mut detected: Vec<_> = targets.iter().map(|t| t.sensed != Some(false)).collect();
    for h in hulls {
        if h.answers.len() != targets.len() || h.distance.len() != targets.len() { return None; }
        if let Some((_, _, _, i)) = targets.iter().enumerate().filter_map(|(i, t)| {
            let a = h.answers[i];
            let sensor = t.underwater && a.detector && !detected[i];
            if !a.connected || (a.output90_milli == 0 && !sensor) { return None; }
            Some((output[i] >= required(t.hp) && !sensor, h.committed != Some((t.ty, t.district)), h.distance[i], i))
        }).min() {
            let a = h.answers[i];
            output[i] = output[i].saturating_add(a.output90_milli.saturating_mul(u64::from(h.health_permille.min(1000))) / 1000);
            detected[i] |= a.detector && targets[i].underwater;
        }
    }
    candidates.iter().filter(|c| c.base.cost > 0 && c.base.cost <= free
        && c.base.answers.len() == targets.len())
        .filter_map(|c| {
            let sea_gain = targets.iter().enumerate().filter_map(|(i, t)| {
                let a = c.base.answers[i];
                if !a.connected { return None; }
                let shot = a.output90_milli.min(required(t.hp).saturating_sub(output[i]));
                let sensor = if t.underwater && !detected[i] && a.detector {
                    25_000u64.saturating_mul(t.count as u64)
                } else { 0 };
                Some(shot.saturating_add(sensor))
            }).max().unwrap_or(0);
            let mut gain = sea_gain;
            let mut first_long = false;
            if c.shore.len() == shore.len() {
                for (answer, target) in c.shore.iter().zip(shore) {
                    if !answer.connected || answer.output90_milli == 0 { continue; }
                    if crate::ra2::l0::naval::long_shore_priority(urgent_sea, target.long_covered,
                        answer.reach_cells, answer.output90_milli) {
                        first_long = true;
                        gain = gain.max(answer.output90_milli / 2);
                    } else {
                        gain = gain.max(answer.output90_milli.min(target.gap90_milli) / 2);
                    }
                }
            }
            if gain == 0 { return None; }
            Some(((urgent_sea && sea_gain > 0, first_long, gain.saturating_mul(1000) / c.base.cost as u64,
                std::cmp::Reverse(c.base.owned), std::cmp::Reverse(c.base.ty),
                std::cmp::Reverse(c.base.producer)),
                Choice { ty: c.base.ty, cost: c.base.cost, producer: c.base.producer }))
        }).max_by_key(|(score, _)| *score).map(|(_, choice)| choice)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cap(output: u64, connected: bool) -> Capacity {
        Capacity { connected, output90_milli: output, detector: false }
    }
    fn candidate(ty: i64, cost: i64, output: u64, shore: Vec<ShoreAnswer>) -> ShoreCandidate {
        ShoreCandidate {
            base: Candidate { ty, cost, owned: 0, producer: 41, answers: vec![cap(output, true)] },
            shore,
        }
    }
    fn shore_only_candidate(ty: i64, cost: i64, shore: Vec<ShoreAnswer>) -> ShoreCandidate {
        ShoreCandidate {
            base: Candidate { ty, cost, owned: 0, producer: 41, answers: Vec::new() },
            shore,
        }
    }

    #[test]
    fn first_long_shore_answer_outranks_plain_sea_only_when_sea_is_not_urgent() {
        let target = Target { ty: 11, district: (0, 0), hp: 600, count: 1, underwater: false,
            sensed: Some(true), recent: true };
        let shore = [ShoreTarget { gap90_milli: 60_000, long_covered: false }];
        let sea_only = candidate(92, 1000, 70_000, vec![ShoreAnswer { connected: false, output90_milli: 0, reach_cells: 0 }]);
        let long_shore = candidate(93, 1000, 0, vec![ShoreAnswer { connected: true, output90_milli: 15_000, reach_cells: 14 }]);
        // Not urgent sea: first long shore gain has priority over raw sea gain.
        let picked = choose_with_shore(&[target], &[], &[sea_only.clone(), long_shore.clone()], &shore, false, 2000);
        assert_eq!(picked.map(|c| c.ty), Some(93));
        // Urgent sea (recent uncovered underwater or sea target) makes real sea
        // gain the first ranking key; note sea_only gain exists in both cases.
        let picked = choose_with_shore(&[target], &[], &[sea_only, long_shore], &shore, true, 2000);
        assert_eq!(picked.map(|c| c.ty), Some(92));
    }

    #[test]
    fn covered_or_disconnected_shore_answers_do_not_qualify_and_empty_sea_still_supports_shore() {
        let shore = [ShoreTarget { gap90_milli: 40_000, long_covered: true }];
        // Already long-covered: only gap-capped half output contributes; still
        // a positive shore answer.
        let regular = shore_only_candidate(93, 1000, vec![ShoreAnswer { connected: true, output90_milli: 12_000, reach_cells: 14 }]);
        assert_eq!(choose_with_shore(&[], &[], &[regular], &shore, false, 1500).map(|c| c.ty), Some(93));
        // Disconnected answer is ignored.
        let cut = shore_only_candidate(93, 1000, vec![ShoreAnswer { connected: false, output90_milli: 12_000, reach_cells: 14 }]);
        assert!(choose_with_shore(&[], &[], &[cut], &shore, false, 1500).is_none());
        // Zero output or zero gap contributes nothing.
        let no_fire = shore_only_candidate(93, 1000, vec![ShoreAnswer { connected: true, output90_milli: 0, reach_cells: 14 }]);
        assert!(choose_with_shore(&[], &[], &[no_fire], &shore, false, 1500).is_none());
        let no_gap = [ShoreTarget { gap90_milli: 0, long_covered: true }];
        let capped = shore_only_candidate(93, 1000, vec![ShoreAnswer { connected: true, output90_milli: 12_000, reach_cells: 14 }]);
        assert!(choose_with_shore(&[], &[], &[capped], &no_gap, false, 1500).is_none());
        // Free credits and positive cost still bound the purchase.
        let affordable = shore_only_candidate(93, 1000, vec![ShoreAnswer { connected: true, output90_milli: 12_000, reach_cells: 14 }]);
        assert!(choose_with_shore(&[], &[], &[affordable], &shore, false, 500).is_none());
    }
}
