//! Actor-local, current-frame battle facts and reversible decisions.
//! Rules estimates are not a native GetFireError/Engage oracle.
use super::{Contact, Point, Unit, rotation::Post};
use crate::core::{ActorId,Tick};
use crate::ra2::{CellKey, l0::tactical::{Threat, gun_exposure, step_out_where}};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mission { Idle, Move, AttackMove, Attack, Harvest, Return, Other }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeIntent {
    pub mission: Mission,
    /// Exact native TarCom and NavCom; zero is a positively observed absence.
    pub target: i64,
    pub destination: i64,
    /// F31: legacy Host projection only knows the rearm timer / known
    /// blocks. `Some(true)` = effective readiness proven (future Host
    /// readiness contract; legacy Host never emits it); `Some(false)` = a
    /// positively known block (rearm timer running, module DisableWeapons,
    /// finite ammo exhausted); `None` = effective readiness Unknown (EMP,
    /// Deactivated/Gattling/Ares/Phobos disable/target legality not proven).
    pub weapon_ready: Option<bool>,
    pub target_in_range: Option<bool>,
    pub can_fire: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Victim {
    pub contact: Contact,
    pub ty: i64,
}

/// Plain direct weapon estimate with current range modifiers applied. The
/// output remains an authored-rule estimate, not native damage or hit chance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ring {
    pub minimum: i32,
    pub maximum: i32,
    pub volley: u64,
    pub rate90: u64,
}
impl Ring {
    /// Authored firing envelope with center-to-center cell distance in
    /// leptons (256 per cell); exact native TargetInRange, when applicable,
    /// is a separate fact.
    pub fn contains(self, from: Point, to: Point) -> bool {
        if self.maximum <= 0 || self.minimum < 0 || self.minimum >= self.maximum
            || self.volley == 0 || self.rate90 == 0 { return false; }
        let dx = i128::from(from.0.abs_diff(to.0));
        let dy = i128::from(from.1.abs_diff(to.1));
        let d2 = (dx * dx + dy * dy) * (256 * 256);
        d2 <= i128::from(self.maximum).pow(2) && d2 >= i128::from(self.minimum).pow(2)
    }
    pub fn threat_reach(self) -> i32 {
        self.maximum.max(0).saturating_add(255) / 256 + 1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Incoming {
    Unknown,
    None,
    /// Positive current shooter relation; this does not prove a weapon hit.
    Engaged,
    Direct(Ring),
    /// Positive SDK `OccupiedReach` witness for a visible (or own) occupied
    /// structure: garrison firing reach in cells. Weapon output and minimum
    /// range are unobserved, so this never grants an attack estimate.
    Occupied { reach: i32 },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pair {
    /// A positive current weapon relation to our actor, not proof of a hit.
    pub engaged_by_target: bool,
    pub victim: Victim,
    pub hp: i64,
    /// None includes unsupported weapon modes; it never grants attack rights.
    pub answer: Option<Ring>,
    pub incoming: Incoming,
    /// Positive native enemy TarCom aimed at this actor.
    pub shooting_me: bool,
}
#[derive(Clone, Debug)]
pub struct Slice {
    pub observed_at: Tick,
    pub origin: CellKey,
    pub single_weapon: bool,
    /// All visible hazards considered; unsupported or truncated rows make
    /// speculative movement unknown, never safe. Fog itself remains unknown.
    pub hazards_complete: bool,
    pub pairs: Vec<Pair>,
    /// Direct static hazards from visible contacts outside the bounded
    /// attack-pair window. Omitted unknowns invalidate hazards_complete.
    pub extra_threats: Vec<Threat>,
    pub posts: Vec<Post>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Maneuver {
    Close, Kite, Retreat,
    Muster { anchor: Point },
    Support { screen: ActorId, at: CellKey },
}

impl Pair {
    pub fn ready(self, from: Point, native: NativeIntent) -> bool {
        let Some(ring) = self.answer else { return false; };
        if self.hp <= 0 { return false; }
        // F31: legacy WeaponReady is rearm-timer-only and never proves effective
        // fire readiness; Some(false) is the only positive block it may convey.
        if native.weapon_ready == Some(false) { return false; }
        if native.target != 0 && native.target == self.victim.contact.target {
            // Exact current native TarCom: fire-error with range is authoritative
            // and covers rearm, ammo, EMP/offline, disable and target legality.
            return native.target_in_range == Some(true) && native.can_fire == Some(true);
        }
        // Fresh/other target has no exact native fire-error in the legacy ABI.
        // Do not claim effective readiness from rearm timer alone: Some(true)
        // (future effective fact) or None (Unknown) may reach here; only authored
        // ring + absence of positive native/known blocks permits a proposal.
        // Host/native command fire-error remains final admission authority.
        native.target_in_range != Some(false) && native.can_fire != Some(false)
            && ring.contains(from, self.victim.contact.xy)
    }
    pub fn threat(self) -> Option<Threat> {
        let (reach, points) = match self.incoming {
            Incoming::Direct(ring) => (ring.threat_reach(), 0),
            Incoming::Occupied { reach } => (reach, 0),
            _ => return None,
        };
        if reach <= 0 { return None; }
        Some(Threat { entity_id: u64::try_from(self.victim.contact.target).ok()?,
            cell: self.victim.contact.xy, reach, points })
    }
}
fn dist(a: Point, b: Point) -> i32 {
    i32::from(a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)))
}
impl Slice {
    pub fn current(&self, now: Tick, from: CellKey) -> bool {
        self.observed_at == now && self.origin == from
    }
    pub fn pair(&self, victim: Victim) -> Option<&Pair> {
        self.pairs.iter().find(|p| p.victim == victim)
    }
    pub fn threats(&self) -> Vec<Threat> {
        self.pairs.iter().filter_map(|p| p.threat()).chain(self.extra_threats.iter().copied()).collect()
    }
    pub fn complete(&self) -> bool {
        self.hazards_complete && self.single_weapon
            && self.pairs.iter().all(|p| matches!(p.incoming, Incoming::None | Incoming::Direct(_) | Incoming::Occupied { .. }))
    }
    pub fn best_ready(&self, unit: &Unit) -> Option<Pair> {
        let native = unit.native?;
        self.pairs.iter().copied().filter(|p| p.ready(unit.xy, native))
            .min_by_key(|p| {
                let ring = p.answer.unwrap_or(Ring { minimum: 0, maximum: 0, volley: 0, rate90: 0 });
                let shots = (p.hp.max(0) as u64).saturating_mul(1000)
                    .div_ceil(ring.volley.max(1));
                (!p.shooting_me, p.victim.contact.building, shots,
                    dist(unit.xy, p.victim.contact.xy), p.victim.contact.target)
            })
    }
    /// A voluntary local approach never moves onto the victim's occupied
    /// cell. Increasing exposure is allowed only for a single comparable
    /// direct opponent and a post already in our conservative firing ring.
    pub fn approach(&self, unit: &Unit, target: Pair) -> Option<Post> {
        self.approach_where(unit,target, |_|true)
    }
    pub fn approach_where(&self, unit: &Unit, target: Pair, mut allowed: impl FnMut(Post)->bool) -> Option<Post> {
        if !self.complete() || unit.hp <= 600 { return None; }
        let ring = target.answer?;
        let enemy = target.victim.contact.xy;
        let threats = self.threats();
        let before = gun_exposure(unit.xy, &threats);
        self.posts.iter().copied().filter(|p| {
            if !allowed(*p) || p.xy == enemy || dist(p.xy, enemy) >= dist(unit.xy, enemy) { return false; }
            let after = gun_exposure(p.xy, &threats);
            if !segment_within(unit.xy,p.xy,&threats,before.covered.max(after.covered)){return false;}
            if after.covered <= before.covered { return true; }
            if after.covered != 1 || !ring.contains(p.xy, enemy) { return false; }
            matches!(target.incoming, Incoming::Direct(other) if ring.rate90 >= other.rate90 && !target.engaged_by_target)
                && threats.iter().filter(|t| dist(t.cell, p.xy) <= t.reach)
                    .all(|t| t.entity_id == target.victim.contact.target as u64)
        }).min_by_key(|p| {
            let after = gun_exposure(p.xy, &threats);
            (!ring.contains(p.xy, enemy), after.covered, dist(p.xy, enemy), p.cell)
        })
    }
    /// The original adjacent exposure-first escape selection, but only
    /// during a positively observed reload of a known ordinary single gun.
    pub fn kite(&self, unit: &Unit, target: Pair) -> Option<Post> {
        self.kite_where(unit,target, |_|true)
    }
    pub fn kite_where(&self, unit: &Unit, target: Pair, mut allowed: impl FnMut(Post)->bool) -> Option<Post> {
        let native = unit.native?;
        let ring = target.answer?;
        if !self.complete() || !self.single_weapon || native.mission != Mission::Attack
            || native.target != target.victim.contact.target || native.target_in_range != Some(true) || native.weapon_ready != Some(false)
            || native.can_fire != Some(false) { return None; }
        let Incoming::Direct(other) = target.incoming else { return None; };
        if ring.maximum <= other.maximum { return None; }
        let threats = self.threats();
        let xy = step_out_where(unit.xy, &threats, Some(target.victim.contact.xy), |p|
            ring.contains(p, target.victim.contact.xy)
                && segment_within(unit.xy,p,&threats,gun_exposure(unit.xy,&threats).covered)
                && self.posts.iter().any(|post| post.xy == p && allowed(*post)))?;
        self.posts.iter().find(|p| p.xy == xy).copied()
    }
    /// Emergency rotation is evidence of reduced observed exposure, not a
    /// claim that the whole path or destination is safe.
    pub fn retreat(&self, unit: &Unit, bases: &[Point]) -> Option<(Pair, Post)> {
        self.retreat_where(unit,bases, |_|true)
    }
    pub fn retreat_where(&self, unit: &Unit, bases: &[Point], mut allowed: impl FnMut(Post)->bool) -> Option<(Pair, Post)> {
        if !self.complete() || bases.is_empty() || self.pairs.iter().any(|p| p.engaged_by_target && p.answer.is_some()) { return None; }
        let threats = self.threats();
        let current = gun_exposure(unit.xy, &threats);
        if current.covered == 0 { return None; }
        let threat = self.pairs.iter().copied().filter(|p| p.threat()
            .is_some_and(|t| dist(unit.xy, t.cell) <= t.reach))
            .min_by_key(|p| (!p.shooting_me, dist(unit.xy, p.victim.contact.xy), p.victim.contact.target))?;
        let home = |xy| bases.iter().map(|&b| dist(b, xy)).min().unwrap_or(i32::MAX);
        let separation = |xy| threats.iter().map(|t| dist(t.cell, xy)).min().unwrap_or(i32::MAX);
        let post = self.posts.iter().copied().filter(|p|
            allowed(*p) && home(p.xy) < home(unit.xy)
            && segment_within(unit.xy,p.xy,&threats,current.covered)
            && separation(p.xy) > separation(unit.xy)
            && gun_exposure(p.xy, &threats).covered <= current.covered)
            .min_by_key(|p| (gun_exposure(p.xy, &threats).covered,
                std::cmp::Reverse(separation(p.xy)), home(p.xy), p.cell))?;
        Some((threat, post))
    }

    /// A rally is a coordinate intent, not an attack. It must approach the
    /// cohort's anchor without entering a modeled threat envelope.
    pub fn muster_where(&self,unit:&Unit,target:Pair,anchor:Point,mut allowed:impl FnMut(Post)->bool)->Option<Post>{
        if !self.complete()||unit.hp<=600||target.answer.is_none(){return None;}
        self.safe_step_where(unit,anchor,|p|p.xy!=target.victim.contact.xy&&allowed(p))
    }
    /// True screening requires a different, present actor on the same native
    /// target, its current weapon estimate, and legacy screen geometry.
    pub fn support_where(&self,unit:&Unit,target:Pair,screen:&Unit,now:Tick,
        mut allowed:impl FnMut(Post)->bool)->Option<Post>{
        use crate::ra2::l0::advance_policy::{screen_geometry,rear_post};
        if !self.complete()||unit.id==screen.id||unit.hp<=600||screen.hp<=600
            ||!screen.interruptible||screen.native.is_none_or(|n|
                n.mission!=Mission::Attack||n.target!=target.victim.contact.target||n.target_in_range!=Some(true)){
            return None;
        }
        let ring=target.answer?;
        let gun=screen.tactical.as_ref().filter(|s|s.current(now,screen.cell))?.pair(target.victim)?.answer?;
        if ring.maximum<gun.maximum.saturating_add(256)
            || !screen_geometry(unit.xy,screen.xy,target.victim.contact.xy){return None;}
        let enemy=target.victim.contact.xy;
        let threats=self.threats();
        let here=gun_exposure(unit.xy,&threats);
        let ideal=rear_post(screen.xy,enemy,2,0)?;
        self.posts.iter().copied().filter(|p|{
            allowed(*p)&&p.xy!=screen.xy&&p.xy!=enemy
                && dist(p.xy,enemy)>dist(screen.xy,enemy)
                && dist(p.xy,screen.xy)<=8&&ring.contains(p.xy,enemy)
                && segment_within(unit.xy,p.xy,&threats,here.covered)
                && gun_exposure(p.xy,&threats).covered<=here.covered
        }).min_by_key(|p|(gun_exposure(p.xy,&threats).covered,dist(p.xy,ideal),dist(p.xy,screen.xy),p.cell))
    }
    /// Short, witnessed reconnaissance legs may approach a remembered
    /// coordinate but never an unseen object handle. No modeled exposure.
    pub fn safe_step_where(&self,unit:&Unit,goal:Point,mut allowed:impl FnMut(Post)->bool)->Option<Post>{
        if !self.complete()||unit.hp<=600{return None;}
        let threats=self.threats();
        if gun_exposure(unit.xy,&threats).covered!=0{return None;}
        self.posts.iter().copied().filter(|p|allowed(*p)&&dist(p.xy,goal)<dist(unit.xy,goal)
            &&segment_within(unit.xy,p.xy,&threats,0))
            .min_by_key(|p|(dist(p.xy,goal),p.cell))
    }
    /// A currently witnessed own protection window (e.g. Iron Curtain or
    /// Force Shield) lets the protected actor close on a target without
    /// treating the battery envelopes it is immune to as blocking exposure.
    /// Native fire readiness and range still decide whether it may shoot.
    pub fn protected_approach_where(&self,unit:&Unit,target:Pair,mut allowed:impl FnMut(Post)->bool)->Option<Post>{
        if !self.complete(){return None;}
        let ring=target.answer?;
        let enemy=target.victim.contact.xy;
        self.posts.iter().copied().filter(|p|allowed(*p)&&p.xy!=enemy&&dist(p.xy,enemy)<dist(unit.xy,enemy))
            .min_by_key(|p|(!ring.contains(p.xy,enemy),dist(p.xy,enemy),p.cell))
    }
}

/// Match the host's straight segment witnesses. Test intermediate cells and
/// diagonal corners too; endpoint exposure alone is not a leg review.
fn segment_within(from:Point,to:Point,threats:&[Threat],limit:i32)->bool{
    let (dx,dy)=(i32::from(to.0)-i32::from(from.0),i32::from(to.1)-i32::from(from.1));
    let len=dx.abs().max(dy.abs());
    if !(1..=4).contains(&len)||(dx!=0&&dy!=0&&dx.abs()!=dy.abs()){return false;}
    let (sx,sy)=(dx.signum(),dy.signum());
    let check=|x:i32,y:i32|match (u16::try_from(x),u16::try_from(y)){
        (Ok(x),Ok(y))=>gun_exposure((x,y),threats).covered<=limit,_=>false
    };
    (1..=len).all(|i|{
        let (x,y)=(i32::from(from.0)+i*sx,i32::from(from.1)+i*sy);
        check(x,y)&&(sx==0||sy==0||check(x-sx,y)&&check(x,y-sy))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::ActorId;
    use crate::ra2::CellKey;
    fn cell(x: u16, y: u16) -> CellKey { CellKey(1 + i64::from(x) + 512 * i64::from(y)) }
    fn post(x: u16, y: u16) -> Post { Post { cell: cell(x, y), xy: (x, y) } }
    fn ring(cells: i32) -> Ring { Ring { minimum: 0, maximum: cells * 256, volley: 50_000, rate90: 50_000 } }

    #[test]
    fn protected_approach_may_enter_an_envelope_only_when_a_window_is_witnessed() {
        let contact = Contact { target: 90, ty: 990, hp: 200, cell: cell(15, 10), xy: (15, 10), building: false };
        let pair = Pair { engaged_by_target: false, victim: Victim { contact, ty: 990 }, hp: 200,
            answer: Some(ring(4)), incoming: Incoming::Direct(ring(5)), shooting_me: false };
        let slice = Slice { observed_at: 1, origin: cell(7, 10), single_weapon: true,
            hazards_complete: true, extra_threats: vec![], pairs: vec![pair], posts: vec![post(10, 10)] };
        let unit = Unit { id: ActorId { session: 1, native: 20, incarnation: 20 }, ty: 70, xy: (7, 10),
            cell: cell(7, 10), idle: true, firing: false, target: None, hp: 1000, interruptible: true,
            posts: vec![], native: None, tactical: None };
        // Moving from (7,10) to (10,10) enters the reach-5 battery envelope and
        // is outside the reach-4 firing ring, so ordinary approach refuses it.
        assert!(slice.approach_where(&unit, pair, |_| true).is_none());
        // The protected path allows closing; fire readiness still governs Engage.
        assert_eq!(slice.protected_approach_where(&unit, pair, |_| true), Some(post(10, 10)));
        // Negative: incomplete hazard review, unsupported fire, or disallowed post.
        let mut incomplete = slice.clone();
        incomplete.hazards_complete = false;
        assert_eq!(incomplete.protected_approach_where(&unit, pair, |_| true), None);
        let mut unarmed = slice.clone();
        unarmed.pairs[0].answer = None;
        assert_eq!(unarmed.protected_approach_where(&unit, unarmed.pairs[0], |_| true), None);
        assert_eq!(slice.protected_approach_where(&unit, pair, |_| false), None);
    }

    #[test]
    fn occupied_garrison_reach_is_a_known_hazard_without_attack_authority() {
        let contact = Contact { target: 90, ty: 991, hp: 200, cell: cell(15, 10), xy: (15, 10), building: true };
        let pair = Pair { engaged_by_target: false, victim: Victim { contact, ty: 991 }, hp: 200,
            answer: None, incoming: Incoming::Occupied { reach: 12 }, shooting_me: false };
        let slice = Slice { observed_at: 1, origin: cell(7, 10), single_weapon: true,
            hazards_complete: true, extra_threats: vec![], pairs: vec![pair], posts: vec![] };
        assert!(slice.complete(), "a witnessed garrison reach is a known hazard");
        let threats = slice.threats();
        assert_eq!(threats.len(), 1);
        assert_eq!(threats[0].reach, 12);
        assert_eq!(gun_exposure((7, 10), &threats).covered, 1);
        assert_eq!(gun_exposure((0, 10), &threats).covered, 0);
        // Unknown output and minimum range mean Occupied alone never grants an attack.
        let native = NativeIntent { mission: Mission::Idle, target: 0, destination: 0,
            weapon_ready: Some(true), target_in_range: None, can_fire: None };
        assert!(!pair.ready((7, 10), native));
        // Non-positive occupancy reach is never an envelope.
        let zero = Pair { incoming: Incoming::Occupied { reach: 0 }, ..pair };
        assert!(zero.threat().is_none());
    }
    #[test]
    fn pair_ready_never_treats_legacy_rearm_as_effective_readiness(){
        let c=Contact{target:90,ty:990,hp:200,cell:cell(15,10),xy:(15,10),building:false};
        let ring=Ring{minimum:0,maximum:8*256,volley:1000,rate90:1000};
        let p=Pair{engaged_by_target:false,victim:Victim{contact:c,ty:c.ty},hp:c.hp,
            answer:Some(ring),incoming:Incoming::None,shooting_me:false};
        let fresh=|weapon_ready,target_in_range,can_fire|NativeIntent{mission:Mission::Idle,
            target:0,destination:0,weapon_ready,target_in_range,can_fire};
        // Legacy Some(true)/None on a fresh target are proposals only; they are
        // not final readiness, but a positive known block Some(false) rejects.
        assert!(p.ready((7,10),fresh(Some(true),None,None)));
        assert!(p.ready((7,10),fresh(None,None,None)),"Unknown legacy readiness is not promoted to ready but may remain authored proposal");
        assert!(!p.ready((7,10),fresh(Some(false),None,None)),"positive rearm/module block rejects");
        assert!(!p.ready((7,10),fresh(None,Some(false),None)));
        assert!(!p.ready((7,10),fresh(None,None,Some(false))));
        // Current native target requires exact fire-error, never rearm-only.
        let current=NativeIntent{mission:Mission::Attack,target:c.target,destination:0,
            weapon_ready:None,target_in_range:Some(true),can_fire:None};
        assert!(!p.ready((7,10),current));
        let current_ok=NativeIntent{can_fire:Some(true),..current};
        assert!(p.ready((7,10),current_ok));
        let current_blocked=NativeIntent{can_fire:Some(false),..current_ok};
        assert!(!p.ready((7,10),current_blocked));
    }
}
