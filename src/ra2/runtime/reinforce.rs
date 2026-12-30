//! L1 production preferences. Only the visible shortfall can generate a purchase.
use super::{Asset, HostSnapshot, Line, Role};
use super::{Order, service::District};
use crate::core::{ActorId, Domain, Gateway};
use crate::ra2::l0::{plan_policy::BuildPlanItem as Item,
    policy::squads_policy::ARMY_TO_ATTACK, strategy_policy::GroundPurpose};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Product {
    Miner,
    Infantry,
    Armor,
    /// Yard-maker: deliberately outside the fighter roster; shares Vehicle.
    Maker,
    Naval,
    Aircraft,
}
impl Product {
    pub fn factory(self) -> Item {
        match self {
            Self::Infantry => Item::Barracks,
            Self::Naval => Item::Shipyard,
            Self::Aircraft => Item::Aircraft,
            Self::Miner | Self::Armor | Self::Maker => Item::Weapons,
        }
    }
    pub(super) fn producer(self, f: &HostSnapshot) -> Option<Asset> {
        let mut facilities = f
            .assets
            .iter()
            .filter(|a| a.role == Role::Building(self.factory()));
        if f.autonomous {
            // A lease anchor for the shared category. The engine chooses the physical factory.
            facilities
                .find(|a| a.ready && f.auth.permits(a.id, Domain::Production))
                .copied()
        } else {
            let a = facilities.next()?;
            (facilities.next().is_none() && a.ready && f.auth.permits(a.id, Domain::Production))
                .then_some(*a)
        }
    }
    pub fn scope(self) -> crate::core::CommandScope {
        use crate::core::CommandScope::*;
        match self {
            Self::Infantry => Infantry,
            Self::Naval => Naval,
            Self::Aircraft => Aircraft,
            Self::Miner | Self::Armor | Self::Maker => Vehicle,
        }
    }
    pub fn native_take_index(self) -> i64 {
        match self {
            Self::Infantry => 2,
            Self::Miner | Self::Armor | Self::Maker => 3,
            Self::Naval => 4,
            Self::Aircraft => 5,
        }
    }
    pub fn line(self) -> &'static str {
        match self {
            Self::Infantry => "house.infantry",
            Self::Naval => "house.naval",
            Self::Aircraft => "house.aircraft",
            Self::Miner | Self::Armor | Self::Maker => "house.vehicle",
        }
    }
}
#[derive(Clone, Copy)]
pub struct Candidate {
    pub kind: Product,
    pub ty: i64,
    pub cost: i64,
    pub range: i64,
}
/// W08-1 pure consumption of the host's Battery marker row. The marker
/// carries the L0 focus_battery/choose_counter/desired_count result; this
/// helper only enforces lane/gateway eligibility already established by the
/// caller, positive proven quality, and desired-count suppression including
/// incoming ground production.
fn pick_battery_counter(
    rows:&[crate::ra2::composition::MatchupRow],
    eligible:&[(Asset,Candidate)],
    held:impl Fn(i64)->usize,
    incoming:impl Fn(&Candidate)->usize,
)->Option<(Asset,Candidate,bool)>{
    for row in rows.iter().filter(|r|r.kind==crate::ra2::composition::MatchupKind::Battery&&r.ty==-1) {
        let desired=row.near;
        if row.covered.is_some_and(|owned|owned>=desired){continue;}
        // Choose the best proven-quality counter type first, then apply the
        // desired-count suppression to that type including incoming ground
        // production. A saturated primary counter does not silently fall back
        // to a lower-quality substitute.
        let winner=eligible.iter().filter_map(|&(a,c)|{
            let q=*row.quality.get(&c.ty)?;
            (q>0).then_some((a,c,q))
        }).max_by_key(|(_,c,q)|(*q,std::cmp::Reverse(c.cost),std::cmp::Reverse(c.ty)));
        if let Some((a,c,_))=winner{
            if held(c.ty).saturating_add(incoming(&c))<desired{return Some((a,c,true));}
        }
    }
    None
}
/// W06-4 pure consumption of Host-projected mobilization state/candidates.
/// Active state uses L0 choose_mobilization_vehicle and must still map to a
/// lane/gateway/budget eligible roster candidate; inactive/completed state
/// leaves ordinary procurement unchanged.
fn mobilization_pick(free:i64,
    frame:&crate::ra2::runtime::economy_ops::MobilizationFrame,
    eligible:&[(Asset,Candidate)],
)->Option<(Asset,Candidate,bool)>{
    if !frame.state.active{return None;}
    let free=i32::try_from(free.clamp(i32::MIN as i64,i32::MAX as i64)).ok()?;
    let ty=crate::ra2::l0::mobilization_policy::choose_mobilization_vehicle(free,&frame.candidates)?;
    eligible.iter().copied().find(|(_,c)|c.ty==ty&&c.cost>0).map(|(a,c)|(a,c,false))
}
pub struct Roster {
    pub infantry: Line,
    pub reserve: Option<i64>,
    pub mobile: Vec<(ActorId, i64, Product)>,
    pub choices: Vec<Candidate>,
    /// Optional current, visibility-limited direct matchup survey.
    pub matchup: Option<crate::ra2::composition::MatchupFrame>,
    /// Current price-band counts of own ground fighters; None is unknown.
    pub held_tiers: Option<[[usize; 3]; 2]>,
    /// Observed Busy/Ready ground products with positively classified delivery kind.
    pub native_products: Vec<(i64, Product)>,
}
impl Roster {
    pub fn next(
        &self,
        f: &HostSnapshot,
        district: &District,
        gateway: &Gateway<Order>,
        committed: i64,
    ) -> Option<(Asset, Candidate)> {
        if f.autonomous {
            return self.plan(f,district,gateway,committed,(40,55),GroundPurpose::BuildForce,false,|_|true).map(|(a,c,_)|(a,c));
        }
        if district.vehicle != Line::Empty
                || self.infantry != Line::Empty
                || f.line != Line::Empty
        {
            return None;
        }
        let available = f
            .cash
            .saturating_sub(committed)
            .checked_sub(self.reserve?)?;
        let count = |kind| self.mobile.iter().filter(|x| x.2 == kind).count();
        let (foot, armor) = (count(Product::Infantry), count(Product::Armor));
        if foot + armor >= ARMY_TO_ATTACK {
            return None;
        }
        let priority = if armor <= foot {
            Product::Armor
        } else {
            Product::Infantry
        };
        self.choices
            .iter()
            .filter(|c| c.cost > 0 && c.cost <= available && matches!(c.kind, Product::Infantry | Product::Armor))
            .filter_map(|c| {
                if district.line(f, c.kind) != Line::Empty {
                    return None;
                }
                let a = c.kind.producer(f)?;
                let scope = Order::Train(c.ty, c.kind).scope(a.id)?;
                (!gateway.pending(scope)).then_some((a, *c))
            })
            .min_by_key(|(_, c)| {
                (
                    c.kind != priority,
                    self.mobile.iter().filter(|x| x.1 == c.ty).count(),
                    c.cost,
                    std::cmp::Reverse(c.range),
                    c.ty,
                )
            })
    }
}

impl Roster {
    /// Current native in-production supply hint, separate from live roster.
    pub fn incoming_ground(&self, f:&HostSnapshot, kind:Product, line:Line)->bool{
        let ty=match line{Line::Busy(ty)|Line::Ready(ty)=>ty,_=>return false};
        let ordinary=self.choices.iter().any(|c|c.ty==ty&&c.kind==kind)
            ||self.mobile.iter().any(|(_,t,k)|*t==ty&&*k==kind);
        let Some(facts)=f.native_production else{
            // Legacy compatibility fixtures do not carry exact holder facts.
            return ordinary||self.native_products.contains(&(ty,kind));
        };
        if !ordinary||f.stamp.tick!=f.now||f.own_pages==0{return false;}
        let lane=match kind{Product::Infantry=>0,Product::Armor=>1,_=>return false};
        let super::production::FactoryFact::Product(p)=facts.get(kind.scope())else{return false;};
        if p.ty!=ty||p.entity<=0||p.remaining<0||f.own_handles.contains(&p.entity){return false;}
        // Ready is a separate paid delivery obligation, not running supply.
        if p.ready||!matches!(line,Line::Busy(_)){return false;}
        let Some(o)=f.aux_production.investment.as_ref().filter(|o|o.at==f.now)else{return false;};
        o.ground[lane].is_some_and(|r|r.sample.at==f.now&&r.sample.active
            &&r.sample.product==Some(ty)&&r.sample.entity==u64::try_from(p.entity).ok()
            &&(27..54).contains(&r.sample.progress))
    }

    /// Autonomous lane choice. The Copilot path retains its bounded explicit
    /// reinforcement policy. This function only ranks quotes; Service still
    /// owns the task, financial commitment and actual submission.
    pub(super) fn plan(&self, f: &HostSnapshot, d: &District, gateway: &Gateway<Order>,
        committed: i64, mix: (usize, usize), purpose: GroundPurpose, allow_counter: bool,
        lane_available: impl Fn(Product) -> bool) -> Option<(Asset, Candidate, bool)> {
        use crate::ra2::{composition::{armour_target, barracks_holds, dominant_due, matchup_need}, census::price_tier};
        let free = f.cash.saturating_sub(committed).checked_sub(self.reserve?)?;
        // Complete current on-map identity census is authoritative for the
        // actual Bot. Reject duplicate or foreign rows instead of silently
        // turning them into additional stock. Legacy fixtures retain their
        // historical untracked behavior.
        if f.native_production.is_some() {
            let mut seen=std::collections::BTreeSet::new();
            if f.stamp.tick!=f.now||f.own_pages==0||self.mobile.iter().any(|(id,ty,k)|
                !matches!(k,Product::Infantry|Product::Armor)
                ||!f.own_types.contains(&(*id,*ty))||!f.own_handles.contains(&id.native)
                ||!seen.insert(id.native)){return None;}
        }
        let count = |kind| self.mobile.iter().filter(|x| x.2 == kind).count();
        let fighters = count(Product::Infantry).saturating_add(count(Product::Armor));
        let foot = count(Product::Infantry).saturating_add(usize::from(
            self.incoming_ground(f,Product::Infantry,self.infantry)));
        let armor = count(Product::Armor).saturating_add(usize::from(
            self.incoming_ground(f,Product::Armor,d.vehicle)));
        let miners = f.assets.iter().filter(|a| a.role == Role::Truck).count();
        let bays = f.assets.iter().filter(|a| a.role == Role::Building(Item::Refinery) && a.ready).count();
        let vehicle_floor = Product::Armor.producer(f).and_then(|_| self.choices.iter()
            .filter(|c| c.kind == Product::Armor && c.cost > 0).map(|c| c.cost).min());
        let hold_foot = vehicle_floor.is_some_and(|floor| barracks_holds(foot, armor, bays, free, floor, mix.1));
        let eligible = self.choices.iter().filter_map(|c| {
            if c.cost <= 0 || c.cost > free || !matches!(c.kind, Product::Armor | Product::Infantry)
                || !lane_available(c.kind) || d.line(f, c.kind) != Line::Empty
                || (c.kind == Product::Infantry && hold_foot) { return None; }
            let a = c.kind.producer(f)?;
            (!gateway.pending(c.kind.scope())).then_some((a, *c))
        }).collect::<Vec<_>>();
        // W08-1: explicit visible-battery counter choice from host
        // composition (focus_battery -> choose_counter/desired_count). It
        // outranks ordinary roster fill but still obeys lane/gateway/budget
        // eligibility and desired_count suppression (no duplicate purchase).
        if allow_counter && purpose != GroundPurpose::RestoreEconomy
            && let Some(frame) = self.matchup.as_ref().filter(|s| s.observed_at == f.now)
            && let Some(pick)=pick_battery_counter(&frame.rows,&eligible,
                |ty|self.mobile.iter().filter(|x|x.1==ty).count(),
                |c|usize::from(self.incoming_ground(f,c.kind,d.line(f,c.kind))))
        {
            return Some(pick);
        }
        // W06-4: opening-wave vehicle choice when the Host-projected policy
        // state is active. Default feature flag disabled -> state inactive.
        {
            let free_i32=free.clamp(i32::MIN as i64,i32::MAX as i64) as i32;
            let mob=f.aux_production.economy.as_ref().filter(|e|e.at==f.now)
                .and_then(|e|e.mobilization.as_ref());
            let mobilization_ok=mob.is_none_or(|m|
                crate::ra2::l0::mobilization_policy::mobilization_admits(
                    m.state,Item::Weapons,free_i32,None));
            if mobilization_ok&&purpose==GroundPurpose::BuildForce
                &&let Some(m)=mob
                &&let Some(pick)=mobilization_pick(free,m,&eligible)
            {
                return Some(pick);
            }
        }
        // Below the core armour floor do not substitute more cheap infantry
        // for an affordable, legal chassis; another busy line doesn't block
        // the independent barracks.
        let core_due = armor < armour_target(miners);
        let core_has_offer = core_due && eligible.iter().any(|(_, c)| c.kind == Product::Armor);
        // Urgent defense may answer a current uncovered nearby threat
        // before the ordinary armor floor, even with a depleted roster.
        // Rebuilding retains the floor and avoids remote preparations.
        // All other candidate, budget, lane and lease checks remain intact.
        let defensive = purpose == GroundPurpose::DefendBase;
        if allow_counter && purpose != GroundPurpose::RestoreEconomy
            && (defensive || (!core_has_offer && fighters >= 4)) {
            if let Some(frame) = self.matchup.as_ref().filter(|s| s.observed_at == f.now) {
                // Rows are ordered by local threat/class in the host. A row
                // whose live/pending coverage is unknown grants no counter.
                for row in frame.rows.iter().take(8) {
                    if (purpose != GroundPurpose::BuildForce && row.near == 0)
                        || row.covered.is_none_or(|n| n >= matchup_need(row.near, row.far, fighters))
                    { continue; }
                    let winner = eligible.iter().filter_map(|&(a, c)| {
                        let q = *row.quality.get(&c.ty)?;
                        if q == 0 { return None; }
                        // Preserve first refusal of a legal, idle vehicle line.
                        let spare = if c.kind == Product::Infantry && d.vehicle == Line::Empty {
                            free.saturating_sub(vehicle_floor.unwrap_or(0))
                        } else { free };
                        // The host does not expose true earned income. Keep
                        // the legacy finite-wallet remote preparation guard.
                        if c.cost > spare || row.near == 0 && c.cost > spare/3 { return None; }
                        Some((a, c, q))
                    }).max_by_key(|(_, c, q)| (q.saturating_mul(1000) / c.cost as u64,
                        *q, std::cmp::Reverse(c.cost), std::cmp::Reverse(c.ty)));
                    if let Some((a, c, _)) = winner { return Some((a, c, true)); }
                }
            }
        }
        let below_floor = (foot as u128)*100 < (foot.saturating_add(armor).max(1) as u128)*mix.0 as u128;
        let priority = if core_due || vehicle_floor.is_some_and(|floor| free < floor.saturating_mul(3)) {
            Product::Armor
        } else if below_floor { Product::Infantry } else { Product::Armor };
        // Legacy ordinary fallback: affordable price band, least occupied
        // band, least held type, dearest within the tie. An unknown price-band
        // census uses the older deterministic ranking rather than fake zeros.
        let ceiling = if free < 4000 { 1000 } else { i64::MAX };
        let held = |ty| self.mobile.iter().filter(|x| x.1 == ty).count();
        eligible.into_iter().filter(|(_, c)| c.cost <= ceiling || core_has_offer && c.kind == Product::Armor)
            .min_by_key(|(_, c)| {
                let pool = count(c.kind);
                let band = price_tier(c.cost.min(i32::MAX as i64) as i32);
                let occupancy = self.held_tiers.map(|v| v[usize::from(c.kind == Product::Armor)][band]);
                (c.kind != priority, dominant_due(pool, held(c.ty)), occupancy.unwrap_or_default(),
                    if occupancy.is_some() { band } else { 0 }, held(c.ty),
                    if occupancy.is_some() { -c.cost } else { c.cost },
                    std::cmp::Reverse(c.range), c.ty)
            }).map(|(a,c)| (a,c,false))
    }
}

#[cfg(test)]
mod w08_battery_tests {
    use super::*;
    use crate::ra2::composition::{MatchupKind, MatchupRow};
    fn asset()->Asset{
        Asset{id:ActorId{session:1,native:7,incarnation:1},ty:50,role:Role::Building(Item::Weapons),
            cell:crate::ra2::CellKey(0),ready:true,radar:false}
    }
    fn cand(kind:Product,ty:i64,cost:i64)->Candidate{Candidate{kind,ty,cost,range:6}}
    fn marker(near:usize,covered:Option<usize>,quality:&[(i64,u64)])->MatchupRow{
        MatchupRow{kind:MatchupKind::Battery,ty:-1,near,far:0,covered,
            quality:quality.iter().copied().collect()}
    }
    #[test]
    fn battery_marker_chooses_proven_quality_and_respects_desired_with_incoming() {
        let arm=cand(Product::Armor,44,700);
        let inf=cand(Product::Infantry,11,100);
        let eligible=[(asset(),arm),(asset(),inf)];
        let rows=[marker(2,Some(0),&[(44,3),(11,1)])];
        let picked=pick_battery_counter(&rows,&eligible,|_|0,|_|0);
        assert_eq!(picked.map(|(_,c,flag)|(c.ty,flag)),Some((44,true)));
        // One owned + one incoming reaches desired=2: no duplicate purchase.
        assert!(pick_battery_counter(&rows,&eligible,|ty|usize::from(ty==44),|c|usize::from(c.ty==44)).is_none());
        // Owned already covers desired.
        assert!(pick_battery_counter(&[marker(2,Some(2),&[(44,3)])],&eligible,|_|0,|_|0).is_none());
        // Missing/zero proven quality never produces a counter.
        assert!(pick_battery_counter(&[marker(2,None,&[(44,0)])],&eligible,|_|0,|_|0).is_none());
        // Non-marker rows are handled by the legacy matchup loop.
        let other=MatchupRow{kind:MatchupKind::Armour,ty:44,near:2,far:0,covered:Some(0),
            quality:[(44,1)].into_iter().collect()};
        assert!(pick_battery_counter(&[other],&eligible,|_|0,|_|0).is_none());
    }
    #[test]
    fn mobilization_pick_uses_active_state_candidates_and_budget_eligibility() {
        use crate::ra2::l0::mobilization_policy::{MobilizationCandidate,MobilizationState};
        use crate::ra2::runtime::economy_ops::MobilizationFrame;
        let a=cand(Product::Armor,44,700);
        let b=cand(Product::Armor,45,900);
        let eligible=[(asset(),a),(asset(),b)];
        let state=MobilizationState{active:true,completed:false,last_sample:Some(90),
            vehicle_floor:Some(700)};
        let frame=MobilizationFrame{state,candidates:vec![
            MobilizationCandidate{type_id:44,cost:700,quality:50,strength:400,native_available:true},
            MobilizationCandidate{type_id:45,cost:900,quality:90,strength:600,native_available:true},
        ]};
        // Higher quality*strength/cost wins when funded and eligible.
        assert_eq!(mobilization_pick(2000,&frame,&eligible).map(|(_,c,f)|(c.ty,f)),Some((45,false)));
        // Budget admits only the cheaper candidate.
        assert_eq!(mobilization_pick(800,&frame,&eligible).map(|(_,c,f)|(c.ty,f)),Some((44,false)));
        // Inactive/completed state leaves ordinary procurement untouched.
        let inactive=MobilizationFrame{state:MobilizationState{active:false,completed:true,..state},
            candidates:frame.candidates.clone()};
        assert!(mobilization_pick(2000,&inactive,&eligible).is_none());
        // Chosen type not lane/gateway/budget eligible -> no forced purchase.
        assert!(mobilization_pick(2000,&frame,&eligible[..1]).is_none());
        // Ordinary Weapons item remains permitted during mobilization;
        // Aircraft requires a real paradrop provider and two line vehicles funded.
        assert!(crate::ra2::l0::mobilization_policy::mobilization_admits(
            state,Item::Weapons,2000,None));
        assert!(!crate::ra2::l0::mobilization_policy::mobilization_admits(
            state,Item::Aircraft,2000,None));
        let provider=crate::ra2::l0::mobilization_policy::ReinforcementProvider{
            available:true,cost:500,grants_paradrop:true};
        assert!(!crate::ra2::l0::mobilization_policy::mobilization_admits(
            state,Item::Aircraft,1800,Some(provider)));
        assert!(crate::ra2::l0::mobilization_policy::mobilization_admits(
            state,Item::Aircraft,3000,Some(provider)));
    }

}
