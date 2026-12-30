//! Original AutoPlay mining-field ranking plus rule-driven mining safety:
//! raid-district memory, threatened-miner escape posts, and the Enslaves=
//! mobile-refinery (slave miner) lifecycle. Pure facts/policy only: the Host
//! projects legal observations and admits native orders; Runtime owns bounded
//! attempts and their observed effect/refusal. No type names are hard-coded.
use std::collections::{BTreeMap,BTreeSet};

pub fn cell_distance(a:(u16,u16),b:(u16,u16))->i32 {
    i32::from(a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)))
}
fn squared_distance(a:(u16,u16),b:(u16,u16))->i32 {
    let dx=i32::from(a.0.abs_diff(b.0));
    let dy=i32::from(a.1.abs_diff(b.1));
    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
}
pub fn ore_rank(from:(u16,u16),field:(u16,u16),haul:i32,workers:usize)
    ->(bool,i32,(u16,u16)) {
    (haul>24,haul.saturating_mul(2).saturating_add(cell_distance(from,field))
        .saturating_add((workers.min(8) as i32)*6),field)
}

pub const REMOTE_WORK_CELLS:i32=240;
pub const MINER_DANGER_CELLS:i32=8;
pub const MINER_FIELD_SAFETY_CELLS:i32=10;
pub const MINER_ESCAPE_FRAMES:u64=210;
pub const MINER_ESCAPE_PER_FRAME:usize=2;

/// A currently visible enemy that can hurt a miner. `reach` uses the same
/// Chebyshev/squared distance bound as native miner_in_danger; `harms` is the
/// rule-derived can_hurt result, never a hidden enemy query.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct MinerThreat{pub id:i64,pub xy:(u16,u16),pub harms:bool}
pub fn miner_in_danger(threat:MinerThreat,miner:(u16,u16))->bool {
    threat.harms && squared_distance(threat.xy,miner)<=MINER_DANGER_CELLS*MINER_DANGER_CELLS
}
/// Safe staging cell beside a refinery/bay (native safe_miner_post): walkable,
/// zone-reachable candidate away from every visible threat. Host supplies the
/// walkable/reachable candidate set; this only applies the threat clearance.
pub fn safe_miner_post(miner:(u16,u16),candidates:&[(u16,u16)],threats:&[(u16,u16)])->Option<(u16,u16)> {
    candidates.iter().copied().filter(|&cell|
        threats.iter().all(|&enemy|squared_distance(enemy,cell)>MINER_DANGER_CELLS*MINER_DANGER_CELLS))
        .min_by_key(|&cell|(squared_distance(cell,miner),cell))
}

// ---- AP022 orders/mining.rs raid district memory (L28-162) ----
pub const RAID_MEMORY_FRAMES:u64=3600;
pub const RAID_DISTRICT_CAP:usize=256;
pub const RAID_RADIUS:i32=8;
pub const RAID_REVIEW_TERM:u64=30;
pub const RAID_REVIEW_QUOTA:usize=8;
pub const RAID_CLEAR_SPAN:u64=120;
pub const RAID_CLEAR_MAX_GAP:u64=1200;

/// Two separated positive observations, not passage of the old expiry.
/// An unknown/hostile sample resets this witness; discrete samples are never
/// joined into continuity.
pub fn clear_witness(old:Option<(u64,u64)>,now:u64,clear:bool)->(Option<(u64,u64)>,bool) {
    if !clear { return (None,false); }
    let first=old.filter(|(_,last)|now.saturating_sub(*last)<=RAID_CLEAR_MAX_GAP)
        .map_or(now,|(first,_)|first);
    (Some((first,now)),now.saturating_sub(first)>=RAID_CLEAR_SPAN)
}

/// Local economy hazard observations survive loss of sight; these coordinates
/// never authorize attacks on an unseen actor. The finite lease is a safety
/// bound, never a clearance witness.
#[derive(Default,Clone,Debug)]
pub struct RaidDistricts {
    districts:BTreeMap<(u16,u16),u64>,
    clear_samples:BTreeMap<(u16,u16),(u64,u64)>,
    review_cursor:usize,
}
impl RaidDistricts {
    /// 4-cell bins prevent a moving miner from creating a row each step.
    pub fn note_raid(&mut self,now:u64,at:(u16,u16)) {
        self.expire(now);
        let district=(at.0/4*4+2,at.1/4*4+2);
        let end=now.saturating_add(RAID_MEMORY_FRAMES);
        self.districts.insert(district,end);
        self.clear_samples.remove(&district);
        if self.districts.len()>RAID_DISTRICT_CAP
            && let Some(old)=self.districts.iter().min_by_key(|(cell,end)|(**end,**cell)).map(|(&cell,_)|cell)
        {
            self.districts.remove(&old);
            self.clear_samples.remove(&old);
        }
    }
    pub fn expire(&mut self,now:u64) {
        let before=self.districts.len();
        self.districts.retain(|_,end|now<*end);
        if self.districts.len()!=before {
            self.clear_samples.retain(|cell,_|self.districts.contains_key(cell));
        }
    }
    pub fn raid_at(&self,at:(u16,u16))->bool {
        let r=(RAID_RADIUS+2) as u16;
        self.districts.range((at.0.saturating_sub(r),0)..=(at.0.saturating_add(r),u16::MAX))
            .any(|(&cell,_)|cell_distance(cell,at)<=RAID_RADIUS+2)
    }
    /// Conservative leg check: without a current path geometry witness, a leg
    /// is safe only when neither endpoint lies within the raid control radius.
    /// Native tactics::path_enters_control_box may reject fewer legs; this
    /// subset never authorizes a leg that enters a known raided district.
    pub fn raid_leg(&self,from:(u16,u16),to:(u16,u16))->bool {
        self.districts.keys().all(|&at|
            cell_distance(at,from)>RAID_RADIUS+2&&cell_distance(at,to)>RAID_RADIUS+2)
    }
    /// Rotating bounded review. `covered` is a complete currently visible
    /// threat-free witness for the district; false/unknown keeps/resets the
    /// witness and never clears a district merely because time passed.
    pub fn review(&mut self,now:u64,quota:usize,witness:&mut impl FnMut((u16,u16))->(bool,bool))->usize {
        self.expire(now);
        let mut districts:Vec<_>=self.districts.keys().copied().collect();
        let n=districts.len();
        if n==0 { self.review_cursor=0; return 0; }
        let start=self.review_cursor%n;
        districts.rotate_left(start);
        let q=quota.clamp(1,RAID_REVIEW_QUOTA);
        self.review_cursor=(start+q)%n;
        let mut reopened=0;
        for district in districts.into_iter().take(q) {
            let (seen,clear)=witness(district);
            // Native review_raid_districts: a recently raided district cannot
            // be cleared early merely because the current sample looks clear.
            let end=self.districts.get(&district).copied().unwrap_or(0);
            let recently=now.saturating_sub(end.saturating_sub(RAID_MEMORY_FRAMES))<RAID_CLEAR_SPAN;
            let clear=seen&&clear&&!recently;
            let old=self.clear_samples.get(&district).copied();
            let (sample,open)=clear_witness(old,now,clear);
            if open {
                self.districts.remove(&district);
                self.clear_samples.remove(&district);
                reopened+=1;
            } else if let Some(sample)=sample {
                self.clear_samples.insert(district,sample);
            } else {
                self.clear_samples.remove(&district);
            }
        }
        reopened
    }
    pub fn len(&self)->usize { self.districts.len() }
    pub fn is_empty(&self)->bool { self.districts.is_empty() }
    pub fn contains(&self,district:(u16,u16))->bool { self.districts.contains_key(&district) }
}

// ---- AP022 orders.rs::slave_miners (L3494-3680) ----
pub const SLAVE_SCAN_DEFAULT_LEPTONS:i32=0x1000;
pub const SLAVE_SCAN_MIN:i32=4;
pub const SLAVE_SCAN_MAX:i32=20;
pub const SLAVE_MIN_PATCH_STOCK:u32=6;
pub const SLAVE_SERVICED_PATCH_STOCK:u32=80;
pub const SLAVE_ENEMY_CLEAR_CELLS:i32=12;
pub const SLAVE_REJECT_FRAMES:u64=1200;
pub const SLAVE_STALL_FRAMES:u64=300;
pub const SLAVE_SITE_STALL_FRAMES:u64=150;
pub const SLAVE_PACK_INTERVAL:u64=1200;

/// `[General] SlaveMinerSlaveScan=` is in leptons (default 0x1000).
pub fn slave_scan_cells(rule_leptons:Option<i32>)->i32 {
    let leptons=rule_leptons.filter(|v|*v>0).unwrap_or(SLAVE_SCAN_DEFAULT_LEPTONS);
    (leptons/256).clamp(SLAVE_SCAN_MIN,SLAVE_SCAN_MAX)
}

/// Native mobile_slave_refinery: a vehicle ResourceGatherer with Enslaves=
/// whose DeploysInto building is itself a ResourceDestination that spawns
/// enslaved workers. This is the rule-driven Yuri slave miner lifecycle,
/// never a type-name list; a normal miner (no Enslaves) is excluded.
pub fn mobile_slave_refinery(vehicle:bool,gatherer:bool,enslaves:bool,deploys_into:bool,
    deployed_resource_destination:bool,deployed_enslaves:bool)->bool {
    vehicle&&gatherer&&enslaves&&deploys_into&&deployed_resource_destination&&deployed_enslaves
}
/// A deployed slave refinery building whose UndeploysInto target is itself a
/// valid mobile slave refinery.
pub fn deployed_slave_refinery(building:bool,resource_destination:bool,enslaves:bool,
    undeploys_into_mobile_slave:bool)->bool {
    building&&resource_destination&&enslaves&&undeploys_into_mobile_slave
}
/// Native slave_relocation_worthwhile: do not pack a productive mine to chase
/// a minor gain. Local must be nearly exhausted, remote clearly rich, and far.
pub fn slave_relocation_worthwhile(local:u32,remote:u32,distance:i32,scan:i32)->bool {
    local<6&&remote>=20&&remote>local.saturating_mul(3)&&distance>scan
}
/// Deterministic full-ring scan order around a patch (native slave_work_site
/// ring 0..=scan, Chebyshev rings, positive coordinates only). The Host uses
/// this to enumerate every candidate cell for its legal preflight; L0 still
/// selects only candidates supplied with proven facts.
pub fn slave_ring_cells(patch:(u16,u16),scan:i32)->Vec<(u16,u16)> {
    let scan=scan.clamp(SLAVE_SCAN_MIN,SLAVE_SCAN_MAX);
    let mut out=Vec::new();
    for ring in 0..=scan {
        for dy in -ring..=ring {
            for dx in -ring..=ring {
                if dx.abs().max(dy.abs())!=ring { continue; }
                let (Ok(x),Ok(y))=(u16::try_from(i32::from(patch.0)+dx),
                    u16::try_from(i32::from(patch.1)+dy)) else { continue; };
                out.push((x,y));
            }
        }
    }
    out
}
/// Conservative visible-enemy clearance on the straight mining leg (native
/// mining_leg_safe approximation): every sampled cell must be farther than
/// radius from each observed enemy contact. No hidden contacts are assumed.
pub fn slave_route_clear(from:(u16,u16),to:(u16,u16),enemies:&[(u16,u16)],radius:i32)->bool {
    let radius=u32::try_from(radius.max(0)).unwrap_or(u32::MAX);
    let dx=i32::from(to.0)-i32::from(from.0);
    let dy=i32::from(to.1)-i32::from(from.1);
    let n=dx.abs().max(dy.abs()).max(1);
    for i in 0..=n {
        let x=i32::from(from.0)+dx*i/n;
        let y=i32::from(from.1)+dy*i/n;
        if enemies.iter().any(|e|i32::from(e.0).abs_diff(x).max(i32::from(e.1).abs_diff(y))<=radius){
            return false;
        }
    }
    true
}
/// Total mobile+deployed Enslaves= slave miner target from currently visible
/// ore patches and the owned refinery/Enslaves bay capacity. A large seam
/// (>= SLAVE_SERVICED_PATCH_STOCK) can justify a second mine even when already
/// serviced; a small unserviced seam justifies one; a small serviced seam
/// justifies none. Bay cap = 2 per owned refinery/deployed mine (min 2, max 6),
/// matching the native two-workers-per-bay pacing. Captured/destroyed
/// Enslaves refineries drop out of serviced/deployed, so demand returns.
pub fn slave_miner_target(scan:i32,patches:&[SlavePatch],serviced:&[(u16,u16)],
    ordinary_refineries:usize,deployed_enslaves:usize,mobile_slaves:usize)->usize {
    if patches.is_empty() { return 0; }
    let scan=scan.clamp(SLAVE_SCAN_MIN,SLAVE_SCAN_MAX);
    let mut slots=0usize;
    for p in patches {
        if p.stock<SLAVE_MIN_PATCH_STOCK||p.hostile { continue; }
        let served=serviced.iter().any(|&at|cell_distance(at,p.cell)<=scan);
        if p.stock>=SLAVE_SERVICED_PATCH_STOCK { slots+=2; }
        else if !served { slots+=1; }
    }
    let bays=ordinary_refineries.saturating_add(deployed_enslaves).max(1);
    let cap=bays.saturating_mul(2).max(2).min(6);
    let _=mobile_slaves;
    slots.min(cap)
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SlavePatch {
    pub cell:(u16,u16),pub stock:u32,
    /// Legal currently observed terrain/footprint facts.
    pub buildable:bool,pub hostile:bool,
    /// True only when no currently visible enemy is within 12 cells.
    pub enemy_clear:bool,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SlaveSiteCandidate {
    pub cell:(u16,u16),
    pub buildable:bool,pub walkable:bool,pub deploy_admits:bool,
    pub route_safe:bool,pub enemy_clear:bool,
}
/// Native slave_work_site: prefer substantial, reachable deposits near first;
/// never send a mine across the map for an exhausted two-tile vein; avoid a
/// small seam already served by a working Enslaves= refinery or another
/// committed mobile mine. Candidate search is supplied by the Host's legal
/// terrain/deploy preflight and returns a real deployable cell only.
pub fn slave_work_site(from:(u16,u16),scan:i32,patches:&[SlavePatch],
    serviced:&[(u16,u16)],committed:&[(u16,u16)],rejected:&[(u16,u16)],
    candidates:&[SlaveSiteCandidate])->Option<(u16,u16)>
{
    let mut prospects:Vec<_>=patches.iter().copied().filter(|p|
        p.stock>=SLAVE_MIN_PATCH_STOCK&&cell_distance(from,p.cell)<=REMOTE_WORK_CELLS
            &&p.buildable&&!p.hostile).collect();
    prospects.sort_by_key(|p|(cell_distance(from,p.cell)/12,
        std::cmp::Reverse(p.stock),cell_distance(from,p.cell),p.cell));
    for patch in prospects.into_iter().take(20) {
        let served=serviced.iter().any(|&at|cell_distance(at,patch.cell)<=scan);
        if served&&patch.stock<SLAVE_SERVICED_PATCH_STOCK { continue; }
        if committed.iter().any(|&at|cell_distance(at,patch.cell)<=scan) { continue; }
        let mut best:Option<_>=None;
        for c in candidates.iter().filter(|c|
            c.buildable&&c.walkable&&c.deploy_admits&&c.route_safe&&c.enemy_clear
                &&cell_distance(c.cell,patch.cell)<=scan
                &&!rejected.contains(&c.cell))
        {
            let key=(cell_distance(c.cell,patch.cell),c.cell);
            if best.is_none_or(|(old,_)|key<old) { best=Some((key,c.cell)); }
        }
        if let Some((_,cell))=best { return Some(cell); }
    }
    None
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SlaveSite{pub site:(u16,u16),pub last:(u16,u16),pub progress:u64}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum SlaveCommand {
    Move{site:(u16,u16)},
    Deploy{site:(u16,u16)},
    StandDown{site:(u16,u16)},
}
/// Sticky two-stage mission state (native slave_sites/slave_rejected): a
/// destination is kept while driving; a genuinely stalled or newly unsafe plot
/// is rejected for a bounded interval instead of selecting a new one each
/// frame. Deploy is confirmed only by the following frame removing the mobile
/// vehicle from the census; the book never treats the click as a conversion.
#[derive(Default,Clone,Debug)]
pub struct SlaveBook {
    sites:BTreeMap<u64,SlaveSite>,
    rejected:BTreeMap<(u16,u16),u64>,
    pub pack_after:u64,
}
impl SlaveBook {
    pub fn prune(&mut self,live:&BTreeSet<u64>) {
        self.sites.retain(|id,_|live.contains(id));
    }
    pub fn is_rejected(&mut self,now:u64,site:(u16,u16))->bool {
        self.rejected.retain(|_,until|now<*until);
        self.rejected.contains_key(&site)
    }
    pub fn sites_len(&self)->usize { self.sites.len() }
    pub fn committed_sites(&self)->Vec<(u16,u16)>{self.sites.values().map(|s|s.site).collect()}
    pub fn rejected_sites(&mut self,now:u64)->Vec<(u16,u16)>{
        self.rejected.retain(|_,until|now<*until);
        self.rejected.keys().copied().collect()
    }
    pub fn forget(&mut self,id:u64){self.sites.remove(&id);}
    pub fn step(&mut self,now:u64,id:u64,cell:(u16,u16),destination:Option<(u16,u16)>,
        candidate:Option<(u16,u16)>,avoid:bool,ordered:bool,
        site_safe:impl Fn((u16,u16))->bool,
        deploy_admits:impl Fn((u16,u16))->bool)->Option<SlaveCommand>
    {
        self.rejected.retain(|_,until|now<*until);
        if ordered||avoid { return None; }
        if let Some(cur)=self.sites.get(&id).copied() {
            if !site_safe(cur.site) {
                self.sites.remove(&id);
                self.rejected.insert(cur.site,now.saturating_add(SLAVE_REJECT_FRAMES));
                return Some(SlaveCommand::StandDown{site:cur.site});
            }
            if cell==cur.site&&deploy_admits(cur.site) {
                return Some(SlaveCommand::Deploy{site:cur.site});
            }
            let progress=if cell!=cur.last {now}else{cur.progress};
            if now.saturating_sub(progress)>=SLAVE_STALL_FRAMES
                ||(cell==cur.site&&!deploy_admits(cur.site)
                    &&now.saturating_sub(progress)>=SLAVE_SITE_STALL_FRAMES)
            {
                self.sites.remove(&id);
                self.rejected.insert(cur.site,now.saturating_add(SLAVE_REJECT_FRAMES));
                return Some(SlaveCommand::StandDown{site:cur.site});
            }
            self.sites.insert(id,SlaveSite{site:cur.site,last:cell,progress});
            if destination.is_some() { return None; }
            return Some(SlaveCommand::Move{site:cur.site});
        }
        if destination.is_some() { return None; }
        let site=candidate.filter(|s|!self.rejected.contains_key(s))?;
        if site==cell {
            if !deploy_admits(site) { return None; }
            self.sites.insert(id,SlaveSite{site,last:cell,progress:now});
            return Some(SlaveCommand::Deploy{site});
        }
        self.sites.insert(id,SlaveSite{site,last:cell,progress:now});
        Some(SlaveCommand::Move{site})
    }
    pub fn note_pack(&mut self,now:u64){self.pack_after=now.saturating_add(SLAVE_PACK_INTERVAL);}
    /// Depleted deployed slave refinery relocation (native can_repack gate is
    /// Host final authority; this only chooses one bounded candidate).
    pub fn pack_candidate(&mut self,now:u64,it:DeployedSlaveMine,scan:i32,local_stock:u32,
        patches:&[SlavePatch],cell_xy:(u16,u16))->Option<u64>
    {
        if now<self.pack_after { return None; }
        let undeploys_into_slave=it.undeploys_into_mobile_slave;
        if !it.orderable||!it.controllable||it.hand
            ||!it.resource_destination||!it.enslaves
            ||!undeploys_into_slave||!it.can_repack { return None; }
        let useful=patches.iter().any(|p|
            slave_relocation_worthwhile(local_stock,p.stock,cell_distance(cell_xy,p.cell),scan)
                &&!p.hostile&&p.enemy_clear);
        useful.then_some(it.id)
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct DeployedSlaveMine {
    pub id:u64,pub orderable:bool,pub controllable:bool,pub hand:bool,
    pub resource_destination:bool,pub enslaves:bool,
    pub undeploys_into_mobile_slave:bool,pub can_repack:bool,
}
/// Rule-derived mobile slave miner purchase admission (AP022 build.rs::harvester
/// accepts any ResourceGatherer vehicle; basic_miner_floor still keeps ordinary
/// miners for the first chain). Purchase is admitted only with real ore demand,
/// a native producer/buildability and positive price.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SlavePurchaseFacts {
    pub mobile_slave_refinery:bool,pub native_can_build:bool,pub producer_available:bool,
    pub cost:i64,pub ore_patch_stock_at_least_6:bool,pub has_vehicle_factory:bool,
    pub free_credits_after_commitments:i64,pub reserve_required:i64,
}
pub fn slave_miner_purchase_admitted(f:SlavePurchaseFacts)->bool {
    f.mobile_slave_refinery&&f.native_can_build&&f.producer_available&&f.has_vehicle_factory
        &&f.cost>0&&f.ore_patch_stock_at_least_6
        &&f.free_credits_after_commitments>=f.reserve_required.saturating_add(f.cost)
}

#[cfg(test)]
mod round21_mining_safety_slave_tests {
    use super::*;

    #[test]
    fn local_ore_beats_a_remote_uncovered_field() {
        assert!(ore_rank((20,20),(22,21),5,3)<ore_rank((20,20),(70,70),55,0));
    }

    #[test]
    fn miner_danger_uses_visible_hurting_enemy_and_eight_cell_bound() {
        let threat=MinerThreat{id:9,xy:(20,20),harms:true};
        assert!(miner_in_danger(threat,(28,20)));
        assert!(!miner_in_danger(threat,(29,20)));
        assert!(!miner_in_danger(MinerThreat{harms:false,..threat},(20,20)));
    }

    #[test]
    fn safe_post_prefers_clear_nearest_walkable_cell() {
        let threats=[(20,20)];
        let candidates=[(21,21),(30,30),(40,40)];
        // (21,21) is inside the danger radius; of the remaining safe posts
        // (40,40) is nearest the miner by squared distance.
        assert_eq!(safe_miner_post((50,50),&candidates,&threats),Some((40,40)));
        assert_eq!(safe_miner_post((50,50),&candidates,&[(30,30),(40,40),(21,21)]),None);
    }

    #[test]
    fn raid_district_lease_renews_expires_and_never_becomes_clearance() {
        let mut r=RaidDistricts::default();
        r.note_raid(100,(40,40));
        assert!(r.raid_at((40,40)));
        assert!(r.raid_at((48,32)));
        assert!(!r.raid_at((53,40)));
        r.expire(100+RAID_MEMORY_FRAMES);
        assert!(r.is_empty());
        r.note_raid(100,(40,40));
        r.note_raid(200,(40,40));
        assert!(r.raid_at((40,40)),"a fresh attack renews the lease");
        // Missing sight only expires; a separated two-observation witness opens.
        let mut review=RaidDistricts::default();
        review.note_raid(100,(46,46));
        assert!(review.contains((46,46)));
        let _=review.review(100,8,&mut |_|(true,true));
        assert!(review.contains((46,46)));
        let _=review.review(220,8,&mut |_|(true,true));
        assert!(review.contains((46,46)),"first clear sample is not yet clearance");
        let _=review.review(340,8,&mut |_|(true,true));
        assert!(!review.contains((46,46)),"two samples >=120 apart reopen");
        assert_eq!(clear_witness(None,100,false),(None,false));
    }

    #[test]
    fn raid_memory_cap_and_leg_check_are_bounded() {
        let mut r=RaidDistricts::default();
        for i in 0..300u16 { r.note_raid(200,((i%40)*4,(i/40)*4)); }
        assert_eq!(r.len(),RAID_DISTRICT_CAP);
        let mut one=RaidDistricts::default();
        one.note_raid(1,(40,40));
        assert!(!one.raid_leg((40,40),(60,60)));
        assert!(one.raid_leg((100,100),(120,120)));
        one.expire(4000);
        assert!(one.raid_leg((40,40),(60,60)));
    }

    #[test]
    fn slave_capability_is_rule_driven_and_excludes_normal_miners() {
        assert!(mobile_slave_refinery(true,true,true,true,true,true));
        assert!(!mobile_slave_refinery(true,true,false,true,true,true));
        assert!(!mobile_slave_refinery(true,true,true,true,false,true));
        assert!(!mobile_slave_refinery(true,true,true,true,true,false));
        assert!(!mobile_slave_refinery(false,true,true,true,true,true));
        assert!(deployed_slave_refinery(true,true,true,true));
        assert!(!deployed_slave_refinery(true,true,false,true));
        assert_eq!(slave_scan_cells(None),16);
        assert_eq!(slave_scan_cells(Some(1024)),4);
        assert_eq!(slave_scan_cells(Some(0x9999)),20);
    }

    #[test]
    fn slave_relocation_does_not_pack_a_working_mine_for_minor_gain() {
        assert!(!slave_relocation_worthwhile(12,100,40,14));
        assert!(!slave_relocation_worthwhile(0,8,40,14));
        assert!(!slave_relocation_worthwhile(0,100,8,14));
        assert!(slave_relocation_worthwhile(0,80,60,14));
    }

    #[test]
    fn slave_work_site_avoids_serviced_small_seam_and_committed_or_hostile_cells() {
        let scan=8;
        let patches=[
            SlavePatch{cell:(20,20),stock:40,buildable:true,hostile:false,enemy_clear:true},
            SlavePatch{cell:(30,20),stock:10,buildable:true,hostile:false,enemy_clear:true},
            SlavePatch{cell:(40,20),stock:100,buildable:true,hostile:true,enemy_clear:true},
        ];
        let candidates=[
            SlaveSiteCandidate{cell:(21,20),buildable:true,walkable:true,deploy_admits:true,route_safe:true,enemy_clear:true},
            SlaveSiteCandidate{cell:(22,20),buildable:true,walkable:true,deploy_admits:true,route_safe:false,enemy_clear:true},
            SlaveSiteCandidate{cell:(31,20),buildable:true,walkable:true,deploy_admits:true,route_safe:true,enemy_clear:false},
        ];
        // First patch is nearer; second seam is serviced and small: skip to none.
        assert_eq!(slave_work_site((10,10),scan,&patches,&[],&[],&[],&candidates),Some((21,20)));
        assert_eq!(slave_work_site((10,10),scan,&patches,&[(20,20)],&[],&[],&candidates),None);
        assert_eq!(slave_work_site((10,10),scan,&patches,&[],&[],&[(21,20)],&candidates),None);
        let serviced=&[(20,20)];
        let mut big=patches;
        big[0].stock=80;
        assert_eq!(slave_work_site((10,10),scan,&big,serviced,&[],&[],&candidates),Some((21,20)));
    }

    #[test]
    fn slave_book_moves_stickily_rejects_stalled_and_requires_deploy_admits() {
        let mut b=SlaveBook::default();
        let admit=|_:(u16,u16)|true;
        let safe=|_:(u16,u16)|true;
        assert_eq!(b.step(100,1,(0,0),None,Some((10,10)),false,false,safe,admit),
            Some(SlaveCommand::Move{site:(10,10)}));
        // Already driving the sticky destination: no repeated move.
        assert_eq!(b.step(115,1,(1,0),Some((10,10)),Some((99,99)),false,false,safe,admit),None);
        // Arrive and deploy.
        assert_eq!(b.step(200,1,(10,10),None,None,false,false,safe,admit),
            Some(SlaveCommand::Deploy{site:(10,10)}));
        // Blocked at site: 150-frame stall rejects it for 1200 frames.
        let mut c=SlaveBook::default();
        let no=|_:(u16,u16)|false;
        assert_eq!(c.step(100,2,(0,0),None,Some((10,10)),false,false,safe,admit),
            Some(SlaveCommand::Move{site:(10,10)}));
        assert_eq!(c.step(250,2,(10,10),None,None,false,false,safe,no),
            Some(SlaveCommand::Move{site:(10,10)}));
        assert_eq!(c.step(400,2,(10,10),None,None,false,false,safe,no),
            Some(SlaveCommand::StandDown{site:(10,10)}));
        assert!(c.is_rejected(400,(10,10)));
        assert_eq!(c.step(410,2,(10,10),None,Some((10,10)),false,false,safe,admit),None);
        // A route that becomes unsafe aborts with rejection, not a new site.
        let mut d=SlaveBook::default();
        assert!(d.step(100,3,(0,0),None,Some((10,10)),false,false,safe,admit).is_some());
        assert_eq!(d.step(130,3,(2,0),Some((10,10)),Some((50,50)),false,false,no,admit),
            Some(SlaveCommand::StandDown{site:(10,10)}));
        // Avoid hold and an already ordered actor emit nothing.
        let mut e=SlaveBook::default();
        assert_eq!(e.step(100,4,(0,0),None,Some((10,10)),true,false,safe,admit),None);
        assert_eq!(e.step(100,4,(0,0),None,Some((10,10)),false,true,safe,admit),None);
    }

    #[test]
    fn slave_mine_pack_requires_depleted_local_and_clear_rich_remote_and_can_repack() {
        let patches=[
            SlavePatch{cell:(80,80),stock:100,buildable:true,hostile:false,enemy_clear:true},
            SlavePatch{cell:(90,80),stock:100,buildable:true,hostile:false,enemy_clear:false},
        ];
        let mine=DeployedSlaveMine{id:7,orderable:true,controllable:true,hand:false,
            resource_destination:true,enslaves:true,undeploys_into_mobile_slave:true,can_repack:true};
        let mut b=SlaveBook::default();
        assert_eq!(b.pack_candidate(100,mine,14,0,&patches,(0,0)),Some(7));
        assert_eq!(b.pack_candidate(100,mine,14,12,&patches,(0,0)),None);
        let mut no=b.clone();
        let mut blocked=mine;blocked.can_repack=false;
        assert_eq!(no.pack_candidate(100,blocked,14,0,&patches,(0,0)),None);
        let mut single=[patches[1]];
        assert_eq!(no.pack_candidate(100,mine,14,0,&single,(0,0)),None);
        b.note_pack(100);
        assert_eq!(b.pack_candidate(200,mine,14,0,&patches,(0,0)),None);
        assert_eq!(b.pack_candidate(100+SLAVE_PACK_INTERVAL,mine,14,0,&patches,(0,0)),Some(7));
        let _=patches[0]; let _=&mut single;
    }

    #[test]
    fn slave_purchase_requires_real_capability_buildability_ore_and_funds() {
        let base=SlavePurchaseFacts{mobile_slave_refinery:true,native_can_build:true,
            producer_available:true,cost:1750,ore_patch_stock_at_least_6:true,
            has_vehicle_factory:true,free_credits_after_commitments:4000,reserve_required:1000};
        assert!(slave_miner_purchase_admitted(base));
        assert!(!slave_miner_purchase_admitted(SlavePurchaseFacts{cost:0,..base}));
        assert!(!slave_miner_purchase_admitted(SlavePurchaseFacts{free_credits_after_commitments:2000,..base}));
        assert!(!slave_miner_purchase_admitted(SlavePurchaseFacts{native_can_build:false,..base}));
        assert!(!slave_miner_purchase_admitted(SlavePurchaseFacts{ore_patch_stock_at_least_6:false,..base}));
        assert!(!slave_miner_purchase_admitted(SlavePurchaseFacts{mobile_slave_refinery:false,..base}));
    }
    #[test]
    fn slave_ring_and_route_helpers_cover_full_ring_and_visible_threats() {
        let ring=slave_ring_cells((10,10),4);
        // All cells within Chebyshev radius 4, in ring order without duplicates.
        assert_eq!(ring.len(),(2*4+1)*(2*4+1));
        assert_eq!(ring[0],(10,10));
        assert_eq!(ring[1],(9,9));
        let set:std::collections::BTreeSet<_>=ring.iter().copied().collect();
        assert_eq!(set.len(),ring.len());
        assert!(set.contains(&(6,6))&&set.contains(&(14,14)));
        // Sample ring stays bounded at 4..=20 like slave_scan_cells.
        assert!(slave_ring_cells((10,10),1).len()==(2*4+1)*(2*4+1));
        assert!(slave_route_clear((0,0),(10,0),&[],12));
        assert!(!slave_route_clear((0,0),(20,0),&[(10,12)],12));
        assert!(slave_route_clear((0,0),(20,0),&[(10,13)],12));
        assert!(!slave_route_clear((0,0),(5,5),&[(2,2)],1));
    }
    #[test]
    fn slave_target_counts_follow_patches_and_refineries() {
        let patch=|cell,stock,hostile|SlavePatch{cell,stock,buildable:true,hostile,enemy_clear:true};
        let one=[patch((20,20),30,false)];
        // Destroyed/captured Enslaves: unserviced visible seam restores demand.
        assert_eq!(slave_miner_target(6,&one,&[],1,0,0),1);
        // Small seam already serviced by a deployed Enslaves mine: no extra.
        assert_eq!(slave_miner_target(6,&one,&[(20,20)],1,1,0),0);
        // Two small unserviced seams want two mobile mines; one owned => still one short.
        let two=[patch((20,20),30,false),patch((60,60),30,false)];
        assert_eq!(slave_miner_target(6,&two,&[],1,0,1),2);
        // Large seam >=80 supports a second mine despite existing service.
        let big=[patch((20,20),100,false)];
        assert_eq!(slave_miner_target(6,&big,&[(20,20)],1,1,0),2);
        // Bay capacity: one refinery/deployed caps at 2 even with four seams.
        let many=[patch((20,20),30,false),patch((30,30),30,false),patch((40,40),30,false),patch((50,50),30,false)];
        assert_eq!(slave_miner_target(6,&many,&[],1,0,0),2);
        // Two bays allow up to 4; missing/hostile/low-stock seams do not count.
        assert_eq!(slave_miner_target(6,&many,&[],2,0,0),4);
        let bad=[patch((20,20),5,false),patch((30,30),30,true)];
        assert_eq!(slave_miner_target(6,&bad,&[],2,0,0),0);
        assert_eq!(slave_miner_target(6,&[],&[],2,0,0),0);
    }

}
