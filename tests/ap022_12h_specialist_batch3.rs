//! AP022 12H test batch 3 — specialist owner (5 native test constraints).
//!
//! Source-only / NOT_RUN. Transport handoff, yard-maker support, visible
//! garrison capture veto and mining-district memory are asserted against
//! current public SkyLyn APIs; partial/missing native helpers are documented
//! and marked MISSING_API in the batch3 CSV.

use skylyn::core::ActorId;
use skylyn::ra2::l0::mining::{RAID_DISTRICT_CAP, RaidDistricts};
use skylyn::ra2::l0::policy::expansion_policy::{
    YardMakerSupportMaker, YardMakerSupportPrerequisite, choose_yard_maker_support,
};
use skylyn::ra2::l0::safety_policy::covered;
use skylyn::ra2::l0::site_risk::{
    Envelope, FireEnvelope, fixed_capture_blockers, safe_leg,
};
use skylyn::ra2::runtime::specialist::{FerryPassenger, SpecialistShuttle};
use skylyn::ra2::world::Goal;

fn actor(n: i64) -> ActorId {
    ActorId {
        session: 1,
        native: n,
        incarnation: 1,
    }
}

// Native: src/sim/strategy/assist/orders.rs
// ap016_ferry_deferral_does_not_consume_native_refusal_budget
#[test]
fn skylyn_b3_ap016_ferry_deferral_does_not_consume_native_refusal_budget() {
    let mut ticket = SpecialistShuttle {
        passengers: vec![FerryPassenger {
            actor: actor(1),
            boarded: true,
            landed_at: Some(1000),
            handoff_at: Some(1020),
            landing_confirmed: true,
            last_cell: (24, 24),
            refusals: 0,
        }],
        target: actor(3),
        target_cell: (30, 30),
        capture: true,
        target_static: true,
        drop: (24, 24),
        origin: (4, 5),
        until: 1180,
        departed: true,
        returning: false,
        initial_boarding: None,
        return_post: None,
        last_carrier: (24, 24),
        progress: 1000,
    };
    let goal = Goal::Capture { target: actor(3) };
    assert!(ticket.settle_handoff(1020, actor(1), &goal, false));
    assert_eq!(ticket.passengers[0].refusals, 0);
    for now in [1050u64, 1080u64] {
        ticket.passengers[0].handoff_at = Some(now);
        assert!(!ticket.refuse_handoff(now, actor(1), &goal));
        assert!(!ticket.refuse_handoff(now, actor(1), &goal));
    }
    assert_eq!(ticket.passengers[0].refusals, 2);
    ticket.passengers[0].handoff_at = Some(1110);
    assert!(ticket.refuse_handoff(1110, actor(1), &goal));
    assert!(ticket.is_empty());
}

// Native: src/sim/strategy/assist/build/tests.rs
// ap020_r5e_capped_yard_maker_does_not_request_a_support_building
#[test]
fn skylyn_b3_ap020_r5e_capped_yard_maker_does_not_request_a_support_building() {
    // Native fixture asserts yard_maker_support Some while a normal missing
    // support prerequisite remains useful, and None once every yard-maker
    // vehicle type is tech-excluded. In the pure policy the host projects
    // eligible_maker and missing-prerequisite facts.
    let prerequisites = [YardMakerSupportPrerequisite {
        type_id: 12,
        already_owned: false,
        native_can_build: true,
        producer_available: true,
    }];
    let makers = [YardMakerSupportMaker {
        eligible_maker: true,
        prerequisites: &prerequisites,
    }];
    assert_eq!(choose_yard_maker_support(false, &makers), Some(12));
    assert_eq!(choose_yard_maker_support(true, &makers), None);
    let excluded = [YardMakerSupportMaker {
        eligible_maker: false,
        prerequisites: &prerequisites,
    }];
    assert_eq!(choose_yard_maker_support(false, &excluded), None);
    assert_eq!(choose_yard_maker_support(false, &[]), None);
}

// Native: src/sim/strategy/assist/site_risk.rs
// ap003_visible_garrison_without_authored_gun_blocks_capture
#[test]
fn skylyn_b3_ap003_visible_garrison_without_authored_gun_blocks_capture() {
    // Native: occupied reach None (no authored gun) -> house is not a capture
    // blocker; occupied reach Some(8) from the visible garrison -> blocker.
    let house = 40u64;
    let prize = 41u64;
    let no_gun = [FireEnvelope {
        entity: house,
        cell: (14, 20),
        ground_fire_reach: 0,
        control_reach: 0,
        building: true,
        mobile: false,
        operational: true,
        engineer: false,
    }];
    assert!(!fixed_capture_blockers(
        prize,
        true,
        false,
        true,
        false,
        1,
        1,
        (20, 20),
        &no_gun
    )
    .contains(&house));
    let occupied = [FireEnvelope {
        ground_fire_reach: 8,
        ..no_gun[0]
    }];
    assert!(fixed_capture_blockers(
        prize,
        true,
        false,
        true,
        false,
        1,
        1,
        (20, 20),
        &occupied
    )
    .contains(&house));
}

// Native: src/sim/strategy/assist/orders/mining.rs
// ap020_field_mine_district_survives_contact_loss_and_bounds_storage
#[test]
fn skylyn_b3_ap020_field_mine_district_survives_contact_loss_and_bounds_storage() {
    // MISSING_API: skylyn RaidDistricts::raid_leg only checks endpoints and
    // deliberately differs from native path-box crossing/escape semantics.
    // Native raid_leg assertions to restore when ported:
    //   !raid_leg((20,42),(65,42)); raid_leg((42,42),(25,42));
    //   !raid_leg((48,42),(40,42)).
    // The district storage/expiry half is asserted directly.
    let mut districts = RaidDistricts::default();
    districts.note_raid(100, (40, 40));
    assert!(districts.raid_at((48, 40)));
    assert!(!districts.raid_at((70, 40)));
    districts.expire(3699);
    assert!(districts.raid_at((40, 40)));
    districts.expire(3700);
    assert!(!districts.raid_at((40, 40)));
    assert!(districts.is_empty());
    for i in 0..1000u16 {
        districts.note_raid(4000, (i * 4, 12));
    }
    assert_eq!(districts.len(), RAID_DISTRICT_CAP);
}

// Native: src/sim/strategy/assist/safety.rs
// ap020_r5f_strike_progress_has_a_bound_and_new_geometry_wins
#[test]
fn skylyn_b3_ap020_r5f_strike_progress_has_a_bound_and_new_geometry_wins() {
    // MISSING_API: EscapeLease/strike_progress 120-frame progress clock is not
    // ported. Native assertions to restore:
    //   lease={post:(30,20),best:10,last_progress:100};
    //   strike_progress((20,20),219)==true; (20,20),220==false;
    //   strike_progress((24,20),220)==true and last_progress==220;
    //   strike_progress((30,20),221)==false.
    // The geometry half is asserted against public covered/safe_leg:
    //   strike_exit(guns,from,to) = !covered(guns,to) && safe_leg(guns,from,to,true).
    let old = Envelope {
        at: (20, 20),
        reach: 4,
    };
    let new = Envelope {
        at: (30, 20),
        reach: 3,
    };
    let strike_exit = |guns: &[Envelope], from: (u16, u16), to: (u16, u16)| {
        !covered(guns, to) && safe_leg(guns, from, to, true)
    };
    assert!(strike_exit(&[old], (24, 20), (30, 20)));
    assert!(!strike_exit(&[old, new], (24, 20), (30, 20)));
}
