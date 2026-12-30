use skylyn::ra2::l0::policy::asset_policy::{
    EngineerSiteFacts, EngineerSiteMode, EngineerTypeFacts, easy_capture_policy,
    engineering_site_policy,
};

fn target() -> EngineerSiteFacts {
    EngineerSiteFacts {
        ty: EngineerTypeFacts { building: true, repairable: true,
            occupiable: true, capturable: true, ..Default::default() },
        own: true, allied: true, passive: false, ready: true,
        hp: 250, strength: 1000,
    }
}

#[test]
fn repair_threshold_is_guest_policy_not_native_action_admission() {
    let f = target();
    assert_eq!(engineering_site_policy(f, Some(0.25)), Some(EngineerSiteMode::Repair));
    let above = EngineerSiteFacts { hp: 251, ..f };
    assert_eq!(engineering_site_policy(above, Some(0.25)), None);
    // Exactly the same facts can support a different Guest threshold.
    assert_eq!(engineering_site_policy(above, Some(0.50)), Some(EngineerSiteMode::Repair));
    assert_eq!(engineering_site_policy(f, None), None);
    assert_eq!(engineering_site_policy(f, Some(f64::NAN)), None);
    assert_eq!(engineering_site_policy(EngineerSiteFacts { hp: 1000, ..f }, Some(1.0)), None);
}

#[test]
fn passive_occupiable_never_falls_through_to_capture() {
    let f = EngineerSiteFacts { own: false, allied: false, passive: true, ..target() };
    assert_eq!(engineering_site_policy(f, Some(0.25)), Some(EngineerSiteMode::Repair));
    assert_eq!(engineering_site_policy(EngineerSiteFacts { hp: 251, ..f }, Some(0.25)), None);
    assert!(!easy_capture_policy(f, Some(1.0)));
}

#[test]
fn prospective_stock_capture_is_not_capture_receipt_or_ability_to_repair() {
    let f = EngineerSiteFacts { own: false, allied: false, passive: false,
        ty: EngineerTypeFacts { occupiable: false, ..target().ty }, ..target() };
    assert_eq!(engineering_site_policy(f, None), Some(EngineerSiteMode::Capture));
    assert!(easy_capture_policy(f, Some(0.25)));
    assert!(!easy_capture_policy(EngineerSiteFacts { hp: 251, ..f }, Some(0.25)));
    assert!(!easy_capture_policy(f, None)); // Ares/unknown stock threshold
    assert_eq!(engineering_site_policy(EngineerSiteFacts { allied: true, ..f }, None), None);
    assert_eq!(engineering_site_policy(EngineerSiteFacts { ready: false, ..f }, None), None);
    for ty in [
        EngineerTypeFacts { considered_vehicle: true, ..f.ty },
        EngineerTypeFacts { bridge_hut: true, ..f.ty },
        EngineerTypeFacts { repairable: false, ..f.ty },
        EngineerTypeFacts { capturable: false, ..f.ty },
    ] {
        assert_eq!(engineering_site_policy(EngineerSiteFacts { ty, ..f }, None), None);
    }
}
