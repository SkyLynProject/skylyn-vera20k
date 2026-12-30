//! M14: observational ground-control review, safe pose toggles, and bounded
//! danger-directed displacement. Native projectile and mind-control ownership
//! are not inferred from damage or from the presence of a special weapon.
use super::{HostSnapshot,Order,Report,Runtime,front::{Contact,rotation::Post,tactical::Victim}};
use crate::core::*;
use crate::ra2::CellKey;
use crate::ra2::l0::combat::{FieldHealFacts, FieldHealMatch, FieldHealerStatus, FieldHealerWeaponFacts, HealTargetClass, WeaponRole, field_heal_match, field_healer_unit};
use crate::ra2::l0::site_risk;
use crate::ra2::l0::walls as walls_l0;
use super::w15::passes;
use super::w15_runtime::{DomainCollectOptions,DomainCollectResult,DomainCommitOutcome,DomainIntent};
use std::collections::{BTreeMap,BTreeSet};
/// Native defence/asset-guard/ferry thresholds (AP022 advanced.rs/fortifications.rs).
pub const ASSET_GUARD_CORE_RADIUS:u16=17;
pub const ASSET_GUARD_CAPTURED_RADIUS:u16=6;
pub const ASSET_GUARD_CAPTURED_THREAT_RADIUS:u16=12;
pub const ASSET_GUARD_HOLD_TICKS:Tick=900;
pub const ASSET_GUARD_MAX:usize=8;
pub const BUNKER_ENTRY_RANGE:u16=14;
pub const BUNKER_RETRY_TICKS:Tick=300;
pub const BUNKER_QUIET_RELEASE_TICKS:Tick=900;
#[derive(Clone,Copy,Debug,PartialEq,Eq,PartialOrd,Ord)]
pub enum AssetKind{Core,Home,Captured}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct AssetSite{pub id:ActorId,pub ty:i64,pub at:Post,pub hp:u16,pub kind:AssetKind,pub threatened:bool}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct AssetGuardLease{pub actor:ActorId,pub ty:i64,pub at:Post,pub site:ActorId,pub site_ty:i64,pub kind:AssetKind,pub task:TaskId}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct BunkerSite{pub id:ActorId,pub ty:i64,pub at:Post,pub hp:u16}
#[derive(Clone,Copy,Debug,PartialEq,Eq,PartialOrd,Ord)]
pub enum BunkerActionKind{Enter,Exit}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct BunkerActor{pub id:ActorId,pub ty:i64,pub at:Post,pub hp:u16,
    pub controllable:bool,pub moving:bool,pub target:i64,pub destination:i64,
    pub installed:Option<BunkerSite>,pub enter_site:Option<BunkerSite>,
    pub entry_available:bool,pub useful:bool,pub live_front:bool}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct BunkerPlan{pub actor:ActorId,pub ty:i64,pub at:Post,pub site:BunkerSite,
    pub action:BunkerActionKind,pub priority:u8}
impl BunkerPlan{
    pub fn distance(self)->u16{self.at.xy.0.abs_diff(self.site.at.xy.0).max(self.at.xy.1.abs_diff(self.site.at.xy.1))}
}
/// Bounded once-only entry/exit task ledger. Failed submissions enter a 300
/// tick per-(actor,site,action) retry; pending submissions block duplicates;
/// installed/exit observations clear the pending entry; invalid targets and
/// lost authorization release state without fabricating success.
#[derive(Clone,Debug,Default)]
pub struct BunkerState{pending:BTreeMap<ActorId,BunkerPlan>,retry:BTreeMap<(ActorId,ActorId,BunkerActionKind),Tick>,
    quiet_since:BTreeMap<ActorId,(ActorId,Tick)>,cooldown:BTreeMap<ActorId,Tick>}
impl BunkerState{
    pub fn pending(&self,actor:ActorId)->Option<BunkerPlan>{self.pending.get(&actor).copied()}
    pub fn pending_count(&self)->usize{self.pending.len()}
    pub fn observe(&mut self,now:Tick,actors:&[BunkerActor],auth:impl Fn(ActorId)->bool){
        self.cooldown.retain(|_,until|now<*until);
        self.quiet_since.retain(|id,(site,since)|*since<=now&&actors.iter().any(|a|
            a.id==*id&&a.installed.is_some_and(|s|s.id==*site)));
        for a in actors{
            if let Some(site)=a.installed{
                if a.useful{self.quiet_since.remove(&a.id);}
                else{self.quiet_since.entry(a.id).or_insert((site.id,now));}
            }else{self.quiet_since.remove(&a.id);}
        }
        let pending:Vec<(ActorId,BunkerPlan)>=self.pending.iter().map(|(&a,&p)|(a,p)).collect();
        for (actor,plan) in pending{
            let row=actors.iter().find(|a|a.id==actor);
            let invalid=!auth(actor)||row.is_none();
            if invalid{self.pending.remove(&actor);self.retry.insert((actor,plan.site.id,plan.action),now.saturating_add(BUNKER_RETRY_TICKS));continue;}
            let a=row.expect("checked row");
            match plan.action{
                BunkerActionKind::Enter=>{
                    if a.installed.is_some_and(|s|s.id==plan.site.id){self.pending.remove(&actor);self.cooldown.remove(&actor);}
                    else if a.installed.is_some()||!a.entry_available{self.fail(plan,now);}
                }
                BunkerActionKind::Exit=>{
                    if a.installed.is_none(){self.pending.remove(&actor);self.cooldown.remove(&actor);}
                    else if a.installed.is_some_and(|s|s.id!=plan.site.id){self.fail(plan,now);}
                }
            }
        }
    }
    fn fail(&mut self,plan:BunkerPlan,now:Tick){
        self.pending.remove(&plan.actor);
        self.retry.insert((plan.actor,plan.site.id,plan.action),now.saturating_add(BUNKER_RETRY_TICKS));
        self.cooldown.insert(plan.actor,now.saturating_add(60));
    }
    pub fn record_submitted(&mut self,plan:BunkerPlan,now:Tick)->bool{
        if !self.can_issue(&plan,now){return false;}
        self.pending.insert(plan.actor,plan);
        self.retry.remove(&(plan.actor,plan.site.id,plan.action));
        true
    }
    pub fn record_failed(&mut self,plan:BunkerPlan,now:Tick){self.fail(plan,now);}
    pub fn cancel_invalid(&mut self,actor:ActorId,now:Tick){
        if let Some(p)=self.pending.remove(&actor){self.retry.insert((actor,p.site.id,p.action),now.saturating_add(BUNKER_RETRY_TICKS));}
    }
    pub fn can_issue(&self,plan:&BunkerPlan,now:Tick)->bool{
        if self.pending.contains_key(&plan.actor)||self.cooldown.get(&plan.actor).is_some_and(|until|now<*until){return false;}
        !self.retry.get(&(plan.actor,plan.site.id,plan.action)).is_some_and(|until|now<*until)
    }
    /// Pure planner: approach/enter only positive own facts within 14 cells,
    /// requiring a useful post and mobile reserve budget; installed units
    /// hold while useful or on a live front, exit immediately on damaged
    /// site (<250 permille) or after 900 quiet ticks; pending/retry/cooldown
    /// entries are never duplicated. Returns at most four plans sorted by
    /// (priority, distance, reverse hp, actor).
    pub fn plans(&self,now:Tick,frame:&Frame,mobile:usize,reserve:usize)->Vec<BunkerPlan>{
        let mut out=Vec::new();
        let live=frame.bunkers.iter().any(|a|a.live_front);
        let exit_allowed=mobile>0;
        let enter_allowed=mobile>reserve;
        for a in &frame.bunkers{
            if self.pending.contains_key(&a.id)||self.cooldown.get(&a.id).is_some_and(|until|now<*until){continue;}
            if let Some(site)=a.installed{
                if !exit_allowed{continue;}
                let emergency=site.hp<250;
                let quiet=self.quiet_since.get(&a.id).is_some_and(|(s,since)|
                    *s==site.id&&now>=*since&&now-*since>=BUNKER_QUIET_RELEASE_TICKS);
                let action=if emergency{BunkerActionKind::Exit}else if !a.useful&&live&&quiet{
                    BunkerActionKind::Exit
                }else{continue;};
                let plan=BunkerPlan{actor:a.id,ty:a.ty,at:a.at,site,action,priority:if emergency{0}else{1}};
                if self.can_issue(&plan,now){out.push(plan);}
                continue;
            }
            if !enter_allowed||!a.controllable||a.moving||a.target!=0||a.destination!=0||a.hp<600{continue;}
            if !a.entry_available||!a.useful{continue;}
            let Some(site)=a.enter_site else{continue;};
            if site.hp<500{continue;}
            let dist=a.at.xy.0.abs_diff(site.at.xy.0).max(a.at.xy.1.abs_diff(site.at.xy.1));
            if dist>BUNKER_ENTRY_RANGE{continue;}
            let plan=BunkerPlan{actor:a.id,ty:a.ty,at:a.at,site,action:BunkerActionKind::Enter,
                priority:if a.useful{2}else{3}};
            if self.can_issue(&plan,now){out.push(plan);}
        }
        out.sort_by_key(|p|(p.priority,p.distance(),std::cmp::Reverse(p.site.hp),p.actor));
        out.truncate(4);out
    }
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Intent { Guard, Sleep, Move, AttackMove, Attack, Transition, Other }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Actor {
    pub id:ActorId,pub ty:i64,pub at:Post,pub hp:u16,
    pub mission:Intent,pub target:i64,pub destination:i64,
    pub moving:bool,pub deployed:bool,pub controllable:bool,
    /// Positive capability + current ordinary deployed weapon match.
    pub pose_capable:bool,pub deploy_target:Option<Victim>,
    /// Complete current land/air/sea scan, no visible enemy within dead band.
    pub quiet:bool,
    /// W09 source facts: own rank elite witness and rule BuildLimit==1
    /// (native Traits::irreplaceable). Unknown rule facts remain false, never
    /// promoted to hero thresholds. Specialist safety consumes this via
    /// `Actor::recovery_thresholds` (12H-HOOKS W09-1).
    pub elite:bool,pub irreplaceable:bool,
}
impl Actor {
    pub fn stationary(self)->bool{!self.moving&&self.destination==0}
    pub fn stable_pose(self)->bool{self.stationary()&&matches!(self.mission,Intent::Guard|Intent::Sleep|Intent::Attack)}
    pub fn idle(self)->bool{self.stationary()&&self.target==0&&matches!(self.mission,Intent::Guard|Intent::Sleep)}
    pub fn guardable(self)->bool{self.controllable&&!self.deployed&&!self.moving
        &&matches!(self.mission,Intent::Sleep|Intent::Move|Intent::AttackMove|Intent::Attack)}
    /// Native ranked entry/recovery floors (hero=irreplaceable, elite=rank 2).
    pub fn recovery_thresholds(self)->(u16,u16){
        crate::ra2::l0::safety_policy::recovery_thresholds(self.irreplaceable,self.elite)
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct PoseQuote {
    pub tick:Tick,pub actor:ActorId,pub ty:i64,pub at:Post,
    pub before:bool,pub target:Option<Victim>,
}
impl PoseQuote {
    pub fn desired(self)->bool{!self.before}
    pub fn consistent(self,row:Actor)->bool{
        row.id==self.actor&&row.ty==self.ty&&row.at==self.at&&row.deployed==self.before
            &&row.controllable&&row.pose_capable&&row.idle()
            &&if self.desired(){row.hp>600&&self.target.is_some()&&row.deploy_target==self.target}
                else{self.target.is_none()&&row.quiet}
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Hazard {
    pub contact:Contact,
    /// Outer rule envelope in cells, not a native invulnerability or hit fact.
    pub radius:u16,
    pub special:bool,
}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct DangerReview {
    pub actor:ActorId,pub ty:i64,pub origin:Post,pub hazards:Vec<Hazard>,pub posts:Vec<Post>,
}
fn dist(a:(u16,u16),b:(u16,u16))->u16{a.0.abs_diff(b.0).max(a.1.abs_diff(b.1))}
impl DangerReview{
    pub fn urgent(&self)->Option<Contact>{
        self.hazards.iter().filter(|h|h.special&&h.radius>0&&dist(self.origin.xy,h.contact.xy)<=h.radius)
            .min_by_key(|h|(i32::from(dist(self.origin.xy,h.contact.xy))-i32::from(h.radius),h.contact.target))
            .map(|h|h.contact)
    }
    /// Every intermediate cell and diagonal corner must not enter a new
    /// modeled envelope or get closer to a currently covering threat.
    pub fn legal(&self,source:Contact,post:Post)->bool{
        if self.urgent()!=Some(source)||!self.posts.contains(&post)||post.cell.0==0{return false;}
        let start=self.origin.xy;let (dx,dy)=(i32::from(post.xy.0)-i32::from(start.0),i32::from(post.xy.1)-i32::from(start.1));
        let len=dx.abs().max(dy.abs());
        if !(1..=4).contains(&len)||(dx!=0&&dy!=0&&dx.abs()!=dy.abs())
            ||dist(post.xy,source.xy)<=dist(start,source.xy){return false;}
        let ok=|x:i32,y:i32|{
            let (Ok(x),Ok(y))=(u16::try_from(x),u16::try_from(y))else{return false;};
            self.hazards.iter().all(|h|{
                let d0=dist(start,h.contact.xy);let d=dist((x,y),h.contact.xy);
                if d0<=h.radius{d>=d0}else{d>h.radius}
            })
        };
        let (sx,sy)=(dx.signum(),dy.signum());
        (1..=len).all(|i|{
            let (x,y)=(i32::from(start.0)+i*sx,i32::from(start.1)+i*sy);
            ok(x,y)&&(sx==0||sy==0||ok(x-sx,y)&&ok(x,y-sy))
        })
    }
    pub fn choose(&self,mut allowed:impl FnMut(Post)->bool)->Option<(Contact,Post)>{
        let source=self.urgent()?;
        let p=self.posts.iter().copied().filter(|p|allowed(*p)&&self.legal(source,*p))
            .min_by_key(|p|(self.hazards.iter().filter(|h|dist(p.xy,h.contact.xy)<=h.radius).count(),
                std::cmp::Reverse(dist(p.xy,source.xy)),p.cell))?;
        Some((source,p))
    }
}
/// Lawful, seat-visible projectile facts from the current callback. Host
/// projects only `visible_projectiles()` rows (own/allied/current-sight).
pub use crate::ra2::l0::tactical::ProjectileThreat;
/// One actor's reviewed ballistic state. `move_to` is only set for a known,
/// non-homing covering shot with host-vetted posts and a known positive
/// rule speed; `partial`, `unknown`, `guided` and `timing_unknown` remain
/// explicit and are never treated as safety.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct BallisticPlan {
    pub actor:ActorId,pub ty:i64,pub at:Post,
    pub covered:bool,pub unknown:bool,pub partial:bool,pub guided:bool,
    pub timing_unknown:bool,pub timely:Option<bool>,pub deadline:Option<u32>,
    pub deployed:bool,pub move_to:Option<Post>,
}
/// Public stock superweapon warning zone from a currently visible center
/// cell (native H-12H-15 `StrikeKind`/`StrikeRadius`). `kinds` is the public
/// stock bitmask (1 nuclear, 2 lightning storm, 4 psychic dominator) and
/// `radius` is the warned maximum affected-cell radius; geometry is
/// Chebyshev (cells) as required by the projection. This is a warning, not
/// a damage/ETA forecast or proof that any cell outside the radius is safe.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct StrikeZone { pub center:Post, pub kinds:u8, pub radius:u16 }
impl StrikeZone {
    pub fn covers(self, at:Post)->bool{
        self.center.xy.0.abs_diff(at.xy.0).max(self.center.xy.1.abs_diff(at.xy.1))<=self.radius
    }
}
/// H-12H-15/H-12H-16 stock strike receiver facts for one own live building
/// covered by a public StrikeKind warning. `*_damage` is the exact stock
/// centre-hit estimate for that warned kind when Host returned Ok(Some):
/// zero is a known invulnerable/no-object-damage receiver; None means no
/// centre-hit estimate was returned (or not called). Strategic sale decisions
/// are made separately by the guest's asset policy.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct StrikeBuildingRisk {
    pub id:ActorId,pub ty:i64,pub at:Post,
    pub nuclear_damage:Option<i32>,pub lightning_damage:Option<i32>,
    pub dominator_damage:Option<i32>,
    pub covered:bool,pub partial:bool,pub unknown:bool,
}
/// Own building/static risk derived from visible projectile facts. A building
/// is never turned into a movable actor/EvadeGround; W15/safety and the
/// maintenance/sell owner consume this record (12H-HOOKS W10-3).
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct StructureRisk {
    pub id:ActorId,pub ty:i64,pub at:Post,
    pub covered:bool,pub partial:bool,pub unknown:bool,
    pub known_hits:u16,pub unknown_near:u16,
}
/// Own-target correlation review, independent of the public projectile catalog.
/// No entry or a mismatched actor/type is Unknown, not an empty target list.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum IncomingCoverage {
    Deferred,
    Unavailable,
    Empty,
    PrimaryComplete,
    Partial,
    NotLive,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct IncomingTargetCoverage {
    pub ty:i64,
    pub state:IncomingCoverage,
}
#[derive(Clone,Debug,Default)]
pub struct Frame {
    pub at:Tick,pub scene:bool,pub actors:Vec<Actor>,pub danger:Vec<DangerReview>,
    /// Visible projectiles in flight; empty is not proof of safety when
    /// `ballistics_complete` is false.
    pub projectiles:Vec<ProjectileThreat>,
    pub ballistics_complete:bool,
    /// Complete public projectile enumeration, independently of whether every
    /// own target's primary/secondary details were resolved. None = legacy
    /// producer with no coverage marker; Some(false) = current scan skipped,
    /// unsupported, or partial. No hidden projectile inference.
    pub projectile_catalog_complete:Option<bool>,
    /// Full expected on-map own census (identity and type). A budget-limited
    /// review leaves unvisited entries Deferred, not Empty. None is legacy
    /// Host without incoming-shot property support.
    pub incoming_coverage:Option<BTreeMap<ActorId,IncomingTargetCoverage>>,
    pub ballistic:Vec<BallisticPlan>,
    pub structures:Vec<StructureRisk>,
    /// Positive visible superweapon warning centers projected by Host.
    pub strikes:Vec<StrikeZone>,
    /// Host reviewed at least one bounded visible strike window. False means
    /// strike state was not reviewed (existing gates unchanged); true with
    /// `strikes_complete=false` is Unknown and must never be treated safe.
    pub strikes_checked:bool,
    /// True only when the bounded visible window scan completed with no
    /// budget/page limit, no Err, no unprobed cell and no overflowed zone.
    pub strikes_complete:bool,
    /// Strike receiver/sale-forecast facts for own buildings under a public
    /// warning or an incomplete/Err warning scan (never a hit/kill promise).
    pub strike_buildings:Vec<StrikeBuildingRisk>,
    /// True when a visible contact hazard envelope could not be proven
    /// (e.g. own-only OccupiedReach refused a foreign occupied structure).
    /// Routine pose/evacuation holds instead of treating the missing
    /// envelope as harmless; default false preserves hand-built fixtures.
    pub hazards_unknown:bool,
    /// DR-12H-03 Guard field-heal facts projected by Host from legal own/
    /// visible state and Specialist L0 Repair/Healing semantics. Empty means
    /// not projected/unsupported; no heal plan is fabricated. Only actors
    /// with an L0 `FieldHealMatch::Healing` weapon can act as healers.
    pub guard_heal: Vec<GuardHealActor>,
    /// Host/L0-vetted patient-adjacent candidate posts for GuardAt approach.
    pub guard_heal_posts: Vec<GuardHealPost>,
    /// Current own core/home/captured building sites with visible-threat
    /// demand; Host projects only own live structures and visible contacts.
    pub asset_sites: Vec<AssetSite>,
    /// Own bunker entry/installed facts (364/348/394 legal own facts only).
    pub bunkers: Vec<BunkerActor>,
    /// Legal visible wall-breach plans (ForceAttackCell execution HOOK).
    pub wall_breach: Vec<WallBreachPlan>,
    /// True only when Host completed the full bounded wall/target/wall-owner/
    /// shooter/post/reach review without budget/unsupported/unknown/truncation.
    /// Only a checked empty result proves target/wall gone; unchecked keeps
    /// pending breach state Unknown instead of releasing/cooldown retry.
    pub wall_breach_checked: bool,
    /// Legal own wall-ring clear facts/units; None means not projected.
    pub ring_clear: Option<RingClearFacts>,
    /// F16-SPECIAL legal own/visible psychic controller/crush/escape facts.
    /// None/complete=false preserves prior behavior (old Host/Unknown).
    pub special: Option<SpecialFrame>,
}


/// Legal wall-breach plan: a visible non-own wall overlay around a currently
/// visible target building, an own armed ground shooter with a compatible
/// wall-damaging weapon and a known reachable/safe outside firing post in
/// the weapon annulus. Execution needs ForceAttackCell (exact HOOK).
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct WallBreachPlan{pub actor:ActorId,pub ty:i64,pub at:Post,pub target:i64,pub target_ty:i64,
    pub target_at:Post,pub wall:Post,pub post:Post,pub minimum_range:i32,pub range:i32,
    /// F23b: Host-projected current visible wall-cell upper damage nibble
    /// (0..=15, adapter_facts 431) when available/visible; None = old Host/
    /// Unsupported/fog/Err/unknown, never fabricated as 0 or progress.
    pub wall_damage:Option<u8>}
impl WallBreachPlan{
    pub fn score(self)->(u16,u16,i64,i64,Post){
        (dist(self.at.xy,self.post.xy),dist(self.post.xy,self.target_at.xy),self.target,self.actor.native,self.wall)
    }
}
/// Bounded once-only wall-breach task ledger; pending blocks duplicate shots,
/// failed submission retries after 300 ticks, revoked/removed targets release.
#[derive(Clone,Debug,Default)]
pub struct WallBreachState{pending:BTreeMap<ActorId,WallBreachPlan>,
    retry:BTreeMap<(ActorId,i64,i64),Tick>,cooldown:BTreeMap<ActorId,Tick>}
impl WallBreachState{
    pub fn pending(&self,actor:ActorId)->Option<WallBreachPlan>{self.pending.get(&actor).copied()}
    pub fn observe(&mut self,now:Tick,plans:&[WallBreachPlan],checked:bool,auth:impl Fn(ActorId)->bool){
        self.cooldown.retain(|_,until|now<*until);
        // Expired retry entries are cleaned up so stale actors/targets cannot
        // accumulate in the ledger forever.
        self.retry.retain(|_,until|now<*until);
        let pending:Vec<(ActorId,WallBreachPlan)>=self.pending.iter().map(|(&a,&p)|(a,p)).collect();
        for (actor,plan) in pending{
            let still=plans.iter().any(|p|p.actor==actor&&p.target==plan.target&&p.wall==plan.wall);
            if !auth(actor){
                // Authority revocation is authoritative independent of scan completion.
                self.pending.remove(&actor);
                self.retry.remove(&(actor,plan.target,plan.wall.cell.0));
                self.cooldown.insert(actor,now.saturating_add(60));
                continue;
            }
            if still{continue;}
            // Empty plans are ambiguous: checked complete empty proves target/
            // wall vanished/entrance open; incomplete/budget/unsupported/unknown
            // keeps the pending breach (Unknown, no release or cooldown retry).
            if checked{
                self.pending.remove(&actor);
                self.retry.remove(&(actor,plan.target,plan.wall.cell.0));
                self.cooldown.insert(actor,now.saturating_add(60));
            }
        }
    }
    pub fn can_issue(&self,plan:&WallBreachPlan,now:Tick)->bool{
        !self.pending.contains_key(&plan.actor)&&!self.cooldown.get(&plan.actor).is_some_and(|u|now<*u)
            &&!self.retry.get(&(plan.actor,plan.target,plan.wall.cell.0)).is_some_and(|u|now<*u)
    }
    pub fn plans(&self,now:Tick,frame:&Frame)->Vec<WallBreachPlan>{
        let installed:std::collections::BTreeSet<u64>=frame.bunkers.iter()
            .filter(|b|b.installed.is_some()).map(|b|b.id.native as u64).collect();
        let scheduled:std::collections::BTreeSet<u64>=std::collections::BTreeSet::new();
        let mut list:Vec<(u64,WallBreachPlan)>=frame.wall_breach.iter().copied()
            .filter(|p|self.can_issue(p,now)).map(|p|(p.actor.native as u64,p)).collect();
        // Final native fortification filter: installed bunker hulls never get
        // competing breach commands; only their scheduled release is allowed.
        let _=crate::ra2::l0::fortification::filter_installed_orders(&installed,&scheduled,&mut list);
        let mut plans:Vec<WallBreachPlan>=list.into_iter().map(|(_,p)|p).collect();
        plans.sort_by_key(|p|p.score());plans.truncate(4);plans
    }
    pub fn record_submitted(&mut self,plan:WallBreachPlan,now:Tick)->bool{
        if !self.can_issue(&plan,now){return false;}
        self.pending.insert(plan.actor,plan);
        self.retry.remove(&(plan.actor,plan.target,plan.wall.cell.0));
        true
    }
    pub fn record_failed(&mut self,plan:WallBreachPlan,now:Tick){
        self.pending.remove(&plan.actor);
        self.retry.insert((plan.actor,plan.target,plan.wall.cell.0),now.saturating_add(300));
        self.cooldown.insert(plan.actor,now.saturating_add(60));
    }
}
/// Own ring-clear projection. Every wall/walkability fact is Host-projected;
/// unknown cells are omitted so the l0 planner never clears into fog/walls.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct RingClearUnit{pub entity:u64,pub actor:ActorId,pub ty:i64,pub at:Post,pub eligible:bool}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct RingClearFacts{pub complete:bool,pub forces_enabled:bool,pub centre:Post,
    pub ring:Vec<Post>,pub wall_cells:Vec<Post>,pub occupied:Vec<Post>,pub walkable:Vec<Post>,
    pub map_size:(u16,u16),pub units:Vec<RingClearUnit>,pub refineries:usize,pub harvesters:usize,
    pub own_units:usize,pub wall_type_known:bool,pub emergency:bool}
#[derive(Clone,Debug,Default)]
pub struct RingClearState{pending:Option<(ActorId,i64,Post,Post)>,retry:Tick,last_review:Option<Tick>,last_sent:Option<Tick>}
impl RingClearState{
    pub fn plan(&self,now:Tick,facts:&RingClearFacts)->Option<(ActorId,i64,Post,Post)>{
        if !facts.complete{return None;}
        if let Some((_,_,from,_))=self.pending.as_ref().copied(){
            // Still pending on an unchanged cell; no duplicate move.
            if self.last_sent.is_some_and(|t|now.saturating_sub(t)<120)&&facts.units.iter().any(|u|u.at==from){return None;}
        }
        if self.pending.is_some()||now<self.retry{return None;}
        let ctx=walls_l0::ClearRingContext{forces_enabled:facts.forces_enabled,tick:now,
            last_review:self.last_review,refineries:facts.refineries,harvesters:facts.harvesters,
            own_units:facts.own_units,wall_type_known:facts.wall_type_known,emergency:facts.emergency};
        if !walls_l0::clear_the_ring_admitted(ctx){return None;}
        let post_cell=|p:Post|(p.xy.0,p.xy.1);
        let ring:Vec<(u16,u16)>=facts.ring.iter().map(|p|post_cell(*p)).collect();
        let wall_cells:std::collections::BTreeSet<_>=facts.wall_cells.iter().map(|p|post_cell(*p)).collect();
        let occupied:std::collections::BTreeSet<_>=facts.occupied.iter().map(|p|post_cell(*p)).collect();
        let walkable:std::collections::BTreeSet<_>=facts.walkable.iter().map(|p|post_cell(*p)).collect();
        let units:Vec<walls_l0::RingClearUnit>=facts.units.iter().map(|u|walls_l0::RingClearUnit{
            entity:u.entity,cell:(u.at.xy.0,u.at.xy.1),eligible:u.eligible}).collect();
        let (entity,from,to)=walls_l0::clear_the_ring_choice(post_cell(facts.centre),&ring,&wall_cells,
            &occupied,&walkable,facts.map_size,&units)?;
        let unit=facts.units.iter().find(|u|u.entity==entity&&(u.at.xy.0,u.at.xy.1)==from)?;
        let find_post=|xy:(u16,u16)|facts.walkable.iter().copied().find(|p|p.xy==xy)
            .or_else(||facts.occupied.iter().copied().find(|p|p.xy==xy));
        let from_post=unit.at;
        let to_post=find_post(to)?;
        Some((unit.actor,unit.ty,from_post,to_post))
    }
    pub fn record_submitted(&mut self,plan:(ActorId,i64,Post,Post),now:Tick)->bool{
        if self.pending.is_some()||now<self.retry{return false;}
        self.pending=Some(plan);self.last_sent=Some(now);self.last_review=Some(now);true
    }
    pub fn observe(&mut self,now:Tick,facts:Option<&RingClearFacts>){
        let moved=match (self.pending,facts){
            (Some((actor,_,from,_)),Some(f))=>f.units.iter().find(|u|u.actor==actor)
                .is_none_or(|u|u.at!=from),
            _=>false,
        };
        if moved||self.last_sent.is_some_and(|t|now.saturating_sub(t)>=120){self.pending=None;}
    }
    pub fn record_failed(&mut self,now:Tick){self.pending=None;self.retry=now.saturating_add(300);}
    pub fn pending_plan(&self)->Option<(ActorId,i64,Post,Post)>{self.pending}
    pub fn last_review(&self)->Option<Tick>{self.last_review}
}
impl Frame {
    pub fn actor(&self,id:ActorId,ty:i64)->Option<Actor>{self.actors.iter().find(|a|a.id==id&&a.ty==ty).copied()}
    /// Local correlation completeness for an exact actor, not a hit or
    /// safe-route claim. Legacy producers retain their aggregate contract.
    pub fn ballistics_resolved_for(&self,id:ActorId,ty:i64)->bool{
        match self.projectile_catalog_complete{
            None=>self.ballistics_complete,
            Some(false)=>false,
            Some(true)=>match self.incoming_coverage.as_ref(){
                None=>self.ballistics_complete,
                Some(rows)=>rows.get(&id).is_some_and(|row|row.ty==ty&&matches!(
                    row.state,IncomingCoverage::Empty|IncomingCoverage::PrimaryComplete)),
            },
        }
    }
}

#[cfg(test)]
#[test]
fn ballistic_resolution_requires_current_catalog_and_exact_target_identity(){
    let a=ActorId{session:1,native:2,incarnation:1};
    let b=ActorId{session:1,native:3,incarnation:1};
    let recycled=ActorId{session:1,native:2,incarnation:2};
    let mut f=Frame{ballistics_complete:false,..Default::default()};
    assert!(!f.ballistics_resolved_for(a,70));
    f.ballistics_complete=true;
    assert!(f.ballistics_resolved_for(a,70)); // legacy producer
    f.projectile_catalog_complete=Some(true);
    f.ballistics_complete=false; // a different own target is partial
    f.incoming_coverage=Some(BTreeMap::from([
        (a,IncomingTargetCoverage{ty:70,state:IncomingCoverage::PrimaryComplete}),
        (b,IncomingTargetCoverage{ty:70,state:IncomingCoverage::Partial})
    ]));
    assert!(f.ballistics_resolved_for(a,70));
    assert!(!f.ballistics_resolved_for(b,70));
    assert!(!f.ballistics_resolved_for(a,71));
    assert!(!f.ballistics_resolved_for(recycled,70));
    f.projectile_catalog_complete=Some(false);
    assert!(!f.ballistics_resolved_for(a,70));
}

// ---------------------------------------------------------------------------
// F16-SPECIAL: psychic controller counter / one-cell crush / bounded escape.
// Facts are projected by Host from current legal own/visible observations;
// no hidden controller, target or terrain is read. Unknown facts never
// authorize a response or a fabricated order.
// ---------------------------------------------------------------------------
pub const SPECIAL_MAX_CONTROLLERS: usize = 8;
pub const SPECIAL_MAX_UNITS: usize = 24;
pub const SPECIAL_MAX_POSTS: usize = 40;
pub const SPECIAL_MAX_ESCAPES: u8 = 2;
pub const SPECIAL_ESCAPE_WINDOW: Tick = 90;
pub const SPECIAL_ESCAPE_COOLDOWN: Tick = 150;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpecialController {
    pub raw: i64,
    pub ty: i64,
    pub at: Post,
    /// Resolved current native mind-control reach in cells (public rules).
    pub reach: Fact<u16>,
    pub operational: Fact<bool>,
    /// True for visible Infantry/Vehicle/Aircraft controllers; buildings cannot
    /// be counter-fired by the native one-cell warning-band rule.
    pub mobile_target: bool,
    pub invulnerable: Fact<bool>,
    /// Visible LiberationTarget victim (controlled friend) marker; Unknown on
    /// old Host/Copilot rather than assuming it is an ordinary enemy.
    pub controlled_friend: Fact<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpecialPost {
    pub post: Post,
    pub reachable: Fact<bool>,
    pub safe_destination: Fact<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpecialCounter {
    pub controller: i64,
    pub ready: Fact<bool>,
    pub can_hurt: Fact<bool>,
    pub can_fire: Fact<bool>,
    pub direct_reach: Fact<u16>,
    pub output_positive: Fact<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpecialCrush {
    pub target: i64,
    pub target_ty: i64,
    pub cell: Post,
    pub crushable: Fact<bool>,
    pub visible_cell: Fact<bool>,
    pub walkable: Fact<bool>,
    pub reachable: Fact<bool>,
    pub safe_leg: Fact<bool>,
    pub invulnerable: Fact<bool>,
    pub controlled_friend: Fact<bool>,
    pub no_ally_in_cell: Fact<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpecialUnit {
    pub actor: ActorId,
    pub ty: i64,
    pub at: Post,
    pub controllable: Fact<bool>,
    pub immune: Fact<bool>,
    pub deployed: Fact<bool>,
    pub mission: Fact<i64>,
    pub target: Fact<i64>,
    pub destination: Fact<i64>,
    pub emergency_interrupt: Fact<bool>,
    pub can_crush: Fact<bool>,
    pub posts: Vec<SpecialPost>,
    pub stationary_counter: Vec<SpecialCounter>,
    pub crush: Vec<SpecialCrush>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpecialFrame {
    pub at: Tick,
    pub complete: bool,
    pub controllers: Vec<SpecialController>,
    pub units: Vec<SpecialUnit>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpecialAction {
    /// No psychic controller covers this actor; ordinary proposals may run.
    None,
    /// Covered but no safe response (budget/cooldown/unknown/not interruptible):
    /// the actor must not be fed into an ordinary attack or approach.
    Hold,
    Counter { target: i64 },
    Escape { post: Post, source: i64, new_attempt: bool },
    Crush { target: i64, target_ty: i64, cell: Post },
}

#[derive(Default, Clone, Debug)]
pub struct SpecialResponseState {
    active: BTreeMap<ActorId, (Post, Tick)>,
    retry_at: BTreeMap<ActorId, Tick>,
    attempts: BTreeMap<ActorId, u8>,
    tried: BTreeMap<ActorId, BTreeSet<CellKey>>,
    /// Shared 90-tick escape window for psychic, DangerReview and
    /// avoid_invulnerable_assault attempts on the same actor.
    windows: BTreeMap<ActorId, Tick>,
    /// ActorId -> current own type; type/incarnation reuse resets the budget.
    types: BTreeMap<ActorId, i64>,
}

fn special_dist(a: (u16, u16), b: (u16, u16)) -> i32 {
    i32::from(a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)))
}

fn special_controllers<'a>(frame: &'a SpecialFrame) -> Vec<&'a SpecialController> {
    frame.controllers.iter().filter(|c| {
        c.operational != Fact::Known(false)
            && c.controlled_friend != Fact::Known(true)
            && c.reach.known().is_some_and(|r| *r > 0)
    }).collect()
}

fn special_nearest_cover<'a>(at: (u16, u16), controllers: &[&'a SpecialController])
    -> Option<(&'a SpecialController, i32, i32)> {
    controllers.iter().filter_map(|c| {
        let reach = i32::from(*c.reach.known()?);
        let distance = special_dist(at, c.at.xy);
        (distance <= reach.saturating_add(1)).then_some((*c, distance, reach))
    }).min_by_key(|(c, distance, _)| (*distance, c.raw))
}

fn special_escape_rank(at: (u16, u16), threat: (u16, u16), to: (u16, u16))
    -> Option<(i32, i32, (u16, u16))> {
    let dx = i32::from(to.0) - i32::from(at.0);
    let dy = i32::from(to.1) - i32::from(at.1);
    let step = dx.abs().max(dy.abs());
    if !matches!(step, 6 | 8 | 10 | 12 | 14)
        || (dx != 0 && dx.abs() != step) || (dy != 0 && dy.abs() != step) { return None; }
    let ox = (i32::from(at.0) - i32::from(threat.0)).signum();
    let oy = (i32::from(at.1) - i32::from(threat.1)).signum();
    Some(((dx.signum() - ox).abs() + (dy.signum() - oy).abs(), step, to))
}

fn special_corridor_clear(controllers: &[&SpecialController], from: (u16, u16), to: (u16, u16)) -> bool {
    controllers.iter().all(|c| {
        let Some(reach) = c.reach.known() else { return true; };
        !site_risk::path_enters_control_box(from, to, c.at.xy, i32::from(*reach).saturating_add(2))
    })
}

fn special_escape_post_valid(unit: &SpecialUnit, controllers: &[&SpecialController],
    fact: &SpecialPost) -> bool {
    let post = fact.post;
    if unit.at.cell.0 == 0 || post.cell.0 == 0 { return false; }
    let Some((nearest, distance, _)) = special_nearest_cover(unit.at.xy, controllers) else { return false; };
    if post.xy == unit.at.xy || fact.reachable != Fact::Known(true)
        || fact.safe_destination != Fact::Known(true) { return false; }
    if special_nearest_cover(post.xy, controllers).is_some() { return false; }
    if special_dist(post.xy, nearest.at.xy) <= distance { return false; }
    if special_escape_rank(unit.at.xy, nearest.at.xy, post.xy).is_none() { return false; }
    let hard: Vec<site_risk::Envelope> = controllers.iter().filter_map(|c| {
        let reach = i32::from(*c.reach.known()?);
        Some(site_risk::Envelope { at: c.at.xy, reach: reach.saturating_add(1) })
    }).collect();
    site_risk::safe_leg(&hard, unit.at.xy, post.xy, true)
}
/// Exact projected SpecialPost lookup: post must match both cell and xy.
fn special_escape_fact_for_post(unit: &SpecialUnit, post: Post) -> Option<&SpecialPost> {
    unit.posts.iter().find(|p| p.post == post)
}

fn special_counter_action(unit: &SpecialUnit, controllers: &[&SpecialController],
    nearest: &SpecialController, distance: i32, reach: i32, fixed_target: Option<i64>,
    free_idle: bool) -> Option<SpecialAction> {
    if nearest.operational != Fact::Known(true) || !nearest.mobile_target
        || nearest.invulnerable != Fact::Known(false)
        || nearest.controlled_friend != Fact::Known(false) { return None; }
    if unit.controllable != Fact::Known(true) || unit.deployed != Fact::Known(false) { return None; }
    if distance <= reach { return None; } // native control reach, not the +1 warning band
    if controllers.iter().any(|c| c.reach.known().is_some_and(|r|
        *r > 0 && special_dist(unit.at.xy, c.at.xy) <= i32::from(*r))) { return None; }
    if fixed_target.is_some_and(|t| t != nearest.raw) { return None; }
    if !free_idle && fixed_target != Some(nearest.raw) { return None; }
    let shot = unit.stationary_counter.iter().find(|s| s.controller == nearest.raw)?;
    if shot.ready != Fact::Known(true) || shot.can_hurt != Fact::Known(true)
        || shot.can_fire != Fact::Known(true) || shot.output_positive != Fact::Known(true) { return None; }
    let direct = *shot.direct_reach.known()?;
    if i32::from(direct) <= reach { return None; }
    Some(SpecialAction::Counter { target: nearest.raw })
}

fn special_crush_action(unit: &SpecialUnit, controllers: &[&SpecialController],
    fixed_target: Option<i64>, free_idle: bool) -> Option<SpecialAction> {
    if unit.can_crush != Fact::Known(true) || unit.deployed != Fact::Known(false) { return None; }
    if fixed_target.is_none() && !free_idle { return None; }
    let mut best: Option<((i64, CellKey, (u16,u16)), SpecialAction)> = None;
    for crush in &unit.crush {
        if fixed_target.is_some_and(|t| t != crush.target) { continue; }
        if crush.cell.xy == unit.at.xy || special_dist(unit.at.xy, crush.cell.xy) != 1 { continue; }
        if crush.crushable != Fact::Known(true) || crush.visible_cell != Fact::Known(true)
            || crush.walkable != Fact::Known(true) || crush.reachable != Fact::Known(true)
            || crush.safe_leg != Fact::Known(true) || crush.no_ally_in_cell != Fact::Known(true)
            || crush.invulnerable != Fact::Known(false)
            || crush.controlled_friend != Fact::Known(false) { continue; }
        if !special_corridor_clear(controllers, unit.at.xy, crush.cell.xy) { continue; }
        let key = (crush.target, crush.cell.cell, crush.cell.xy);
        if best.as_ref().is_none_or(|(old, _)| key < *old) {
            best = Some((key, SpecialAction::Crush { target: crush.target,
                target_ty: crush.target_ty, cell: crush.cell }));
        }
    }
    best.map(|(_, action)| action)
}

impl SpecialResponseState {
    pub fn retain(&mut self, present: &BTreeSet<ActorId>) {
        self.active.retain(|id, _| present.contains(id));
        self.retry_at.retain(|id, _| present.contains(id));
        self.attempts.retain(|id, _| present.contains(id));
        self.tried.retain(|id, _| present.contains(id));
        self.windows.retain(|id, _| present.contains(id));
        self.types.retain(|id, _| present.contains(id));
    }
    pub fn clear_actor(&mut self, actor: ActorId) {
        self.active.remove(&actor); self.retry_at.remove(&actor);
        self.attempts.remove(&actor); self.tried.remove(&actor);
        self.windows.remove(&actor); self.types.remove(&actor);
    }
    /// Clear only an active psychic continuation (e.g. authority revoked or
    /// actor absent from current owned live front rows) while preserving the
    /// shared finite MAX2/cooldown/window budget retained by own census.
    pub fn retain_active(&mut self, present: &BTreeSet<ActorId>) {
        self.active.retain(|id, _| present.contains(id));
    }
    /// Bind an actor to its current own type; a changed type/rebound identity
    /// must never inherit the old actor's finite escape history.
    pub fn sync_actor(&mut self, actor: ActorId, ty: i64) {
        if self.types.get(&actor).is_some_and(|old| *old != ty) {
            self.clear_actor(actor);
        }
        self.types.insert(actor, ty);
    }
    /// Shared finite escape budget: MAX2 lifetime attempts, 90-tick active
    /// window and 150-tick retry cooldown across all non-counter escape paths.
    pub fn escape_budget_ready(&self, actor: ActorId, now: Tick) -> bool {
        self.attempts.get(&actor).copied().unwrap_or(0) < SPECIAL_MAX_ESCAPES
            && now >= self.retry_at.get(&actor).copied().unwrap_or(0)
            && now >= self.windows.get(&actor).copied().unwrap_or(0)
    }
    pub fn escape_window_until(&self, actor: ActorId) -> Option<Tick> {
        self.windows.get(&actor).copied()
    }
    pub fn active_until(&self, actor: ActorId) -> Option<(Post, Tick)> {
        self.active.get(&actor).copied()
    }
    pub fn attempts(&self, actor: ActorId) -> u8 {
        self.attempts.get(&actor).copied().unwrap_or(0)
    }
    pub fn retry_at(&self, actor: ActorId) -> Option<Tick> {
        self.retry_at.get(&actor).copied()
    }
    /// Candidate attempts consume the bounded budget even when W15/Gateway
    /// defers or refuses them; active continuation is only published after
    /// a submitted escape, and a failed attempt clears it so retries remain
    /// bounded by MAX_ESCAPES/COOLDOWN/tried posts.
    pub fn note_attempt(&mut self, actor: ActorId, post: Post, now: Tick, submitted: bool) {
        let attempts = self.attempts.entry(actor).or_default();
        *attempts = attempts.saturating_add(1);
        self.tried.entry(actor).or_default().insert(post.cell);
        self.retry_at.insert(actor, now.saturating_add(SPECIAL_ESCAPE_COOLDOWN));
        self.windows.insert(actor, now.saturating_add(SPECIAL_ESCAPE_WINDOW));
        if submitted { self.active.insert(actor, (post, now.saturating_add(SPECIAL_ESCAPE_WINDOW))); }
        else { self.active.remove(&actor); }
    }
    /// Non-psychic DangerReview / avoid_invulnerable_assault attempts share
    /// the exact same actor attempts, 90-tick window and 150-tick cooldown.
    /// Shared attempts never publish a psychic continuation post; a stale
    /// psychic active window is cleared so the two paths cannot cross-adopt.
    pub fn note_shared_attempt(&mut self, actor: ActorId, now: Tick, submitted: bool) {
        let attempts = self.attempts.entry(actor).or_default();
        *attempts = attempts.saturating_add(1);
        self.retry_at.insert(actor, now.saturating_add(SPECIAL_ESCAPE_COOLDOWN));
        self.windows.insert(actor, now.saturating_add(SPECIAL_ESCAPE_WINDOW));
        self.active.remove(&actor);
        let _ = submitted;
    }
    pub fn attempt_failed(&mut self, actor: ActorId) { self.active.remove(&actor); }
    pub fn plan(&mut self, frame: &SpecialFrame, now: Tick, unit: &SpecialUnit,
        fixed_target: Option<i64>, free_idle: bool, escape_busy: bool) -> SpecialAction {
        if frame.at != now || !frame.complete { return SpecialAction::None; }
        if unit.immune == Fact::Known(true) {
            self.active.remove(&unit.actor);
            return SpecialAction::None;
        }
        if unit.controllable == Fact::Known(false) { return SpecialAction::None; }
        let controllers = special_controllers(frame);
        if let Some((nearest, distance, reach)) = special_nearest_cover(unit.at.xy, &controllers) {
            if let Some((post, until)) = self.active.get(&unit.actor).copied() {
                let still_valid = special_escape_fact_for_post(unit, post)
                    .is_some_and(|fact| special_escape_post_valid(unit, &controllers, fact));
                if now < until && still_valid {
                    return if escape_busy || unit.controllable != Fact::Known(true) {
                        SpecialAction::Hold
                    } else { SpecialAction::Escape { post, source: nearest.raw, new_attempt: false } };
                }
                self.active.remove(&unit.actor);
            }
            if let Some(action) = special_counter_action(unit, &controllers, nearest,
                distance, reach, fixed_target, free_idle) { return action; }
            if escape_busy || unit.controllable != Fact::Known(true)
                || unit.emergency_interrupt != Fact::Known(true) { return SpecialAction::Hold; }
            if !self.escape_budget_ready(unit.actor, now) { return SpecialAction::Hold; }
            let tried = self.tried.get(&unit.actor);
            let best = unit.posts.iter().cloned().filter(|p| {
                !tried.is_some_and(|t| t.contains(&p.post.cell))
                    && special_escape_post_valid(unit, &controllers, p)
            }).filter_map(|p| special_escape_rank(unit.at.xy, nearest.at.xy, p.post.xy)
                .map(|rank| (rank, p.post)))
                .min_by_key(|(rank, post)| (rank.0, rank.1, post.cell));
            return match best {
                Some((_, post)) => SpecialAction::Escape { post, source: nearest.raw, new_attempt: true },
                None => SpecialAction::Hold,
            };
        }
        self.active.remove(&unit.actor);
        if unit.controllable != Fact::Known(true) { return SpecialAction::None; }
        special_crush_action(unit, &controllers, fixed_target, free_idle)
            .unwrap_or(SpecialAction::None)
    }
}

/// Host late-admission helper for a psychic escape: validate the exact
/// current actor/post against the Host-projected legal facts (no hidden read).
pub fn special_escape_admissible(frame: &SpecialFrame, unit: &SpecialUnit,
    source: i64, post: Post) -> bool {
    if !frame.complete || unit.ty <= 0 || source <= 0 || unit.at.cell.0 == 0 { return false; }
    if !frame.units.iter().any(|u| u == unit) { return false; }
    // Late admission matches Runtime escape constraints: live controllable,
    // non-deployed, emergency-interruptible unit currently under the exact
    // nearest psychic controller cover, and an exact post row in unit.posts
    // with safe/reachable facts plus legal reaction ray/clear leg.
    if unit.controllable != Fact::Known(true) || unit.deployed == Fact::Known(true)
        || unit.emergency_interrupt != Fact::Known(true) { return false; }
    if post.cell.0 == 0 { return false; }
    let controllers = special_controllers(frame);
    let Some((nearest, _, _)) = special_nearest_cover(unit.at.xy, &controllers) else { return false; };
    if nearest.raw != source { return false; }
    let Some(fact) = special_escape_fact_for_post(unit, post) else { return false; };
    special_escape_post_valid(unit, &controllers, fact)
}
/// Inert `Order::EvadeGround.source` marker for a projectile-driven
/// evacuation. Negative target can never be a native entity handle and this
/// value is never inserted into `Front.contacts`; `host::ground_ops::admit_evade`
/// accepts it only against a fresh `BallisticPlan` for the exact actor/post.
pub fn projectile_source()->Contact{
    Contact{target:-1,ty:0,hp:0,cell:CellKey(0),xy:(0,0),building:false}
}
const EVADE_DEADLINE:Tick=360;
const EVADE_RETRY:Tick=60;
#[derive(Clone,Copy)]
pub(super) struct PendingEvade{pub task:TaskId,pub revision:u64,pub ty:i64,pub post:Post,pub sent:Tick}
#[derive(Clone,Copy)]
pub(super) struct PendingPose {pub q:PoseQuote,task:TaskId,revision:u64,sent:Tick,pub detached:bool}
struct EvadeIntent{actor:ActorId,ty:i64,post:Post}
impl DomainIntent for EvadeIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,revision,..}=>{
                rt.ground_ops.evades.insert(self.actor,PendingEvade{task:*task,revision:*revision,ty:self.ty,post:self.post,sent:f.now});
            }
            DomainCommitOutcome::Dropped{..}=>{} // not selected: collect made no owner mutation
            _=>{rt.ground_ops.evade_cooldown.insert(self.actor,f.now.saturating_add(EVADE_RETRY));}
        }
    }
}
struct PoseIntent{q:PoseQuote}
impl DomainIntent for PoseIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,revision,..}=>{
                rt.recovered.poses.insert(self.q.actor.native,PendingPose{q:self.q,task:*task,revision:*revision,sent:f.now,detached:false});
            }
            DomainCommitOutcome::Dropped{..}=>{}
            _=>{rt.ground_ops.cooldown.insert(self.q.actor,f.now.saturating_add(90));}
        }
    }
}
struct GuardHealIntent{plan:GuardHealPlan}
impl DomainIntent for GuardHealIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{..}=>{rt.ground_ops.guard_heal.issued(self.plan);}
            DomainCommitOutcome::Dropped{..}=>{}
            _=>{rt.ground_ops.guard_heal.after.insert(self.plan.healer,f.now.saturating_add(60));}
        }
    }
}
struct AssetGuardIntent{actor:ActorId,ty:i64,at:Post,site:ActorId,site_ty:i64,kind:AssetKind}
impl DomainIntent for AssetGuardIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                rt.ground_ops.asset_guards.insert(self.actor,AssetGuardLease{actor:self.actor,ty:self.ty,at:self.at,
                    site:self.site,site_ty:self.site_ty,kind:self.kind,task:*task});
                rt.ground_ops.asset_guard_safe.remove(&self.actor);
            }
            DomainCommitOutcome::Dropped{..}=>{}
            _=>{rt.ground_ops.asset_guard_cooldown.insert(self.actor,f.now.saturating_add(90));}
        }
    }
}
struct BunkerIntent{plan:BunkerPlan}
impl DomainIntent for BunkerIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                if rt.ground_ops.bunkers.record_submitted(self.plan,f.now){
                    rt.ground_ops.bunker_jobs.insert(self.plan.actor,(self.plan,*task));
                }else{rt.l2.cancel(*task);}
            }
            DomainCommitOutcome::Dropped{..}=>{} // collect staged no owner pending
            _=>rt.ground_ops.bunkers.record_failed(self.plan,f.now),
        }
    }
}
struct WallIntent{plan:WallBreachPlan}
impl DomainIntent for WallIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                if rt.ground_ops.wall_breach.record_submitted(self.plan,f.now){
                    rt.ground_ops.wall_jobs.insert(self.plan.actor,(self.plan,*task));
                }else{rt.l2.cancel(*task);}
            }
            DomainCommitOutcome::Dropped{..}=>{}
            _=>rt.ground_ops.wall_breach.record_failed(self.plan,f.now),
        }
    }
}
struct RingClearIntent{plan:(ActorId,i64,Post,Post)}
impl DomainIntent for RingClearIntent{
    fn on_domain_outcome(&mut self,rt:&mut Runtime,f:&HostSnapshot,outcome:&DomainCommitOutcome){
        match outcome{
            DomainCommitOutcome::Submitted{task,..}=>{
                if rt.ground_ops.ring_clear.record_submitted(self.plan,f.now){
                    rt.ground_ops.ring_job=Some((self.plan,*task));
                    let frame=f.aux_production.ground_ops.as_ref().filter(|g|g.at==f.now&&g.scene);
                    rt.ground_ops.ring_clear.observe(f.now,frame.and_then(|g|g.ring_clear.as_ref()));
                }else{rt.l2.cancel(*task);}
            }
            DomainCommitOutcome::Dropped{..}=>{}
            _=>rt.ground_ops.ring_clear.record_failed(f.now),
        }
    }
}
#[derive(Default)]
pub(super) struct State{quiet:BTreeMap<ActorId,(i64,Post,Tick,Tick)>,cooldown:BTreeMap<ActorId,Tick>,
    evades:BTreeMap<ActorId,PendingEvade>,evade_cooldown:BTreeMap<ActorId,Tick>,
    guard_heal:GuardHealState,
    asset_guards:BTreeMap<ActorId,AssetGuardLease>,asset_guard_cooldown:BTreeMap<ActorId,Tick>,
    asset_guard_safe:BTreeMap<ActorId,Tick>,
    bunkers:BunkerState,wall_breach:WallBreachState,ring_clear:RingClearState,
    bunker_jobs:BTreeMap<ActorId,(BunkerPlan,TaskId)>,
    wall_jobs:BTreeMap<ActorId,(WallBreachPlan,TaskId)>,
    ring_job:Option<((ActorId,i64,Post,Post),TaskId)>}
impl Runtime{
    pub fn pose_interests(&self)->Vec<PoseQuote>{self.recovered.poses.values().map(|p|p.q).collect()}
    /// Observe and settle/release only the exact actor-local projectile
    /// evacuation task this Runtime created. A completed native Move at the
    /// post releases L2 so the next frame's normal board can resume the
    /// actor's prior objective; timeout/death cancels without blind retry.
    fn observe_evades(&mut self,f:&HostSnapshot,frame:Option<&Frame>)->bool{
        self.ground_ops.evade_cooldown.retain(|_,until|f.now<*until);
        let mut done:Vec<ActorId>=Vec::new();
        let mut observed=false;
        let pending:Vec<(ActorId,PendingEvade)>=self.ground_ops.evades.iter().map(|(&id,&p)|(id,p)).collect();
        for (id,p) in pending{
            let holder=self.l2.holder(&Resource::Actor(id));
            let current=self.l2.task(p.task).is_some_and(|t|t.state.active()&&t.revision==p.revision);
            if !current||holder!=Some(p.task){done.push(id);continue;}
            if !f.auth.permits(id,Domain::Forces){
                self.l2.cancel(p.task);done.push(id);continue;
            }
            let reached=frame.filter(|fr|fr.at==f.now&&fr.scene).and_then(|fr|fr.actor(id,p.ty))
                .filter(|a|a.controllable&&a.at==p.post&&!a.moving
                    &&(a.destination==0||a.destination==p.post.cell.0)
                    &&matches!(a.mission,Intent::Guard|Intent::Sleep));
            if let Some(a)=reached.filter(|a|f.complete_after(p.sent)
                &&f.own_types.contains(&(a.id,a.ty))&&f.own_handles.contains(&a.id.native)){
                self.l2.observe(p.task,Evidence::Satisfied,f.now);
                self.l2.cancel(p.task);
                done.push(id);observed=true;
            }else if f.now.saturating_sub(p.sent)>=EVADE_DEADLINE{
                self.l2.cancel(p.task);
                self.ground_ops.evade_cooldown.insert(id,f.now.saturating_add(EVADE_RETRY));
                done.push(id);
            }
        }
        for id in done{self.ground_ops.evades.remove(&id);}
        observed
    }
    /// F10 asset-guard lease observation: only current own/visible frame facts.
    /// Asset loss/target invalid/auth loss cancels the exact L2 task and releases
    /// the lease; a departed/unsafe guard is released with cooldown; core/home
    /// guards release after 300 safe ticks, captured assets hold while owned.
    fn observe_asset_guards(&mut self,f:&HostSnapshot,frame:&Frame){
        self.ground_ops.asset_guard_cooldown.retain(|_,until|f.now<*until);
        let leases:Vec<(ActorId,AssetGuardLease)>=self.ground_ops.asset_guards.iter().map(|(&a,&l)|(a,l)).collect();
        self.ground_ops.asset_guard_safe.retain(|id,_|self.ground_ops.asset_guards.contains_key(id));
        for (actor,lease) in leases{
            let active=self.l2.task(lease.task).is_some_and(|t|t.state.active())
                &&self.l2.holder(&Resource::Actor(actor))==Some(lease.task);
            let release=|s:&mut Self,cooldown:Tick,cancel:bool|{
                if cancel{s.l2.cancel(lease.task);}
                s.ground_ops.asset_guards.remove(&actor);
                s.ground_ops.asset_guard_safe.remove(&actor);
                s.ground_ops.asset_guard_cooldown.insert(actor,f.now.saturating_add(cooldown));
            };
            if !active{release(self,90,false);continue;}
            if !f.auth.permits(actor,Domain::Forces){release(self,90,true);continue;}
            let site=frame.asset_sites.iter().find(|s|s.id==lease.site&&s.ty==lease.site_ty&&s.hp>0);
            let row=frame.actors.iter().find(|a|a.id==actor&&a.ty==lease.ty);
            let owned=f.own_types.contains(&(actor,lease.ty))&&f.own_handles.contains(&actor.native)
                &&f.own_types.contains(&(lease.site,lease.site_ty))&&f.own_handles.contains(&lease.site.native);
            let (Some(site),Some(row))=(site,row) else{release(self,180,true);continue;};
            if !owned||!row.controllable||dist(row.at.xy,lease.at.xy)>20{release(self,180,true);continue;}
            if lease.kind!=AssetKind::Captured&&!site.threatened{
                let since=*self.ground_ops.asset_guard_safe.entry(actor).or_insert(f.now);
                if f.now.saturating_sub(since)>=300{release(self,60,true);continue;}
            }else{self.ground_ops.asset_guard_safe.remove(&actor);}
        }
    }
    /// F10 bounded GuardGround submission for threatened own core/home/captured
    /// assets. Native local-radius thresholds: 17 cells core/home, 6 cells
    /// captured; keeps defence_mobile_reserve; only quiet guardable own actors
    /// with no existing L2/evade/specialist lease; one task per call; failure
    /// cancels the new task with 90-tick cooldown; identical active tasks are
    /// never duplicated. Relocation to native 3/4-cell guard posts still needs
    /// the GuardAt/Move order seam (exact HOOK), so this pass guards the
    /// actor's current in-radius post rather than fabricating a wrong move.
    fn start_asset_guard(&mut self,f:&HostSnapshot,frame:&Frame,front:&super::front::Front,
        sink:&mut impl CommandSink<Order>)->Report{
        if !f.autonomous||f.stamp.tick!=f.now||f.own_pages==0||frame.at!=f.now||!frame.scene{return Report::Waiting;}
        if frame.asset_sites.is_empty()||self.ground_ops.asset_guards.len()>=ASSET_GUARD_MAX{return Report::Waiting;}
        self.ground_ops.asset_guard_cooldown.retain(|_,until|f.now<*until);
        let mobile=frame.actors.iter().filter(|a|a.controllable&&a.guardable()
            &&f.auth.permits(a.id,Domain::Forces)&&f.own_types.contains(&(a.id,a.ty))
            &&f.own_handles.contains(&a.id.native)).count();
        let committed=frame.actors.iter().filter(|a|self.l2.holder(&Resource::Actor(a.id)).is_some()).count();
        let under_attack=frame.asset_sites.iter().any(|s|s.threatened);
        let reserve=crate::ra2::l0::policy::orders_policy::defence_mobile_reserve(
            mobile,front.contacts.len(),committed,under_attack);
        if mobile<=reserve{return Report::Waiting;}
        let mut sites:Vec<AssetSite>=frame.asset_sites.iter().copied()
            .filter(|s|s.threatened&&s.hp>0&&f.own_types.contains(&(s.id,s.ty))
                &&f.own_handles.contains(&s.id.native)).collect();
        if sites.is_empty(){return Report::Waiting;}
        sites.sort_by_key(|s|(match s.kind{AssetKind::Core=>0,AssetKind::Captured=>1,AssetKind::Home=>2},s.hp,s.id));
        let mut candidates:Vec<(u8,u16,std::cmp::Reverse<u16>,ActorId,AssetKind,AssetSite,Actor)>=Vec::new();
        for site in sites{
            let existing=self.ground_ops.asset_guards.values().filter(|l|l.site==site.id).count();
            if existing>=2{continue;}
            let radius=match site.kind{AssetKind::Captured=>ASSET_GUARD_CAPTURED_RADIUS,_=>ASSET_GUARD_CORE_RADIUS};
            let priority=match site.kind{AssetKind::Core=>0u8,AssetKind::Captured=>1,_=>2};
            for a in frame.actors.iter().copied(){
                if self.ground_ops.asset_guards.contains_key(&a.id)||self.ground_ops.asset_guard_cooldown.contains_key(&a.id)
                    ||self.ground_ops.evades.contains_key(&a.id)||self.ground_ops.evade_cooldown.contains_key(&a.id)
                    ||self.ground_ops.bunkers.pending(a.id).is_some()
                    ||self.l2.holder(&Resource::Actor(a.id)).is_some()||self.specialist_blocked().contains(&a.id.native)
                    ||!f.auth.permits(a.id,Domain::Forces)
                    ||!f.own_types.contains(&(a.id,a.ty))||!f.own_handles.contains(&a.id.native)
                    ||!a.controllable||!a.guardable()||!a.stationary()||a.target!=0||a.destination!=0
                    ||a.mission!=Intent::Sleep||!a.quiet
                    ||frame.strikes.iter().any(|z|z.covers(a.at))
                    ||frame.ballistic.iter().any(|p|p.actor==a.id&&(p.covered||p.unknown||p.partial||p.timing_unknown||p.deployed))
                {continue;}
                let d=dist(a.at.xy,site.at.xy);
                if d>radius{continue;}
                candidates.push((priority,d,std::cmp::Reverse(a.hp),a.id,site.kind,site,a));
            }
        }
        candidates.sort_by_key(|c|(c.0,c.1,c.2,c.3));
        for (_,_,_,_,kind,site,a) in candidates{
            let order=Order::GuardGround{ty:a.ty,at:a.at.cell,before:a.mission,
                target:a.target,destination:a.destination};
            let spec=TaskSpec{actor:a.id,domain:Domain::Forces,goal:order,
                claims:vec![],deadline:f.now.saturating_add(ASSET_GUARD_HOLD_TICKS),no_progress_limit:120};
            match self.w15_collect_new_task(f,passes::FRONT_POSE,spec,&std::collections::BTreeSet::new(),
                DomainCollectOptions::default(),Box::new(AssetGuardIntent{actor:a.id,ty:a.ty,at:a.at,
                    site:site.id,site_ty:site.ty,kind})){
                DomainCollectResult::Collected(_)=>{return Report::Waiting;}
                DomainCollectResult::Deferred=>return Report::Waiting,
                DomainCollectResult::Rejected=>{
                    self.ground_ops.asset_guard_cooldown.insert(a.id,f.now.saturating_add(90));
                    return Report::Waiting;
                }
            }
        }
        Report::Waiting
    }
    /// F16 visible wall-breach planner wiring: legal Host plan -> W15
    /// ForceAttackCell collect/commit. No direct submit_order/l2.assign here.
    pub(super) fn start_wall_breach(&mut self,f:&HostSnapshot,frame:&Frame,
        _sink:&mut impl CommandSink<Order>)->Report{
        if !f.autonomous||f.stamp.tick!=f.now||f.own_pages==0||frame.at!=f.now||!frame.scene{return Report::Waiting;}
        let plans=self.ground_ops.wall_breach.plans(f.now,frame);
        if plans.is_empty(){return Report::Waiting;}
        for plan in plans{
            if !f.auth.permits(plan.actor,Domain::Forces)
                ||!f.own_types.contains(&(plan.actor,plan.ty))
                ||!f.own_handles.contains(&plan.actor.native)
                ||self.ground_ops.wall_jobs.contains_key(&plan.actor)
                ||self.l2.holder(&Resource::Actor(plan.actor)).is_some()
                ||self.specialist_blocked().contains(&plan.actor.native){continue;}
            let order=Order::ForceAttackCell{ty:plan.ty,at:plan.at.cell,cell:plan.wall.cell};
            let spec=TaskSpec{actor:plan.actor,domain:Domain::Forces,goal:order,claims:vec![],
                deadline:f.now.saturating_add(600),no_progress_limit:120};
            match self.w15_collect_new_task(f,passes::FRONT_POSE,spec,&std::collections::BTreeSet::new(),
                DomainCollectOptions::default(),Box::new(WallIntent{plan})){
                DomainCollectResult::Collected(_)=>{return Report::Waiting;}
                DomainCollectResult::Deferred|DomainCollectResult::Rejected=>continue,
            }
        }
        Report::Waiting
    }
    /// F18 clear-the-ring planner wiring: complete legal Host facts -> W15
    /// FortificationMove collect/commit at the outward post. Incomplete or
    /// unknown facts never plan and never clear pending owner state.
    pub(super) fn start_ring_clear(&mut self,f:&HostSnapshot,frame:&Frame,
        _sink:&mut impl CommandSink<Order>)->Report{
        if !f.autonomous||f.stamp.tick!=f.now||f.own_pages==0||frame.at!=f.now||!frame.scene{return Report::Waiting;}
        let Some(facts)=frame.ring_clear.as_ref().filter(|facts|facts.complete&&facts.forces_enabled&&!facts.emergency)
            else{return Report::Waiting;};
        let Some(plan)=self.ground_ops.ring_clear.plan(f.now,facts)else{return Report::Waiting;};
        let (actor,ty,from,to)=plan;
        if !f.auth.permits(actor,Domain::Forces)
            ||!f.own_types.contains(&(actor,ty))
            ||!f.own_handles.contains(&actor.native)
            ||self.ground_ops.ring_job.is_some()
            ||self.l2.holder(&Resource::Actor(actor)).is_some()
            ||self.specialist_blocked().contains(&actor.native)
            ||!facts.units.iter().any(|u|u.actor==actor&&u.ty==ty&&u.at==from&&u.eligible){
            return Report::Waiting;
        }
        let order=Order::FortificationMove{ty,at:from.cell,cell:to.cell};
        let spec=TaskSpec{actor,domain:Domain::Forces,goal:order,claims:vec![],
            deadline:f.now.saturating_add(600),no_progress_limit:120};
        let _=self.w15_collect_new_task(f,passes::FRONT_POSE,spec,&std::collections::BTreeSet::new(),
            DomainCollectOptions::default(),Box::new(RingClearIntent{plan}));
        Report::Waiting
    }
    /// F11 bunker planner wiring: legal own bunker enter/exit plan -> W15
    /// Order::Bunker collect/commit. Old-Host/Unknown facts plan nothing and
    /// do not clear pending observation state.
    pub(super) fn start_bunker(&mut self,f:&HostSnapshot,_sink:&mut impl CommandSink<Order>)->Report{
        if !f.autonomous||f.stamp.tick!=f.now||f.own_pages==0{return Report::Waiting;}
        let Some(frame)=f.aux_production.ground_ops.as_ref().filter(|g|g.at==f.now&&g.scene)else{return Report::Waiting;};
        if frame.bunkers.is_empty(){return Report::Waiting;}
        let mobile=frame.actors.iter().filter(|a|a.controllable&&a.guardable()&&f.own_types.contains(&(a.id,a.ty))).count();
        let committed=frame.actors.iter().filter(|a|self.l2.holder(&Resource::Actor(a.id)).is_some()).count();
        let reserve=crate::ra2::l0::policy::orders_policy::defence_mobile_reserve(mobile,0,committed,false);
        let plans=self.ground_ops.bunkers.plans(f.now,frame,mobile,reserve);
        for plan in plans{
            if !f.auth.permits(plan.actor,Domain::Forces)
                ||!f.own_types.contains(&(plan.actor,plan.ty))
                ||!f.own_handles.contains(&plan.actor.native)
                ||self.ground_ops.bunker_jobs.contains_key(&plan.actor)
                ||self.l2.holder(&Resource::Actor(plan.actor)).is_some()
                ||self.specialist_blocked().contains(&plan.actor.native){continue;}
            let exit=plan.action==BunkerActionKind::Exit;
            let order=Order::Bunker{ty:plan.ty,at:plan.at.cell,site:plan.site.id.native,exit};
            let spec=TaskSpec{actor:plan.actor,domain:Domain::Forces,goal:order,claims:vec![],
                deadline:f.now.saturating_add(600),no_progress_limit:120};
            match self.w15_collect_new_task(f,passes::FRONT_POSE,spec,&std::collections::BTreeSet::new(),
                DomainCollectOptions::default(),Box::new(BunkerIntent{plan})){
                DomainCollectResult::Collected(_)=>{return Report::Waiting;}
                DomainCollectResult::Deferred|DomainCollectResult::Rejected=>continue,
            }
        }
        Report::Waiting
    }
    fn ground_ops_job_live(&self,actor:ActorId,task:TaskId)->bool{
        self.l2.task(task).is_some_and(|t|t.state.active()&&t.spec.actor==actor&&t.spec.domain==Domain::Forces)
            &&self.l2.holder(&Resource::Actor(actor))==Some(task)
    }
    /// Settle L2 jobs only after the owner state observed current Host facts:
    /// success releases via evidence/cancel; state-cleared failures/revocation
    /// cancel; a vanished L2 task fails the pending plan instead of leaving it
    /// stuck forever.
    fn settle_ground_ops_jobs(&mut self,f:&HostSnapshot,frame:&Frame){
        let bunker_jobs:Vec<(ActorId,(BunkerPlan,TaskId))>=self.ground_ops.bunker_jobs.iter().map(|(&a,&j)|(a,j)).collect();
        for (actor,(plan,task)) in bunker_jobs{
            if !self.ground_ops_job_live(actor,task){
                if self.ground_ops.bunkers.pending(actor).is_some(){self.ground_ops.bunkers.record_failed(plan,f.now);}
                self.ground_ops.bunker_jobs.remove(&actor);continue;
            }
            if self.ground_ops.bunkers.pending(actor).is_some(){continue;}
            let owned=f.auth.permits(actor,Domain::Forces)
                &&f.own_types.contains(&(actor,plan.ty))&&f.own_handles.contains(&actor.native);
            let row=frame.bunkers.iter().find(|b|b.id==actor&&b.ty==plan.ty);
            let success=owned&&match plan.action{
                BunkerActionKind::Enter=>row.and_then(|b|b.installed).is_some_and(|s|s.id==plan.site.id),
                BunkerActionKind::Exit=>row.is_some_and(|b|b.installed.is_none()),
            };
            if success{
                self.l2.observe(task,Evidence::Satisfied,f.now);
                if self.l2.task(task).is_some_and(|t|t.state.active()){self.l2.cancel(task);}
            }else{self.l2.cancel(task);}
            self.ground_ops.bunker_jobs.remove(&actor);
        }
        let wall_jobs:Vec<(ActorId,(WallBreachPlan,TaskId))>=self.ground_ops.wall_jobs.iter().map(|(&a,&j)|(a,j)).collect();
        for (actor,(plan,task)) in wall_jobs{
            if !self.ground_ops_job_live(actor,task){
                if self.ground_ops.wall_breach.pending(actor).is_some(){self.ground_ops.wall_breach.record_failed(plan,f.now);}
                self.ground_ops.wall_jobs.remove(&actor);continue;
            }
            if self.ground_ops.wall_breach.pending(actor).is_some(){continue;}
            // Checked empty/target loss/revocation is not proof this shooter breached: cancel.
            self.l2.cancel(task);
            self.ground_ops.wall_jobs.remove(&actor);
        }
        if let Some((plan,task))=self.ground_ops.ring_job{
            let actor=plan.0;
            if !self.ground_ops_job_live(actor,task){
                if self.ground_ops.ring_clear.pending_plan().is_some(){self.ground_ops.ring_clear.record_failed(f.now);}
                self.ground_ops.ring_job=None;
            }else if self.ground_ops.ring_clear.pending_plan().is_none(){
                let at_drop=frame.ring_clear.as_ref().is_some_and(|facts|facts.units.iter()
                    .any(|u|u.actor==plan.0&&u.ty==plan.1&&u.at==plan.3));
                if at_drop{
                    self.l2.observe(task,Evidence::Satisfied,f.now);
                    if self.l2.task(task).is_some_and(|t|t.state.active()){self.l2.cancel(task);}
                }else{self.l2.cancel(task);}
                self.ground_ops.ring_job=None;
            }
        }
    }
    pub(super) fn observe_poses(&mut self,f:&HostSnapshot)->bool{
        let current=f.aux_production.ground_ops.as_ref().filter(|g|g.at==f.now&&f.stamp.tick==f.now&&f.own_pages>0);
        let mut observed=self.observe_evades(f,current);
        let Some(frame)=current else{
            self.ground_ops.quiet.retain(|_,(_,_,_,last)|f.now>=*last&&f.now-*last<=150);return observed;
        };
        self.ground_ops.cooldown.retain(|_,until|f.now<*until);
        if frame.scene{
            self.observe_asset_guards(f,frame);
            self.ground_ops.bunkers.observe(f.now,&frame.bunkers,|id|f.auth.permits(id,Domain::Forces));
            self.ground_ops.wall_breach.observe(f.now,&frame.wall_breach,frame.wall_breach_checked,|id|f.auth.permits(id,Domain::Forces));
            self.ground_ops.ring_clear.observe(f.now,frame.ring_clear.as_ref());
            self.settle_ground_ops_jobs(f,frame);
        }
        if frame.scene{
        let old=std::mem::take(&mut self.ground_ops.quiet);
        for a in &frame.actors{
            if !a.quiet||!a.pose_capable||!a.deployed||!a.idle()||!a.controllable
                ||!f.auth.permits(a.id,Domain::Forces)||!f.own_types.contains(&(a.id,a.ty)){continue;}
            let since=old.get(&a.id).filter(|(ty,at,_,last)|*ty==a.ty&&*at==a.at&&f.now>=*last&&f.now-*last<=150)
                .map_or(f.now,|(_,_,since,_)|*since);
            self.ground_ops.quiet.insert(a.id,(a.ty,a.at,since,f.now));
        }
        }else{self.ground_ops.quiet.retain(|_,(_,_,_,last)|f.now>=*last&&f.now-*last<=150);}
        let mut done=vec![];
        for (&raw,p) in &self.recovered.poses{
            let scope=CommandScope::InfantryPose(raw);
            let order=Order::InfantryPose{q:p.q};
            if !f.complete_after(p.sent)||!self.gateway.pending_attempt(scope)
                .is_some_and(|a|a.task==p.task&&a.action==order&&a.tick==p.sent){continue;}
            // Native Unload is a transition; Deployed alone is not stable.
            let witness=frame.actors.iter().find(|a|a.id.native==raw&&a.ty==p.q.ty
                &&(p.detached||a.id==p.q.actor)&&a.at==p.q.at&&a.pose_capable
                &&a.deployed==p.q.desired()&&a.stable_pose()
                &&f.own_types.contains(&(a.id,a.ty))&&f.own_handles.contains(&raw));
            if let Some(a)=witness&&self.gateway.effect_checked_observed(scope,p.task,p.revision,p.q.actor,&order,f.now,f.now){
                if !p.detached&&p.q.actor.session==self.session{
                    self.l2.observe(p.task,Evidence::Satisfied,f.now);self.l2.cancel(p.task);
                }
                self.ground_ops.cooldown.insert(a.id,f.now.saturating_add(180));
                self.ground_ops.quiet.remove(&a.id);done.push(raw);observed=true;
            }else if f.now.saturating_sub(p.sent)>=600{
                // F4: retire the shared timeout scope and release the pose
                // record/task; a bare time_out left unresolved scope and a
                // permanent recovered.poses entry blocking this actor (and
                // filling the 8-pose cap) forever. Late receipts stay
                // isolated in the archive by retire_timeout; no blind toggle.
                self.gateway.retire_timeout(scope);
                if !p.detached{self.l2.cancel(p.task);}
                done.push(raw);observed=true;
            }
        }
        for raw in done{self.recovered.poses.remove(&raw);}
        observed
    }
    /// Highest-priority safety slice: review current complete public danger/
    /// ballistic evidence and submit actor-local EvadeGround before any
    /// economic/force pass can commit a weaker same-frame conflict. Full
    /// collect-then-resolve remains open; this preserves the safety rank-0
    /// evacuation that a committed ordinary order must never veto.
    pub(super) fn start_safety_evade(&mut self,f:&HostSnapshot,sink:&mut impl CommandSink<Order>)->Report{
        if !f.autonomous||f.stamp.tick!=f.now||f.own_pages==0{return Report::Waiting;}
        let Some(frame)=f.aux_production.ground_ops.as_ref().filter(|g|g.at==f.now&&g.scene)else{return Report::Waiting;};
        if frame.hazards_unknown{return Report::Waiting;}
        let Some(front)=f.front.as_ref()else{return Report::Waiting;};
        if frame.danger.iter().any(|d|d.choose(|_|true).is_some()){return Report::Waiting;}
        if frame.strikes_checked&&!frame.strikes_complete{return Report::Waiting;}
        if frame.ballistic.iter().any(|p|p.covered||p.unknown){
            return self.start_evade(f,frame,front,sink);
        }
        Report::Waiting
    }
    pub(super) fn start_pose(&mut self,f:&HostSnapshot,sink:&mut impl CommandSink<Order>)->Report{
        if !f.autonomous||f.stamp.tick!=f.now||f.own_pages==0{return Report::Waiting;}
        let Some(frame)=f.aux_production.ground_ops.as_ref().filter(|g|g.at==f.now&&g.scene)else{return Report::Waiting;};
        if frame.hazards_unknown{return Report::Waiting;}
        let Some(front)=f.front.as_ref()else{return Report::Waiting;};
        // A positive immediately escapable special hazard precedes routine pose.
        if frame.danger.iter().any(|d|d.choose(|_|true).is_some()){return Report::Waiting;}
        // Unreviewed/incomplete public superweapon warning evidence is
        // Unknown, never safe: never speculate a pose or step while the
        // bounded visible warning scan is incomplete. Only an explicit
        // complete/no-warning review proceeds to normal ballistic review.
        if frame.strikes_checked&&!frame.strikes_complete{return Report::Waiting;}
        // SAFETY_EVADE pass already collected any projectile evacuation this frame; avoid duplicate collect here.
        if self.recovered.poses.len()>=8{return Report::Waiting;}
        let unsafe_actors:std::collections::BTreeSet<ActorId>=frame.ballistic.iter()
            .filter(|p|p.covered||p.unknown||p.partial||p.timing_unknown||p.deployed).map(|p|p.actor).collect();
        for a in frame.actors.iter().copied(){
            if unsafe_actors.contains(&a.id){continue;}
            if frame.strikes.iter().any(|z|z.covers(a.at)){continue;}

            if self.ground_ops.evades.contains_key(&a.id)||self.ground_ops.evade_cooldown.contains_key(&a.id){continue;}
            if !a.pose_capable||!a.idle()||!a.controllable||!f.auth.permits(a.id,Domain::Forces)
                ||!f.own_types.contains(&(a.id,a.ty))||!f.own_handles.contains(&a.id.native)
                ||self.ground_ops.cooldown.contains_key(&a.id)||self.gateway.pending(CommandScope::InfantryPose(a.id.native))
                ||self.l2.holder(&Resource::Actor(a.id)).is_some()||self.specialist_blocked().contains(&a.id.native){continue;}
            if a.deployed&&!self.ground_ops.quiet.get(&a.id).is_some_and(|(_,_,since,last)|*last==f.now&&f.now.saturating_sub(*since)>=180){continue;}
            let q=PoseQuote{tick:f.now,actor:a.id,ty:a.ty,at:a.at,before:a.deployed,target:if a.deployed{None}else{a.deploy_target}};
            if !q.consistent(a)||q.target.is_some_and(|v|!front.contacts.contains(&v.contact)||v.ty!=v.contact.ty)
                ||!q.desired()&&(!front.complete||front.contacts.iter().any(|c|dist(a.at.xy,c.xy)<=12)){continue;}
            let order=Order::InfantryPose{q};
            let spec=TaskSpec{actor:a.id,domain:Domain::Forces,goal:order,claims:vec![],
                deadline:f.now.saturating_add(600),no_progress_limit:600};
            match self.w15_collect_new_task(f,passes::FRONT_POSE,spec,&std::collections::BTreeSet::new(),
                DomainCollectOptions::default(),Box::new(PoseIntent{q})){
                DomainCollectResult::Collected(_)=>{return Report::Waiting;}
                DomainCollectResult::Deferred=>break,
                DomainCollectResult::Rejected=>{
                    self.ground_ops.cooldown.insert(a.id,f.now.saturating_add(90));break;
                }
            }
        }
        // Guard field-heal runs after routine pose and before later combat/
        // respond passes; empty/unsupported projection keeps this Waiting.
        if self.start_guard_heal(f,sink)==Report::Submitted{return Report::Submitted;}
        if self.start_asset_guard(f,frame,front,sink)==Report::Submitted{return Report::Submitted;}
        let _=self.start_bunker(f,sink);
        let _=self.start_wall_breach(f,frame,sink);
        let _=self.start_ring_clear(f,frame,sink);
        Report::Waiting
    }
    /// DR-12H-03 Guard field-heal submission slice. Near-patient healers
    /// either already run native Guard (their native Guard scan heals; no
    /// repeated command) or receive the existing admitted GuardGround order
    /// when the Host proves quiet/guardable state. GuardAt approach posts, the
    /// L0 FieldHeal projection wiring and effect confirmation remain exact HOOKs
    /// (see 12H-HOOKS SIXTEENTH-2); without projected facts this returns
    /// Waiting and never treats raw negative damage as repair.
    pub(super) fn start_guard_heal(&mut self,f:&HostSnapshot,sink:&mut impl CommandSink<Order>)->Report{
        if !f.autonomous||f.stamp.tick!=f.now||f.own_pages==0{return Report::Waiting;}
        let Some(frame)=f.aux_production.ground_ops.as_ref().filter(|g|g.at==f.now&&g.scene)else{return Report::Waiting;};
        if frame.hazards_unknown||frame.guard_heal.is_empty(){return Report::Waiting;}
        if frame.strikes_checked&&!frame.strikes_complete{return Report::Waiting;}
        self.ground_ops.guard_heal.retain_active(f.now);
        let _=self.ground_ops.guard_heal.observe_frame(&frame.guard_heal);
        let plans=plan_guard_heals(f.now,frame,&self.ground_ops.guard_heal);
        for plan in plans{
            let Some(healer)=frame.guard_heal.iter().find(|a|a.actor==plan.healer)else{continue;};
            let Some(patient)=frame.guard_heal.iter().find(|a|a.actor==plan.patient)else{continue;};
            let Some(row)=frame.actor(healer.actor,healer.ty)else{continue;};
            if !healer.own||!healer.controllable||!f.auth.permits(healer.actor,Domain::Forces)
                ||!f.own_types.contains(&(healer.actor,healer.ty))||!f.own_handles.contains(&healer.actor.native){continue;}
            if !patient.own||!f.own_types.contains(&(patient.actor,patient.ty))
                ||!f.own_handles.contains(&patient.actor.native){continue;}
            // Any current public strike/hazard coverage or unresolved ballistic
            // danger blocks a new Guard-heal command; safety evacuation owns
            // danger response rather than this routine heal pass.
            if frame.strikes.iter().any(|z|z.covers(healer.at)||z.covers(patient.at)){continue;}
            if frame.ballistic.iter().any(|p|(p.actor==healer.actor||p.actor==patient.actor)
                &&(p.covered||p.unknown||p.partial||p.timing_unknown||p.deployed)){continue;}
            if !row.quiet{continue;}
            if row.mission==Intent::Guard{
                // Native Guard scanning already owns the heal; record the
                // issued hold so the planner does not re-issue every frame.
                self.ground_ops.guard_heal.issued(plan);
                continue;
            }
            match plan.action{
                GuardHealAction::Guard=>{
                    if !row.guardable()||self.l2.holder(&Resource::Actor(healer.actor)).is_some()
                        ||self.specialist_blocked().contains(&healer.actor.native){continue;}
                    let order=Order::GuardGround{ty:healer.ty,at:row.at.cell,before:row.mission,
                        target:row.target,destination:row.destination};
                    let hold=plan.hold_until.saturating_sub(f.now).max(FIELD_HEAL_HOLD_NEAR);
                    let spec=TaskSpec{actor:healer.actor,domain:Domain::Forces,goal:order,
                        claims:vec![],deadline:f.now.saturating_add(hold),no_progress_limit:120};
                    match self.w15_collect_new_task(f,passes::FRONT_POSE,spec,&std::collections::BTreeSet::new(),
                        DomainCollectOptions::default(),Box::new(GuardHealIntent{plan})){
                        DomainCollectResult::Collected(_)=>{return Report::Waiting;}
                        DomainCollectResult::Deferred|DomainCollectResult::Rejected=>{
                            self.ground_ops.guard_heal.after.insert(healer.actor,f.now.saturating_add(60));
                        }
                    }
                }
                GuardHealAction::GuardAt(_)=>{
                    // Approach requires the native GuardAt cell-target/Move
                    // order seam; never emit a GuardGround at the wrong cell.
                    self.ground_ops.guard_heal.after.insert(healer.actor,f.now.saturating_add(60));
                }
            }
        }
        Report::Waiting
    }
    fn start_evade(&mut self,f:&HostSnapshot,frame:&Frame,front:&super::front::Front,_sink:&mut impl CommandSink<Order>)->Report{
        for plan in frame.ballistic.iter(){
            if frame.projectile_catalog_complete.is_some()&&!frame.ballistics_resolved_for(plan.actor,plan.ty){continue;}
            if !plan.covered||plan.unknown||plan.partial||plan.timing_unknown||plan.deployed||plan.timely==Some(false){continue;}
            let Some(post)=plan.move_to else{continue;};
            let Some(a)=frame.actor(plan.actor,plan.ty)else{continue;};
            if a.at!=plan.at||!a.controllable||a.deployed{continue;}
            // A publicly warned strike has no timing forecast here: hold
            // the actor and never choose a post inside any warned zone.
            if frame.strikes.iter().any(|z|z.covers(a.at)||z.covers(post)){continue;}
            if self.ground_ops.evades.contains_key(&a.id)
||self.ground_ops.evade_cooldown.contains_key(&a.id){continue;}
            if !f.own_types.contains(&(a.id,a.ty))||!f.own_handles.contains(&a.id.native)
                ||!f.auth.permits(a.id,Domain::Forces){continue;}
            if self.recovered.poses.values().any(|p|p.q.actor==a.id)||self.specialist_blocked().contains(&a.id.native){continue;}
            if self.l2.holder(&Resource::Actor(a.id)).is_some(){continue;}
            if self.l2.holder(&Resource::Shared(format!("combat.post:{}",post.cell.0))).is_some(){continue;}
            if front.units.iter().any(|o|o.id!=a.id&&o.cell==post.cell){continue;}
            if front.bases.contains(&post.xy)||f.assets.iter().any(|o|o.cell==post.cell){continue;}
            let order=Order::EvadeGround{ty:a.ty,at:a.at.cell,source:projectile_source(),post};
            let claims=vec![Resource::Shared(format!("combat.post:{}",post.cell.0))];
            let spec=TaskSpec{actor:a.id,domain:Domain::Forces,goal:order,claims,
                deadline:f.now.saturating_add(EVADE_DEADLINE),no_progress_limit:120};
            let result=self.w15_collect_safety_new(f,passes::SAFETY_EVADE,spec,
                &std::collections::BTreeSet::new(),DomainCollectOptions::default(),
                Box::new(EvadeIntent{actor:a.id,ty:a.ty,post}));
            match result{
                DomainCollectResult::Collected(_)=>{return Report::Waiting;}
                DomainCollectResult::Deferred|DomainCollectResult::Rejected=>{
                    self.ground_ops.evade_cooldown.insert(a.id,f.now.saturating_add(EVADE_RETRY));
                    return Report::Waiting;
                }
            }
        }
        Report::Waiting
    }
}

// ---------------------------------------------------------------------------
// DR-12H-03 Guard field-repair interface (L0 Repair/Healing semantics boundary).
//
// Native repair IFV `advanced::repair_ifvs` never edits health. It selects a
// safe, stationary wounded own Infantry/Vehicle and asks the healer to enter
// native Guard nearby; the native Guard scan fires the healer's repair weapon.
// DR-12H-03 requires explicit L0 Repair/Healing semantics: raw negative
// `Damage=` alone is NOT repair. This module consumes Specialist's landed
// `field_healer_unit` / `field_heal_match` (WeaponRole::Healing + armor/AG/
// weapon facts) directly and owns only the ground_ops Guard health/abort/
// recovery state and planning/submission interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardUnitClass { Infantry, Vehicle, Other }

#[derive(Clone, Debug)]
pub struct GuardHealActor {
    pub actor: ActorId, pub ty: i64, pub at: Post,
    /// Current own health permille; None is explicit Unknown (never wounded).
    pub hp: Option<u16>,
    pub class: GuardUnitClass, pub own: bool, pub controllable: bool,
    pub in_service: bool, pub inside_transport: bool, pub repair_service: bool,
    pub spawned: bool, pub speed: i32, pub elite: bool,
    pub has_attack_target: bool, pub has_destination: bool,
    /// Safety reserve or idle condition used by native repair_ifvs patient filter.
    pub reserved: bool,
    /// False while field/guard retry/after hold blocks a new attempt.
    pub retry_ready: bool,
    /// Positive Host-safe leg evidence (or equivalent L0 route) for patient.
    pub safe_leg: bool,
    /// Visible enemy within 6 cells that can hurt this patient; unknown stays true.
    pub enemy_can_hurt_near: bool,
    /// Observed active weapon slots projected by Specialist L0/aux_production;
    /// each contains explicit WeaponRole and target-armor compatibility facts.
    pub weapons: Vec<FieldHealFacts>,
    /// Host projection from `aux_production::field_healer_status`; None means
    /// derive from `weapons` via L0 `field_healer_unit` (pure module tests).
    pub healer_status: Option<FieldHealerStatus>,
    /// Host pair projection: for each own patient target, Host evaluated the
    /// carrier's current observed healing weapon via L0 `field_heal_match` /
    /// `aux_production::field_heal_weapon` (target class/armor/range/AG).
    /// Some(vec![]) is a positively evaluated no-compatible-target answer;
    /// None derives compatibility from `weapons` via L0 `field_heal_match`.
    pub heal_targets: Option<Vec<ActorId>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardHealthClass { Healthy, Wounded, Dead, Unknown }
pub fn guard_health_class(hp: Option<u16>) -> GuardHealthClass {
    match hp {
        Some(0) => GuardHealthClass::Dead,
        Some(1..=949) => GuardHealthClass::Wounded,
        Some(950..=1000) => GuardHealthClass::Healthy,
        Some(_) => GuardHealthClass::Unknown,
        None => GuardHealthClass::Unknown,
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardHealProgress { Healed, Unchanged, Damaged, Unknown }
/// Observation only; a native Guard shot/actual HP rise owns effect, never this
/// function. None health is Unknown and is never treated as healed/damaged.
pub fn guard_heal_progress(previous: Option<u16>, current: Option<u16>) -> GuardHealProgress {
    match (previous, current) {
        (Some(a), Some(b)) if b > a => GuardHealProgress::Healed,
        (Some(a), Some(b)) if b < a => GuardHealProgress::Damaged,
        (Some(_), Some(_)) => GuardHealProgress::Unchanged,
        _ => GuardHealProgress::Unknown,
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardHealAbortReason {
    WrongOwner, Dead, Recovered, UnknownHealth, InService, Unsafe, RetryHold, Incompatible,
}
pub fn guard_field_healer(actor: &GuardHealActor) -> bool {
    if !actor.own || actor.inside_transport || actor.repair_service { return false; }
    if let Some(status) = actor.healer_status {
        return status == FieldHealerStatus::Eligible;
    }
    let class = match actor.class {
        GuardUnitClass::Infantry => HealTargetClass::Infantry,
        GuardUnitClass::Vehicle => HealTargetClass::Vehicle,
        GuardUnitClass::Other => HealTargetClass::Other,
    };
    let units: Vec<FieldHealerWeaponFacts> = actor.weapons.iter().map(|w| FieldHealerWeaponFacts {
        damage: w.damage, never_use: w.never_use }).collect();
    // L0 native field-healer unit gate (no positive non-NeverUse gun; at least
    // one negative-damage active weapon) plus explicit L0 WeaponRole::Healing
    // so raw negative damage without Repair/Healing classification never acts.
    field_healer_unit(Some(class), Some(actor.spawned), Some(actor.speed), &units)
        == FieldHealerStatus::Eligible
        && actor.weapons.iter().any(|w| w.role == Some(WeaponRole::Healing)
            && w.damage.is_some_and(|d| d < 0) && w.never_use == Some(false))
}
pub fn guard_heal_compatible(healer: &GuardHealActor, patient: &GuardHealActor) -> bool {
    let target_class = match patient.class {
        GuardUnitClass::Infantry => HealTargetClass::Infantry,
        GuardUnitClass::Vehicle => HealTargetClass::Vehicle,
        GuardUnitClass::Other => HealTargetClass::Other,
    };
    healer.actor != patient.actor && healer.own && patient.own
        && matches!(patient.class, GuardUnitClass::Infantry | GuardUnitClass::Vehicle)
        && match &healer.heal_targets {
            Some(targets) => targets.contains(&patient.actor),
            None => healer.weapons.iter().any(|w|
                matches!(field_heal_match(w, target_class), FieldHealMatch::Healing(_))),
        }
}
/// Abort/evacuation gate before and during a Guard heal cycle. `None` means the
/// healer/patient pair remains eligible; any reason means stop issuing/keep no
/// unverified heal and let the normal safety evacuation/recovery paths run.
pub fn guard_heal_abort_reason(healer: &GuardHealActor, patient: &GuardHealActor) -> Option<GuardHealAbortReason> {
    if !healer.own || !patient.own { return Some(GuardHealAbortReason::WrongOwner); }
    if healer.actor == patient.actor { return Some(GuardHealAbortReason::Incompatible); }
    match patient.hp {
        None => return Some(GuardHealAbortReason::UnknownHealth),
        Some(0) => return Some(GuardHealAbortReason::Dead),
        Some(hp) if hp >= FIELD_HEAL_PATIENT_HIGH => return Some(GuardHealAbortReason::Recovered),
        Some(_) => {}
    }
    if !healer.controllable || healer.in_service || healer.inside_transport || healer.repair_service
        || !patient.controllable || patient.in_service || patient.inside_transport || patient.repair_service
    { return Some(GuardHealAbortReason::InService); }
    if patient.enemy_can_hurt_near || !patient.safe_leg
        || healer.enemy_can_hurt_near || !healer.safe_leg {
        return Some(GuardHealAbortReason::Unsafe);
    }
    if !healer.retry_ready || !patient.retry_ready { return Some(GuardHealAbortReason::RetryHold); }
    if !guard_field_healer(healer) || !guard_heal_compatible(healer, patient) {
        return Some(GuardHealAbortReason::Incompatible);
    }
    None
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuardHealPost {
    pub cell: Post,
    pub in_playfield: bool, pub walkable: bool, pub reachable_from_healer: bool,
    pub safe: bool,
    /// Number of other own units within one cell of this candidate post.
    pub occupied: u16,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardHealAction { Guard, GuardAt(Post) }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuardHealPlan {
    pub healer: ActorId, pub patient: ActorId, pub patient_ty: i64,
    pub action: GuardHealAction, pub hold_until: Tick,
}
pub const FIELD_HEAL_INTERVAL: Tick = 15;
pub const FIELD_HEAL_SCAN_RADIUS: u16 = 28;
pub const FIELD_HEAL_NEAR_RADIUS: u16 = 2;
pub const FIELD_HEAL_HOLD_NEAR: Tick = 120;
pub const FIELD_HEAL_HOLD_FAR: Tick = 180;
pub const FIELD_HEAL_PATIENT_HIGH: u16 = 950;

fn heal_dist_sq(a: Post, b: Post) -> i64 {
    let dx = i64::from(a.xy.0.abs_diff(b.xy.0));
    let dy = i64::from(a.xy.1.abs_diff(b.xy.1));
    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
}
/// Pure selection matching native repair_ifvs at the L0/Host fact boundary.
/// `posts` are Host/L0-vetted cells adjacent to the patient; only known
/// in-playfield/walkable/reachable/safe posts participate. Unknown/missing
/// facts exclude a candidate; no health is edited and no completion is claimed.
pub fn plan_guard_heal(tick: Tick, healer: &GuardHealActor,
    patients: &[GuardHealActor], posts: &[GuardHealPost]) -> Option<GuardHealPlan>
{
    plan_guard_heal_for(tick, healer, patients, posts, &std::collections::BTreeSet::new())
}
fn plan_guard_heal_for(tick: Tick, healer: &GuardHealActor,
    patients: &[GuardHealActor], posts: &[GuardHealPost],
    claimed: &std::collections::BTreeSet<ActorId>) -> Option<GuardHealPlan>
{
    if tick % FIELD_HEAL_INTERVAL != 0 || !guard_field_healer(healer) { return None; }
    let radius_sq = i64::from(FIELD_HEAL_SCAN_RADIUS) * i64::from(FIELD_HEAL_SCAN_RADIUS);
    let near_sq = i64::from(FIELD_HEAL_NEAR_RADIUS) * i64::from(FIELD_HEAL_NEAR_RADIUS);
    let patient = patients.iter()
        .filter(|p| p.actor != healer.actor && p.controllable && !p.in_service
            && !claimed.contains(&p.actor)
            && p.hp.is_some_and(|hp| hp > 0 && hp < FIELD_HEAL_PATIENT_HIGH)
            && !p.inside_transport && !p.repair_service
            && heal_dist_sq(healer.at, p.at) <= radius_sq
            && guard_heal_abort_reason(healer, p).is_none()
            && (p.reserved || (!p.has_attack_target && !p.has_destination)))
        .min_by_key(|p| (!p.elite, p.hp.unwrap_or(FIELD_HEAL_PATIENT_HIGH),
            heal_dist_sq(healer.at, p.at), p.actor))?;
    let dist_sq = heal_dist_sq(healer.at, patient.at);
    let (action, hold_until) = if dist_sq <= near_sq {
        (GuardHealAction::Guard, tick.saturating_add(FIELD_HEAL_HOLD_NEAR))
    } else {
        let post = posts.iter().filter(|p| p.in_playfield && p.walkable
            && p.reachable_from_healer && p.safe
            && p.cell.xy.0.abs_diff(patient.at.xy.0) <= 1
            && p.cell.xy.1.abs_diff(patient.at.xy.1) <= 1
            && p.cell != healer.at && p.cell != patient.at)
            .min_by_key(|p| (p.occupied, heal_dist_sq(healer.at, p.cell), p.cell.cell))?;
        (GuardHealAction::GuardAt(post.cell), tick.saturating_add(FIELD_HEAL_HOLD_FAR))
    };
    Some(GuardHealPlan { healer: healer.actor, patient: patient.actor,
        patient_ty: patient.ty, action, hold_until })
}
/// Plan up to three healer/patient assignments from one current ground_ops
/// frame. Each patient is claimed once and each healer contributes at most
/// one plan. `after` respects the native per-healer hold; when Unsafe/Dead/
/// Recovered/Unknown/retry/incompatible facts are present this returns no
/// plan (safety/evacuation remains owned by the normal safety pass).
pub fn plan_guard_heals(tick: Tick, frame: &Frame, after: &GuardHealState) -> Vec<GuardHealPlan> {
    if !frame.scene { return Vec::new(); }
    let mut claimed = std::collections::BTreeSet::new();
    let mut plans = Vec::new();
    for healer in &frame.guard_heal {
        if plans.len() >= 3 { break; }
        if !after.available(healer.actor, tick) || claimed.contains(&healer.actor) { continue; }
        let Some(plan) = plan_guard_heal_for(tick, healer, &frame.guard_heal,
            &frame.guard_heal_posts, &claimed) else { continue; };
        claimed.insert(plan.patient);
        plans.push(plan);
    }
    plans
}
#[derive(Clone, Debug, Default)]
pub struct GuardHealState {
    /// Per-healer after-hold (native repair_ifv_after). Expiry is time-based;
    /// removal never implies healing success.
    pub after: BTreeMap<ActorId, Tick>,
    /// Current healer -> patient assignment for health-progress observation.
    pub assignments: BTreeMap<ActorId, ActorId>,
    /// Last known own health permille for assigned patients.
    pub health: BTreeMap<ActorId, Option<u16>>,
}
impl GuardHealState {
    pub fn retain_active(&mut self, now: Tick) { self.after.retain(|_, until| now < *until); }
    pub fn available(&self, healer: ActorId, now: Tick) -> bool {
        self.after.get(&healer).is_none_or(|until| now >= *until)
    }
    pub fn issued(&mut self, plan: GuardHealPlan) {
        self.after.insert(plan.healer, plan.hold_until);
        self.assignments.insert(plan.healer, plan.patient);
    }
    /// A recovered/dead/unknown patient ends the assignment; cooldown remains
    /// governed by the issued hold and is never converted into a heal receipt.
    pub fn observe_health(&mut self, healer: ActorId, previous: Option<u16>, current: Option<u16>)
        -> GuardHealProgress
    {
        let progress = guard_heal_progress(previous, current);
        if current == Some(0) || current.is_some_and(|hp| hp >= FIELD_HEAL_PATIENT_HIGH) {
            self.after.remove(&healer);
            if let Some(patient) = self.assignments.remove(&healer) {
                if !self.assignments.values().any(|p| *p == patient) { self.health.remove(&patient); }
            }
        }
        progress
    }
    /// Observe assigned patient health from the current legal guard_heal
    /// projection. A rise is only an observation, never a command receipt;
    /// healthy/dead removes the assignment/hold, while Unknown/missing health
    /// keeps state Unknown and does not manufacture a heal. Returns
    /// `(healer, patient, progress)` for each observed assignment.
    pub fn observe_frame(&mut self, actors: &[GuardHealActor])
        -> Vec<(ActorId, ActorId, GuardHealProgress)>
    {
        let pairs: Vec<(ActorId, ActorId)> = self.assignments.iter().map(|(&h, &p)| (h, p)).collect();
        let mut progress = Vec::new();
        for (healer, patient) in pairs {
            let current = actors.iter().find(|a| a.actor == patient).and_then(|a| a.hp);
            let previous = self.health.get(&patient).copied().flatten();
            let observed = match current {
                Some(hp) => {
                    let p = guard_heal_progress(previous, Some(hp));
                    self.health.insert(patient, Some(hp));
                    p
                }
                None => GuardHealProgress::Unknown,
            };
            let _ = self.observe_health(healer, previous, current);
            if !self.assignments.contains_key(&healer) { self.health.remove(&patient); }
            progress.push((healer, patient, observed));
        }
        progress
    }
}
#[cfg(test)]
mod guard_heal_interface_tests {
    use super::*;
    use crate::core::{Authority, CommandSink, Domain, Fact, snapshot};
    use crate::ra2::runtime::{AuxiliaryLines, Line, Runtime};
    fn id(n: i64) -> ActorId { ActorId { session: 1, native: n, incarnation: 1 } }
    fn post(x: u16, y: u16) -> Post { Post { cell: crate::ra2::CellKey(1 + i64::from(x) + 512 * i64::from(y)), xy: (x, y) } }
    fn weapon(role: Option<WeaponRole>) -> FieldHealFacts {
        FieldHealFacts { role, damage: Some(-50), ambient_damage: Some(0),
            never_use: Some(false), ag: Some(true), armor_multiplier: Some(1.0),
            armor_allows_fire: Some(true), range_leptons: Some(6 * 256),
            minimum_range_leptons: Some(0), burst: Some(1), rof: Some(30) }
    }
    fn actor(n: i64, x: u16, y: u16, hp: Option<u16>) -> GuardHealActor {
        GuardHealActor { actor: id(n), ty: 70, at: post(x, y), hp,
            class: GuardUnitClass::Vehicle, own: true, controllable: true,
            in_service: false, inside_transport: false, repair_service: false,
            spawned: false, speed: 6, elite: false, has_attack_target: false,
            has_destination: false, reserved: false, retry_ready: true,
            safe_leg: true, enemy_can_hurt_near: false,
            weapons: vec![weapon(Some(WeaponRole::Healing))],
            healer_status: None, heal_targets: None }
    }
    fn row(a: &GuardHealActor, mission: Intent, quiet: bool) -> Actor {
        Actor { id: a.actor, ty: a.ty, at: a.at, hp: a.hp.unwrap_or(0), mission,
            target: 0, destination: 0, moving: false, deployed: false,
            controllable: a.controllable, pose_capable: false, deploy_target: None,
            quiet, elite: a.elite, irreplaceable: false }
    }
    fn host(healer: &GuardHealActor, patient: &GuardHealActor, mission: Intent,
        quiet: bool, posts: Vec<GuardHealPost>) -> HostSnapshot {
        let auth = Authority { epoch: 1, allowed: [(healer.actor, Domain::Forces),
            (patient.actor, Domain::Forces)].into_iter().collect() };
        let mut f = HostSnapshot {
            native_production: None,
            stamp: snapshot::SnapshotStamp { tick: 15, revision: 1, host_generation: Fact::Unknown },
            own_handles: vec![healer.actor.native, patient.actor.native],
            own_types: vec![(healer.actor, healer.ty), (patient.actor, patient.ty)],
            auxiliary: AuxiliaryLines::default(), native_land: None,
            defense: Default::default(), aux_production: Default::default(),
            own_pages: 1, autonomous: true, power: Some(100), now: 15, auth,
            assets: vec![], offers: vec![], cash: 0, line: Line::Empty, site: None,
            front: None, district: None,
        };
        f.aux_production.ground_ops = Some(Frame { at: 15, scene: true,
            actors: vec![row(healer, mission, quiet), row(patient, Intent::Sleep, true)],
            guard_heal: vec![healer.clone(), patient.clone()], guard_heal_posts: posts,
            strikes_checked: true, strikes_complete: true,
            projectile_catalog_complete: Some(true),
            incoming_coverage: Some([
                (healer.actor, IncomingTargetCoverage { ty: healer.ty, state: IncomingCoverage::Empty }),
                (patient.actor, IncomingTargetCoverage { ty: patient.ty, state: IncomingCoverage::Empty }),
            ].into_iter().collect()),
            ..Default::default() });
        f
    }
    #[derive(Default)] struct HealSink(Vec<Order>);
    impl CommandSink<Order> for HealSink {
        fn submit(&mut self, _: ActorId, action: &Order) -> bool { self.0.push(*action); true }
    }
    #[test]
    fn negative_damage_alone_is_not_verified_repair() {
        let healer = actor(1, 10, 10, Some(1000));
        let mut raw = healer.clone();
        raw.weapons = vec![weapon(None)];
        assert!(!guard_field_healer(&raw));
        assert!(!guard_heal_compatible(&raw, &actor(2, 10, 11, Some(500))));
        assert_eq!(plan_guard_heal(15, &raw, &[actor(2, 10, 11, Some(500))], &[]), None);
        // Raw negative damage classified as non-Healing (e.g. BombDisarm Repair)
        // is still rejected; so is Healing missing damage/AG/armor/range facts.
        raw.weapons = vec![weapon(Some(WeaponRole::Damage))];
        assert!(!guard_field_healer(&raw));
        assert!(!guard_heal_compatible(&raw, &actor(2, 10, 11, Some(500))));
        for mutate in 0..=7 {
            let mut h = healer.clone(); let mut patient = actor(2, 10, 11, Some(500));
            match mutate {
                0 => h.weapons[0].damage = Some(10),
                1 => h.weapons[0].ag = Some(false),
                2 => h.weapons[0].never_use = Some(true),
                3 => h.weapons[0].role = Some(WeaponRole::Damage),
                4 => h.weapons[0].range_leptons = Some(0),
                5 => { let mut pos = weapon(Some(WeaponRole::Damage)); pos.damage = Some(50);
                    h.weapons.push(pos); }
                6 => { h.weapons[0].armor_multiplier = Some(0.0);
                    patient.retry_ready = true; }
                _ => { h.weapons[0].ambient_damage = Some(50);
                    patient.retry_ready = true; }
            }
            assert!(!guard_heal_compatible(&h, &patient) || !guard_field_healer(&h), "case {mutate}");
        }
    }
    #[test]
    fn plan_guard_heal_selects_wounded_elite_patient_and_near_guard() {
        let healer = actor(1, 10, 10, Some(1000));
        let healthy = actor(2, 10, 11, Some(950));
        let mut elite = actor(3, 10, 11, Some(700)); elite.elite = true;
        let wounded = actor(4, 10, 11, Some(600));
        let plan = plan_guard_heal(15, &healer, &[healthy, wounded, elite], &[]).unwrap();
        assert_eq!(plan.healer, id(1));
        assert_eq!(plan.patient, id(3));
        assert_eq!(plan.patient_ty, 70);
        assert_eq!(plan.action, GuardHealAction::Guard);
        assert_eq!(plan.hold_until, 15 + FIELD_HEAL_HOLD_NEAR);
        assert_eq!(plan_guard_heal(16, &healer, &[actor(4, 10, 11, Some(600))], &[]), None);
    }
    #[test]
    fn far_patient_chooses_safe_adjacent_post_and_honours_hold() {
        let healer = actor(1, 10, 10, Some(1000));
        let patient = actor(2, 14, 10, Some(500));
        let posts = [
            GuardHealPost { cell: post(13, 10), in_playfield: true, walkable: true,
                reachable_from_healer: true, safe: true, occupied: 1 },
            GuardHealPost { cell: post(15, 10), in_playfield: true, walkable: true,
                reachable_from_healer: true, safe: true, occupied: 0 },
            GuardHealPost { cell: post(14, 9), in_playfield: true, walkable: true,
                reachable_from_healer: true, safe: false, occupied: 0 },
            GuardHealPost { cell: post(14, 11), in_playfield: true, walkable: true,
                reachable_from_healer: false, safe: true, occupied: 0 },
        ];
        let plan = plan_guard_heal(30, &healer, &[patient.clone()], &posts).unwrap();
        assert_eq!(plan.action, GuardHealAction::GuardAt(post(15, 10)));
        assert_eq!(plan.hold_until, 30 + FIELD_HEAL_HOLD_FAR);
        assert_eq!(plan_guard_heal(45, &healer, &[patient], &[]), None);
    }
    #[test]
    fn guard_heal_aborts_unsafe_dead_recovered_unknown_and_retry_without_faking_success() {
        let healer = actor(1, 10, 10, Some(1000));
        let patient = actor(2, 14, 10, Some(500));
        assert_eq!(guard_heal_abort_reason(&healer, &patient), None);
        let mut unsafe_p = patient.clone(); unsafe_p.enemy_can_hurt_near = true;
        assert_eq!(guard_heal_abort_reason(&healer, &unsafe_p), Some(GuardHealAbortReason::Unsafe));
        let mut unsafe_leg = patient.clone(); unsafe_leg.safe_leg = false;
        assert_eq!(guard_heal_abort_reason(&healer, &unsafe_leg), Some(GuardHealAbortReason::Unsafe));
        let mut dead = patient.clone(); dead.hp = Some(0);
        assert_eq!(guard_heal_abort_reason(&healer, &dead), Some(GuardHealAbortReason::Dead));
        let mut healthy = patient.clone(); healthy.hp = Some(950);
        assert_eq!(guard_heal_abort_reason(&healer, &healthy), Some(GuardHealAbortReason::Recovered));
        let mut unknown = patient.clone(); unknown.hp = None;
        assert_eq!(guard_heal_abort_reason(&healer, &unknown), Some(GuardHealAbortReason::UnknownHealth));
        let mut retry = patient.clone(); retry.retry_ready = false;
        assert_eq!(guard_heal_abort_reason(&healer, &retry), Some(GuardHealAbortReason::RetryHold));
        let mut busy = healer.clone(); busy.in_service = true;
        assert_eq!(guard_heal_abort_reason(&busy, &patient), Some(GuardHealAbortReason::InService));
        let mut enemy = patient.clone(); enemy.own = false;
        assert_eq!(guard_heal_abort_reason(&healer, &enemy), Some(GuardHealAbortReason::WrongOwner));
        assert_eq!(guard_heal_progress(Some(400), Some(500)), GuardHealProgress::Healed);
        assert_eq!(guard_heal_progress(Some(500), Some(500)), GuardHealProgress::Unchanged);
        assert_eq!(guard_heal_progress(Some(500), Some(450)), GuardHealProgress::Damaged);
        assert_eq!(guard_heal_progress(Some(500), None), GuardHealProgress::Unknown);
        assert_eq!(guard_health_class(None), GuardHealthClass::Unknown);
        assert_eq!(guard_health_class(Some(500)), GuardHealthClass::Wounded);
    }
    #[test]
    fn guard_heal_state_holds_until_and_recovers_only_on_observed_health_transition() {
        let healer = actor(1, 10, 10, Some(1000));
        let patient = actor(2, 10, 11, Some(500));
        let plan = plan_guard_heal(15, &healer, &[patient], &[]).unwrap();
        let mut state = GuardHealState::default();
        assert!(state.available(id(1), 15));
        state.issued(plan);
        assert!(!state.available(id(1), 120));
        state.retain_active(130);
        assert!(!state.available(id(1), 120));
        assert!(state.available(id(1), 135));
        assert_eq!(state.observe_health(id(1), Some(500), None), GuardHealProgress::Unknown);
        state.issued(plan);
        assert_eq!(state.observe_health(id(1), Some(500), Some(600)), GuardHealProgress::Healed);
        assert!(!state.available(id(1), 120));
        assert_eq!(state.observe_health(id(1), Some(600), Some(950)), GuardHealProgress::Healed);
        assert!(state.available(id(1), 120));
        // Frame observation records assignments/progress and releases on
        // recovered health; missing health stays Unknown (no fake success).
        let mut p = actor(2, 10, 11, Some(500));
        state.issued(plan);
        assert_eq!(state.observe_frame(&[p.clone()]), vec![(id(1), id(2), GuardHealProgress::Unknown)]);
        p.hp = Some(600);
        assert_eq!(state.observe_frame(&[p.clone()]), vec![(id(1), id(2), GuardHealProgress::Healed)]);
        let mut missing = p.clone(); missing.hp = None;
        assert_eq!(state.observe_frame(&[missing]), vec![(id(1), id(2), GuardHealProgress::Unknown)]);
        assert!(state.assignments.contains_key(&id(1)));
        p.hp = Some(950);
        assert_eq!(state.observe_frame(&[p]), vec![(id(1), id(2), GuardHealProgress::Healed)]);
        assert!(!state.assignments.contains_key(&id(1)));
        assert!(state.available(id(1), 120));
    }
    #[test]
    fn frame_planner_claims_distinct_patients_and_respects_healer_hold() {
        let h1 = actor(1, 10, 10, Some(1000));
        let h2 = actor(2, 10, 12, Some(1000));
        let p1 = actor(3, 10, 11, Some(500));
        let p2 = actor(4, 11, 11, Some(600));
        let frame = Frame { at: 15, scene: true,
            guard_heal: vec![h1.clone(), h2, p1, p2], ..Default::default() };
        let state = GuardHealState::default();
        let plans = plan_guard_heals(15, &frame, &state);
        assert_eq!(plans.len(), 2);
        assert_eq!(plans[0].patient, id(3));
        assert_eq!(plans[1].patient, id(4));
        let mut after = GuardHealState::default();
        after.issued(plans[0]);
        let next = plan_guard_heals(15, &frame, &after);
        assert!(next.iter().all(|p| p.healer != id(1)));
        assert!(plan_guard_heals(15, &Frame::default(), &state).is_empty());
    }
    #[test]
    fn runtime_near_guard_submits_once_and_guard_at_approach_is_not_faked() {
        let healer = actor(1, 10, 10, Some(1000));
        let patient = actor(2, 10, 11, Some(500));
        let f = host(&healer, &patient, Intent::Sleep, true, vec![]);
        let mut rt = Runtime::new(15, 1, 1);
        let mut sink = HealSink::default();
        // W15: collect leaves sink/owner state untouched; unified commit runs
        // GuardHealIntent once and writes the assignment/lease.
        assert!(rt.w15_begin_frame(&f).is_ok());
        assert_eq!(rt.start_guard_heal(&f, &mut sink), Report::Waiting);
        assert!(sink.0.is_empty(),"collect must not call sink");
        assert!(rt.ground_ops.guard_heal.assignments.is_empty(),"collect must not mutate owner state");
        assert_eq!(rt.w15_commit_main(&f, &mut sink), Report::Submitted);
        assert!(matches!(sink.0.as_slice(), [Order::GuardGround { .. }]));
        assert!(rt.ground_ops.guard_heal.assignments.contains_key(&healer.actor));
        assert!(rt.w15_begin_frame(&f).is_ok());
        assert_eq!(rt.start_guard_heal(&f, &mut sink), Report::Waiting);
        assert_eq!(rt.w15_commit_main(&f, &mut sink), Report::Waiting);
        assert_eq!(sink.0.len(), 1);
        // Already-Guard healer needs no same-frame/repeated Guard order.
        let f = host(&healer, &patient, Intent::Guard, true, vec![]);
        let mut rt = Runtime::new(15, 1, 1);
        let mut sink = HealSink::default();
        assert_eq!(rt.start_guard_heal(&f, &mut sink), Report::Waiting);
        assert!(sink.0.is_empty());
        assert!(rt.ground_ops.guard_heal.assignments.contains_key(&healer.actor));
        // Far patient with an adjacent post returns GuardAt; since native
        // cell-target Guard/Move seam is not available, no wrong-place
        // GuardGround is issued and the hold is bounded.
        let far = actor(2, 14, 10, Some(500));
        let posts = vec![GuardHealPost { cell: post(15, 10), in_playfield: true,
            walkable: true, reachable_from_healer: true, safe: true, occupied: 0 }];
        let f = host(&healer, &far, Intent::Sleep, true, posts);
        let mut rt = Runtime::new(15, 1, 1);
        let mut sink = HealSink::default();
        assert_eq!(rt.start_guard_heal(&f, &mut sink), Report::Waiting);
        assert!(sink.0.is_empty());
        assert_eq!(rt.ground_ops.guard_heal.after.get(&healer.actor), Some(&(15 + 60)));
        // Unknown hazard review never starts a Guard heal.
        let mut f = host(&healer, &patient, Intent::Sleep, true, vec![]);
        f.aux_production.ground_ops.as_mut().unwrap().hazards_unknown = true;
        let mut rt = Runtime::new(15, 1, 1);
        let mut sink = HealSink::default();
        assert_eq!(rt.start_guard_heal(&f, &mut sink), Report::Waiting);
        assert!(sink.0.is_empty());
        assert!(rt.ground_ops.guard_heal.after.is_empty());
    }
}

#[cfg(test)]
mod bunker_asset_guard_tests{
    use super::*;
    use crate::core::{Authority,CommandSink,Domain,Fact,Proposal,Resource,snapshot,Submit};
    use crate::ra2::CellKey;
    use crate::ra2::runtime::{Asset,AuxiliaryLines,HostSnapshot,Line,Order,Report,Role,Runtime};
    use crate::ra2::runtime::front::{Contact,Front,Unit};
    fn id(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:1}}
    fn p(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn site(hp:u16)->BunkerSite{BunkerSite{id:id(1),ty:100,at:p(10,10),hp}}
    fn bactor(n:i64,x:u16,hp:u16,installed:Option<BunkerSite>,entry:bool)->BunkerActor{
        BunkerActor{id:id(n),ty:70,at:p(x,10),hp,controllable:true,moving:false,target:0,destination:0,
            installed,enter_site:if installed.is_none()&&entry{Some(site(900))}else{None},
            entry_available:entry,useful:true,live_front:true}
    }
    #[test]
    fn bunker_entry_requires_positive_unique_site_range_reserve_and_blocks_duplicates(){
        let frame=Frame{at:1,scene:true,bunkers:vec![bactor(20,12,800,None,true)],..Default::default()};
        let mut state=BunkerState::default();
        // Reserve floor blocks new entry, but not emergency exit.
        assert!(state.plans(1,&frame,1,1).is_empty());
        let plans=state.plans(1,&frame,5,1);
        assert_eq!(plans.len(),1);
        let plan=plans[0];
        assert_eq!(plan.action,BunkerActionKind::Enter);
        assert_eq!(plan.distance(),2);
        assert!(state.record_submitted(plan,1));
        assert!(!state.record_submitted(plan,2),"pending task blocks duplicate submission");
        assert!(state.plans(2,&frame,5,1).is_empty());
        // Failed submission enters 300-tick retry cooldown; retry after window.
        state.record_failed(plan,2);
        assert!(state.plans(100,&frame,5,1).is_empty());
        assert_eq!(state.plans(302,&frame,5,1).len(),1);
        // Old-Host/unsupported (entry false), out of 14-cell range, or bad actor state never plans.
        let old_host=Frame{at:1,scene:true,bunkers:vec![bactor(20,12,800,None,false)],..Default::default()};
        assert!(state.plans(1000,&old_host,5,1).is_empty());
        let far=Frame{at:1,scene:true,bunkers:vec![bactor(20,25,800,None,true)],..Default::default()};
        assert!(state.plans(1000,&far,5,1).is_empty());
        let mut moving=frame.clone();moving.bunkers[0].moving=true;
        assert!(state.plans(1000,&moving,5,1).is_empty());
    }
    #[test]
    fn bunker_installed_holds_exits_on_damage_or_quiet_and_observes_link_invalid_auth(){
        let installed=bactor(20,10,800,Some(site(900)),false);
        let mut frame=Frame{at:10,scene:true,bunkers:vec![installed],..Default::default()};
        let mut state=BunkerState::default();
        let enter=BunkerPlan{actor:id(20),ty:70,at:p(12,10),site:site(900),action:BunkerActionKind::Enter,priority:2};
        state.record_submitted(enter,10);
        assert_eq!(state.pending_count(),1);
        // Installed link observation settles the pending entry exactly once.
        state.observe(11,&frame.bunkers,|_|true);
        assert_eq!(state.pending(id(20)),None);
        assert!(state.plans(11,&frame,5,1).is_empty(),"useful installed bunker holds");
        // Emergency release when site <250 permille, even while useful.
        let mut damaged=frame.clone();damaged.bunkers[0].installed=Some(site(200));
        let exit=state.plans(12,&damaged,5,1);
        assert_eq!(exit.len(),1);
        assert_eq!(exit[0].action,BunkerActionKind::Exit);
        assert_eq!(exit[0].priority,0);
        assert!(state.record_submitted(exit[0],12));
        assert!(state.plans(13,&damaged,5,1).is_empty(),"pending exit blocks duplicate");
        state.record_failed(exit[0],13);
        assert!(state.plans(100,&damaged,5,1).is_empty());
        // Quiet useless post on a live front exits after 900 quiet ticks.
        frame.bunkers[0].useful=false;
        state.observe(1000,&frame.bunkers,|_|true);
        assert!(state.plans(1899,&frame,5,1).is_empty());
        state.observe(1900,&frame.bunkers,|_|true);
        let quiet=state.plans(1900,&frame,5,1);
        assert_eq!(quiet.len(),1);
        assert_eq!(quiet[0].action,BunkerActionKind::Exit);
        assert_eq!(quiet[0].priority,1);
        // Pending entry target invalid or authorization revoked releases with retry.
        let mut state=BunkerState::default();
        let enter_site=site(900);
        let pending=BunkerPlan{actor:id(20),ty:70,at:p(12,10),site:enter_site,action:BunkerActionKind::Enter,priority:2};
        state.record_submitted(pending,20);
        state.observe(21,&[bactor(20,12,800,None,false)],|_|true);
        assert_eq!(state.pending(id(20)),None);
        assert!(state.plans(22,&Frame{at:22,scene:true,bunkers:vec![bactor(20,12,800,None,true)],..Default::default()},5,1).is_empty());
        let mut state=BunkerState::default();
        state.record_submitted(pending,30);
        state.observe(31,&[bactor(20,12,800,None,true)],|_|false);
        assert_eq!(state.pending(id(20)),None);
        assert!(!state.can_issue(&pending,31));
    }
    #[derive(Default)]struct Sink(Vec<Order>,bool);
    impl CommandSink<Order> for Sink{fn submit(&mut self,_:ActorId,a:&Order)->bool{self.0.push(*a);!self.1}}
    fn pose_step(r:&mut Runtime,f:&HostSnapshot,sink:&mut Sink)->Report{
        assert!(r.w15_begin_frame(f).is_ok(),"W15 frame begins for direct collect test");
        let before=sink.0.len();
        let collect=r.start_pose(f,sink);
        assert_eq!(sink.0.len(),before,"pose/guard/asset collect must not call sink before commit");
        let commit=r.w15_commit_main(f,sink);
        if commit==Report::Submitted{commit}else{collect}
    }
    fn host(now:u64)->HostSnapshot{
        let assets=vec![Asset{id:id(1),ty:100,role:Role::Yard,cell:p(10,10).cell,ready:true,radar:false}];
        let unit=Unit{id:id(20),ty:70,xy:(10,10),cell:p(10,10).cell,idle:true,firing:false,target:None,
            hp:800,interruptible:true,posts:vec![],native:None,tactical:None};
        let contact=Contact{target:90,ty:990,hp:200,cell:p(12,10).cell,xy:(12,10),building:false};
        let own_types=vec![(id(1),100),(id(20),70),(id(21),70),(id(22),70)];
        let auth=Authority{epoch:1,allowed:own_types.iter().flat_map(|(i,_)|[(*i,Domain::Production),(*i,Domain::Forces)]).collect()};
        HostSnapshot{native_production:None,stamp:snapshot::SnapshotStamp{tick:now,revision:1,host_generation:Fact::Unknown},
            own_handles:own_types.iter().map(|(a,_)|a.native).collect(),own_pages:1,own_types,
            auxiliary:AuxiliaryLines::default(),native_land:None,defense:Default::default(),aux_production:Default::default(),
            autonomous:true,power:Some(100),now,auth,assets,offers:vec![],cash:0,line:Line::Empty,
            site:None,district:None,front:Some(Front{units:vec![unit],points:vec![],bases:vec![(10,10)],
                contacts:vec![contact],complete:true,scout_seen:vec![]})}
    }
    fn actor(n:i64,hx:u16,mission:Intent)->Actor{Actor{id:id(n),ty:70,at:p(hx,10),hp:800,mission,
        target:0,destination:0,moving:false,deployed:false,controllable:true,pose_capable:false,
        deploy_target:None,quiet:true,elite:false,irreplaceable:false}}
    fn asset_frame_kind(now:u64,kind:AssetKind,threat:bool,actors:Vec<Actor>)->Frame{Frame{at:now,scene:true,actors,
        asset_sites:vec![AssetSite{id:id(1),ty:100,at:p(10,10),hp:900,kind,threatened:threat}],
        strikes_checked:true,strikes_complete:true,
        projectile_catalog_complete:Some(true),
        incoming_coverage:Some([
            (id(1),IncomingTargetCoverage{ty:100,state:IncomingCoverage::Empty}),
            (id(20),IncomingTargetCoverage{ty:70,state:IncomingCoverage::Empty}),
            (id(21),IncomingTargetCoverage{ty:70,state:IncomingCoverage::Empty}),
            (id(22),IncomingTargetCoverage{ty:70,state:IncomingCoverage::Empty}),
        ].into_iter().collect()),
        ..Default::default()}}
    fn asset_frame(now:u64,threat:bool,actors:Vec<Actor>)->Frame{asset_frame_kind(now,AssetKind::Core,threat,actors)}
    #[test]
    fn asset_guard_submits_once_holds_lease_releases_on_asset_loss_or_revocation(){
        let mut f=host(1);
        let actors=vec![actor(20,10,Intent::Sleep),actor(21,11,Intent::Sleep),actor(22,12,Intent::Sleep)];
        f.aux_production.ground_ops=Some(asset_frame(1,true,actors.clone()));
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        assert_eq!(pose_step(&mut r,&f,&mut sink),Report::Submitted);
        assert_eq!(sink.0.len(),1);
        assert!(matches!(sink.0[0],Order::GuardGround{ty:70,..}));
        assert_eq!(r.ground_ops.asset_guards.len(),1);
        let guarded=r.ground_ops.asset_guards.keys().next().copied().unwrap();
        // Same tick/duplicate observation never submits a second task for the leased actor.
        assert_eq!(pose_step(&mut r,&f,&mut sink),Report::Submitted);
        assert_eq!(sink.0.len(),2,"second task goes to another free actor, never duplicate lease");
        assert_eq!(r.ground_ops.asset_guards.len(),2);
        // Asset loss cancels exact L2 task and releases the lease.
        let mut f2=host(2);f2.aux_production.ground_ops=Some(Frame{at:2,scene:true,..Default::default()});
        assert!(!r.observe_poses(&f2));
        assert!(r.ground_ops.asset_guards.is_empty());
        assert_eq!(r.l2.holder(&Resource::Actor(guarded)),None);
        // Revocation releases/cancels any remaining lease and blocks new submissions.
        let mut f3=host(200);
        f3.auth.allowed.retain(|&(a,d)|!(d==Domain::Forces&&(a==id(20)||a==id(21)||a==id(22))));
        f3.aux_production.ground_ops=Some(asset_frame(200,true,actors));
        let mut sink2=Sink::default();
        assert_eq!(pose_step(&mut r,&f3,&mut sink2),Report::Waiting);
        assert!(sink2.0.is_empty());
        f3.auth.allowed.insert((id(20),Domain::Forces));
        let mut sink3=Sink::default();
        assert_eq!(pose_step(&mut r,&f3,&mut sink3),Report::Waiting,"reserve floor keeps mobile fighters when alone");
        assert!(sink3.0.is_empty());
    }
    #[test]
    fn asset_guard_failed_submit_releases_task_and_uses_cooldown_not_blind_retry(){
        let mut f=host(1);
        let actors=vec![actor(20,10,Intent::Sleep),actor(21,11,Intent::Sleep),actor(22,12,Intent::Sleep)];
        f.aux_production.ground_ops=Some(asset_frame(1,true,actors));
        let mut r=Runtime::new(1,1,1);let mut reject=Sink(vec![],true);
        // Collect has no Host effect; commit rejection reports failure to the
        // intent (cooldown), rolls back tasks and keeps the owner lease empty.
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_pose(&f,&mut reject),Report::Waiting);
        assert!(reject.0.is_empty());
        assert_eq!(r.w15_commit_main(&f,&mut reject),Report::Waiting);
        assert_eq!(reject.0.len(),1,"only commit reaches the rejecting sink");
        assert!(r.ground_ops.asset_guards.is_empty());
        assert_eq!(r.l2.holder(&Resource::Actor(id(20))),None);
        assert!(r.ground_ops.asset_guard_cooldown.get(&id(20)).is_some());
        let mut sink=Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        let _=r.start_pose(&f,&mut sink);
        let _=r.w15_commit_main(&f,&mut sink);
        assert!(sink.0.iter().all(|o|!matches!(o,Order::GuardGround{at,..} if *at==p(10,10).cell)),"failed actor not retried same tick");
    }
    #[test]
    fn captured_asset_guard_holds_while_owned_and_releases_when_asset_lost(){
        let mut f=host(1);
        let actors=vec![actor(20,10,Intent::Sleep),actor(21,11,Intent::Sleep),actor(22,12,Intent::Sleep)];
        f.aux_production.ground_ops=Some(asset_frame_kind(1,AssetKind::Captured,true,actors.clone()));
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        assert_eq!(pose_step(&mut r,&f,&mut sink),Report::Submitted);
        let lease=r.ground_ops.asset_guards.values().next().copied().unwrap();
        assert_eq!(lease.kind,AssetKind::Captured);
        // Threat clears: captured asset guard holds while asset remains owned.
        let mut f2=host(2);
        f2.aux_production.ground_ops=Some(asset_frame_kind(2,AssetKind::Captured,false,actors.clone()));
        r.observe_poses(&f2);
        assert!(r.ground_ops.asset_guards.contains_key(&lease.actor));
        // Asset ownership/loss (site absent from current own projection) releases.
        let mut f3=host(3);f3.aux_production.ground_ops=Some(Frame{at:3,scene:true,actors,..Default::default()});
        r.observe_poses(&f3);
        assert!(r.ground_ops.asset_guards.is_empty());
        assert_eq!(r.l2.holder(&Resource::Actor(lease.actor)),None);
    }
}

#[cfg(test)]
mod wall_ring_tests{
    use super::*;
    fn id(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:1}}
    fn p(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn wplan(actor:i64)->WallBreachPlan{WallBreachPlan{actor:id(actor),ty:70,at:p(10,10),
        target:91,target_ty:990,target_at:p(20,20),wall:p(21,20),post:p(22,20),minimum_range:0,range:4*256,wall_damage:None}}
    #[test]
    fn wall_breach_requires_positive_plan_blocks_duplicate_retries_and_respects_installed_filter(){
        let plan=wplan(20);
        let frame=Frame{at:1,scene:true,wall_breach:vec![plan],..Default::default()};
        let mut state=WallBreachState::default();
        assert_eq!(state.plans(1,&frame),vec![plan]);
        assert!(state.record_submitted(plan,1));
        assert!(state.plans(2,&frame).is_empty(),"pending wall shot blocks duplicates");
        state.observe(2,&[plan],true,|_|true);
        assert_eq!(state.pending(id(20)),Some(plan),"still visible wall/target keeps pending");
        // Incomplete/budget/unsupported empty scan keeps pending Unknown (no
        // release and no cooldown retry); only a complete checked empty scan
        // proves the target/wall vanished or the entrance opened.
        let mut incomplete=WallBreachState::default();
        assert!(incomplete.record_submitted(plan,1));
        incomplete.observe(2,&[],false,|_|true);
        assert_eq!(incomplete.pending(id(20)),Some(plan),"unchecked empty keeps pending");
        assert!(incomplete.cooldown.is_empty(),"unchecked empty must not start retry cooldown");
        incomplete.observe(3,&[],true,|_|true);
        assert_eq!(incomplete.pending(id(20)),None);
        // Target/wall no longer visible or entrance now open: checked empty
        // releases; never keep shooting a vanished wall or claim success.
        state.observe(3,&[],true,|_|true);
        assert_eq!(state.pending(id(20)),None);
        assert!(state.plans(3,&frame).is_empty(),"post-release cooldown holds");
        assert_eq!(state.plans(64,&frame),vec![plan]);
        // Failed submission enters 300-tick per-(actor,target,wall) retry.
        state.record_failed(plan,100);
        assert!(state.plans(200,&frame).is_empty());
        assert_eq!(state.plans(400,&frame),vec![plan]);
        // Retry entries expire/are cleaned on observe; submitted clears an
        // expired stale key; an active retry still blocks record_submitted.
        let key=(id(20),plan.target,plan.wall.cell.0);
        let mut cleanup=WallBreachState::default();
        cleanup.record_failed(plan,100);
        assert!(cleanup.retry.contains_key(&key));
        cleanup.observe(401,&[],true,|_|true);
        assert!(!cleanup.retry.contains_key(&key),"expired retry entry cleaned");
        cleanup.retry.insert(key,400);
        assert!(cleanup.record_submitted(plan,500));
        assert!(!cleanup.retry.contains_key(&key),"submitted clears expired retry key");
        let mut active_retry=WallBreachState::default();
        active_retry.record_failed(plan,100);
        assert!(!active_retry.record_submitted(plan,200),"active retry blocks resubmission");
        // Revoked actor releases pending with cooldown and is not re-planned.
        let mut state=WallBreachState::default();
        state.record_submitted(plan,10);
        state.observe(11,&[plan],true,|_|false);
        assert_eq!(state.pending(id(20)),None);
        assert!(state.plans(12,&frame).is_empty());
        // Final fortification filter removes a competing order from an installed
        // bunker actor while leaving a free actor's legal wall plan intact.
        let mut f2=frame.clone();
        f2.bunkers.push(BunkerActor{id:id(20),ty:70,at:p(10,10),hp:800,controllable:true,
            moving:false,target:0,destination:0,installed:Some(BunkerSite{id:id(1),ty:100,at:p(10,10),hp:900}),
            enter_site:None,entry_available:false,useful:true,live_front:true});
        let p21=wplan(21);f2.wall_breach.push(p21);
        let plans=WallBreachState::default().plans(1,&f2);
        assert!(plans.iter().all(|p|p.actor!=id(20)),"installed bunker actor never receives competing breach order");
        assert_eq!(plans,vec![p21]);
    }
    fn ring_facts()->RingClearFacts{RingClearFacts{complete:true,forces_enabled:true,centre:p(10,10),
        ring:vec![p(9,10)],wall_cells:vec![],occupied:vec![],walkable:vec![p(9,10),p(12,10)],
        map_size:(0,0),units:vec![RingClearUnit{entity:20,actor:id(20),ty:70,at:p(9,10),eligible:true}],
        refineries:1,harvesters:1,own_units:10,wall_type_known:true,emergency:false}}
    #[test]
    fn ring_clear_gates_outward_choice_retry_and_unknown_never_invented(){
        let facts=ring_facts();let mut state=RingClearState::default();
        let plan=state.plan(100,&facts).expect("eligible unit clears outward to known free cell");
        assert_eq!(plan.0,id(20));assert_eq!(plan.2,p(9,10));assert_eq!(plan.3,p(12,10));
        assert!(state.record_submitted(plan,100));
        assert!(state.plan(101,&facts).is_none(),"pending ring move prevents duplicate");
        state.observe(102,Some(&facts));
        assert!(state.plan(103,&facts).is_none(),"still on ring holds pending");
        let mut moved=facts.clone();moved.units[0].at=p(12,10);
        state.observe(104,Some(&moved));
        // last_review=100: 45-tick native review gate blocks until 145.
        assert!(state.plan(144,&facts).is_none());
        assert_eq!(state.plan(145,&facts).map(|p|p.0),Some(id(20)));
        state.record_failed(145);
        assert!(state.plan(200,&facts).is_none());
        assert_eq!(state.plan(445,&facts).map(|p|p.0),Some(id(20)));
        // Emergency, unknown wall type, no refinery/harvester/cap gates block clear.
        for f in [RingClearFacts{emergency:true,..facts.clone()},
                  RingClearFacts{wall_type_known:false,..facts.clone()},
                  RingClearFacts{refineries:0,..facts.clone()},
                  RingClearFacts{harvesters:0,..facts.clone()},
                  RingClearFacts{own_units:220,..facts.clone()},
                  RingClearFacts{forces_enabled:false,..facts.clone()}]{
            assert!(RingClearState::default().plan(500,&f).is_none());
        }
        // Incomplete/old-Host facts or unknown walkable target never produce a move.
        assert!(RingClearState::default().plan(500,&RingClearFacts{complete:false,..facts.clone()}).is_none());
        let mut no_walk=facts.clone();no_walk.walkable=vec![p(9,10)];
        assert!(RingClearState::default().plan(500,&no_walk).is_none());
    }

}

#[cfg(test)]
mod w15_bunker_wall_ring_tests{
    use super::*;
    use crate::core::{Authority,CommandSink,Domain,Fact,Resource,TaskState,snapshot};
    use crate::ra2::CellKey;
    use crate::ra2::runtime::{Asset,AuxiliaryLines,HostSnapshot,Line,Role,front::{Front,Unit}};
    fn id(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:1}}
    fn p(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    #[derive(Default)]struct Sink{orders:Vec<Order>,reject:bool}
    impl CommandSink<Order> for Sink{fn submit(&mut self,_:ActorId,o:&Order)->bool{self.orders.push(*o);!self.reject}}
    fn host(now:u64,mut frame:Frame,own:&[(ActorId,i64)])->HostSnapshot{
        frame.strikes_checked=true;frame.strikes_complete=true;
        frame.projectile_catalog_complete=Some(true);
        frame.incoming_coverage=Some(own.iter().map(|&(a,ty)|
            (a,IncomingTargetCoverage{ty,state:IncomingCoverage::Empty})).collect());
        let own_types=own.to_vec();
        let auth=Authority{epoch:1,allowed:own_types.iter().map(|(a,_)|(*a,Domain::Forces)).collect()};
        let (uxy,ucell)=frame.actors.iter().find(|a|a.id==id(20))
            .map(|a|(a.at.xy,a.at.cell)).unwrap_or(((10,10),p(10,10).cell));
        let mut h=HostSnapshot{native_production:None,
            stamp:snapshot::SnapshotStamp{tick:now,revision:1,host_generation:Fact::Unknown},
            own_handles:own.iter().map(|(a,_)|a.native).collect(),own_pages:1,own_types,
            auxiliary:AuxiliaryLines::default(),native_land:None,defense:Default::default(),
            aux_production:Default::default(),autonomous:true,power:Some(100),now,auth,
            assets:vec![Asset{id:id(1),ty:100,role:Role::Yard,cell:p(10,10).cell,ready:true,radar:false}],
            offers:vec![],cash:0,line:Line::Empty,site:None,district:None,
            front:Some(Front{units:vec![Unit{id:id(20),ty:70,xy:uxy,cell:ucell,idle:true,
                firing:false,target:None,hp:800,interruptible:true,posts:vec![],native:None,
                tactical:Some(crate::ra2::runtime::front::tactical::Slice{observed_at:now,
                    origin:ucell,single_weapon:true,hazards_complete:true,
                    extra_threats:vec![],pairs:vec![],posts:vec![]})}],
                points:vec![],bases:vec![(10,10)],contacts:vec![],complete:true,scout_seen:vec![]})};
        h.aux_production.ground_ops=Some(frame);h
    }
    fn actor(n:i64,x:u16)->Actor{Actor{id:id(n),ty:70,at:p(x,10),hp:800,mission:Intent::Sleep,
        target:0,destination:0,moving:false,deployed:false,controllable:true,pose_capable:false,
        deploy_target:None,quiet:true,elite:false,irreplaceable:false}}
    fn bsite(hp:u16)->BunkerSite{BunkerSite{id:id(1),ty:100,at:p(10,10),hp}}
    fn bactor(installed:Option<BunkerSite>,entry:bool)->BunkerActor{
        let at=if installed.is_some(){p(10,10)}else{p(12,10)};
        BunkerActor{id:id(20),ty:70,at,hp:800,controllable:true,moving:false,target:0,destination:0,
            installed,enter_site:if installed.is_none()&&entry{Some(bsite(900))}else{None},
            entry_available:entry,useful:true,live_front:true}
    }
    fn bunker_frame(now:u64,installed:Option<BunkerSite>,entry:bool)->Frame{
        Frame{at:now,scene:true,actors:vec![actor(20,12),actor(21,12),actor(22,12)],
            bunkers:vec![bactor(installed,entry)],..Default::default()}
    }
    #[test]
    fn bunker_collect_commit_enter_then_observe_releases_without_duplicate(){
        let own=[(id(20),70),(id(21),70),(id(22),70),(id(1),100)];
        let f=host(1,bunker_frame(1,None,true),&own);
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_bunker(&f,&mut sink),Report::Waiting);
        assert!(sink.orders.is_empty(),"collect must not call Host sink");
        assert!(r.ground_ops.bunkers.pending(id(20)).is_none());
        assert_eq!(r.l2.holder(&Resource::Actor(id(20))),None);
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert_eq!(sink.orders.len(),1);
        assert!(matches!(sink.orders[0],Order::Bunker{ty:70,at,site:1,exit:false} if at==p(12,10).cell));
        let task=r.l2.holder(&Resource::Actor(id(20))).expect("bunker task");
        assert!(r.ground_ops.bunkers.pending(id(20)).is_some());
        assert!(r.ground_ops.bunker_jobs.contains_key(&id(20)));
        // Pending/active duplicate is never re-collected or submitted.
        let f2=host(2,bunker_frame(2,None,true),&own);
        let mut dup=Sink::default();
        assert!(r.w15_begin_frame(&f2).is_ok());
        assert_eq!(r.start_bunker(&f2,&mut dup),Report::Waiting);
        assert_eq!(r.w15_commit_main(&f2,&mut dup),Report::Waiting);
        assert!(dup.orders.is_empty());
        // Installed observation clears pending, observes Satisfied, and releases L2.
        let f3=host(3,bunker_frame(3,Some(bsite(900)),false),&own);
        let _=r.observe_poses(&f3);
        assert!(r.l2.task(task).is_some_and(|t|t.state==TaskState::Satisfied));
        assert_eq!(r.l2.holder(&Resource::Actor(id(20))),None);
        assert!(r.ground_ops.bunkers.pending(id(20)).is_none());
        assert!(r.ground_ops.bunker_jobs.is_empty());
    }
    #[test]
    fn bunker_exit_and_revocation_and_unknown_host_semantics(){
        let own=[(id(20),70),(id(21),70),(id(22),70),(id(1),100)];
        let f=host(10,bunker_frame(10,Some(bsite(200)),false),&own);
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_bunker(&f,&mut sink),Report::Waiting);
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert!(matches!(sink.orders[0],Order::Bunker{ty:70,at,site:1,exit:true} if at==p(10,10).cell));
        let task=r.l2.holder(&Resource::Actor(id(20))).expect("exit task");
        let f2=host(11,bunker_frame(11,None,false),&own);
        let _=r.observe_poses(&f2);
        assert!(r.l2.task(task).is_some_and(|t|t.state==TaskState::Satisfied));
        assert_eq!(r.l2.holder(&Resource::Actor(id(20))),None);
        assert!(r.ground_ops.bunker_jobs.is_empty());
        // Revoked authority cancels an active pending enter task.
        let mut r2=Runtime::new(1,1,1);let f3=host(20,bunker_frame(20,None,true),&own);
        let mut sink2=Sink::default();
        assert!(r2.w15_begin_frame(&f3).is_ok());
        assert_eq!(r2.start_bunker(&f3,&mut sink2),Report::Waiting);
        assert_eq!(r2.w15_commit_main(&f3,&mut sink2),Report::Submitted);
        let task2=r2.l2.holder(&Resource::Actor(id(20))).expect("enter task");
        let mut revoked=host(21,bunker_frame(21,None,true),&own);
        revoked.auth.allowed.retain(|&(a,d)|!(a==id(20)&&d==Domain::Forces));
        let _=r2.observe_poses(&revoked);
        assert!(r2.l2.task(task2).is_some_and(|t|t.state==TaskState::Cancelled));
        assert_eq!(r2.l2.holder(&Resource::Actor(id(20))),None);
        assert!(r2.ground_ops.bunker_jobs.is_empty());
        assert!(r2.ground_ops.bunkers.pending(id(20)).is_none());
        // Old-Host/Unknown entry availability never plans or fabricates a task.
        let mut r3=Runtime::new(1,1,1);let f4=host(30,bunker_frame(30,None,false),&own);
        let mut sink3=Sink::default();
        assert!(r3.w15_begin_frame(&f4).is_ok());
        assert_eq!(r3.start_bunker(&f4,&mut sink3),Report::Waiting);
        assert_eq!(r3.w15_commit_main(&f4,&mut sink3),Report::Waiting);
        assert!(sink3.orders.is_empty());
        assert!(r3.ground_ops.bunkers.pending(id(20)).is_none());
    }
    #[test]
    fn bunker_failed_commit_rolls_back_and_starts_retry(){
        let own=[(id(20),70),(id(21),70),(id(22),70),(id(1),100)];
        let f=host(1,bunker_frame(1,None,true),&own);
        let plan=BunkerState::default().plans(1,&bunker_frame(1,None,true),3,2)[0];
        let mut r=Runtime::new(1,1,1);let mut reject=Sink{orders:vec![],reject:true};
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_bunker(&f,&mut reject),Report::Waiting);
        assert!(reject.orders.is_empty());
        assert_eq!(r.w15_commit_main(&f,&mut reject),Report::Waiting);
        assert_eq!(reject.orders.len(),1);
        assert_eq!(r.l2.holder(&Resource::Actor(id(20))),None);
        assert!(r.ground_ops.bunkers.pending(id(20)).is_none());
        assert!(r.ground_ops.bunker_jobs.is_empty());
        assert!(!r.ground_ops.bunkers.can_issue(&plan,2),"failed submit enters retry/cooldown");
        assert!(r.ground_ops.bunkers.can_issue(&plan,301));
    }
    #[test]
    fn start_pose_reaches_bunker_collect_commit(){
        let own=[(id(20),70),(id(21),70),(id(22),70),(id(1),100)];
        let f=host(1,bunker_frame(1,None,true),&own);
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_pose(&f,&mut sink),Report::Waiting);
        assert!(sink.orders.is_empty());
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert_eq!(sink.orders.len(),1);
        assert!(matches!(sink.orders[0],Order::Bunker{..}));
    }
    fn wplan(actor:i64)->WallBreachPlan{WallBreachPlan{actor:id(actor),ty:70,at:p(10,10),
        target:91,target_ty:990,target_at:p(20,20),wall:p(21,20),post:p(22,20),
        minimum_range:0,range:4*256,wall_damage:None}}
    #[test]
    fn wall_breach_collect_commit_unknown_empty_keeps_pending_and_release_cancels(){
        let plan=wplan(20);let own=[(id(20),70)];
        let frame=Frame{at:1,scene:true,wall_breach:vec![plan],wall_breach_checked:true,..Default::default()};
        let f=host(1,frame.clone(),&own);
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_wall_breach(&f,&frame,&mut sink),Report::Waiting);
        assert!(sink.orders.is_empty());
        assert!(r.ground_ops.wall_breach.pending(id(20)).is_none());
        assert_eq!(r.l2.holder(&Resource::Actor(id(20))),None);
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert_eq!(sink.orders.len(),1);
        assert!(matches!(sink.orders[0],Order::ForceAttackCell{ty:70,at,cell}
            if at==p(10,10).cell&&cell==p(21,20).cell));
        let task=r.l2.holder(&Resource::Actor(id(20))).expect("wall task");
        assert_eq!(r.ground_ops.wall_breach.pending(id(20)),Some(plan));
        assert!(r.ground_ops.wall_jobs.contains_key(&id(20)));
        // Unknown/incomplete empty scan keeps pending and active task untouched.
        let mut f2=host(2,Frame{at:2,scene:true,wall_breach:vec![],wall_breach_checked:false,..Default::default()},&own);
        let _=r.observe_poses(&f2);
        assert_eq!(r.ground_ops.wall_breach.pending(id(20)),Some(plan));
        assert_eq!(r.l2.holder(&Resource::Actor(id(20))),Some(task));
        // Checked complete empty proves wall/target gone/open: state releases and
        // the owned task is cancelled without fabricating wall-damage success.
        f2.now=3;f2.stamp.tick=3;
        f2.aux_production.ground_ops.as_mut().unwrap().at=3;
        f2.aux_production.ground_ops.as_mut().unwrap().wall_breach_checked=true;
        let _=r.observe_poses(&f2);
        assert!(r.ground_ops.wall_breach.pending(id(20)).is_none());
        assert!(r.l2.task(task).is_some_and(|t|t.state==TaskState::Cancelled));
        assert_eq!(r.l2.holder(&Resource::Actor(id(20))),None);
        assert!(r.ground_ops.wall_jobs.is_empty());
    }
    #[test]
    fn wall_breach_failed_commit_rolls_back_with_retry_and_cooldown(){
        let plan=wplan(20);let own=[(id(20),70)];
        let frame=Frame{at:1,scene:true,wall_breach:vec![plan],wall_breach_checked:true,..Default::default()};
        let f=host(1,frame.clone(),&own);
        let mut r=Runtime::new(1,1,1);let mut reject=Sink{orders:vec![],reject:true};
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_wall_breach(&f,&frame,&mut reject),Report::Waiting);
        assert_eq!(r.w15_commit_main(&f,&mut reject),Report::Waiting);
        assert_eq!(reject.orders.len(),1);
        assert_eq!(r.l2.holder(&Resource::Actor(id(20))),None);
        assert!(r.ground_ops.wall_breach.pending(id(20)).is_none());
        assert!(r.ground_ops.wall_jobs.is_empty());
        assert!(r.ground_ops.wall_breach.plans(100,&frame).is_empty(),"retry/cooldown holds");
        assert_eq!(r.ground_ops.wall_breach.plans(302,&frame),vec![plan]);
    }
    fn ring_facts()->RingClearFacts{RingClearFacts{complete:true,forces_enabled:true,centre:p(10,10),
        ring:vec![p(9,10)],wall_cells:vec![],occupied:vec![],walkable:vec![p(9,10),p(12,10)],
        map_size:(0,0),units:vec![RingClearUnit{entity:20,actor:id(20),ty:70,at:p(9,10),eligible:true}],
        refineries:1,harvesters:1,own_units:10,wall_type_known:true,emergency:false}}
    #[test]
    fn ring_clear_collect_commit_complete_false_holds_then_moved_observes_release(){
        let facts=ring_facts();let own=[(id(20),70)];
        let frame=Frame{at:100,scene:true,ring_clear:Some(facts.clone()),..Default::default()};
        let f=host(100,frame.clone(),&own);
        let mut r=Runtime::new(1,1,1);let mut sink=Sink::default();
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_ring_clear(&f,&frame,&mut sink),Report::Waiting);
        assert!(sink.orders.is_empty());
        assert!(r.ground_ops.ring_clear.pending_plan().is_none());
        assert_eq!(r.l2.holder(&Resource::Actor(id(20))),None);
        assert_eq!(r.w15_commit_main(&f,&mut sink),Report::Submitted);
        assert_eq!(sink.orders.len(),1);
        assert!(matches!(sink.orders[0],Order::FortificationMove{ty:70,at,cell}
            if at==p(9,10).cell&&cell==p(12,10).cell));
        let task=r.l2.holder(&Resource::Actor(id(20))).expect("ring move task");
        assert!(r.ground_ops.ring_clear.pending_plan().is_some());
        assert!(r.ground_ops.ring_job.is_some());
        // Incomplete facts never plan and never clear the pending state/task.
        let bad=host(101,Frame{at:101,scene:true,ring_clear:Some(RingClearFacts{complete:false,..facts.clone()}),..Default::default()},&own);
        let mut bad_sink=Sink::default();
        assert!(r.w15_begin_frame(&bad).is_ok());
        assert_eq!(r.start_ring_clear(&bad,bad.aux_production.ground_ops.as_ref().unwrap(),&mut bad_sink),Report::Waiting);
        assert_eq!(r.w15_commit_main(&bad,&mut bad_sink),Report::Waiting);
        assert!(bad_sink.orders.is_empty());
        assert!(r.ground_ops.ring_clear.pending_plan().is_some());
        assert_eq!(r.l2.holder(&Resource::Actor(id(20))),Some(task));
        // Still on the ring holds pending; moved to the outward post satisfies/releases.
        let still=host(102,Frame{at:102,scene:true,ring_clear:Some(facts.clone()),..Default::default()},&own);
        let _=r.observe_poses(&still);
        assert!(r.ground_ops.ring_clear.pending_plan().is_some());
        assert_eq!(r.l2.holder(&Resource::Actor(id(20))),Some(task));
        let mut moved=facts.clone();moved.units[0].at=p(12,10);
        let done=host(103,Frame{at:103,scene:true,ring_clear:Some(moved),..Default::default()},&own);
        let _=r.observe_poses(&done);
        assert!(r.ground_ops.ring_clear.pending_plan().is_none());
        assert!(r.l2.task(task).is_some_and(|t|t.state==TaskState::Satisfied));
        assert_eq!(r.l2.holder(&Resource::Actor(id(20))),None);
        assert!(r.ground_ops.ring_job.is_none());
        assert_eq!(sink.orders.len(),1);
    }
    #[test]
    fn ring_clear_failed_commit_rolls_back_with_retry(){
        let facts=ring_facts();let own=[(id(20),70)];
        let frame=Frame{at:100,scene:true,ring_clear:Some(facts.clone()),..Default::default()};
        let f=host(100,frame.clone(),&own);
        let mut r=Runtime::new(1,1,1);let mut reject=Sink{orders:vec![],reject:true};
        assert!(r.w15_begin_frame(&f).is_ok());
        assert_eq!(r.start_ring_clear(&f,&frame,&mut reject),Report::Waiting);
        assert_eq!(r.w15_commit_main(&f,&mut reject),Report::Waiting);
        assert_eq!(reject.orders.len(),1);
        assert_eq!(r.l2.holder(&Resource::Actor(id(20))),None);
        assert!(r.ground_ops.ring_clear.pending_plan().is_none());
        assert!(r.ground_ops.ring_job.is_none());
        assert!(r.ground_ops.ring_clear.plan(200,&facts).is_none(),"failed submit enters retry");
        assert!(r.ground_ops.ring_clear.plan(400,&facts).is_some());
    }

}

#[cfg(test)]
mod special_response_tests{
    use super::*;
    use crate::ra2::CellKey;
    fn id(n:i64)->ActorId{ActorId{session:1,native:n,incarnation:1}}
    fn p(x:u16,y:u16)->Post{Post{cell:CellKey(1+i64::from(x)+512*i64::from(y)),xy:(x,y)}}
    fn controller(reach:Fact<u16>)->SpecialController{
        SpecialController{raw:90,ty:900,at:p(10,10),reach,operational:Fact::Known(true),
            mobile_target:true,invulnerable:Fact::Known(false),controlled_friend:Fact::Known(false)}
    }
    fn unit(x:u16,y:u16)->SpecialUnit{
        SpecialUnit{actor:id(20),ty:70,at:p(x,y),controllable:Fact::Known(true),
            immune:Fact::Known(false),deployed:Fact::Known(false),mission:Fact::Known(0),
            target:Fact::Known(0),destination:Fact::Known(0),
            emergency_interrupt:Fact::Known(true),can_crush:Fact::Known(false),
            posts:vec![],stationary_counter:vec![],crush:vec![]}
    }
    fn post(x:u16,y:u16)->SpecialPost{SpecialPost{post:p(x,y),
        reachable:Fact::Known(true),safe_destination:Fact::Known(true)}}
    fn frame(at:Tick,controllers:Vec<SpecialController>,unit:SpecialUnit)->SpecialFrame{
        SpecialFrame{at,complete:true,controllers,units:vec![unit]}
    }
    fn counter()->SpecialCounter{SpecialCounter{controller:90,ready:Fact::Known(true),
        can_hurt:Fact::Known(true),can_fire:Fact::Known(true),
        direct_reach:Fact::Known(7),output_positive:Fact::Known(true)}}
    fn crush()->SpecialCrush{SpecialCrush{target:90,target_ty:900,cell:p(21,20),
        crushable:Fact::Known(true),visible_cell:Fact::Known(true),walkable:Fact::Known(true),
        reachable:Fact::Known(true),safe_leg:Fact::Known(true),invulnerable:Fact::Known(false),
        controlled_friend:Fact::Known(false),no_ally_in_cell:Fact::Known(true)}}
    #[test]
    fn special_counter_requires_warning_band_positive_pairs_and_fixed_target(){
        let mut s=SpecialResponseState::default();
        let mut u=unit(16,10);u.stationary_counter.push(counter());
        let f=frame(1,vec![controller(Fact::Known(5))],u.clone());
        assert_eq!(s.plan(&f,1,&u,None,true,false),SpecialAction::Counter{target:90});
        // At reach 5 the actor is actually covered, not in the warning band: no counter.
        let inside=unit(15,10);let mut inside=inside;inside.stationary_counter.push(counter());
        assert_eq!(s.plan(&f,1,&inside,None,true,false),SpecialAction::Hold);
        // Outside reach+1 there is no controller cover; ordinary behaviour remains.
        let outside=unit(17,10);let mut outside=outside;outside.stationary_counter.push(counter());
        assert_eq!(s.plan(&f,1,&outside,None,true,false),SpecialAction::None);
        // Unknown can_hurt/can_fire, short direct reach, Unknown operational or
        // non-mobile target never authorizes the warning-band shot.
        let mut bad=u.clone();bad.stationary_counter[0].can_hurt=Fact::Unknown;
        assert_eq!(s.plan(&f,1,&bad,None,true,false),SpecialAction::Hold);
        let mut bad=u.clone();bad.stationary_counter[0].can_fire=Fact::Unknown;
        assert_eq!(s.plan(&f,1,&bad,None,true,false),SpecialAction::Hold);
        let mut bad=u.clone();bad.stationary_counter[0].direct_reach=Fact::Known(5);
        assert_eq!(s.plan(&f,1,&bad,None,true,false),SpecialAction::Hold);
        let mut ctrl=controller(Fact::Known(5));ctrl.operational=Fact::Unknown;
        let f2=frame(1,vec![ctrl],u.clone());
        assert_eq!(s.plan(&f2,1,&u,None,true,false),SpecialAction::Hold);
        let mut ctrl=controller(Fact::Known(5));ctrl.mobile_target=false;
        let f3=frame(1,vec![ctrl],u.clone());
        assert_eq!(s.plan(&f3,1,&u,None,true,false),SpecialAction::Hold);
        let mut ctrl=controller(Fact::Known(5));ctrl.invulnerable=Fact::Known(true);
        let f4=frame(1,vec![ctrl],u.clone());
        assert_eq!(s.plan(&f4,1,&u,None,true,false),SpecialAction::Hold);
        // A fixed different Attack target is never silently changed.
        assert_eq!(s.plan(&f,1,&u,Some(91),false,false),SpecialAction::Hold);
        assert_eq!(s.plan(&f,1,&u,Some(90),false,false),SpecialAction::Counter{target:90});
        // Immune Known(true) is never handled; Unknown is treated conservatively.
        let mut imm=u.clone();imm.immune=Fact::Known(true);
        assert_eq!(s.plan(&f,1,&imm,None,true,false),SpecialAction::None);
        let mut unk=u;unk.immune=Fact::Unknown;
        assert_eq!(s.plan(&f,1,&unk,None,true,false),SpecialAction::Counter{target:90});
    }
    #[test]
    fn special_escape_budget_window_cooldown_and_tried_posts_are_bounded(){
        let mut s=SpecialResponseState::default();
        let mut u=unit(15,10);u.posts=vec![post(21,10),post(23,10),post(25,10)];
        let f=frame(1,vec![controller(Fact::Known(5))],u.clone());
        assert_eq!(s.plan(&f,1,&u,None,true,false),
            SpecialAction::Escape{post:p(21,10),source:90,new_attempt:true});
        // Failed candidate still consumes the attempt/cooldown/tried post and
        // clears active continuation.
        s.note_attempt(u.actor,p(21,10),1,false);
        assert_eq!(s.attempts(u.actor),1);assert_eq!(s.retry_at(u.actor),Some(151));
        let f100=frame(100,vec![controller(Fact::Known(5))],u.clone());
        assert_eq!(s.plan(&f100,100,&u,None,true,false),SpecialAction::Hold);
        let f151=frame(151,vec![controller(Fact::Known(5))],u.clone());
        assert_eq!(s.plan(&f151,151,&u,None,true,false),
            SpecialAction::Escape{post:p(23,10),source:90,new_attempt:true});
        // Submitted attempt publishes active continuation without extra budget.
        s.note_attempt(u.actor,p(23,10),151,true);
        assert_eq!(s.attempts(u.actor),2);
        let f2=frame(152,vec![controller(Fact::Known(5))],u.clone());
        assert_eq!(s.plan(&f2,152,&u,None,true,false),
            SpecialAction::Escape{post:p(23,10),source:90,new_attempt:false});
        assert_eq!(s.plan(&f2,152,&u,None,true,true),SpecialAction::Hold);
        // After window expiry and cooldown, max two attempts still blocks forever.
        let f3=frame(1000,vec![controller(Fact::Known(5))],u.clone());
        assert_eq!(s.plan(&f3,1000,&u,None,true,false),SpecialAction::Hold);
        assert_eq!(s.attempts(u.actor),2);
        // Unknown/non-interruptible/immune/no-post cases never fabricate an escape.
        let mut s2=SpecialResponseState::default();
        let mut no_interrupt=u.clone();no_interrupt.emergency_interrupt=Fact::Unknown;
        let f0=frame(1,vec![controller(Fact::Known(5))],no_interrupt.clone());
        assert_eq!(s2.plan(&f0,1,&no_interrupt,None,true,false),SpecialAction::Hold);
        let mut nopost=u.clone();nopost.posts.clear();
        assert_eq!(s2.plan(&frame(1,vec![controller(Fact::Known(5))],nopost.clone()),1,&nopost,None,true,false),SpecialAction::Hold);
        let mut imm=u.clone();imm.immune=Fact::Known(true);
        assert_eq!(s2.plan(&frame(1,vec![controller(Fact::Known(5))],imm.clone()),1,&imm,None,true,false),SpecialAction::None);
        let mut unk=unit(15,10);unk.posts=vec![post(21,10)];unk.controllable=Fact::Unknown;
        assert_eq!(s2.plan(&frame(1,vec![controller(Fact::Known(5))],unk.clone()),1,&unk,None,true,false),SpecialAction::Hold);
        // Escape post admission helper requires exact projected post and source.
        let unit_ok=u.clone();
        let sp=frame(1,vec![controller(Fact::Known(5))],unit_ok.clone());
        assert!(special_escape_admissible(&sp,&unit_ok,90,p(23,10)));
        assert!(!special_escape_admissible(&sp,&unit_ok,91,p(23,10)));
        assert!(!special_escape_admissible(&sp,&unit_ok,90,p(27,10)));
        // Exact post cell+xy membership and safe/reachable fact validation.
        let mut wrong_cell=p(23,10);wrong_cell.cell=crate::ra2::CellKey(999);
        assert!(!special_escape_admissible(&sp,&unit_ok,90,wrong_cell),"cell mismatch rejected");
        let mut wrong_xy=p(23,10);wrong_xy.xy=(24,10);
        assert!(!special_escape_admissible(&sp,&unit_ok,90,wrong_xy),"xy mismatch rejected");
        let mut unknown_reach=unit_ok.clone();
        if let Some(row)=unknown_reach.posts.iter_mut().find(|q|q.post==p(23,10)){row.reachable=Fact::Unknown;}
        assert!(!special_escape_admissible(&sp,&unknown_reach,90,p(23,10)),"Unknown reachable rejected");
        let mut unknown_safe=unit_ok.clone();
        if let Some(row)=unknown_safe.posts.iter_mut().find(|q|q.post==p(23,10)){row.safe_destination=Fact::Unknown;}
        assert!(!special_escape_admissible(&sp,&unknown_safe,90,p(23,10)),"Unknown safe destination rejected");
        let mut at_origin=unit_ok.clone();at_origin.posts.push(post(15,10));
        assert!(!special_escape_admissible(&sp,&at_origin,90,p(15,10)),"unit origin is not an escape post");
        let mut unknown_control=unit_ok.clone();unknown_control.controllable=Fact::Unknown;
        assert!(!special_escape_admissible(&sp,&unknown_control,90,p(23,10)),"Unknown controllable rejected");
        let mut deployed=unit_ok.clone();deployed.deployed=Fact::Known(true);
        assert!(!special_escape_admissible(&sp,&deployed,90,p(23,10)),"deployed unit rejected");
        let mut no_interrupt=unit_ok.clone();no_interrupt.emergency_interrupt=Fact::Unknown;
        assert!(!special_escape_admissible(&sp,&no_interrupt,90,p(23,10)),"Unknown emergency interrupt rejected");
        let mut nonpositive_ty=unit_ok.clone();nonpositive_ty.ty=0;
        assert!(!special_escape_admissible(&sp,&nonpositive_ty,90,p(23,10)),"nonpositive type rejected");
        let mut offline=sp.clone();offline.controllers[0].operational=Fact::Known(false);
        assert!(!special_escape_admissible(&offline,&unit_ok,90,p(23,10)),"offline controller is not cover");
        // Another unit's post set is not cross-admitted.
        let mut other=unit_ok.clone();other.actor=id(21);other.posts=vec![post(25,10)];
        assert!(!special_escape_admissible(&sp,&other,90,p(23,10)),"post not on this unit");
        assert!(!special_escape_admissible(&sp,&unit_ok,90,p(27,10)),"post not in this unit posts");
    }
    #[test]
    fn shared_escape_budget_is_one_actor_ledger_with_reuse_reset(){
        let mut s=SpecialResponseState::default();
        let actor=id(20);
        s.sync_actor(actor,70);
        let mut u=unit(15,10);u.posts=vec![post(21,10),post(23,10)];
        let f=frame(100,vec![controller(Fact::Known(5))],u.clone());
        assert!(s.escape_budget_ready(actor,1));
        // A non-psychic escape consumes the same attempt/cooldown/window.
        s.note_shared_attempt(actor,1,true);
        assert_eq!(s.attempts(actor),1);
        assert_eq!(s.retry_at(actor),Some(151));
        assert_eq!(s.escape_window_until(actor),Some(91));
        assert!(s.active_until(actor).is_none(),"shared attempt is not a psychic continuation");
        assert!(!s.escape_budget_ready(actor,100));
        // Psychic plan sees the same ledger and holds during cooldown.
        assert_eq!(s.plan(&f,100,&u,None,true,false),SpecialAction::Hold);
        // After cooldown one more attempt is allowed, still shared across paths.
        assert!(s.escape_budget_ready(actor,151));
        s.note_attempt(actor,p(21,10),151,true);
        assert_eq!(s.attempts(actor),2);
        assert_eq!(s.active_until(actor),Some((p(21,10),241)));
        assert!(!s.escape_budget_ready(actor,1000));
        let f3=frame(1000,vec![controller(Fact::Known(5))],u.clone());
        assert_eq!(s.plan(&f3,1000,&u,None,true,false),SpecialAction::Hold);
        // Type/incarnation reuse resets every part of the old actor budget.
        s.sync_actor(actor,71);
        assert_eq!(s.attempts(actor),0);
        assert_eq!(s.retry_at(actor),None);
        assert_eq!(s.active_until(actor),None);
        assert_eq!(s.escape_window_until(actor),None);
        assert!(s.escape_budget_ready(actor,1000));
        // Absence from the current own frame also clears the budget.
        s.note_shared_attempt(actor,1000,false);
        let mut present=BTreeSet::new();present.insert(id(21));
        s.retain(&present);
        assert_eq!(s.attempts(actor),0);
        assert!(s.escape_budget_ready(actor,1000));
    }
    #[test]
    fn special_crush_requires_positive_safety_and_preserves_attack_target(){
        let mut s=SpecialResponseState::default();
        let mut u=unit(20,20);u.can_crush=Fact::Known(true);u.crush.push(crush());
        let f=frame(1,vec![],u.clone());
        assert_eq!(s.plan(&f,1,&u,None,true,false),
            SpecialAction::Crush{target:90,target_ty:900,cell:p(21,20)});
        assert_eq!(s.plan(&f,1,&u,Some(90),false,false),
            SpecialAction::Crush{target:90,target_ty:900,cell:p(21,20)});
        assert_eq!(s.plan(&f,1,&u,Some(91),false,false),SpecialAction::None);
        assert_eq!(s.plan(&f,1,&u,None,false,false),SpecialAction::None);
        for mutate in 0..8{
            let mut bad=u.clone();
            match mutate{
                0=>bad.crush[0].invulnerable=Fact::Known(true),
                1=>bad.crush[0].controlled_friend=Fact::Known(true),
                2=>bad.crush[0].crushable=Fact::Unknown,
                3=>bad.crush[0].safe_leg=Fact::Known(false),
                4=>bad.crush[0].no_ally_in_cell=Fact::Known(false),
                5=>bad.crush[0].walkable=Fact::Unknown,
                6=>bad.crush[0].cell=p(20,20),
                7=>bad.crush[0].cell=p(22,20),
                _=>unreachable!(),
            }
            assert_eq!(s.plan(&frame(1,vec![],bad.clone()),1,&bad,None,true,false),SpecialAction::None);
        }
        let mut bad=u.clone();bad.can_crush=Fact::Unknown;
        assert_eq!(s.plan(&frame(1,vec![],bad.clone()),1,&bad,None,true,false),SpecialAction::None);
        let mut bad=u.clone();bad.deployed=Fact::Known(true);
        assert_eq!(s.plan(&frame(1,vec![],bad.clone()),1,&bad,None,true,false),SpecialAction::None);
        // Under controller cover a crush is never proposed; only response/hold.
        let mut near=controller(Fact::Known(5));near.at=p(20,24);
        let covered=frame(1,vec![near],u.clone());
        assert_eq!(s.plan(&covered,1,&u,None,true,false),SpecialAction::Hold);
        // Unknown old frames never fabricate an action.
        let mut incomplete=f;incomplete.complete=false;
        assert_eq!(s.plan(&incomplete,1,&u,None,true,false),SpecialAction::None);
    }
}
