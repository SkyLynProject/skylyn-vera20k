//! Adapted from `src/rules/combat_capability.rs` at cd3087b954.
//! The original arithmetic, alternative-weapon aggregation, and distinction
//! between direct and unmodeled effects are retained. RuleSet/WeaponType
//! references are replaced by verified input values. Not a native hit oracle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeaponEffect {
    Disabled,
    Direct,
    Repair,
    MindControl,
    Temporal,
    Locomotor,
    Parasite,
    Bomb,
    Indirect,
    Area,
    Sacrifice,
    Unknown,
}

/// Thousandths of estimated HP per volley and per 90 simulation frames.
/// Keep small positive Verses distinct from zero. Wide bounded integers make
/// comparisons deterministic; no claim about actual hit chance or damage cap.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirectFire {
    pub volley_milli: u64,
    pub output90_milli: u64,
    pub range_leptons: i32,
    pub minimum_range_leptons: i32,
}

impl DirectFire {
    pub fn output90(self) -> i32 {
        (self.output90_milli / 1000).min(i32::MAX as u64) as i32
    }
    pub fn range_cells(self) -> i32 {
        self.range_leptons.max(0).saturating_add(255) / 256
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeaponMatch {
    Direct(DirectFire),
    Incompatible,
    Unmodeled(WeaponEffect),
}

/// Explicit Repair/Healing/Damage semantics refined from projected rule
/// facts. Native `weapon_effect` collapses BombDisarm and negative Damage
/// into `Repair`; this classification keeps non-healing repair (BombDisarm)
/// distinct from a negative-damage field-heal candidate, and never treats
/// every negative number or every `Repair` effect as generic healing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeaponRole {
    Damage,
    Repair,
    Healing,
    Disabled,
    Special(WeaponEffect),
    Unknown,
}
/// Projected warhead effect flags. None on any flag means the projection is
/// incomplete and must remain Unknown rather than defaulting to false.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WarheadEffectFacts {
    pub mind_control: Option<bool>,
    pub temporal: Option<bool>,
    pub locomotor: Option<bool>,
    pub parasite: Option<bool>,
    pub ivan_bomb: Option<bool>,
    pub bomb_disarm: Option<bool>,
}
/// Projected weapon rule facts used by `weapon_effect_from_facts`.
#[derive(Debug, Clone, Copy)]
pub struct WeaponRuleFacts {
    pub never_use: Option<bool>,
    pub suicide: Option<bool>,
    pub spawner: Option<bool>,
    pub area_fire: Option<bool>,
    pub damage: Option<i32>,
    pub warhead: Option<WarheadEffectFacts>,
}
/// Native `rules/combat_capability.rs::weapon_effect` precedence, retained
/// from projected rules. None means missing projection (Unmodeled/Unknown).
pub fn weapon_effect_from_facts(f: &WeaponRuleFacts) -> Option<WeaponEffect> {
    use WeaponEffect::*;
    if f.never_use? { return Some(Disabled); }
    if f.suicide? { return Some(Sacrifice); }
    if f.spawner? { return Some(Indirect); }
    let head = f.warhead?;
    let mind_control = head.mind_control?;
    let temporal = head.temporal?;
    let locomotor = head.locomotor?;
    let parasite = head.parasite?;
    let ivan_bomb = head.ivan_bomb?;
    let bomb_disarm = head.bomb_disarm?;
    if mind_control { Some(MindControl) }
    else if temporal { Some(Temporal) }
    else if locomotor { Some(Locomotor) }
    else if parasite { Some(Parasite) }
    else if ivan_bomb { Some(Bomb) }
    else if bomb_disarm { Some(Repair) }
    else if f.area_fire? { Some(Area) }
    else {
        let damage = f.damage?;
        if damage < 0 { Some(Repair) }
        else if damage > 0 { Some(Direct) }
        else { Some(Unknown) }
    }
}
/// Classify a weapon from real rule facts into Damage, Repair (BombDisarm),
/// Healing (negative-damage field-heal candidate), Disabled or Special.
/// Negated or negative damage with BombDisarm stays Repair, not Healing.
pub fn weapon_role(f: &WeaponRuleFacts) -> Option<WeaponRole> {
    let effect = weapon_effect_from_facts(f)?;
    Some(match effect {
        WeaponEffect::Disabled => WeaponRole::Disabled,
        WeaponEffect::Direct => WeaponRole::Damage,
        WeaponEffect::Repair => {
            let bomb_disarm = f.warhead?.bomb_disarm?;
            let damage = f.damage?;
            if bomb_disarm { WeaponRole::Repair }
            else if damage < 0 { WeaponRole::Healing }
            else { WeaponRole::Unknown }
        }
        WeaponEffect::Unknown => WeaponRole::Unknown,
        other => WeaponRole::Special(other),
    })
}

/// These are interpreted rule facts, not raw INI guesses. None = unavailable
/// or unmodeled. The adapter must not replace missing evidence with zero.
#[derive(Debug, Clone, Copy)]
pub struct WeaponFacts {
    pub effect: WeaponEffect,
    pub aa: Option<bool>,
    pub ag: Option<bool>,
    pub damage: Option<i32>,
    pub burst: Option<i32>,
    pub rof: Option<i32>,
    pub range_leptons: Option<i32>,
    pub minimum_range_leptons: Option<i32>,
    pub armor_multiplier: Option<f64>,
    pub armor_allows_fire: Option<bool>,
}
#[derive(Debug, Clone, Copy)]
pub struct TargetFacts {
    pub airborne: Option<bool>,
    pub immune: Option<bool>,
}

/// Target class admitted by native `advanced.rs::field_heal_compatible`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealTargetClass { Infantry, Vehicle, Other }
/// Projected negative-damage Guard field-heal facts. `role` must be
/// `WeaponRole::Healing`; generic Repair/Damage/Special roles are never
/// accepted as healing. `damage + ambient_damage < 0` matches native
/// `heal_weapon_drops_target`; `damage < 0` matches `field_healer` and
/// `field_heal_compatible`. `range_leptons`/`minimum_range_leptons` must form
/// a usable firing ring; actual Guard/retarget/ROF/hit cadence remains native.
#[derive(Debug, Clone, Copy)]
pub struct FieldHealFacts {
    pub role: Option<WeaponRole>,
    pub damage: Option<i32>,
    pub ambient_damage: Option<i32>,
    pub never_use: Option<bool>,
    pub ag: Option<bool>,
    pub armor_multiplier: Option<f64>,
    pub armor_allows_fire: Option<bool>,
    pub range_leptons: Option<i32>,
    pub minimum_range_leptons: Option<i32>,
    pub burst: Option<i32>,
    pub rof: Option<i32>,
}
/// Thousandths of estimated heal per volley and per 90 frames. The native
/// negative-damage kernel bypasses armor/falloff scaling, so this uses the
/// signed negative magnitude directly; armor_multiplier is only the native
/// compatibility gate (>0), not a heal multiplier. Not an exact heal oracle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FieldHealFire {
    pub heal_per_volley_milli: u64,
    pub heal90_milli: u64,
    pub range_leptons: i32,
    pub minimum_range_leptons: i32,
}
impl FieldHealFire {
    pub fn range_cells(self) -> i32 {
        self.range_leptons.max(0).saturating_add(255) / 256
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldHealMatch {
    Healing(FieldHealFire),
    Incompatible,
    Unmodeled,
}
/// Evaluate Guard field-heal compatibility for one healer weapon against a
/// target class. Ownership/self, HP<950, Guard/retry and line-of-sight stay
/// with the caller. Unknown/missing projection is never positive.
pub fn field_heal_match(w: &FieldHealFacts, target: HealTargetClass) -> FieldHealMatch {
    use FieldHealMatch::*;
    let Some(role) = w.role else { return Unmodeled; };
    match role {
        WeaponRole::Unknown => return Unmodeled,
        WeaponRole::Healing => {}
        _ => return Incompatible,
    }
    if matches!(target, HealTargetClass::Other) { return Incompatible; }
    let (Some(never_use), Some(damage), Some(ambient), Some(ag), Some(multiplier),
        Some(can_fire), Some(range), Some(minimum), Some(burst), Some(rof)) = (
        w.never_use, w.damage, w.ambient_damage, w.ag, w.armor_multiplier,
        w.armor_allows_fire, w.range_leptons, w.minimum_range_leptons, w.burst, w.rof,
    ) else { return Unmodeled; };
    if never_use || !ag || damage >= 0 { return Incompatible; }
    let Some(effective) = damage.checked_add(ambient) else { return Unmodeled; };
    if effective >= 0 { return Incompatible; }
    if !multiplier.is_finite() { return Unmodeled; }
    if !can_fire || multiplier <= 0.0 { return Incompatible; }
    if range <= 0 { return Incompatible; }
    if minimum < 0 || minimum >= range { return Unmodeled; }
    let magnitude = u64::try_from(-i64::from(effective)).ok();
    let Some(magnitude) = magnitude else { return Unmodeled; };
    let volley = (magnitude as f64 * f64::from(burst.max(1)) * 1000.0)
        .clamp(1.0, 1_000_000_000_000.0) as u64;
    let rate = volley.saturating_mul(90) / rof.max(1) as u64;
    Healing(FieldHealFire {
        heal_per_volley_milli: volley,
        heal90_milli: rate.max(1),
        range_leptons: range,
        minimum_range_leptons: minimum,
    })
}
/// One observed actor weapon slot used by native `advanced.rs::field_healer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldHealerWeaponFacts { pub damage: Option<i32>, pub never_use: Option<bool> }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldHealerStatus { Eligible, Ineligible, Unmodeled }
/// Native field-healer actor gate: Infantry|Vehicle, not Spawned, Speed>0,
/// at least one active non-NeverUse weapon with Damage<0 and no active
/// non-NeverUse weapon with Damage>0. Any unknown slot stays Unmodeled
/// unless a known positive non-NeverUse weapon already disqualifies.
pub fn field_healer_unit(class: Option<HealTargetClass>, spawned: Option<bool>,
    speed: Option<i32>, weapons: &[FieldHealerWeaponFacts]) -> FieldHealerStatus {
    use FieldHealerStatus::*;
    match class {
        Some(HealTargetClass::Infantry | HealTargetClass::Vehicle) => {},
        Some(HealTargetClass::Other) => return Ineligible,
        None => return Unmodeled,
    }
    match spawned { Some(false) => {}, Some(true) => return Ineligible, None => return Unmodeled }
    match speed { Some(v) if v > 0 => {}, Some(_) => return Ineligible, None => return Unmodeled }
    let mut healing = false;
    let mut unknown = false;
    for w in weapons {
        let Some(never_use) = w.never_use else { unknown = true; continue; };
        if never_use { continue; }
        let Some(damage) = w.damage else { unknown = true; continue; };
        if damage > 0 { return Ineligible; }
        if damage < 0 { healing = true; }
    }
    if unknown { Unmodeled } else if healing { Eligible } else { Ineligible }
}

/// Value depends on the actual target's armor interaction and live mode.
/// Host/terrain/ownership legality is still checked elsewhere.
pub fn weapon_match(w: &WeaponFacts, target: TargetFacts) -> WeaponMatch {
    use WeaponEffect::*;
    if matches!(w.effect, Disabled | Repair) {
        return WeaponMatch::Incompatible;
    }
    let Some(airborne) = target.airborne else {
        return WeaponMatch::Unmodeled(Unknown);
    };
    match if airborne { w.aa } else { w.ag } {
        Some(false) => return WeaponMatch::Incompatible,
        None => return WeaponMatch::Unmodeled(Unknown),
        Some(true) => {}
    }
    if w.effect != Direct {
        return WeaponMatch::Unmodeled(w.effect);
    }
    match target.immune {
        Some(true) => return WeaponMatch::Incompatible,
        None => return WeaponMatch::Unmodeled(Unknown),
        Some(false) => {}
    }
    let (
        Some(damage),
        Some(burst),
        Some(rof),
        Some(range),
        Some(minimum),
        Some(multiplier),
        Some(can_fire),
    ) = (
        w.damage,
        w.burst,
        w.rof,
        w.range_leptons,
        w.minimum_range_leptons,
        w.armor_multiplier,
        w.armor_allows_fire,
    )
    else {
        return WeaponMatch::Unmodeled(Unknown);
    };
    if !multiplier.is_finite() {
        return WeaponMatch::Unmodeled(Unknown);
    }
    if !can_fire || multiplier <= 0.0 {
        return WeaponMatch::Incompatible;
    }
    if damage <= 0 || range <= 0 || minimum < 0 || minimum >= range {
        return WeaponMatch::Unmodeled(Unknown);
    }
    WeaponMatch::Direct(estimate_direct(
        damage, burst, rof, range, minimum, multiplier,
    ))
}

// Caller has validated finite positive damage/Verses and a useful firing ring.
fn estimate_direct(
    damage: i32,
    burst: i32,
    rof: i32,
    range: i32,
    minimum: i32,
    multiplier: f64,
) -> DirectFire {
    let volley = (f64::from(damage) * multiplier * f64::from(burst.max(1)) * 1000.0)
        .clamp(1.0, 1_000_000_000_000.0) as u64;
    let rate = volley.saturating_mul(90) / rof.max(1) as u64;
    DirectFire {
        volley_milli: volley,
        output90_milli: rate.max(1),
        range_leptons: range,
        minimum_range_leptons: minimum,
    }
}

/// An alternative weapon is not simultaneous fire. Keep separate maximum
/// volley and sustained output estimates; do not sum the chassis's slots.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FireEstimate {
    pub volley_milli: u64,
    pub output90_milli: u64,
    pub range_cells: i32,
    pub direct_reach_cells: i32,
    pub special_reach_cells: i32,
    pub uncertain: bool,
}

impl FireEstimate {
    pub fn add(&mut self, answer: WeaponMatch) {
        match answer {
            WeaponMatch::Direct(fire) => {
                self.volley_milli = self.volley_milli.max(fire.volley_milli);
                self.direct_reach_cells = self.direct_reach_cells.max(fire.range_cells());
                // The longest-range slot need not be the best damage slot.
                // Keep the range of the sustained-output choice with it.
                if (fire.output90_milli, fire.range_cells())
                    > (self.output90_milli, self.range_cells)
                {
                    self.output90_milli = fire.output90_milli;
                    self.range_cells = fire.range_cells();
                }
            }
            WeaponMatch::Unmodeled(_) => self.uncertain = true,
            WeaponMatch::Incompatible => {}
        }
    }

    /// A compatible but unmodeled effect remains a potential threat, not
    /// an ordinary firing solution. Keep the native authored range separate.
    pub fn add_weapon(&mut self, answer: WeaponMatch, range_leptons: i32) {
        if matches!(answer, WeaponMatch::Unmodeled(_)) {
            let reach = range_leptons.max(0).saturating_add(255) / 256;
            self.special_reach_cells = self.special_reach_cells.max(reach);
        }
        self.add(answer);
    }

    pub fn shots_to_finish(self, hp: i32) -> u32 {
        if self.volley_milli == 0 || hp <= 0 || self.uncertain {
            return u32::MAX;
        }
        (u64::try_from(hp).unwrap_or(0) * 1000)
            .div_ceil(self.volley_milli)
            .min(u32::MAX as u64) as u32
    }

    /// Conservative time-to-kill estimate in simulation frames.
    pub fn finish_ticks(self, hp: i32) -> Option<u64> {
        if self.uncertain || self.output90_milli == 0 || hp <= 0 {
            return None;
        }
        Some((hp as u64 * 90_000).div_ceil(self.output90_milli))
    }
}

/// Native `behavior/engagement.rs::losing_direct_trade` L51-58, shared by
/// tactics' unfavourable/favourable direct-trade estimates. Inputs are the
/// caller's projected direct output per 90 frames, absolute HP and effective
/// reach cells for the local direct-only comparison; special/uncertain
/// effects and controller/parasite paths stay owned by their existing gates.
pub fn losing_direct_trade(our_dps: i64, their_dps: i64,
    our_hp: i32, their_hp: i32, our_reach: i32, their_reach: i32) -> bool {
    if their_dps <= 0 || our_hp <= 0 || their_hp <= 0 { return false; }
    if our_reach >= their_reach.saturating_add(3) { return false; }
    if our_dps <= 0 { return true; }
    i128::from(their_hp) * i128::from(their_dps) * 10
        >= i128::from(our_hp) * i128::from(our_dps) * 18
}

#[cfg(test)]
mod repair_healing_tests {
    use super::*;

    fn facts() -> WeaponRuleFacts {
        WeaponRuleFacts {
            never_use: Some(false), suicide: Some(false), spawner: Some(false),
            area_fire: Some(false), damage: Some(10),
            warhead: Some(WarheadEffectFacts {
                mind_control: Some(false), temporal: Some(false),
                locomotor: Some(false), parasite: Some(false),
                ivan_bomb: Some(false), bomb_disarm: Some(false),
            }),
        }
    }
    fn heal() -> FieldHealFacts {
        FieldHealFacts {
            role: Some(WeaponRole::Healing), damage: Some(-50),
            ambient_damage: Some(0), never_use: Some(false), ag: Some(true),
            armor_multiplier: Some(1.0), armor_allows_fire: Some(true),
            range_leptons: Some(1536), minimum_range_leptons: Some(0),
            burst: Some(1), rof: Some(60),
        }
    }
    #[test]
    fn weapon_role_separates_damage_repair_healing_and_specials() {
        assert_eq!(weapon_effect_from_facts(&facts()), Some(WeaponEffect::Direct));
        assert_eq!(weapon_role(&facts()), Some(WeaponRole::Damage));
        let mut f = facts();
        f.damage = Some(-50);
        assert_eq!(weapon_effect_from_facts(&f), Some(WeaponEffect::Repair));
        assert_eq!(weapon_role(&f), Some(WeaponRole::Healing));
        // A negative-damage BombDisarm stays non-healing Repair, never Healing.
        f.warhead.as_mut().unwrap().bomb_disarm = Some(true);
        assert_eq!(weapon_effect_from_facts(&f), Some(WeaponEffect::Repair));
        assert_eq!(weapon_role(&f), Some(WeaponRole::Repair));
        let mut f = facts();
        f.area_fire = Some(true);
        f.damage = Some(-50);
        assert_eq!(weapon_role(&f), Some(WeaponRole::Special(WeaponEffect::Area)));
        f.never_use = Some(true);
        assert_eq!(weapon_role(&f), Some(WeaponRole::Disabled));
        let mut f = facts();
        f.suicide = Some(true);
        assert_eq!(weapon_role(&f), Some(WeaponRole::Special(WeaponEffect::Sacrifice)));
        let mut f = facts();
        f.spawner = Some(true);
        assert_eq!(weapon_role(&f), Some(WeaponRole::Special(WeaponEffect::Indirect)));
        let mut f = facts();
        f.warhead.as_mut().unwrap().mind_control = Some(true);
        assert_eq!(weapon_role(&f), Some(WeaponRole::Special(WeaponEffect::MindControl)));
        let mut f = facts();
        f.damage = Some(0);
        assert_eq!(weapon_effect_from_facts(&f), Some(WeaponEffect::Unknown));
        assert_eq!(weapon_role(&f), Some(WeaponRole::Unknown));
        let mut f = facts();
        f.warhead.as_mut().unwrap().bomb_disarm = None;
        assert_eq!(weapon_effect_from_facts(&f), None);
        assert_eq!(weapon_role(&f), None);
    }
    #[test]
    fn field_heal_requires_negative_dynamic_ag_armor_range_and_target_class() {
        let base = heal();
        let FieldHealMatch::Healing(fire) = field_heal_match(&base, HealTargetClass::Infantry) else {
            panic!("expected compatible field heal");
        };
        assert_eq!(fire.heal_per_volley_milli, 50_000);
        assert_eq!(fire.heal90_milli, 75_000);
        assert_eq!(fire.range_cells(), 6);
        assert!(matches!(field_heal_match(&base, HealTargetClass::Vehicle), FieldHealMatch::Healing(_)));
        assert_eq!(field_heal_match(&base, HealTargetClass::Other), FieldHealMatch::Incompatible);
        // Non-healing roles are never generic repair.
        let mut w = base;
        w.role = Some(WeaponRole::Repair);
        assert_eq!(field_heal_match(&w, HealTargetClass::Vehicle), FieldHealMatch::Incompatible);
        w.role = Some(WeaponRole::Damage);
        assert_eq!(field_heal_match(&w, HealTargetClass::Vehicle), FieldHealMatch::Incompatible);
        w.role = Some(WeaponRole::Disabled);
        assert_eq!(field_heal_match(&w, HealTargetClass::Vehicle), FieldHealMatch::Incompatible);
        w.role = Some(WeaponRole::Unknown);
        assert_eq!(field_heal_match(&w, HealTargetClass::Vehicle), FieldHealMatch::Unmodeled);
        w.role = None;
        assert_eq!(field_heal_match(&w, HealTargetClass::Vehicle), FieldHealMatch::Unmodeled);
        let mut w = base;
        w.never_use = Some(true);
        assert_eq!(field_heal_match(&w, HealTargetClass::Vehicle), FieldHealMatch::Incompatible);
        w = base;
        w.ag = Some(false);
        assert_eq!(field_heal_match(&w, HealTargetClass::Vehicle), FieldHealMatch::Incompatible);
        w = base;
        w.armor_multiplier = Some(0.0);
        assert_eq!(field_heal_match(&w, HealTargetClass::Vehicle), FieldHealMatch::Incompatible);
        w = base;
        w.armor_multiplier = Some(-0.5);
        assert_eq!(field_heal_match(&w, HealTargetClass::Vehicle), FieldHealMatch::Incompatible);
        w = base;
        w.armor_multiplier = Some(f64::NAN);
        assert_eq!(field_heal_match(&w, HealTargetClass::Vehicle), FieldHealMatch::Unmodeled);
        w = base;
        w.armor_allows_fire = Some(false);
        assert_eq!(field_heal_match(&w, HealTargetClass::Vehicle), FieldHealMatch::Incompatible);
        w = base;
        w.damage = Some(10);
        assert_eq!(field_heal_match(&w, HealTargetClass::Vehicle), FieldHealMatch::Incompatible);
        w = base;
        w.damage = Some(-10);
        w.ambient_damage = Some(10);
        assert_eq!(field_heal_match(&w, HealTargetClass::Vehicle), FieldHealMatch::Incompatible);
        w = base;
        w.ambient_damage = None;
        assert_eq!(field_heal_match(&w, HealTargetClass::Vehicle), FieldHealMatch::Unmodeled);
        w = base;
        w.range_leptons = Some(0);
        assert_eq!(field_heal_match(&w, HealTargetClass::Vehicle), FieldHealMatch::Incompatible);
        w = base;
        w.minimum_range_leptons = Some(1536);
        assert_eq!(field_heal_match(&w, HealTargetClass::Vehicle), FieldHealMatch::Unmodeled);
        w = base;
        w.range_leptons = None;
        assert_eq!(field_heal_match(&w, HealTargetClass::Vehicle), FieldHealMatch::Unmodeled);
        w = base;
        w.burst = Some(2);
        let FieldHealMatch::Healing(f) = field_heal_match(&w, HealTargetClass::Vehicle) else {
            panic!("expected compatible field heal");
        };
        assert_eq!(f.heal_per_volley_milli, 100_000);
        assert_eq!(f.heal90_milli, 150_000);
    }
    #[test]
    fn field_healer_unit_requires_negative_without_positive_or_unknown() {
        use FieldHealerStatus::*;
        let neg = FieldHealerWeaponFacts { damage: Some(-50), never_use: Some(false) };
        let pos = FieldHealerWeaponFacts { damage: Some(20), never_use: Some(false) };
        let inert = FieldHealerWeaponFacts { damage: Some(20), never_use: Some(true) };
        assert_eq!(field_healer_unit(Some(HealTargetClass::Vehicle), Some(false), Some(6), &[neg]), Eligible);
        assert_eq!(field_healer_unit(Some(HealTargetClass::Infantry), Some(false), Some(4), &[neg]), Eligible);
        assert_eq!(field_healer_unit(Some(HealTargetClass::Vehicle), Some(false), Some(6), &[neg, pos]), Ineligible);
        assert_eq!(field_healer_unit(Some(HealTargetClass::Vehicle), Some(false), Some(6), &[neg, inert]), Eligible);
        assert_eq!(field_healer_unit(Some(HealTargetClass::Vehicle), Some(false), Some(6), &[FieldHealerWeaponFacts { damage: Some(-50), never_use: Some(true) }]), Ineligible);
        assert_eq!(field_healer_unit(Some(HealTargetClass::Vehicle), Some(false), Some(6), &[FieldHealerWeaponFacts { damage: None, never_use: Some(false) }]), Unmodeled);
        assert_eq!(field_healer_unit(Some(HealTargetClass::Other), Some(false), Some(6), &[neg]), Ineligible);
        assert_eq!(field_healer_unit(None, Some(false), Some(6), &[neg]), Unmodeled);
        assert_eq!(field_healer_unit(Some(HealTargetClass::Vehicle), Some(true), Some(6), &[neg]), Ineligible);
        assert_eq!(field_healer_unit(Some(HealTargetClass::Vehicle), Some(false), Some(0), &[neg]), Ineligible);
        assert_eq!(field_healer_unit(Some(HealTargetClass::Vehicle), None, Some(6), &[neg]), Unmodeled);
        assert_eq!(field_healer_unit(Some(HealTargetClass::Vehicle), Some(false), Some(6), &[]), Ineligible);
    }
}

#[cfg(test)]
mod trade_tests {
    use super::losing_direct_trade;
    #[test]
    fn losing_direct_trade_matches_native_ratio_reach_and_zero_cases(){
        // Native ap015 assertions.
        assert!(losing_direct_trade(12,50,200,400,5,5));
        assert!(!losing_direct_trade(12,50,200,400,12,5));
        assert!(!losing_direct_trade(100,100,200,200,5,5));
        assert!(!losing_direct_trade(0,0,200,400,5,5));
        // No own direct output against a real reply is losing unless reach stands off.
        assert!(losing_direct_trade(0,60,250,300,5,5));
        assert!(!losing_direct_trade(0,0,250,300,5,5));
        // Invalid HP/opponent output is never evidence of a losing trade.
        assert!(!losing_direct_trade(0,60,0,300,5,5));
        assert!(!losing_direct_trade(0,60,250,0,5,5));
    }
}
