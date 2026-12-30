use skylyn::{
    core::ActorId,
    ra2::l0::policy::asset_policy::{
        StrikeFacility, StrikeFactory, StrikeSite, StrikeWarning, nuclear_sale_candidate,
    },
};

fn actor(native: i64) -> ActorId {
    ActorId { session: 1, native, incarnation: 1 }
}
fn site(native: i64, cell: (u16, u16), facility: StrikeFacility) -> StrikeSite {
    StrikeSite { actor: actor(native), cell, facility }
}
fn warning(cell: (u16, u16), kinds: u8, radius: u16) -> StrikeWarning {
    StrikeWarning { cell, kinds, radius }
}

#[test]
fn raw_stock_damage_is_not_a_sale_decision() {
    let target = site(1, (10, 10), StrikeFacility::default());
    let warnings = [warning((10, 10), 1, 5)];
    // The same stock fact can support different guest policy choices:
    // AP022's full-strength threshold keeps this otherwise lethal hit.
    let damage = 1249;
    assert!(damage >= 900); // A different guest may choose current-HP liquidation.
    assert!(!nuclear_sale_candidate(target, 900, 1000, damage, Some(&warnings), &[]));
    assert!(nuclear_sale_candidate(target, 900, 1000, 1250, Some(&warnings), &[]));
    assert!(!nuclear_sale_candidate(target, 900, 1000, 1250, None, &[]));
    assert!(!nuclear_sale_candidate(target, 0, 1000, 1250, Some(&warnings), &[]));
    assert!(!nuclear_sale_candidate(target, 900, 0, 1250, Some(&warnings), &[]));
    assert!(!nuclear_sale_candidate(target, 900, 1000, 0, Some(&warnings), &[]));
    assert!(!nuclear_sale_candidate(target, 900, 1000, 1250, Some(&[warning((11,10),1,5)]), &[]));
    assert!(!nuclear_sale_candidate(target, 900, 1000, 1250, Some(&[warning((10,10),2,5)]), &[]));
}

#[test]
fn critical_replacement_must_match_every_role_and_clear_every_warning() {
    let facility = StrikeFacility {
        factory: StrikeFactory::Unit, power: true, refinery: true, income: true, excluded: false,
    };
    let target = site(1, (10, 10), facility);
    let boundary = site(2, (19, 19), facility);
    let far = site(3, (20, 20), facility);
    let wrong_kind = site(4, (40, 40), StrikeFacility { factory: StrikeFactory::Infantry, ..facility });
    let without_income = site(5, (40, 40), StrikeFacility { income: false, ..facility });
    let without_refinery = site(6, (40, 40), StrikeFacility { refinery: false, ..facility });
    let without_power = site(7, (40, 40), StrikeFacility { power: false, ..facility });
    let nuclear = warning((10, 10), 1, 5);
    let sale = |warnings: &[StrikeWarning], sites: &[StrikeSite]| {
        nuclear_sale_candidate(target, 900, 1000, 1300, Some(warnings), sites)
    };
    assert!(!sale(&[nuclear], &[target, boundary, wrong_kind, without_income, without_refinery, without_power]));
    assert!(sale(&[nuclear], &[far]));
    assert!(!sale(&[nuclear, warning((20,20),2,2)], &[far]));
    assert!(!sale(&[nuclear, warning((20,20),4,2)], &[far]));
    assert!(!sale(&[warning((10,10),1,6)], &[far]));
    assert!(!sale(&[nuclear, warning((100,100),0,5)], &[far]));
}

#[test]
fn excluded_building_never_authorized_even_with_fatal_full_strength_damage() {
    let target = site(1, (10, 10), StrikeFacility { excluded: true, ..Default::default() });
    assert!(!nuclear_sale_candidate(target, 900, 1000, 5000,
        Some(&[warning((10,10),1,5)]), &[]));
}
